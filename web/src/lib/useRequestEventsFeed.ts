import { type QueryKey, useQueryClient } from '@tanstack/react-query';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import {
  isPermissionDenied,
  type RecentEventsPayload,
  type RequestEvent,
  type RequestEventKind,
} from './api';
import { useOrdinaryPermission } from './authSession';
import {
  filterLiveEventsByUnixSeconds,
  filterLogRows,
  type LogRowFilters,
  mergeLogRows,
  selectLogRowsForPage,
} from './logRows';
import { useProviderFilters } from './previewControls';
import type { ProviderFamily } from './providers';
import {
  getRecentEventsCursor,
  type RecentEventsPageParam,
  recentEventsPageQueryOptions,
  useRecentEventsPage,
} from './queries';
import type { RequestEventWithPhase } from './RequestEventTypes';
import {
  type ConnectionStatus,
  type LiveEventStreamState,
  useLiveEventStream,
} from './useLiveEventStream';

export type RequestEventsFeedFilters = Omit<LogRowFilters, 'event_kind'> & {
  readonly event_kind?: RequestEventKind | 'all' | 'generation';
  readonly event_kind_set?: readonly RequestEventKind[];
  readonly since_unix_secs?: number;
  readonly until_unix_secs?: number;
};

/**
 * How the feed exposes rows to the DOM.
 *
 * - `paged`: one `pageSize` page at a time with `previousPage`/`nextPage`
 *   (the Logs surface). History is unbounded and pages are immutable
 *   snapshots.
 * - `infinite`: a stable top slice of the newest rows that grows by
 *   `pageSize` each time `loadMore` runs (driven by a scroll sentinel).
 *   Older history is fetched only when the retained rows are exhausted, and
 *   retention stops at `maxRetained`, after which `hasMore` is false.
 */
export type RequestEventsFeedMode = 'paged' | 'infinite';

export interface UseRequestEventsFeedOptions {
  readonly filters?: RequestEventsFeedFilters;
  readonly providers?: readonly ProviderFamily[];
  readonly live?: boolean;
  readonly mode?: RequestEventsFeedMode;
  /**
   * `paged` only: the last row the first page shows while it is held still.
   * The next page follows it, not the rows that new requests pushed on.
   */
  readonly firstPageEnd?: RequestEventWithPhase | undefined;
  /**
   * Number of historical rows requested first. Defaults to 500. In
   * `infinite` mode it never exceeds `maxRetained`.
   */
  readonly initialHistoryLimit?: number;
  /**
   * Rows per page (`paged`), rows shown (`preview`), or the initial slice and
   * growth step (`infinite`). Capped at 50.
   */
  readonly pageSize?: number;
  /**
   * `infinite` only: the most rows the feed renders and the most history rows
   * it keeps. Defaults to 500. Older history is trimmed only as newer rows
   * push it past the rendered window, never from the rendered prefix.
   */
  readonly maxRetained?: number;
}

export interface RequestEventsFeedState {
  readonly mode: RequestEventsFeedMode;
  readonly rows: readonly RequestEventWithPhase[];
  readonly filteredRows: readonly RequestEventWithPhase[];
  /** Rows to render: the current page, the grown slice, or the preview. */
  readonly pageRows: readonly RequestEventWithPhase[];
  readonly firstPageEvents: readonly RequestEvent[] | undefined;
  readonly historyFilters: Record<string, string | undefined>;
  readonly loading: boolean;
  readonly isFetching: boolean;
  readonly error: Error | null;
  readonly page: number;
  readonly pageCount: number;
  readonly pageSize: number;
  /** `infinite` only: rows currently revealed; otherwise `pageRows.length`. */
  readonly visibleCount: number;
  /** `infinite` only: retention bound; otherwise `Infinity`. */
  readonly maxRetained: number;
  readonly totalRows: number;
  /** More rows are reachable via `nextPage` (paged) or `loadMore` (infinite). */
  readonly hasMore: boolean;
  /** `infinite` only: older rows exist past `maxRetained`. */
  readonly capped: boolean;
  /** A next page or older history request is in flight. */
  readonly loadingNext: boolean;
  /**
   * How far back a filtered search got before its time ran out, when no
   * retained rows remain below the current ones. `searchOlder` continues it.
   */
  readonly searchedToMs: number | null;
  /** The user asked for older matches and the search is still running. */
  readonly searchingOlder: boolean;
  readonly searchOlder: () => Promise<void>;
  readonly previousPage: () => void;
  readonly nextPage: () => Promise<void>;
  /**
   * `infinite`: reveal the next `pageSize` retained rows, fetching older
   * history first when none remain. `paged`: same as `nextPage`. `preview`:
   * no-op. Safe to call repeatedly; concurrent calls coalesce.
   */
  readonly loadMore: () => Promise<void>;
  readonly refresh: () => void;
  /**
   * Repeats the read behind `error`: a failed continuation resumes where the
   * feed stopped, anything else reads the newest rows again.
   */
  readonly retry: () => void;
  readonly live: LiveEventStreamState;
  readonly liveEnabled: boolean;
  readonly tailStatus: ConnectionStatus | 'failed';
  readonly statusLabel: string;
  readonly statusColor: 'neutral' | 'ok' | 'warn' | 'danger';
  readonly liveFlashIds: Set<string>;
}

