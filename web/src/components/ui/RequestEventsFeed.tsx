import {
  type ComponentProps,
  type FocusEvent,
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { isPermissionDenied } from '../../lib/api';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import type { RequestEventsFeedState } from '../../lib/useRequestEventsFeed';
import { scrollParentOf } from '../kit/scrollParent';
import { LiveTailFailureBanner } from '../LiveTailFailureBanner';
import { LoadFailure } from './LoadFailure';
import { LogsPagination } from './LogsPagination';
import { ConsolePane } from './PageFrame';
import { PermissionState } from './PermissionState';
import { Button, cx, StatusBadge } from './primitives';
import { RequestEventsTable } from './RequestEventsTable';
import { eventIdentity } from './requestResult';
import {
  isBelowTop,
  pageThroughRows,
  scrollToFirstRow,
} from './useConsolePane';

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
  /** Pages in place of the feed's own page change, e.g. through the URL. */
  readonly onPageChange?: (page: number) => void;
  /** Names the box of the rows. */
  readonly label?: string;
  /** Told the rows on show while they are held still, else null. */
  readonly onHeldRows?: (rows: readonly RequestEventWithPhase[] | null) => void;
  /** Goes to the newest rows and lets new ones in again. */
  readonly resumeRef?: RefObject<(() => void) | null>;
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
  // Arrivals alone are not the list the page could not read.
  if (feedUnread(feed, feed.filteredRows.length)) {
    return { label: 'Not loaded', tone: 'neutral' };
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
    <LoadFailure
      className="mb-3 shrink-0"
      what="requests"
      error={feed.error}
      onRetry={feed.retry}
      retrying={feed.isFetching}
      stale={rowCount > 0}
    />
  );
}

/** Start loading a little before the end of the table is visible. */
const LOAD_MORE_MARGIN_PX = 160;

function timestampMs(event: RequestEventWithPhase): number {
  return event.ts_ms ?? (event.ts ?? 0) * 1000;
}

/** Keys that move a reader through the rows. */
const READING_KEYS = new Set([
  'Tab',
  'ArrowUp',
  'ArrowDown',
  'ArrowLeft',
  'ArrowRight',
  'Home',
  'End',
  'PageUp',
  'PageDown',
]);

/** What was listed when someone began to read the rows. */
interface Hold {
  filterKey: string;
  ids: ReadonlySet<string>;
  newestMs: number;
}

/**
 * Keeps rows still while someone points at or moves through them: requests
 * that arrive meanwhile are counted, not inserted. Updates to rows already
 * listed still show. The first page also stays as it was left for the next one,
 * so the two still meet on the way back.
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
  const [lastPage, setLastPage] = useState(page);
  if (page !== lastPage) {
    setLastPage(page);
    if (lastPage === 0 && hold?.filterKey !== filterKey) capture();
  }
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

/** The box of an embedded feed scrolls only while all of it is on screen. */
function useBoxScroll(ref: RefObject<HTMLElement | null>, boxed: boolean) {
  useLayoutEffect(() => {
    const box = ref.current;
    if (!boxed || !box) return;
    const update = () => {
      const overflows = box.scrollHeight > box.clientHeight + 1;
      const outer = scrollParentOf(box);
      const page = outer === scrollParentOf(null);
      const view = outer.getBoundingClientRect();
      const shell = getComputedStyle(document.documentElement);
      const bar = (name: string) =>
        Number.parseFloat(shell.getPropertyValue(name)) || 0;
      const top = page ? bar('--shell-top') : view.top;
      const bottom = page
        ? window.innerHeight - bar('--shell-bottom')
        : view.bottom;
      const rect = box.getBoundingClientRect();
      const whole = rect.bottom <= bottom + 1 || rect.top <= top + 1;
      // Until then the wheel and a finger move the page.
      box.style.overflowY = whole ? '' : 'hidden';
      if (overflows) box.tabIndex = 0;
      else box.removeAttribute('tabindex');
    };
    update();
    window.addEventListener('scroll', update, { capture: true, passive: true });
    window.addEventListener('resize', update);
    const observer =
      typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(update);
    observer?.observe(box);
    if (box.firstElementChild) observer?.observe(box.firstElementChild);
    return () => {
      window.removeEventListener('scroll', update, { capture: true });
      window.removeEventListener('resize', update);
      observer?.disconnect();
    };
  }, [ref, boxed]);
}

