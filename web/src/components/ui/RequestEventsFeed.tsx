import {
  type ComponentProps,
  type FocusEvent,
  type RefObject,
  useCallback,
  useEffect,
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
import { Button, cx, Notice, StatusBadge } from './primitives';
import { RequestEventsTable } from './RequestEventsTable';
import { eventIdentity } from './requestResult';

export type RequestEventsFeedTableProps = Omit<
  ComponentProps<typeof RequestEventsTable>,
  | 'events'
  | 'loading'
  | 'liveFlashIds'
  | 'sentinelRef'
  | 'loadingMore'
  | 'hasMore'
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
  /**
   * Wrapper around the table. Without `compact`, `infinite` feeds load more
   * when the end of the table scrolls into view inside it, so give it a
   * bounded height and overflow for an in-place scroll slot.
   */
  readonly tableContainerRef?: RefObject<HTMLDivElement | null>;
  readonly tableContainerClassName?: string;
}

/**
 * The feed's tail state with a polite live region, for the owning page to
 * place in its own section heading or toolbar.
 */
export function FeedLiveStatus({ feed }: { feed: RequestEventsFeedState }) {
  return (
    <span
      role="status"
      aria-live="polite"
      data-feed-status={feed.tailStatus}
      className="inline-flex items-center"
    >
      <StatusBadge
        tone={feed.tailStatus === 'live' ? 'live' : feed.statusColor}
        label={feed.statusLabel}
      />
    </span>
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

  const capture = () => {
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
    release: () => setHold(null),
  };
}

export function RequestEventsFeed({
  feed,
  showLiveFailureBanner = true,
  showPagination = true,
  onPageChange,
  tableContainerRef,
  tableContainerClassName,
  ...tableProps
}: RequestEventsFeedProps) {
  const infinite = feed.mode === 'infinite';
  const growOnScroll = infinite && !tableProps.compact;
  const containerRef = useRef<HTMLDivElement | null>(null);
  const sentinelRef = useRef<HTMLTableRowElement | null>(null);
  const setContainer = useCallback(
    (node: HTMLDivElement | null) => {
      containerRef.current = node;
      if (tableContainerRef) tableContainerRef.current = node;
    },
    [tableContainerRef],
  );
  const { rows, newCount, capture, captureOnce, release } = useHeldRows(feed);

  const { hasMore, loadingNext, loadMore } = feed;
  const visibleRowCount = rows.length;
  // The observer only reports transitions, so after each growth step check
  // again whether the sentinel is still in view and keep filling the slot.
  const loadMoreIfSentinelVisible = useCallback(() => {
    const sentinel = sentinelRef.current;
    const container = containerRef.current;
    if (!growOnScroll || !hasMore || loadingNext || !sentinel || !container) {
      return;
    }
    const slot = container.getBoundingClientRect();
    const end = sentinel.getBoundingClientRect();
    if (
      end.top <= slot.bottom + LOAD_MORE_MARGIN_PX &&
      end.bottom >= slot.top - LOAD_MORE_MARGIN_PX
    ) {
      void loadMore();
    }
  }, [growOnScroll, hasMore, loadMore, loadingNext]);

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

  const releaseUnlessFocused = () => {
    if (!containerRef.current?.contains(document.activeElement)) release();
  };
  const onBlur = (event: FocusEvent<HTMLDivElement>) => {
    const { currentTarget, relatedTarget } = event;
    if (
      !currentTarget.contains(relatedTarget) &&
      !currentTarget.matches(':hover')
    ) {
      release();
    }
  };

  return (
    <div className="flex min-w-0 flex-col">
      {showLiveFailureBanner && feed.liveEnabled && (
        <LiveTailFailureBanner
          permanentFailure={feed.live.permanentFailure}
          permanentFailureSince={feed.live.permanentFailureSince}
          reconnectAttempts={feed.live.reconnectAttempts}
          onRetry={feed.live.forceReconnect}
        />
      )}
      {feed.error && !feed.loading && (
        <Notice
          tone="danger"
          title="Unable to load request history"
          className="mb-3"
          action={<Button onClick={feed.refresh}>Retry</Button>}
        >
          {rows.length > 0
            ? `These requests are from the last successful read. ${feed.error.message}`
            : feed.error.message}
        </Notice>
      )}
      <div
        ref={setContainer}
        className={tableContainerClassName}
        onPointerMove={captureOnce}
        onPointerLeave={releaseUnlessFocused}
        onFocus={captureOnce}
        onBlur={onBlur}
      >
        {/* A line of its own, kept while empty: rows must not move when the
            count appears. It stays under the pinned header while scrolling. */}
        <div
          className={cx(
            'pointer-events-none sticky top-[calc(var(--shell-top)+2.25rem)] z-20 flex justify-center',
            tableProps.compact ? 'h-0' : '-mt-2 mb-1 h-8',
          )}
        >
          {newCount > 0 ? (
            <Button
              className="touch-target pointer-events-auto h-8! min-h-8! shadow-overlay"
              onClick={() => {
                capture();
                // The button goes away with the count; keep focus in the rows.
                requestAnimationFrame(() =>
                  containerRef.current
                    ?.querySelector<HTMLElement>('[data-request-id]')
                    ?.focus({ preventScroll: true }),
                );
              }}
            >
              {newCount === 1 ? '1 new request' : `${newCount} new requests`}
            </Button>
          ) : null}
        </div>
        {feed.error && !feed.loading && rows.length === 0 ? null : (
          <RequestEventsTable
            {...tableProps}
            events={rows}
            loading={feed.loading}
            liveFlashIds={feed.liveFlashIds}
            sentinelRef={growOnScroll ? sentinelRef : undefined}
            loadingMore={growOnScroll && loadingNext}
            hasMore={growOnScroll && hasMore}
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
          loadingNext={feed.loadingNext}
          loading={feed.loading}
          onPrev={() => {
            onPageChange?.(Math.max(0, feed.page - 1));
            feed.previousPage();
          }}
          onNext={() => {
            onPageChange?.(feed.page + 1);
            void feed.nextPage();
          }}
        />
      )}
    </div>
  );
}