/**
 * What lies below the retained history: more pages (`null`), nothing
 * (`'exhausted'`), or a time below which requests are not searched yet.
 */
type HistoryEnd = number | 'exhausted' | null;

function historyEndAfter(page: RecentEventsPayload, limit: number): HistoryEnd {
  if (page.searched_to_ts_ms != null) return page.searched_to_ts_ms;
  return page.events.length < limit ? 'exhausted' : null;
}

const DEFAULT_INITIAL_HISTORY_LIMIT = 500;
const DEFAULT_PAGE_SIZE = 50;
const MAX_PAGE_SIZE = 50;
const DEFAULT_MAX_RETAINED = 500;
/** Mirrors `MAX_RECENT_EVENTS_LIMIT` on `/admin/v1/events/recent`. */
const MAX_HISTORY_REQUEST = 500;

type OrderedEvent = {
  readonly event_id?: string;
  readonly request_id: string;
  readonly ts?: number | null;
  readonly ts_ms?: number | null;
};

function stringFilterKey(filters: Record<string, string | undefined>): string {
  return JSON.stringify(
    Object.entries(filters)
      .filter(([, value]) => value !== undefined && value !== '')
      .sort(([left], [right]) => left.localeCompare(right)),
  );
}

function eventIdentity(event: {
  readonly event_id?: string;
  readonly request_id: string;
}): string {
  return event.event_id ?? event.request_id;
}

function eventTimestampMs(event: OrderedEvent): number {
  if (event.ts_ms != null) return event.ts_ms;
  if (event.ts != null) return event.ts * 1000;
  return 0;
}

/**
 * Newest first by timestamp, then by identity descending: the order and
 * compound `(ts_ms, event_id)` cursor of `/admin/v1/events/recent`, so
 * timestamp ties render deterministically and match pagination boundaries.
 */
function compareNewestFirst(left: OrderedEvent, right: OrderedEvent): number {
  const byTime = eventTimestampMs(right) - eventTimestampMs(left);
  if (byTime !== 0) return byTime;
  const leftId = eventIdentity(left);
  const rightId = eventIdentity(right);
  return leftId < rightId ? 1 : leftId > rightId ? -1 : 0;
}

/**
 * Merge history pages by identity, keep them newest first, and drop the oldest
 * rows past `maxRetained`. Returns `current` when nothing new arrived.
 */
function mergeHistoryEvents(
  current: readonly RequestEvent[],
  additions: readonly RequestEvent[],
  maxRetained: number,
): readonly RequestEvent[] {
  const seen = new Set(current.map(eventIdentity));
  let merged: RequestEvent[] | undefined;
  for (const event of additions) {
    const identity = eventIdentity(event);
    if (seen.has(identity)) continue;
    seen.add(identity);
    merged ??= [...current];
    merged.push(event);
  }
  if (merged === undefined) return current;
  merged.sort(compareNewestFirst);
  if (merged.length > maxRetained) merged.length = maxRetained;
  return merged;
}

function normalizeFilters(filters: RequestEventsFeedFilters): LogRowFilters & {
  readonly since_unix_secs?: number;
  readonly until_unix_secs?: number;
} {
  return {
    ...filters,
    event_kind:
      filters.event_kind === 'all' ||
      filters.event_kind === 'generation' ||
      filters.event_kind_set !== undefined
        ? undefined
        : filters.event_kind,
  };
}

function addEventKindFilter(
  base: Record<string, string>,
  input: RequestEventsFeedFilters,
  normalized: LogRowFilters,
) {
  if (input.event_kind === 'all') {
    base.source_kind = 'all';
  } else if (input.event_kind_set) {
    base.event_kind = input.event_kind_set.join(',');
  } else if (normalized.event_kind) {
    base.event_kind = normalized.event_kind;
  }
}