export function RequestEventsFeed({
  feed,
  showLiveFailureBanner = true,
  showPagination = true,
  onPageChange,
  onHeldChange,
  onHeldRows,
  label = 'Requests',
  resumeRef,
  boxed = false,
  fill = false,
  olderLink,
  ...tableProps
}: RequestEventsFeedProps) {
  const infinite = feed.mode === 'infinite';
  const growOnScroll = infinite && boxed;
  const containerRef = useRef<HTMLElement | null>(null);
  const sentinelRef = useRef<HTMLTableRowElement | null>(null);
  const { rows, newCount, held, revealed, capture, captureOnce, release } =
    useHeldRows(feed);
  useEffect(() => onHeldChange?.(held), [held, onHeldChange]);
  useEffect(() => onHeldRows?.(held ? rows : null), [held, rows, onHeldRows]);
  const flashIds = useMemo(
    () =>
      revealed.size === 0
        ? feed.liveFlashIds
        : new Set([...feed.liveFlashIds, ...revealed]),
    [feed.liveFlashIds, revealed],
  );
  const toTop = useCallback(() => {
    const container = containerRef.current;
    if (!container) return;
    if (fill) scrollToFirstRow(container);
    else container.scrollTop = 0;
  }, [fill]);
  /** Someone moves through the rows by keyboard. */
  const keyedRef = useRef(false);
  useImperativeHandle(resumeRef, () => () => {
    keyedRef.current = false;
    toTop();
    release();
  });
  // Other rows start at their beginning.
  const filterKey = JSON.stringify(feed.historyFilters);
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs for each new set of filters and each page.
  useLayoutEffect(toTop, [filterKey, feed.page]);
  useBoxScroll(containerRef, boxed);
  const showNew = () => {
    keyedRef.current = false;
    if (containerRef.current?.matches(':hover')) capture();
    else release();
    toTop();
    // The button goes away with the count; keep focus in the rows.
    requestAnimationFrame(() =>
      containerRef.current
        ?.querySelector<HTMLElement>('[data-request-id]')
        ?.focus({ preventScroll: true }),
    );
  };

  const belowTop = (container: HTMLElement) =>
    fill ? isBelowTop(container) : container.scrollTop > 0;
  /** Nobody reads the first page any more; on another it waits as it was. */
  const letGo = () => {
    if (feed.page === 0) release();
  };
  const hasOpenRow = tableProps.selectedId != null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs once for each page.
  useEffect(() => {
    const container = containerRef.current;
    if (!container || hasOpenRow || belowTop(container)) return;
    if (!container.matches(':hover')) letGo();
  }, [feed.page]);
  // The rows scroll in their box, or on a console page also with the page.
  const onScrollRef = useRef(() => {});
  useLayoutEffect(() => {
    onScrollRef.current = () => {
      const container = containerRef.current;
      if (!container || !(boxed || fill)) return;
      if (belowTop(container)) captureOnce();
      else if (!keyedRef.current && !container.matches(':hover')) letGo();
    };
  });
  useEffect(() => {
    const onScroll = (event: Event) => {
      const container = containerRef.current;
      if (event.target === container || event.target === document) {
        onScrollRef.current();
      }
    };
    document.addEventListener('scroll', onScroll, {
      capture: true,
      passive: true,
    });
    return () => {
      document.removeEventListener('scroll', onScroll, { capture: true });
    };
  }, []);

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

  // Focus alone does not hold the rows: closing a detail and `N new` put it on
  // a row that nobody reads yet.
  const onKeyUp = (event: KeyboardEvent) => {
    if (!READING_KEYS.has(event.key)) return;
    keyedRef.current = true;
    captureOnce();
  };
  const onPointerLeave = () => {
    keyedRef.current = false;
    const container = containerRef.current;
    if (container && !belowTop(container)) letGo();
  };
  const onBlur = ({ currentTarget, relatedTarget }: FocusEvent) => {
    if (currentTarget.contains(relatedTarget)) return;
    keyedRef.current = false;
    if (
      !belowTop(currentTarget as HTMLElement) &&
      !currentTarget.matches(':hover')
    ) {
      letGo();
    }
  };
  const content = feedUnread(feed, rows.length) ? null : (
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
  );
  const reading = {
    onPointerMove: captureOnce,
    onPointerLeave,
    onKeyUp,
    onBlur,
  };
  const goToPage = (page: number) => {
    if (onPageChange) onPageChange(page);
    else if (page > feed.page) void feed.nextPage();
    else feed.previousPage();
  };

  return (
    <div
      className={cx(
        'flex min-w-0 flex-col',
        fill && 'in-data-panes:min-h-0 in-data-panes:flex-1',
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
      {fill ? (
        <ConsolePane label={label} ref={containerRef} {...reading}>
          {content}
        </ConsolePane>
      ) : (
        <section
          ref={containerRef}
          aria-label={label}
          onKeyDown={pageThroughRows}
          className={
            // The side room keeps the mark of a selected row inside the box.
            // The scrollbar has its place from the start: a list that starts or
            // stops to overflow would get another width, and with it other rows.
            boxed
              ? '-mx-3 max-h-[min(30rem,60vh)] overflow-y-auto [scrollbar-gutter:stable] rounded-xs px-3 outline-none focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent [--shell-bottom:0px] [--shell-top:0px]'
              : undefined
          }
          {...reading}
        >
          {content}
        </section>
      )}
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
          onPrev={() => goToPage(Math.max(0, feed.page - 1))}
          onNext={() => goToPage(feed.page + 1)}
        />
      )}
    </div>
  );
}
