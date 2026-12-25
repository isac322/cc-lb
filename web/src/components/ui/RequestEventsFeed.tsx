import {
  type ComponentProps,
  type FocusEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { isPermissionDenied } from '../../lib/api';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import type { RequestEventsFeedState } from '../../lib/useRequestEventsFeed';
import { LiveTailFailureBanner } from '../LiveTailFailureBanner';
import { LogsPagination } from './LogsPagination';
import { PermissionState } from './PermissionState';
import { CONSOLE_PANE_CLASS } from './PageFrame';
import { Button, cx, Notice, StatusBadge } from './primitives';
import { RequestEventsTable } from './RequestEventsTable';
import { eventIdentity } from './requestResult';

export type RequestEventsFeedTableProps = Omit<
  ComponentProps<typeof RequestEventsTable>,
  | 'events'
  | 'loading'
  | 'liveFlashIds'
  | 'held'
  | 'sentinelRef'
  | 'loadingMore'
  | 'hasMore'
  | 'endNote'
  | 'searchedToMs'
  | 'searchingOlder'
  | 'onSearchOlder'
>;

export interface RequestEventsFeedProps extends RequestEventsFeedTableProps {
  readonly feed: RequestEventsFeedState;
  readonly showLiveFailureBanner?: boolean;
  /**
   * Show page controls. Only `paged` feeds have pages, so this defaults to on
   * for them and is ignored for `infinite` feeds.
   */
  readonly showPagination?: boolean;
  readonly onPageChange?: (page: number) => void;
  /** Told when reading starts or stops holding the rows still. */
  readonly onHeldChange?: (held: boolean) => void;
  /**
   * The rows scroll inside their own box, and older requests load as its end
   * comes near. New ones enter while it is at the top and nobody reads.
   */
  readonly boxed?: boolean;
  /** The rows fill the rest of a console page and scroll there. */
  readonly fill?: boolean;
  /** Leads to the older requests when the box holds no more of them. */
  readonly olderLink?: ReactNode;
}

/**
 * What the tail is doing, in words and tone. `held`: someone is reading the
 * rows, so arrivals wait.
 */
export function liveStatus(
  feed: RequestEventsFeedState,
  held: boolean,
): { label: string; tone: 'live' | RequestEventsFeedState['statusColor'] } {
  if (feed.tailStatus !== 'live') {
    return { label: feed.statusLabel, tone: feed.statusColor };
  }
  return held
    ? { label: 'Paused', tone: 'neutral' }
    : { label: feed.statusLabel, tone: 'live' };
}

/**
 * The feed's tail state with a polite live region, for the owning page to
 * place in its own section heading or toolbar.
 */
export function FeedLiveStatus({
  feed,
  held = false,
}: {
  feed: RequestEventsFeedState;
  held?: boolean;
}) {
  return (
    <span
      role="status"
      aria-live="polite"
      data-feed-status={feed.tailStatus}
      className="inline-flex items-center"
    >
      <StatusBadge {...liveStatus(feed, held)} />
    </span>
  );
}

/**
 * Nothing was read, so a table would claim there are no requests. A search
 * that got somewhere still has its reached time and `Search older` to show.
 */
export function feedUnread(
  feed: RequestEventsFeedState,
  rowCount: number,
): boolean {
  return (
    feed.error !== null &&
    !feed.loading &&
    rowCount === 0 &&
    feed.searchedToMs === null
  );
}

/** Says that a read of the feed failed, above whatever rows it still has. */
export function FeedErrorNotice({
  feed,
  rowCount,
}: {
  feed: RequestEventsFeedState;
  rowCount: number;
}) {
  if (!feed.error || feed.loading) return null;
  return (
    <Notice
      tone="danger"
      title="Could not load requests"
      className="mb-3"
      action={<Button onClick={feed.retry}>Retry</Button>}
    >
      {rowCount > 0
        ? `Last requests read. ${feed.error.message}`
        : feed.error.message}
    </Notice>
  );
}

/** Start loading a little before the end of the table is visible. */
const LOAD_MORE_MARGIN_PX = 160;

function timestampMs(event: RequestEventWithPhase): number {
  return event.ts_ms ?? (event.ts ?? 0) * 1000;
}

/** What was listed when the pointer or focus entered the rows. */
interface Hold {
  filterKey: string;
  ids: ReadonlySet<string>;
  newestMs: number;
}

/**
 * Keeps rows still while someone points at or moves through them: requests
 * that arrive meanwhile are counted, not inserted. Updates to rows already
 * listed still show.
 */
function useHeldRows(feed: RequestEventsFeedState) {
  const [hold, setHold] = useState<Hold | null>(null);
  // Newest row on show when a hold ended: what follows it just came in.
  const [seenMs, setSeenMs] = useState(Number.POSITIVE_INFINITY);
  const filterKey = JSON.stringify(feed.historyFilters);
  const { filteredRows, pageRows, page, loading, visibleCount, pageSize } =
    feed;
  const active = hold?.filterKey === filterKey && page === 0 ? hold : null;

  const held = useMemo(() => {
    if (!active) return { rows: pageRows, newCount: 0 };
    const listed = filteredRows.filter(
      (event) =>
        active.ids.has(eventIdentity(event)) ||
        timestampMs(event) < active.newestMs,
    );
    return {
      rows: listed.slice(0, feed.mode === 'infinite' ? visibleCount : pageSize),
      newCount: filteredRows.length - listed.length,
    };
  }, [active, feed.mode, filteredRows, pageRows, pageSize, visibleCount]);

  const revealed = useMemo(
    () =>
      new Set(
        filteredRows
          .filter((event) => timestampMs(event) > seenMs)
          .map(eventIdentity),
      ),
    [filteredRows, seenMs],
  );

  const capture = () => {
    if (active) setSeenMs(active.newestMs);
    if (loading || filteredRows.length === 0) return;
    setHold({
      filterKey,
      ids: new Set(filteredRows.map(eventIdentity)),
      newestMs: timestampMs(filteredRows[0]),
    });
  };
  return {
    ...held,
    capture,
    captureOnce: () => {
      if (hold?.filterKey !== filterKey) capture();
    },
    release: () => {
      if (active) setSeenMs(active.newestMs);
      setHold(null);
    },
    held: active !== null,
    revealed,
  };
}

export function RequestEventsFeed({
  feed,
  showLiveFailureBanner = true,
  showPagination = true,
  onPageChange,
  onHeldChange,
  boxed = false,
  fill = false,
  olderLink,
  ...tableProps
}: RequestEventsFeedProps) {
  const infinite = feed.mode === 'infinite';
  const growOnScroll = infinite && boxed;
  const containerRef = useRef<HTMLDivElement | null>(null);
  const sentinelRef = useRef<HTMLTableRowElement | null>(null);
  const { rows, newCount, held, revealed, capture, captureOnce, release } =
    useHeldRows(feed);
  useEffect(() => onHeldChange?.(held), [held, onHeldChange]);
  const flashIds = useMemo(
    () =>
      revealed.size === 0
        ? feed.liveFlashIds
        : new Set([...feed.liveFlashIds, ...revealed]),
    [feed.liveFlashIds, revealed],
  );
  const toTop = () => {
    if (containerRef.current) containerRef.current.scrollTop = 0;
  };
  // Other rows start at their beginning.
  const filterKey = JSON.stringify(feed.historyFilters);
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs for each new set of filters.
  useLayoutEffect(toTop, [filterKey]);
  const showNew = () => {
    capture();
    toTop();
    // The button goes away with the count; keep focus in the rows.
    requestAnimationFrame(() =>
      containerRef.current
        ?.querySelector<HTMLElement>('[data-request-id]')
        ?.focus({ preventScroll: true }),
    );
  };

  const { hasMore, loadingNext, loadMore } = feed;
  const visibleRowCount = rows.length;
  // The observer only reports transitions, so after each growth step check
  // again whether the sentinel is still in view and keep filling the slot.
  // A failed read waits for Retry: the sentinel would repeat it without end.
  const canLoadMore = growOnScroll && hasMore && !loadingNext && !feed.error;
  const loadMoreIfSentinelVisible = useCallback(() => {
    const sentinel = sentinelRef.current;
    const container = containerRef.current;
    if (!canLoadMore || !sentinel || !container) return;
    const slot = container.getBoundingClientRect();
    const end = sentinel.getBoundingClientRect();
    if (
      end.top <= slot.bottom + LOAD_MORE_MARGIN_PX &&
      end.bottom >= slot.top - LOAD_MORE_MARGIN_PX
    ) {
      void loadMore();
    }
  }, [canLoadMore, loadMore]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: The sentinel row mounts and moves as rows render; re-observe when their count changes.
  useEffect(() => {
    const sentinel = sentinelRef.current;
    const container = containerRef.current;
    if (!growOnScroll || !sentinel || !container) return;
    if (typeof IntersectionObserver === 'undefined') {
      loadMoreIfSentinelVisible();
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          loadMoreIfSentinelVisible();
        }
      },
      { root: container, rootMargin: `${LOAD_MORE_MARGIN_PX}px 0px` },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [growOnScroll, loadMoreIfSentinelVisible, visibleRowCount]);

  if (isPermissionDenied(feed.error)) {
    return <PermissionState headingLevel={tableProps.emptyHeadingLevel ?? 3} />;
  }

  const isReading = () => {
    const container = containerRef.current;
    return (
      container !== null &&
      (container.scrollTop > 0 ||
        container.matches(':hover') ||
        container.contains(document.activeElement))
    );
  };
  const releaseUnlessReading = () => {
    if (!isReading()) release();
  };
  const onPointerLeave = () => {
    const container = containerRef.current;
    // The pointer is still "over" while its leave event runs.
    if (
      container?.scrollTop === 0 &&
      !container.contains(document.activeElement)
    ) {
      release();
    }
  };
  const onBlur = ({ currentTarget, relatedTarget }: FocusEvent) => {
    if (
      !currentTarget.contains(relatedTarget) &&
      currentTarget.scrollTop === 0 &&
      !currentTarget.matches(':hover')
    ) {
      release();
    }
  };
  const onScroll = () => {
    if ((containerRef.current?.scrollTop ?? 0) > 0) captureOnce();
    else releaseUnlessReading();
  };

  return (
    <div
      className={cx(
        'flex min-w-0 flex-col',
        fill && 'tall:min-h-0 tall:flex-1',
      )}
    >
      {showLiveFailureBanner && feed.liveEnabled && (
        <LiveTailFailureBanner
          permanentFailure={feed.live.permanentFailure}
          permanentFailureSince={feed.live.permanentFailureSince}
          reconnectAttempts={feed.live.reconnectAttempts}
          onRetry={feed.live.forceReconnect}
        />
      )}
      <FeedErrorNotice feed={feed} rowCount={rows.length} />
      <div
        ref={containerRef}
        // The side room keeps the mark of a selected row inside the box.
        className={
          boxed
            ? '-mx-3 max-h-[min(30rem,60vh)] overflow-y-auto px-3 [--shell-bottom:0px] [--shell-top:0px]'
            : fill
              ? CONSOLE_PANE_CLASS
              : undefined
        }
        onScroll={boxed || fill ? onScroll : undefined}
        onPointerMove={captureOnce}
        onPointerLeave={onPointerLeave}
        onFocus={captureOnce}
        onBlur={onBlur}
      >
        {feedUnread(feed, rows.length) ? null : (
          <RequestEventsTable
            {...tableProps}
            events={rows}
            loading={feed.loading}
            liveFlashIds={flashIds}
            held={{ count: newCount, onShow: showNew }}
            sentinelRef={growOnScroll ? sentinelRef : undefined}
            loadingMore={growOnScroll && loadingNext}
            hasMore={growOnScroll && hasMore}
            endNote={feed.capped ? olderLink : undefined}
            searchedToMs={feed.searchedToMs}
            searchingOlder={feed.searchingOlder}
            onSearchOlder={() => void feed.searchOlder()}
          />
        )}
      </div>
      {infinite && !growOnScroll && rows.length > 0 && hasMore ? (
        <Button
          variant="ghost"
          className="mt-2 -ml-3 self-start"
          loading={loadingNext}
          onClick={() => void loadMore()}
        >
          Show more requests
        </Button>
      ) : null}
      {showPagination && feed.mode === 'paged' && (
        <LogsPagination
          page={feed.page}
          pageCount={feed.pageCount}
          totalRows={feed.totalRows}
          pageSize={feed.pageSize}
          hasMore={feed.hasMore}
          partial={feed.searchedToMs !== null}
          loadingNext={feed.loadingNext}
          loading={feed.loading}
          onPrev={() => {
            toTop();
            onPageChange?.(Math.max(0, feed.page - 1));
            feed.previousPage();
          }}
          onNext={() => {
            toTop();
            onPageChange?.(feed.page + 1);
            void feed.nextPage();
          }}
        />
      )}
    </div>
  );
}