function sharedEventFilters(filters: LogRowFilters): Record<string, string> {
  const base: Record<string, string> = {};
  if (filters.principal_id) base.principal_id = filters.principal_id;
  if (filters.upstream_id) base.upstream_id = filters.upstream_id;
  const rawThread = filters.thread_id ?? filters.session;
  if (rawThread) base.thread_id = rawThread;
  if (filters.harness) base.harness = filters.harness;
  if (filters.harness_session_id) {
    base.harness_session_id = filters.harness_session_id;
  }
  if (filters.request_kind) base.request_kind = filters.request_kind;
  if (filters.missing_identity)
    base.missing_identity = filters.missing_identity;
  if (filters.model) base.model = filters.model;
  return base;
}

/** Convert the shared row filters into the historical list API query. */
export function buildRequestEventsHistoryFilters(
  input: RequestEventsFeedFilters = {},
): Record<string, string> {
  const filters = normalizeFilters(input);
  const base = sharedEventFilters(filters);
  if (filters.status) base.status_class = filters.status;
  addEventKindFilter(base, input, filters);
  if (filters.since_unix_secs != null) {
    base.since_unix_secs = String(filters.since_unix_secs);
  }
  if (filters.until_unix_secs != null) {
    base.until_unix_secs = String(filters.until_unix_secs);
  }
  return base;
}

/** Convert the shared row filters into the live SSE query. */
export function buildRequestEventsLiveFilters(
  input: RequestEventsFeedFilters = {},
): Record<string, string> {
  const filters = normalizeFilters(input);
  const base = sharedEventFilters(filters);
  // Errors are intentionally client-side. A partial row can be corrected from
  // an upstream 4xx to a successful final response and must keep streaming.
  if (filters.status && filters.status !== 'errors') {
    base.status_class = filters.status;
  }
  addEventKindFilter(base, input, filters);
  return base;
}

function rowFiltersFrom(input: RequestEventsFeedFilters): LogRowFilters {
  const normalized = normalizeFilters(input);
  return {
    ...normalized,
    event_kind:
      input.event_kind === 'generation'
        ? 'generation'
        : input.event_kind_set !== undefined
          ? undefined
          : normalized.event_kind,
  };
}

function statusFor(
  liveEnabled: boolean,
  awaitingHistory: boolean,
  live: LiveEventStreamState,
): {
  tailStatus: ConnectionStatus | 'failed';
  statusLabel: string;
  statusColor: 'neutral' | 'ok' | 'warn' | 'danger';
} {
  // The stream waits for the history watermark before connecting; that is
  // part of connecting, not the tail being off.
  const tailStatus = !liveEnabled
    ? 'idle'
    : live.permanentFailure
      ? 'failed'
      : awaitingHistory && live.status === 'idle'
        ? 'connecting'
        : live.status;
  return {
    tailStatus,
    statusLabel: {
      idle: 'Off',
      connecting: 'Connecting…',
      live: 'Live',
      stale: 'Stale',
      reconnecting: 'Reconnecting…',
      hidden: 'Paused',
      error: 'Disconnected',
      failed: 'Disconnected',
    }[tailStatus],
    statusColor: (
      {
        idle: 'neutral',
        connecting: 'neutral',
        live: 'ok',
        stale: 'warn',
        reconnecting: 'warn',
        hidden: 'neutral',
        error: 'danger',
        failed: 'danger',
      } as const
    )[tailStatus],
  };
}

export function useRequestEventsFeed(
  options: UseRequestEventsFeedOptions = {},
): RequestEventsFeedState {
  const can = useOrdinaryPermission();
  const {
    principal_id,
    upstream_id,
    session,
    thread_id,
    harness,
    harness_session_id,
    request_kind,
    missing_identity,
    model,
    status: statusFilter,
    event_kind,
    event_kind_set,
    since_unix_secs,
    until_unix_secs,
  } = options.filters ?? {};
  // Callers may rebuild the set each render; key the memo on its contents.
  const eventKindSetKey = event_kind_set?.join(',');
  const filters = useMemo(
    () => ({
      principal_id,
      upstream_id,
      session,
      thread_id,
      harness,
      harness_session_id,
      request_kind,
      missing_identity,
      model,
      status: statusFilter,
      event_kind,
      event_kind_set:
        eventKindSetKey === undefined || eventKindSetKey === ''
          ? undefined
          : (eventKindSetKey.split(',') as RequestEventKind[]),
      since_unix_secs,
      until_unix_secs,
    }),
    [
      principal_id,
      upstream_id,
      session,
      thread_id,
      harness,
      harness_session_id,
      request_kind,
      missing_identity,
      model,
      statusFilter,
      event_kind,
      eventKindSetKey,
      since_unix_secs,
      until_unix_secs,
    ],
  );
  const baseHistoryFilters = useMemo(
    () => buildRequestEventsHistoryFilters(filters),
    [filters],
  );
  const baseLiveFilters = useMemo(
    () => buildRequestEventsLiveFilters(filters),
    [filters],
  );
  const historyFilters = useProviderFilters(
    baseHistoryFilters,
    options.providers,
  );
  const liveFilters = useProviderFilters(baseLiveFilters, options.providers);
  const rowFilters = useMemo(() => rowFiltersFrom(filters), [filters]);
  const filterKey = stringFilterKey(historyFilters);
  const liveFilterKey = stringFilterKey(liveFilters);
  const mode: RequestEventsFeedMode = options.mode ?? 'paged';
  const infinite = mode === 'infinite';
  const liveEnabled =
    can('request_events:get') &&
    options.live !== false &&
    filters.until_unix_secs == null &&
    liveFilters.providers !== '';
  const pageSize = Math.min(
    MAX_PAGE_SIZE,
    Math.max(1, Math.floor(options.pageSize ?? DEFAULT_PAGE_SIZE)),
  );
  const maxRetained = infinite
    ? Math.max(
        pageSize,
        Math.floor(options.maxRetained ?? DEFAULT_MAX_RETAINED),
      )
    : Number.POSITIVE_INFINITY;
  const initialHistoryLimit = Math.min(
    MAX_HISTORY_REQUEST,
    maxRetained,
    Math.max(
      DEFAULT_PAGE_SIZE,
      Math.floor(options.initialHistoryLimit ?? DEFAULT_INITIAL_HISTORY_LIMIT),
    ),
  );
  const queryClient = useQueryClient();
  const initialPageParam = useMemo<RecentEventsPageParam>(
    () => ({ kind: 'initial', limit: initialHistoryLimit }),
    [initialHistoryLimit],
  );
  const recent = useRecentEventsPage(historyFilters, initialPageParam);
  // Connect the tail only once the history it merges with has answered, and
  // resume it from that history's watermark: every event committed after the
  // history snapshot is replayed, so none fall between the two.
  const historyPage = recent.isPlaceholderData ? undefined : recent.data;
  const historySettled = historyPage !== undefined || recent.isError;
  const historyWatermark = historyPage?.cursor;
  const live = useLiveEventStream(liveFilters, {
    enabled: liveEnabled && historySettled && !isPermissionDenied(recent.error),
    seedCursor:
      typeof historyWatermark === 'number'
        ? String(historyWatermark)
        : undefined,
  });

  const paginationIdentity = `${filterKey}|${mode}|${initialHistoryLimit}|${pageSize}|${maxRetained}`;
  const [activePaginationIdentity, setActivePaginationIdentity] =
    useState(paginationIdentity);
  const [historyEvents, setHistoryEvents] = useState<readonly RequestEvent[]>(
    [],
  );
  const [snapshots, setSnapshots] = useState<
    Array<{
      cursor: { ts_ms: number; event_id: string };
      events: readonly RequestEvent[];
    }>
  >([]);
  const [historyEnd, setHistoryEnd] = useState<HistoryEnd>(null);
  const [exhaustedCursorKeys, setExhaustedCursorKeys] = useState<Set<string>>(
    () => new Set(),
  );
  const [page, setPage] = useState(0);
  const [visibleCount, setVisibleCount] = useState(pageSize);
  const [loadingNext, setLoadingNext] = useState(false);
  const [searchingOlder, setSearchingOlder] = useState(false);
  const [nextError, setNextError] = useState<Error | null>(null);
  const requestGenerationRef = useRef(0);
  const loadInFlightRef = useRef(false);
  const paginationRequestIdentityRef = useRef(paginationIdentity);
  const historyQueryKeyRef = useRef<QueryKey | null>(null);
  const fetchHistoryPage = useCallback(
    (pageParam: RecentEventsPageParam) => {
      const query = recentEventsPageQueryOptions(historyFilters, pageParam);
      historyQueryKeyRef.current = query.queryKey;
      return queryClient.fetchQuery(query);
    },
    [historyFilters, queryClient],
  );
  // `fetchQuery` has no observer, so nothing else aborts an abandoned request.
  const abandonHistoryRequest = useCallback(() => {
    requestGenerationRef.current += 1;
    loadInFlightRef.current = false;
    const queryKey = historyQueryKeyRef.current;
    historyQueryKeyRef.current = null;
    if (queryKey) void queryClient.cancelQueries({ queryKey, exact: true });
  }, [queryClient]);
  useLayoutEffect(() => {
    if (paginationRequestIdentityRef.current === paginationIdentity) return;
    paginationRequestIdentityRef.current = paginationIdentity;
    abandonHistoryRequest();
  }, [abandonHistoryRequest, paginationIdentity]);
  useEffect(() => abandonHistoryRequest, [abandonHistoryRequest]);

  const paginationIdentityChanged =
    activePaginationIdentity !== paginationIdentity;
  if (paginationIdentityChanged) {
    setActivePaginationIdentity(paginationIdentity);
    setHistoryEvents([]);
    setSnapshots([]);
    setHistoryEnd(null);
    setSearchingOlder(false);
    setExhaustedCursorKeys(new Set());
    setPage(0);
    setVisibleCount(pageSize);
    setLoadingNext(false);
    setNextError(null);
  }

  const activeHistoryEvents = paginationIdentityChanged ? [] : historyEvents;
  const activeHistoryEnd = paginationIdentityChanged ? null : historyEnd;
  const activePage = paginationIdentityChanged ? 0 : page;
  const activeVisibleCount = paginationIdentityChanged
    ? pageSize
    : visibleCount;

  useEffect(() => {
    if (historyPage === undefined) return;
    const events = historyPage.events;
    setHistoryEvents((current) =>
      mergeHistoryEvents(current, events, maxRetained),
    );
    // A refetch covers only the newest rows, so it never moves a search that
    // already went further back.
    const end = historyEndAfter(historyPage, historyPage.limit);
    if (end !== null) {
      setHistoryEnd((current) =>
        end === 'exhausted' || current === null ? end : current,
      );
    }
  }, [historyPage, maxRetained]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: The SSE reducer mutates eventsMap in place; version is its content revision.
  const rangedLiveEvents = useMemo(
    () =>
      filterLiveEventsByUnixSeconds(live.eventsMap, {
        since: filters.since_unix_secs,
        until: filters.until_unix_secs,
      }),
    [
      live.eventsMap,
      live.version,
      filters.since_unix_secs,
      filters.until_unix_secs,
    ],
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: Unbounded live ranges retain the mutable SSE map, so its revision invalidates merged rows.
  const rows = useMemo(
    // mergeLogRows orders by timestamp only; break ties by identity so rows
    // never swap places between renders and agree with the history cursor.
    () =>
      mergeLogRows(rangedLiveEvents, activeHistoryEvents).sort(
        compareNewestFirst,
      ),
    [rangedLiveEvents, activeHistoryEvents, live.version],
  );
  const filteredRows = useMemo(
    () => filterLogRows(rows, rowFilters),
    [rows, rowFilters],
  );

  // ── infinite ───────────────────────────────────────────────────────────
  const renderLimit = Math.min(activeVisibleCount, maxRetained);
  const historyTail = activeHistoryEvents[activeHistoryEvents.length - 1];
  const historyTailCursor =
    historyTail === undefined ? undefined : getRecentEventsCursor(historyTail);
  const historyTailTs = historyTailCursor?.ts_ms;
  const historyTailEventId = historyTailCursor?.event_id;
  const canFetchOlder =
    infinite &&
    activeHistoryEnd === null &&
    historyTailCursor !== undefined &&
    activeHistoryEvents.length < maxRetained;
  const retainedBeyondWindow = filteredRows.length > renderLimit;
  const nextRenderLimit = Math.min(renderLimit + pageSize, maxRetained);
  const canRevealNextWindow =
    retainedBeyondWindow &&
    (!canFetchOlder || filteredRows.length >= nextRenderLimit);
  const infiniteHasMore =
    infinite &&
    renderLimit < maxRetained &&
    (retainedBeyondWindow || canFetchOlder);

  // The rows end at the retention bound while the server may hold older ones.
  const infiniteCapped =
    infinite &&
    !infiniteHasMore &&
    (filteredRows.length > renderLimit ||
      (activeHistoryEnd !== 'exhausted' && historyTailCursor !== undefined));
  const loadOlder = useCallback(async () => {
    if (!infinite || loadInFlightRef.current) return;
    setNextError(null);
    if (canRevealNextWindow) {
      setVisibleCount(nextRenderLimit);
      return;
    }
    if (
      !canFetchOlder ||
      historyTailTs === undefined ||
      historyTailEventId === undefined
    ) {
      return;
    }
    const limit = Math.min(
      MAX_PAGE_SIZE,
      maxRetained - activeHistoryEvents.length,
    );
    const requestGeneration = requestGenerationRef.current + 1;
    requestGenerationRef.current = requestGeneration;
    loadInFlightRef.current = true;
    setLoadingNext(true);
    try {
      const older = await fetchHistoryPage({
        kind: 'cursor',
        limit,
        ts_ms: historyTailTs,
        event_id: historyTailEventId,
      });
      if (requestGeneration !== requestGenerationRef.current) return;
      setHistoryEvents((current) =>
        mergeHistoryEvents(current, older.events, maxRetained),
      );
      setHistoryEnd(historyEndAfter(older, limit));
      if (older.events.length > 0 || retainedBeyondWindow) {
        setVisibleCount(nextRenderLimit);
      }
    } catch (error) {
      if (requestGeneration === requestGenerationRef.current) {
        setNextError(
          error instanceof Error ? error : new Error('Unable to load requests'),
        );
      }
    } finally {
      if (requestGeneration === requestGenerationRef.current) {
        loadInFlightRef.current = false;
        setLoadingNext(false);
      }
    }
  }, [
    activeHistoryEvents.length,
    canFetchOlder,
    canRevealNextWindow,
    historyTailEventId,
    historyTailTs,
    infinite,
    maxRetained,
    nextRenderLimit,
    retainedBeyondWindow,
    fetchHistoryPage,
  ]);

  // ── paged ──────────────────────────────────────────────────────────────
  const activeSnapshots = paginationIdentityChanged ? [] : snapshots;
  const pageCount = mode === 'paged' ? activeSnapshots.length + 1 : 1;
  const clampedPage = Math.min(activePage, pageCount - 1);
  const pageRows = useMemo(() => {
    if (infinite) return filteredRows.slice(0, renderLimit);
    if (clampedPage === 0) return filteredRows.slice(0, pageSize);
    const snapshotEvents = activeSnapshots[clampedPage - 1]?.events ?? [];
    const snapshotIds = new Set(snapshotEvents.map(eventIdentity));
    const snapshotLiveEvents = new Map(
      Array.from(rangedLiveEvents.entries()).filter(([identity]) =>
        snapshotIds.has(identity),
      ),
    );
    return filterLogRows(
      selectLogRowsForPage(rows, snapshotLiveEvents, snapshotEvents),
      rowFilters,
    );
  }, [
    activeSnapshots,
    clampedPage,
    filteredRows,
    infinite,
    pageSize,
    rangedLiveEvents,
    renderLimit,
    rowFilters,
    rows,
  ]);
  const pageEnd =
    (clampedPage === 0 ? options.firstPageEnd : undefined) ??
    pageRows[pageRows.length - 1];
  const currentCursor = useMemo(
    () =>
      mode === 'paged' && pageEnd ? getRecentEventsCursor(pageEnd) : undefined,
    [mode, pageEnd],
  );
  const currentCursorTs = currentCursor?.ts_ms;
  const currentCursorEventId = currentCursor?.event_id;
  const currentCursorKey =
    currentCursorTs === undefined || currentCursorEventId === undefined
      ? undefined
      : `${currentCursorTs}:${currentCursorEventId}`;
  const remainingHistoryEvents = useMemo(() => {
    if (currentCursorTs === undefined || currentCursorEventId === undefined) {
      return [];
    }
    // Page snapshots are immutable identity windows; choosing a future window
    // from merged rows also keeps late live finals below page zero reachable.
    return filteredRows.filter(
      (event): event is Extract<RequestEventWithPhase, { _phase: 'final' }> => {
        if (event._phase !== 'final') return false;
        const cursor = getRecentEventsCursor(event);
        return (
          cursor !== undefined &&
          (cursor.ts_ms < currentCursorTs ||
            (cursor.ts_ms === currentCursorTs &&
              cursor.event_id < currentCursorEventId))
        );
      },
    );
  }, [currentCursorEventId, currentCursorTs, filteredRows]);
  const currentCursorIsRetained = useMemo(() => {
    if (currentCursorEventId === undefined) return false;
    return (
      activeHistoryEvents.some(
        (event) => eventIdentity(event) === currentCursorEventId,
      ) || rangedLiveEvents.has(currentCursorEventId)
    );
  }, [activeHistoryEvents, currentCursorEventId, rangedLiveEvents]);
  const pagedHasMore =
    currentCursor !== undefined &&
    (clampedPage < pageCount - 1 ||
      remainingHistoryEvents.length > 0 ||
      (activeHistoryEnd === null &&
        currentCursorKey !== undefined &&
        !exhaustedCursorKeys.has(currentCursorKey)));

  const nextPage = useCallback(async () => {
    if (
      mode !== 'paged' ||
      loadingNext ||
      currentCursorTs === undefined ||
      currentCursorEventId === undefined ||
      currentCursorKey === undefined
    ) {
      return;
    }
    const cursor = {
      ts_ms: currentCursorTs,
      event_id: currentCursorEventId,
    };
    // Leaving this page abandons its search, wherever the next rows come from.
    abandonHistoryRequest();
    setSearchingOlder(false);
    setNextError(null);
    const nextPageIndex = clampedPage + 1;
    const cached = activeSnapshots[clampedPage];
    if (
      cached?.cursor.ts_ms === currentCursorTs &&
      cached.cursor.event_id === currentCursorEventId
    ) {
      setPage(nextPageIndex);
      return;
    }
    const rememberPage = (events: readonly RequestEvent[]) => {
      setSnapshots((current) => [
        ...current.slice(0, clampedPage),
        { cursor, events },
      ]);
      setPage(nextPageIndex);
    };
    if (
      currentCursorIsRetained &&
      (remainingHistoryEvents.length >= pageSize || activeHistoryEnd !== null)
    ) {
      const events = remainingHistoryEvents.slice(0, pageSize);
      if (events.length > 0) rememberPage(events);
      return;
    }
    if (exhaustedCursorKeys.has(currentCursorKey)) return;
    const requestGeneration = requestGenerationRef.current;
    setLoadingNext(true);
    try {
      const next = await fetchHistoryPage({
        kind: 'cursor',
        limit: pageSize,
        ...cursor,
      });
      if (requestGeneration !== requestGenerationRef.current) return;
      const end = historyEndAfter(next, next.limit);
      if (next.events.length === 0) {
        if (typeof end === 'number') {
          setHistoryEnd(end);
          return;
        }
        setExhaustedCursorKeys((current) =>
          new Set(current).add(currentCursorKey),
        );
        return;
      }
      setHistoryEvents((current) =>
        mergeHistoryEvents(current, next.events, maxRetained),
      );
      setHistoryEnd(end);
      rememberPage(next.events);
    } catch (error) {
      if (requestGeneration === requestGenerationRef.current) {
        setNextError(
          error instanceof Error ? error : new Error('Unable to load requests'),
        );
      }
    } finally {
      if (requestGeneration === requestGenerationRef.current) {
        setLoadingNext(false);
      }
    }
  }, [
    activeHistoryEnd,
    activeSnapshots,
    clampedPage,
    currentCursorIsRetained,
    currentCursorEventId,
    currentCursorKey,
    currentCursorTs,
    exhaustedCursorKeys,
    loadingNext,
    maxRetained,
    mode,
    pageSize,
    remainingHistoryEvents,
    fetchHistoryPage,
    abandonHistoryRequest,
  ]);

  const previousPage = useCallback(() => {
    if (mode !== 'paged') return;
    abandonHistoryRequest();
    setSearchingOlder(false);
    setLoadingNext(false);
    setNextError(null);
    setPage((current) => Math.max(0, current - 1));
  }, [mode, abandonHistoryRequest]);

  // -- resume a search that ran out of time -----------------------------------
  const hasMore = mode === 'paged' ? pagedHasMore : infiniteHasMore;
  const searchedToMs =
    typeof activeHistoryEnd === 'number' &&
    !hasMore &&
    historyPage !== undefined &&
    activeHistoryEvents.length < maxRetained &&
    filteredRows.length < maxRetained
      ? activeHistoryEnd
      : null;
  const searchOlder = useCallback(async () => {
    if (searchedToMs === null || loadInFlightRef.current) return;
    const limit = Math.min(pageSize, maxRetained - activeHistoryEvents.length);
    const requestGeneration = requestGenerationRef.current + 1;
    requestGenerationRef.current = requestGeneration;
    loadInFlightRef.current = true;
    setSearchingOlder(true);
    setNextError(null);
    try {
      const older = await fetchHistoryPage({
        kind: 'cursor',
        limit,
        ts_ms: searchedToMs,
      });
      if (requestGeneration !== requestGenerationRef.current) return;
      setHistoryEvents((current) =>
        mergeHistoryEvents(current, older.events, maxRetained),
      );
      setHistoryEnd(historyEndAfter(older, limit));
      if (older.events.length === 0) return;
      setVisibleCount((current) => Math.min(current + pageSize, maxRetained));
      // Pages after the first are snapshots, so fill the current one here.
      if (clampedPage > 0) {
        setSnapshots((current) =>
          current.map((snapshot, index) =>
            index === clampedPage - 1
              ? {
                  ...snapshot,
                  events: [...snapshot.events, ...older.events].slice(
                    0,
                    pageSize,
                  ),
                }
              : snapshot,
          ),
        );
      }
    } catch (error) {
      if (requestGeneration === requestGenerationRef.current) {
        setNextError(
          error instanceof Error ? error : new Error('Unable to load requests'),
        );
      }
    } finally {
      if (requestGeneration === requestGenerationRef.current) {
        loadInFlightRef.current = false;
        setSearchingOlder(false);
      }
    }
  }, [
    activeHistoryEvents.length,
    clampedPage,
    maxRetained,
    pageSize,
    searchedToMs,
    fetchHistoryPage,
  ]);

  const loadMore = useCallback(async () => {
    if (mode === 'infinite') return loadOlder();
    if (mode === 'paged') return nextPage();
  }, [loadOlder, mode, nextPage]);

  const refresh = useCallback(() => {
    abandonHistoryRequest();
    setLoadingNext(false);
    setSearchingOlder(false);
    setNextError(null);
    const requestGeneration = requestGenerationRef.current;
    void recent.refetch().then(({ data }) => {
      if (!data || requestGeneration !== requestGenerationRef.current) return;
      // Restart from the newest rows. Older retained rows may no longer meet
      // them, and paging on from there would skip the rows in between.
      setHistoryEvents(data.events);
      setHistoryEnd(historyEndAfter(data, data.limit));
      setSnapshots([]);
      setExhaustedCursorKeys(new Set());
      setPage(0);
      setVisibleCount(pageSize);
    });
  }, [pageSize, recent.refetch, abandonHistoryRequest]);

  const retry = useCallback(() => {
    if (nextError !== null && searchedToMs !== null) void searchOlder();
    else if (nextError !== null && hasMore) void loadMore();
    else refresh();
  }, [hasMore, loadMore, nextError, refresh, searchOlder, searchedToMs]);

  const flashStateRef = useRef<{
    filterKey: string | null;
    known: Set<string>;
    armed: boolean;
  }>({ filterKey: null, known: new Set(), armed: false });
  // biome-ignore lint/correctness/useExhaustiveDependencies: Arrival tracking must observe in-place SSE map updates through their revision.
  const liveFlashIds = useMemo(() => {
    const state = flashStateRef.current;
    if (state.filterKey !== liveFilterKey) {
      state.filterKey = liveFilterKey;
      state.known.clear();
      state.armed = false;
    }
    if (!state.armed) {
      for (const entry of live.eventsMap.values()) {
        state.known.add(eventIdentity(entry.event));
      }
      state.armed = true;
      return new Set<string>();
    }
    for (const identity of state.known) {
      if (!live.eventsMap.has(identity)) state.known.delete(identity);
    }
    const flashIds = new Set<string>();
    for (const entry of live.eventsMap.values()) {
      const identity = eventIdentity(entry.event);
      if (!state.known.has(identity)) flashIds.add(identity);
      state.known.add(identity);
    }
    return flashIds;
  }, [live.eventsMap, live.version, liveFilterKey]);

  const totalRows =
    mode === 'paged'
      ? Math.max(filteredRows.length, clampedPage * pageSize + pageRows.length)
      : Math.min(filteredRows.length, maxRetained);
  const status = statusFor(liveEnabled, !historySettled, live);

  return {
    mode,
    rows,
    filteredRows,
    pageRows,
    firstPageEvents: historyPage?.events,
    historyFilters,
    loading:
      historyFilters.providers !== '' &&
      (recent.isPending ||
        // A page that just arrived is merged by an effect, one render later.
        (activeHistoryEvents.length === 0 &&
          (recent.isFetching || !!historyPage?.events.length))) &&
      filteredRows.length === 0,
    isFetching: recent.isFetching || loadingNext,
    error: nextError ?? recent.error ?? null,
    page: clampedPage,
    pageCount,
    pageSize,
    visibleCount: infinite ? renderLimit : pageRows.length,
    maxRetained,
    totalRows,
    capped: infiniteCapped && searchedToMs === null,
    hasMore,
    loadingNext,
    searchedToMs,
    searchingOlder,
    searchOlder,
    previousPage,
    nextPage,
    loadMore,
    refresh,
    retry,
    live,
    liveEnabled,
    ...status,
    liveFlashIds,
  };
}
