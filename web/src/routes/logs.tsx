import {
  createFileRoute,
  type HistoryState,
  useNavigate,
} from '@tanstack/react-router';
import {
  CircleDollarSign,
  Clock,
  Download,
  Gauge,
  RefreshCw,
  TriangleAlert,
} from 'lucide-react';
import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import * as z from 'zod';
import {
  FilterBar,
  type FilterField,
  type FilterOption,
  type FilterValue,
} from '../components/kit/FilterBar';
import { OverflowMenu } from '../components/kit/OverflowMenu';
import { RangeControl, type RangeValue } from '../components/kit/RangeControl';
import { centreRow, scrollParentOf } from '../components/kit/scrollParent';
import { useOpenDetail } from '../components/kit/useOpenDetail';
import { useShellTitle } from '../components/layout/shellTitle';
import { LOGS_EMPTY_COPY } from '../components/onboarding/logsEmptyCopy';
import { knownCost } from '../components/ui/CostCell';
import { HarnessLogo } from '../components/ui/HarnessLogo';
import { ConsoleFrame, ConsolePane } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import { ProviderLogo } from '../components/ui/ProviderLogo';
import { Button, buttonClassName, cx, Hint } from '../components/ui/primitives';
import { RequestEventInspector } from '../components/ui/RequestEventDrawer';
import {
  FeedErrorNotice,
  feedUnread,
  liveStatus,
  RequestEventsFeed,
} from '../components/ui/RequestEventsFeed';
import {
  findRequestRow,
  type OnRequestFilter,
  oneLineWidth,
  RequestEventsTable,
} from '../components/ui/RequestEventsTable';
import {
  eventIdentity,
  providerForEvent,
  shortModel,
} from '../components/ui/requestResult';
import {
  type StripBucket,
  TimeRangeStrip,
  type TimeSpan,
} from '../components/ui/TimeRangeStrip';
import { isRequest, useOpenRequest } from '../components/ui/useOpenRequest';
import { useReturnPlace } from '../components/ui/useReturnPlace';
import {
  type EventsHistogramRange,
  isPermissionDenied,
  type RequestEventKind,
  RequestEventKindSchema,
} from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import { HARNESS_LABELS, harnessLabel } from '../lib/harnessIdentity';
import {
  filterLogRows,
  GENERATION_REQUEST_EVENT_KINDS,
  LOG_STATUS_FILTER_VALUES,
  type LogStatusFilter,
  REQUEST_EVENT_KIND_LABELS,
  REQUEST_EVENT_KINDS,
} from '../lib/logRows';
import { LOGS_PAGE_SIZE } from '../lib/logsPagination';
import { useNumbers } from '../lib/numbers';
import {
  inferProviderFromModel,
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
  useInstallation,
} from '../lib/providers';
import {
  useEventsHistogram,
  usePrincipalNameMap,
  useUpstreams,
} from '../lib/queries';
import type { RequestEventWithPhase } from '../lib/RequestEventTypes';
import {
  BUCKET_LADDER_MS,
  bucketCountFor,
  MAX_HISTOGRAM_BUCKETS,
} from '../lib/timeBuckets';
import {
  TIME_PRESET_OPTIONS_WITH_ALL,
  TIME_PRESET_SECONDS,
  type TimePreset,
} from '../lib/timePresets';
import { MAX_FORMATTABLE_UNIX_SECONDS } from '../lib/timezone';
import { useUpstreamType } from '../lib/upstreamType';
import {
  buildRequestEventsHistoryFilters,
  buildRequestEventsLiveFilters,
  type RequestEventsFeedState,
  useRequestEventsFeed,
} from '../lib/useRequestEventsFeed';

declare module '@tanstack/react-router' {
  interface HistoryState {
    /** The page pages on to one request and puts it in the middle itself. */
    centred?: boolean;
  }
}

const unixSecondsSearchParam = z.preprocess((value) => {
  if (value == null || value === '') return undefined;
  const number = Number(value);
  return Number.isSafeInteger(number) &&
    number >= 0 &&
    number <= MAX_FORMATTABLE_UNIX_SECONDS
    ? number
    : undefined;
}, z.number().optional());

/** The router reads `session=123` as a number. Anything unusable is no filter. */
const textSearchParam = z
  .union([z.string().min(1), z.number().transform(String)])
  .optional()
  .catch(undefined);

const ALL_EVENT_KINDS = 'all';
type EffectiveEventKind =
  RequestEventKind | typeof ALL_EVENT_KINDS | 'generation';
/** The kind Logs lists when the URL names none: model traffic, `/v1/messages`. */
const DEFAULT_EVENT_KIND = 'generation' as const;

/**
 * The kind the list is filtered to: the URL's kind, the default kind when the
 * URL has none, `generation` for all model traffic, or `all` (every kind) for
 * the explicit opt-out.
 */
function effectiveEventKind(
  eventKind:
    | RequestEventKind
    | typeof ALL_EVENT_KINDS
    | 'generation'
    | undefined,
): EffectiveEventKind {
  return eventKind ?? DEFAULT_EVENT_KIND;
}

export const logsSearchSchema = z
  .object({
    principal_id: textSearchParam,
    // The API refuses anything but a UUID here, which would leave no list.
    upstream_id: z
      .string()
      .regex(/^[\da-f]{8}(-[\da-f]{4}){3}-[\da-f]{12}$/i)
      .optional()
      .catch(undefined),
    /** The session as rows show it, subagents included. */
    session_id: textSearchParam,
    /** One raw thread. Older links use it for sessions too. */
    session: textSearchParam,
    harness: z.string().min(1).optional().catch(undefined),
    thread_id: textSearchParam,
    harness_session_id: z.undefined().catch(undefined).optional(),
    request_kind: z.undefined().catch(undefined).optional(),
    missing_identity: z.undefined().catch(undefined).optional(),
    model: textSearchParam,
    status: z.enum(LOG_STATUS_FILTER_VALUES).optional().catch(undefined),
    // Absent/invalid kind means all generation endpoints, across providers.
    // `all` explicitly includes non-generation categories too.
    event_kind: z
      .union([
        RequestEventKindSchema,
        z.literal(ALL_EVENT_KINDS),
        z.literal(DEFAULT_EVENT_KIND),
        z.literal('generation'),
      ])
      .optional()
      .catch(undefined),
    // Explicit bounds win over the shared `range`. Neither means all time.
    since_unix_secs: unixSecondsSearchParam,
    until_unix_secs: unixSecondsSearchParam,
    /** The open request, by event or request ID, whatever the filters show. */
    request: textSearchParam,
    /** The page of the list, from 2. */
    page: z.coerce.number().int().min(2).optional().catch(undefined),
    /** Loaded rows by a figure instead of newest first. */
    order: z.enum(['slowest', 'costliest']).optional().catch(undefined),
    /** Live updates are on unless the link says otherwise. */
    live: z.literal('off').optional().catch(undefined),
  })
  .transform((filters) => {
    // Normalize links from the previous raw-thread picker. The router
    // merges validated search with the URL, including unrecognized keys.
    filters.session ??= filters.thread_id;
    filters.thread_id = undefined;
    if (
      filters.since_unix_secs != null &&
      filters.until_unix_secs != null &&
      filters.since_unix_secs > filters.until_unix_secs
    ) {
      return {
        ...filters,
        since_unix_secs: undefined,
        until_unix_secs: undefined,
      };
    }
    return filters;
  });

export const Route = createFileRoute('/logs')({
  validateSearch: logsSearchSchema,
  component: LogsPage,
});

export function buildHistoricalFilters(
  filters: z.infer<typeof logsSearchSchema>,
) {
  const eventKind = effectiveEventKind(filters.event_kind);
  return buildRequestEventsHistoryFilters({
    ...filters,
    harness_session_id: filters.session_id,
    event_kind: eventKind === 'generation' ? undefined : eventKind,
    event_kind_set:
      eventKind === 'generation' ? GENERATION_REQUEST_EVENT_KINDS : undefined,
  });
}

export function buildLiveFilters(filters: z.infer<typeof logsSearchSchema>) {
  const eventKind = effectiveEventKind(filters.event_kind);
  return buildRequestEventsLiveFilters({
    ...filters,
    harness_session_id: filters.session_id,
    event_kind: eventKind === 'generation' ? undefined : eventKind,
    event_kind_set:
      eventKind === 'generation' ? GENERATION_REQUEST_EVENT_KINDS : undefined,
  });
}

export function getLogsRouteState({
  userRequestedTailing,
  until_unix_secs,
}: {
  userRequestedTailing: boolean;
  until_unix_secs?: number;
}) {
  return {
    effectiveTailing: userRequestedTailing && until_unix_secs == null,
  };
}

const LOGS_RESERVED_ROW_COUNT = 10;
/** Rows drawn when loaded rows are ordered by a figure. */
const RANKED_ROW_COUNT = 50;

type RowOrder = 'newest' | 'slowest' | 'costliest';
const ROW_ORDERS: readonly {
  id: RowOrder;
  label: string;
  icon: ReactNode;
}[] = [
  { id: 'newest', label: 'Newest first', icon: <Clock /> },
  { id: 'slowest', label: 'Slowest first', icon: <Gauge /> },
  { id: 'costliest', label: 'Costliest first', icon: <CircleDollarSign /> },
];

/** The figure an order ranks by, highest first. An unknown cost comes last. */
const RANK_BY: Record<
  Exclude<RowOrder, 'newest'>,
  (row: RequestEventWithPhase & { _phase: 'final' }) => number
> = {
  slowest: (row) => row.duration_ms,
  costliest: (row) => knownCost(row)?.micros ?? -1,
};

type LogsPreset = 'all' | TimePreset;

/**
 * The preset an applied range still matches, or null for a custom range. A
 * link's `since` is fixed when made, so it keeps matching until the window has
 * grown by more than a minute or 2% of its width, whichever is larger.
 */
export function presetFor(
  since: number | undefined,
  until: number | undefined,
  nowSecs: number,
): LogsPreset | null {
  if (until != null) return null;
  if (!since) return 'all';
  const width = nowSecs - since;
  for (const [preset, secs] of Object.entries(TIME_PRESET_SECONDS)) {
    if (Math.abs(width - secs) <= Math.max(60, secs * 0.02)) {
      return preset as TimePreset;
    }
  }
  return null;
}

/** A pasted request or session ID: long, one word, with digits, not a model. */
function parseId(text: string): FilterOption | null {
  return /^[\w:.-]{12,}$/.test(text) &&
    /\d/.test(text) &&
    inferProviderFromModel(text) == null
    ? { value: text, label: text }
    : null;
}

/** "429" means its class, the finest the server filters by. */
function parseStatus(text: string): FilterOption | null {
  const value = `${text[0]}xx`;
  return /^[2-5]\d\d$/.test(text)
    ? (STATUS_OPTIONS.find((option) => option.value === value) ?? null)
    : null;
}

const shortId = (id: string) =>
  id.length > 16 ? `${id.slice(0, 8)}…${id.slice(-4)}` : id;

const byLabel = (left: FilterOption, right: FilterOption) =>
  left.label.localeCompare(right.label, undefined, { numeric: true });

const HARNESS_OPTIONS: readonly FilterOption[] = Object.entries(
  HARNESS_LABELS,
).map(([value, label]) => ({
  value,
  label,
  icon: <HarnessLogo harness={value} />,
}));

const STATUS_LABELS: Record<LogStatusFilter, string> = {
  errors: 'Errors only',
  '2xx': '2xx',
  '3xx': '3xx',
  '4xx': '4xx',
  '5xx': '5xx',
};
const STATUS_OPTIONS: readonly FilterOption[] = [
  {
    value: 'errors',
    label: STATUS_LABELS.errors,
    hint: '4xx, 5xx and responses that failed midway',
  },
  ...(['2xx', '3xx', '4xx', '5xx'] as const).map((value) => ({
    value,
    label: STATUS_LABELS[value],
  })),
];

const KIND_LABELS: Record<EffectiveEventKind, string> = {
  ...REQUEST_EVENT_KIND_LABELS,
  generation: 'Model requests',
  all: 'Everything',
};
// Model requests are what no choice means, so they are not an option here.
const KIND_OPTIONS: readonly FilterOption[] = [
  {
    value: ALL_EVENT_KINDS,
    label: KIND_LABELS.all,
  },
  ...REQUEST_EVENT_KINDS.map((value) => ({
    value,
    label: KIND_LABELS[value],
  })),
];

function downloadJson(rows: readonly RequestEventWithPhase[]) {
  const url = URL.createObjectURL(
    new Blob([JSON.stringify(rows, null, 2)], { type: 'application/json' }),
  );
  const link = document.createElement('a');
  link.href = url;
  link.download = `cc-lb-events-${new Date().toISOString().slice(0, 16)}.json`;
  link.click();
  URL.revokeObjectURL(url);
}

/**
 * With large text on a phone the controls take several lines. The range and
 * Live then go below Filters, which leaves the small menu button beside it.
 */
const NARROW_LAST = '@max-[20rem]:order-1';

function LogsPage() {
  const canTail = useOrdinaryPermission()('request_events:get');
  const filters = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const upstreams = useUpstreams();
  const upstreamType = useUpstreamType();
  const principalNameMap = usePrincipalNameMap();
  const installation = useInstallation();
  const providerByUpstream = useMemo(
    () =>
      new Map(
        (upstreams.data?.upstreams ?? []).map((upstream) => [
          upstream.id,
          providerOf(upstream.kind),
        ]),
      ),
    [upstreams.data],
  );

  // ── Range ────────────────────────────────────────────────────────────────
  const { since_unix_secs: since, until_unix_secs: until } = filters;
  const explicit = since != null || until != null;
  const preset: LogsPreset | null = explicit
    ? presetFor(since, until, Math.floor(Date.now() / 1000))
    : (filters.range ?? 'all');
  // A preset counts back from the moment it was chosen or refreshed: a moving
  // bound would make every render a new query.
  const [anchor, setAnchor] = useState(() => ({
    range: filters.range,
    secs: Math.floor(Date.now() / 1000),
  }));
  if (anchor.range !== filters.range) {
    setAnchor({ range: filters.range, secs: Math.floor(Date.now() / 1000) });
  }
  const sinceSecs = explicit
    ? since || undefined
    : filters.range && anchor.secs - TIME_PRESET_SECONDS[filters.range];

  // Where `Clear range` leads back to.
  const lastPresetRef = useRef<LogsPreset>('all');
  if (preset) lastPresetRef.current = preset;

  const [zoomed, setZoomed] = useState<ZoomedView | null>(null);
  const setRange = (
    next: RangeValue<LogsPreset>,
    view?: ZoomedView,
    around?: Partial<typeof filters>,
  ) => {
    setZoomed(view ?? null);
    void navigate({
      ...IN_PLACE,
      state: around && { centred: true },
      search: (prev) => ({
        ...prev,
        page: undefined,
        range: typeof next === 'string' && next !== 'all' ? next : undefined,
        since_unix_secs: typeof next === 'string' ? undefined : next.since,
        until_unix_secs: typeof next === 'string' ? undefined : next.until,
        ...around,
      }),
    });
  };
  /** Shows the open request among its neighbours, whatever hid it so far. */
  const showAround = (tsMs: number, radiusSecs: number) => {
    const nowSecs = Math.floor(Date.now() / 1000);
    const center = Math.floor(tsMs / 1000);
    // A fresh row must not write a bound in the future: that would freeze the
    // tail on a window that has not happened yet.
    const end = center + radiusSecs;
    const viewEnd = Math.min(nowSecs, center + radiusSecs * 3);
    const since = center - radiusSecs;
    if (openEvent) {
      setSeek({ id: eventIdentity(openEvent), tsMs, since, pages: 0 });
    }
    setRange(
      {
        since,
        until: end >= nowSecs - 60 ? undefined : end,
      },
      {
        view: { a: (center - radiusSecs * 3) * 1000, b: viewEnd * 1000 },
        follow: viewEnd === nowSecs,
      },
      {
        request: undefined,
        ...(openEvent && filtersHiding(openEvent)),
      },
    );
  };

  // ── Feed ─────────────────────────────────────────────────────────────────
  const eventKind = effectiveEventKind(filters.event_kind);
  const wantsTail = filters.live !== 'off';
  const order: RowOrder = filters.order ?? 'newest';
  const feedFilters = {
    principal_id: filters.principal_id,
    upstream_id: filters.upstream_id,
    harness_session_id: filters.session_id,
    session: filters.session,
    harness: filters.harness,
    model: filters.model,
    status: filters.status,
    event_kind: eventKind === 'generation' ? undefined : eventKind,
    event_kind_set:
      eventKind === 'generation' ? GENERATION_REQUEST_EVENT_KINDS : undefined,
    since_unix_secs: sinceSecs,
    until_unix_secs: until,
  };
  /** While someone reads, the list holds what it had and not the latest. */
  const [heldRows, setHeldRows] = useState<
    readonly RequestEventWithPhase[] | null
  >(null);
  const feed = useRequestEventsFeed({
    filters: feedFilters,
    firstPageEnd: order === 'newest' ? heldRows?.at(-1) : undefined,
    live: wantsTail,
    initialHistoryLimit: LOGS_PAGE_SIZE,
    pageSize: LOGS_PAGE_SIZE,
  });
  /** The filters that leave this request out, each set to let it in. */
  const filtersHiding = (event: RequestEventWithPhase) => {
    const hides = (one: Parameters<typeof filterLogRows>[1]) =>
      filterLogRows([event], one).length === 0;
    const freed: Partial<typeof filters> = {};
    if (hides({ principal_id: filters.principal_id })) {
      freed.principal_id = undefined;
    }
    if (hides({ upstream_id: filters.upstream_id })) {
      freed.upstream_id = undefined;
    }
    if (hides({ harness_session_id: filters.session_id })) {
      freed.session_id = undefined;
    }
    if (hides({ session: filters.session })) freed.session = undefined;
    if (hides({ harness: filters.harness })) freed.harness = undefined;
    if (hides({ model: filters.model })) freed.model = undefined;
    if (hides({ status: filters.status })) freed.status = undefined;
    if (eventKind !== ALL_EVENT_KINDS && hides({ event_kind: eventKind })) {
      freed.event_kind = ALL_EVENT_KINDS;
    }
    if (
      filters.provider &&
      filters.provider !== 'all' &&
      providerForEvent(event, providerByUpstream) !== filters.provider
    ) {
      freed.provider = undefined;
    }
    return freed;
  };

  // ── Pages ────────────────────────────────────────────────────────────────
  const wantedPage = (filters.page ?? 1) - 1;
  const goToPage = (page: number, options?: { replace: boolean }) => {
    // The page the URL names failed to load: ask for it again.
    if (page > feed.page && page === wantedPage) {
      feed.retry();
      return;
    }
    void navigate({
      resetScroll: false,
      replace: options?.replace ?? false,
      // A step in the open detail stays in its entry, which Back closes.
      state: options?.replace ? true : undefined,
      search: (prev) => ({ ...prev, page: page > 0 ? page + 1 : undefined }),
    });
  };
  /** The request to show among its neighbours once its page is loaded. */
  const [seek, setSeek] = useState<Seek | null>(null);
  /** While the open request closes, its page stays. */
  const closingRef = useRef(false);
  // The feed walks to the page the URL names, one page at a time.
  const goToPageRef = useRef(goToPage);
  useLayoutEffect(() => {
    goToPageRef.current = goToPage;
  });
  const { nextPage, previousPage } = feed;
  const canGoOn = feed.hasMore || feed.page < feed.pageCount - 1;
  useEffect(() => {
    if (order !== 'newest' || seek || closingRef.current) return;
    if (feed.loading || feed.loadingNext || feed.error) return;
    if (feed.page > wantedPage) previousPage();
    else if (feed.page < wantedPage) {
      if (canGoOn) void nextPage();
      else goToPageRef.current(feed.page, { replace: true });
    }
  }, [
    order,
    seek,
    wantedPage,
    canGoOn,
    nextPage,
    previousPage,
    feed.page,
    feed.loading,
    feed.loadingNext,
    feed.error,
  ]);

  // ── Order ────────────────────────────────────────────────────────────────
  const resumeRef = useRef<(() => void) | null>(null);
  // Only the first page of the newest rows takes in new ones.
  const held = heldRows !== null || feed.page > 0 || order !== 'newest';
  const setOrder = (next: RowOrder) => {
    void navigate({
      ...IN_PLACE,
      search: (prev) => ({
        ...prev,
        page: undefined,
        order: next === 'newest' ? undefined : next,
      }),
    });
  };
  const setLive = (on: boolean) => {
    void navigate({
      ...IN_PLACE,
      state: true,
      search: (prev) => ({ ...prev, live: on ? undefined : 'off' }),
    });
  };
  const ranking = useRanking(feed, order);
  const listed =
    order === 'newest' ? (heldRows ?? feed.pageRows) : ranking.rows;
  const refresh = () => {
    setAnchor({ range: filters.range, secs: Math.floor(Date.now() / 1000) });
    if (order === 'newest' && feed.page > 0) goToPage(0, { replace: true });
    ranking.refresh();
    feed.refresh();
  };

  // ── Open request ─────────────────────────────────────────────────────────
  const requestId = filters.request ?? null;
  const listedIndex = listed.findIndex((row) => isRequest(row, requestId));
  const {
    event: openEvent,
    isLoaded,
    lookup,
    retryLookup,
  } = useOpenRequest(requestId, feed.filteredRows, feed.loading);
  useShellTitle(null, requestId ? `Request ${shortId(requestId)}` : undefined);
  const outsideFilter =
    openEvent != null &&
    !isLoaded &&
    (filterLogRows([openEvent], {
      ...feedFilters,
      event_kind: eventKind === ALL_EVENT_KINDS ? undefined : eventKind,
    }).length === 0 ||
      (openEvent.ts ?? 0) < (sinceSecs ?? 0) ||
      (openEvent.ts ?? 0) > (until ?? Number.POSITIVE_INFINITY));
  const listRef = useRef<HTMLDivElement>(null);
  const openRequest = useOpenDetail(
    requestId,
    (id, options) => {
      void navigate({
        ...options,
        search: (prev) => ({ ...prev, request: id ?? undefined }),
      });
    },
    () => {
      const box = scrollParentOf(listRef.current?.querySelector('tr'));
      const top = box.scrollTop;
      const { page } = feed;
      closingRef.current = true;
      return () => {
        box.scrollTop = top;
        // Stepping may have gone on to a page the entry before does not name.
        goToPageRef.current(page, { replace: true });
        closingRef.current = false;
      };
    },
  );
  useReturnPlace(listRef, {
    ready:
      seek === null &&
      !feed.loading &&
      (order !== 'newest' || feed.page === wantedPage || feed.error !== null),
    // A detail and the live state leave the list as it is.
    listKey: (search) =>
      JSON.stringify({ ...search, request: undefined, live: undefined }),
    holds: (state) =>
      closingRef.current || (state as HistoryState).centred === true,
  });
  // Closing clears the URL first, so focus needs the last open request.
  const lastRequestRef = useRef(requestId);
  if (requestId) {
    lastRequestRef.current = openEvent ? eventIdentity(openEvent) : requestId;
  }

  // Past the end of a page the steps go on with the next one.
  const pagesOn = order === 'newest' && listedIndex >= 0;
  const [pendingStep, setPendingStep] = useState<{
    page: number;
    direction: 1 | -1;
  } | null>(null);
  const canStep = {
    previous: listedIndex > 0 || (pagesOn && feed.page > 0),
    next:
      listedIndex >= 0 &&
      (listedIndex < listed.length - 1 || (pagesOn && canGoOn)),
  };
  const step = (direction: 1 | -1) => {
    if (!(direction === 1 ? canStep.next : canStep.previous)) return;
    const next = listed[listedIndex + direction];
    if (next) {
      openRequest(eventIdentity(next));
      return;
    }
    const page = feed.page + direction;
    setPendingStep({ page, direction });
    goToPage(page, { replace: true });
  };
  useEffect(() => {
    if (!pendingStep) return;
    if (feed.error || requestId === null) setPendingStep(null);
    else if (feed.page === pendingStep.page && feed.pageRows.length > 0) {
      const isOpen = (row: RequestEventWithPhase) => isRequest(row, requestId);
      // Older: after the open request if it moved on to this page, else first.
      const row =
        pendingStep.direction === 1
          ? feed.pageRows[feed.pageRows.findIndex(isOpen) + 1]
          : feed.filteredRows[feed.filteredRows.findIndex(isOpen) - 1];
      setPendingStep(null);
      if (row) openRequest(eventIdentity(row));
    }
  }, [
    pendingStep,
    requestId,
    openRequest,
    feed.error,
    feed.page,
    feed.pageRows,
    feed.filteredRows,
  ]);

  // Pages on to the sought request, then puts it in the middle.
  useEffect(() => {
    if (!seek || filters.since_unix_secs !== seek.since) return;
    if (feed.loading || feed.isFetching) return;
    const rows = feed.pageRows;
    const found = rows.some((row) => isRequest(row, seek.id));
    const oldest = rows.at(-1);
    const isPast =
      !oldest || (oldest.ts_ms ?? (oldest.ts ?? 0) * 1000) < seek.tsMs;
    if (
      !found &&
      !isPast &&
      !feed.error &&
      feed.hasMore &&
      seek.pages < MAX_SEEK_PAGES
    ) {
      setSeek({ ...seek, pages: seek.pages + 1 });
      void nextPage();
      return;
    }
    setSeek(null);
    if (!found) return;
    if (feed.page > 0) goToPageRef.current(feed.page, { replace: true });
    const row = findRequestRow(listRef.current, seek.id);
    if (!row) return;
    centreRow(row);
    row.focus({ preventScroll: true });
    row.classList.add('flash-in');
  }, [
    seek,
    nextPage,
    filters.since_unix_secs,
    feed.loading,
    feed.isFetching,
    feed.pageRows,
    feed.page,
    feed.hasMore,
    feed.error,
  ]);

  // ── Filters ──────────────────────────────────────────────────────────────
  const upstreamName = (id: string) =>
    upstreams.data?.upstreams.find((upstream) => upstream.id === id)?.name ??
    id;
  const setFilter = useCallback<OnRequestFilter>(
    (field, value) => {
      void navigate({
        ...IN_PLACE,
        search: (prev) => ({
          ...prev,
          page: undefined,
          // The list with the new filter is the answer; a drawer would hide it.
          request: undefined,
          // A session and a thread of another one would match nothing.
          ...(field === 'session_id' || field === 'session'
            ? { session_id: undefined, session: undefined }
            : null),
          [field]: value,
        }),
      });
    },
    [navigate],
  );
  const { rows } = feed;
  const seenRef = useRef({
    sessions: new Map<string, FilterOption>(),
    threads: new Map<string, FilterOption>(),
    models: new Set<string>(),
  });
  const fields = useMemo<FilterField[]>(() => {
    // What was seen before a filter stays on offer, to change the filter.
    const { sessions, threads, models } = seenRef.current;
    for (const row of rows) {
      if (row.model) models.add(row.model);
      const hint = row.principal_id
        ? principalNameMap.get(row.principal_id)
        : undefined;
      const session = row.harness_identity?.session_id;
      if (session && !sessions.has(session)) {
        sessions.set(session, { value: session, label: session, hint });
      }
      const thread = row.thread_id;
      if (thread && thread !== session && !threads.has(thread)) {
        threads.set(thread, { value: thread, label: thread, hint });
      }
    }
    return [
      {
        id: 'principal_id',
        label: 'Principal',
        options: Array.from(principalNameMap, ([value, label]) => ({
          value,
          label,
        })).sort(byLabel),
      },
      {
        id: 'upstream_id',
        label: 'Upstream',
        options: (upstreams.data?.upstreams ?? [])
          .map((upstream) => ({
            value: upstream.id,
            label: upstream.name,
            icon: (
              <ProviderLogo provider={providerOf(upstream.kind)} size={14} />
            ),
            hint: upstreamType(upstream) ?? undefined,
          }))
          .sort(byLabel),
      },
      ...(installation.providers.length > 1
        ? [
            {
              id: 'provider',
              label: 'Provider',
              options: installation.providers.map((provider) => ({
                value: provider,
                label: PROVIDER_LABELS[provider],
                icon: <ProviderLogo provider={provider} size={14} />,
              })),
            },
          ]
        : []),
      {
        id: 'model',
        label: 'Model',
        description: 'Full name or how it starts',
        free: true,
        options: [...models].sort().map((value) => ({ value, label: value })),
      },
      {
        id: 'harness',
        label: 'Harness',
        options: HARNESS_OPTIONS,
      },
      // Before the two others: most pasted IDs name a request.
      {
        id: 'request',
        label: 'Request ID',
        description: 'Paste a request ID',
        opens: true,
        parse: parseId,
      },
      {
        id: 'session_id',
        label: 'Session',
        description: 'Includes subagents',
        placeholder: 'Paste a session ID',
        parse: parseId,
        options: [...sessions.values()],
      },
      {
        id: 'session',
        label: 'Thread',
        placeholder: 'Paste a thread ID',
        parse: parseId,
        options: [...threads.values()],
      },
      {
        id: 'status',
        label: 'Status',
        parse: parseStatus,
        options: STATUS_OPTIONS,
      },
      {
        id: 'event_kind',
        label: 'Kind',
        description: 'Model requests unless you choose another',
        anyLabel: KIND_LABELS.generation,
        options: KIND_OPTIONS,
      },
    ];
  }, [
    installation.providers,
    principalNameMap,
    rows,
    upstreamType,
    upstreams.data,
  ]);

  const scope = filters.provider === 'all' ? undefined : filters.provider;
  const brief = (field: string, value: string) => {
    if (field === 'model') return shortModel(value);
    // The Errors button beside it says it.
    return field === 'status' && value === 'errors' ? null : undefined;
  };
  const values = (
    [
      [
        'principal_id',
        filters.principal_id,
        (id) => principalNameMap.get(id) ?? id,
      ],
      ['upstream_id', filters.upstream_id, upstreamName],
      ['provider', scope, (id) => PROVIDER_LABELS[id as ProviderFamily]],
      ['model', filters.model, (model) => model],
      ['harness', filters.harness, harnessLabel],
      ['session_id', filters.session_id, shortId],
      ['session', filters.session, shortId],
      [
        'status',
        filters.status,
        (status) => STATUS_LABELS[status as LogStatusFilter],
      ],
      [
        'event_kind',
        eventKind === 'generation' ? undefined : eventKind,
        (kind) => KIND_LABELS[kind as EffectiveEventKind],
      ],
    ] satisfies [string, string | undefined, (value: string) => string][]
  ).flatMap<FilterValue>(([field, value, label]) =>
    value
      ? [{ field, value, label: label(value), brief: brief(field, value) }]
      : [],
  );
  const setValues = (next: readonly FilterValue[]) => {
    const of = (field: string) =>
      next.find((entry) => entry.field === field)?.value;
    const request = of('request');
    if (request) {
      openRequest(request);
      return;
    }
    void navigate({
      ...IN_PLACE,
      search: (prev) => ({
        ...prev,
        page: undefined,
        principal_id: of('principal_id'),
        upstream_id: of('upstream_id'),
        provider: of('provider') as ProviderFamily | undefined,
        model: of('model'),
        harness: of('harness'),
        // Choosing one of the two replaces the other.
        session_id:
          of('session') !== filters.session && of('session')
            ? undefined
            : of('session_id'),
        session:
          of('session_id') !== filters.session_id && of('session_id')
            ? undefined
            : of('session'),
        status: of('status') as LogStatusFilter | undefined,
        event_kind: of('event_kind') as EffectiveEventKind | undefined,
      }),
    });
  };

  if (isPermissionDenied(feed.error)) {
    return (
      <ConsoleFrame title="Logs">
        <PermissionState />
      </ConsoleFrame>
    );
  }

  const errorsOnly = filters.status === 'errors';
  const loadedCount = feed.filteredRows.length;
  const searchAllTime = (
    <Button onClick={() => setRange('all')}>Search all time</Button>
  );
  const empty =
    values.length > 0
      ? {
          title: 'No requests match these filters',
          action: (
            <div className="flex flex-wrap gap-2">
              <Button onClick={() => setValues([])}>Clear filters</Button>
              {preset === 'all' ? null : searchAllTime}
            </div>
          ),
        }
      : preset === 'all'
        ? LOGS_EMPTY_COPY.unfiltered
        : {
            title: 'No requests in this time range',
            action: searchAllTime,
          };

  const tableProps = {
    principalNameMap,
    providerByUpstream,
    onFilter: setFilter,
    selectedId: requestId,
    onSelect: openRequest,
    reservedRowCount: LOGS_RESERVED_ROW_COUNT,
    emptyTitle: empty.title,
    emptyAction: empty.action,
    emptyHeadingLevel: 2,
  } as const;

  return (
    <ConsoleFrame title="Logs">
      <div className="shrink-0 max-sm:@container">
        <FilterBar
          fields={fields}
          value={values}
          onChange={setValues}
          placeholder="Filter, or paste a request or session ID"
          ariaLabel="Filter requests"
          trailing={
            // On phones each control wraps on its own.
            <div className="flex flex-wrap items-center gap-2 max-sm:contents">
              <button
                type="button"
                aria-label="Errors only"
                aria-pressed={errorsOnly}
                onClick={() =>
                  setValues([
                    ...values.filter((entry) => entry.field !== 'status'),
                    ...(errorsOnly
                      ? []
                      : [
                          {
                            field: 'status',
                            value: 'errors',
                            label: STATUS_LABELS.errors,
                          },
                        ]),
                  ])
                }
                className={cx(
                  buttonClassName('ghost'),
                  'max-sm:px-2',
                  errorsOnly && 'bg-raise-2 text-text',
                )}
              >
                <TriangleAlert
                  aria-hidden="true"
                  strokeWidth={1.75}
                  className="max-sm:hidden"
                />
                {/* On a phone all controls share one row. */}
                <span>
                  Errors<span className="max-sm:sr-only"> only</span>
                </span>
              </button>
              <RangeControl<LogsPreset>
                value={preset ?? { since: since || undefined, until }}
                onChange={(next) => setRange(next)}
                presets={TIME_PRESET_OPTIONS_WITH_ALL}
                bounds={sinceSecs == null ? undefined : { since: sinceSecs }}
                allowCustom
                className={NARROW_LAST}
              />
              <LiveButton
                feed={feed}
                held={held}
                blockedReason={
                  !canTail
                    ? 'Your role can read past requests but not follow new ones.'
                    : until != null
                      ? 'The time range has a fixed end. Choose one that runs to now to follow new requests.'
                      : null
                }
                onToggle={() => {
                  if (!wantsTail || !held || feed.tailStatus !== 'live') {
                    setLive(!wantsTail);
                    return;
                  }
                  // Paused by reading: back to the newest rows.
                  if (order !== 'newest') setOrder('newest');
                  else if (feed.page > 0) goToPage(0, { replace: true });
                  resumeRef.current?.();
                }}
              />
              <OverflowMenu
                label="More actions for logs"
                items={[
                  {
                    id: 'refresh',
                    label: 'Refresh',
                    icon: <RefreshCw />,
                    onSelect: refresh,
                  },
                  {
                    id: 'export',
                    label: `Export ${loadedCount} loaded ${loadedCount === 1 ? 'row' : 'rows'}`,
                    icon: <Download />,
                    description: 'JSON',
                    disabledReason:
                      loadedCount === 0 ? 'Nothing is loaded.' : undefined,
                    onSelect: () => downloadJson(feed.filteredRows),
                  },
                  ...ROW_ORDERS.filter(({ id }) => id !== order).map(
                    ({ id, label, icon }) => ({
                      id,
                      label,
                      icon,
                      description:
                        id === 'newest'
                          ? undefined
                          : 'Orders the rows loaded so far',
                      onSelect: () => setOrder(id),
                    }),
                  ),
                ]}
              />
            </div>
          }
        />
      </div>
      <LogsTimeStrip
        filters={feed.historyFilters}
        status={filters.status}
        preset={preset}
        sinceSecs={sinceSecs}
        untilSecs={until}
        zoomed={zoomed}
        onZoom={setZoomed}
        onRange={setRange}
        onClear={() => setRange(lastPresetRef.current)}
      />
      {/* Only the list makes room, so the filter and the chart hold still. */}
      <RequestEventInspector
        event={openEvent}
        lookup={lookup}
        principalName={
          openEvent?.principal_id
            ? (principalNameMap.get(openEvent.principal_id) ?? null)
            : null
        }
        onRetryLookup={retryLookup}
        providerByUpstream={providerByUpstream}
        onClose={() => openRequest(null)}
        onStep={step}
        canStep={canStep}
        returnFocus={() =>
          findRequestRow(listRef.current, lastRequestRef.current)
        }
        onFilter={setFilter}
        onAnchorRange={showAround}
        outsideFilter={outsideFilter}
        minMain={oneLineWidth()}
        fill
      >
        <div
          ref={listRef}
          className="in-data-panes:flex in-data-panes:min-h-0 in-data-panes:flex-1 in-data-panes:flex-col"
        >
          {order !== 'newest' ? (
            <RankedRows
              feed={feed}
              word={order === 'slowest' ? 'Slowest' : 'Costliest'}
              shown={ranking.rows.length}
              loaded={ranking.of}
              onExit={() => setOrder('newest')}
            >
              <FeedErrorNotice feed={feed} rowCount={ranking.rows.length} />
              {feedUnread(feed, ranking.rows.length) ? null : (
                <RequestEventsTable
                  {...tableProps}
                  events={ranking.rows}
                  loading={feed.loading}
                  searchedToMs={feed.searchedToMs}
                  searchingOlder={feed.searchingOlder}
                  onSearchOlder={() => void feed.searchOlder()}
                  byDay={false}
                />
              )}
            </RankedRows>
          ) : (
            <RequestEventsFeed
              feed={feed}
              onHeldRows={setHeldRows}
              resumeRef={resumeRef}
              fill
              {...tableProps}
              onPageChange={goToPage}
            />
          )}
        </div>
      </RequestEventInspector>
    </ConsoleFrame>
  );
}

/**
 * Its width is kept, so the toolbar holds still between Live and Paused. Rarer
 * states may widen the button, on a phone only as far as its row has room.
 */
const HELD_LABEL = 'Paused';

function LiveButton({
  feed,
  held,
  blockedReason,
  onToggle,
}: {
  feed: RequestEventsFeedState;
  /** New rows wait because someone is reading the list. */
  held: boolean;
  blockedReason: string | null;
  onToggle: () => void;
}) {
  const on = feed.liveEnabled;
  const isPaused = on && held && feed.tailStatus === 'live';
  const { label, tone } = on
    ? liveStatus(feed, held)
    : ({ label: 'Live off', tone: 'neutral' } as const);
  return (
    <Hint label={blockedReason} openOnActivate>
      <button
        type="button"
        aria-label={isPaused ? 'Resume live updates' : 'Live updates'}
        aria-pressed={isPaused ? undefined : on}
        aria-disabled={blockedReason != null || undefined}
        onClick={blockedReason == null ? onToggle : undefined}
        className={cx(
          buttonClassName('secondary'),
          NARROW_LAST,
          // Room for "Paused" beside the range.
          'max-sm:min-w-0 max-sm:max-w-max max-sm:shrink max-sm:grow max-sm:basis-20 max-sm:px-2 @max-[20rem]:px-1.5',
          blockedReason != null && 'cursor-not-allowed text-text-faint!',
          (tone === 'warn' || tone === 'danger') && 'text-warn-text!',
        )}
      >
        <span aria-hidden="true" className={cx('status-dot', tone)} />
        <span className="grid min-w-0 text-left">
          <span
            aria-hidden="true"
            className="invisible col-start-1 row-start-1"
          >
            {HELD_LABEL}
          </span>
          <span
            role="status"
            className="col-start-1 row-start-1 max-sm:truncate"
          >
            {label}
          </span>
        </span>
      </button>
    </Hint>
  );
}

interface Seek {
  id: string;
  tsMs: number;
  /** The start of the range it is sought in. */
  since: number;
  pages: number;
}
/** 1,000 requests in one range; past that the list stays at its newest. */
const MAX_SEEK_PAGES = 20;

/** Filters, order and range replace the entry and keep the place. */
const IN_PLACE = { resetScroll: false, replace: true } as const;

/**
 * Loaded rows by a figure. The order stands still while someone reads it: new
 * requests join on `Load more`, Refresh or another filter.
 */
function useRanking(feed: RequestEventsFeedState, order: RowOrder) {
  const [refreshes, setRefreshes] = useState(0);
  const [refreshing, setRefreshing] = useState<'asked' | 'running' | null>(
    null,
  );
  if (refreshing === 'asked' && feed.isFetching) setRefreshing('running');
  if (refreshing === 'running' && !feed.isFetching) {
    setRefreshing(null);
    setRefreshes(refreshes + 1);
  }
  const [ranked, setRanked] = useState<{
    key: string;
    ids: readonly string[];
    of: number;
  }>({ key: '', ids: [], of: 0 });
  const key = JSON.stringify([
    order,
    feed.historyFilters,
    feed.page,
    refreshes,
  ]);
  if (order !== 'newest' && ranked.key !== key) {
    const rows = feed.filteredRows.filter((row) => row._phase === 'final');
    if (!feed.loading && !feed.loadingNext && rows.length > 0) {
      const figure = RANK_BY[order];
      setRanked({
        key,
        ids: rows
          .sort((left, right) => figure(right) - figure(left))
          .slice(0, RANKED_ROW_COUNT)
          .map(eventIdentity),
        of: feed.filteredRows.length,
      });
    }
  }
  const rows = useMemo(() => {
    if (order === 'newest') return [];
    const byId = new Map(
      feed.filteredRows.map((row) => [eventIdentity(row), row]),
    );
    return ranked.ids.flatMap((id) => byId.get(id) ?? []);
  }, [feed.filteredRows, order, ranked.ids]);
  return {
    rows,
    of: rows.length > 0 ? ranked.of : 0,
    refresh: () => setRefreshing('asked'),
  };
}

/** Loaded rows by a figure: the API cannot sort, so it says how many it has. */
function RankedRows({
  feed,
  word,
  shown,
  loaded,
  onExit,
  children,
}: {
  feed: RequestEventsFeedState;
  word: string;
  shown: number;
  /** Rows that were loaded when they were ordered. */
  loaded: number;
  onExit: () => void;
  children: ReactNode;
}) {
  const { page, pageCount, loadingNext, nextPage } = feed;
  // Loading continues from the last loaded page, so walk there first.
  useEffect(() => {
    if (page < pageCount - 1) void nextPage();
  }, [nextPage, page, pageCount]);
  const { exact } = useNumbers();
  const unread = feedUnread(feed, loaded);
  return (
    <>
      <div className="mb-1 flex shrink-0 flex-wrap items-center gap-x-1 gap-y-1 text-body text-text">
        {unread ? null : (
          <span className="mr-2" role="status">
            {loaded > shown
              ? `${word} ${exact(shown)} of ${exact(loaded)} loaded requests`
              : `${word} of ${exact(loaded)} loaded requests`}
          </span>
        )}
        {feed.searchedToMs === null && !unread ? (
          <Button
            variant="ghost"
            loading={loadingNext}
            aria-disabled={!feed.hasMore || undefined}
            className={feed.hasMore ? undefined : 'control-disabled'}
            onClick={feed.hasMore ? () => void nextPage() : undefined}
          >
            {feed.hasMore ? 'Load more' : 'All loaded'}
          </Button>
        ) : null}
        <Button variant="ghost" onClick={onExit}>
          Newest first
        </Button>
      </div>
      <ConsolePane label="Requests">{children}</ConsolePane>
    </>
  );
}

interface ZoomedView {
  view: TimeSpan;
  /** The right edge moves with the clock. */
  follow: boolean;
}

const NO_BUCKETS: readonly StripBucket[] = [];
/** How often a strip that ends now moves on. */
const STRIP_TICK_MS = 5_000;
/** Narrower bars than this many across the strip cannot be told apart. */
const MAX_BARS = 170;
const DAY_MS = 86_400_000;
/** The coarsest bucket still needs a bounded number of bars. */
const MAX_VIEW_MS =
  MAX_HISTOGRAM_BUCKETS * BUCKET_LADDER_MS[BUCKET_LADDER_MS.length - 1];
/** What "All" frames while the first request is not known. */
const ALL_TIME_VIEW_MS = 7 * DAY_MS;
/** Wide views count much of the store and gain little from fast refreshes. */
const WIDE_VIEW_POLL_MS = 60_000;

/**
 * Start of the day of the oldest recorded request, whatever the filters, as
 * far back as one daily histogram reaches. Null when that does not tell.
 */
function useOldestRequestMs(nowMs: number, enabled: boolean) {
  const tomorrow = Math.floor(nowMs / DAY_MS) + 1;
  const range = useMemo<EventsHistogramRange>(
    () => ({
      sinceSecs: ((tomorrow - MAX_HISTOGRAM_BUCKETS) * DAY_MS) / 1000,
      untilSecs: (tomorrow * DAY_MS) / 1000 - 1,
      bucketMs: DAY_MS,
    }),
    [tomorrow],
  );
  const { data, isPending } = useEventsHistogram({}, enabled ? range : null, {
    poll: false,
  });
  const first = data?.buckets.findIndex((bucket) => bucket.total_count > 0);
  return {
    isPending: enabled && isPending,
    // Requests on the first day may continue before it.
    oldestMs:
      data && first != null && first > 0
        ? data.buckets[first].bucket_start_unix_secs * 1000
        : null,
  };
}

function LogsTimeStrip({
  filters,
  status,
  preset,
  sinceSecs,
  untilSecs,
  zoomed,
  onZoom,
  onRange,
  onClear,
}: {
  filters: Record<string, string | undefined>;
  status: LogStatusFilter | undefined;
  preset: LogsPreset | null;
  sinceSecs: number | undefined;
  untilSecs: number | undefined;
  zoomed: ZoomedView | null;
  onZoom: (next: ZoomedView | null) => void;
  onRange: (next: RangeValue<LogsPreset>, view?: ZoomedView) => void;
  onClear: () => void;
}) {
  const [nowMs, setNowMs] = useState(() => Date.now());
  const follows = zoomed ? zoomed.follow : untilSecs == null;
  useEffect(() => {
    if (!follows) return;
    setNowMs(Date.now());
    const timer = setInterval(() => setNowMs(Date.now()), STRIP_TICK_MS);
    return () => clearInterval(timer);
  }, [follows]);

  // Only a range without a start needs the first request.
  const oldest = useOldestRequestMs(nowMs, sinceSecs == null);
  const allTimeStart = oldest.oldestMs ?? nowMs - ALL_TIME_VIEW_MS;

  let view: TimeSpan;
  if (zoomed) {
    const width = zoomed.view.b - zoomed.view.a;
    view = zoomed.follow ? { a: nowMs - width, b: nowMs } : zoomed.view;
  } else if (preset === 'all') {
    view = { a: allTimeStart, b: nowMs };
  } else if (preset) {
    view = { a: nowMs - TIME_PRESET_SECONDS[preset] * 1000, b: nowMs };
  } else {
    // A custom range sits inside a little context on both sides.
    const end = untilSecs == null ? nowMs : untilSecs * 1000;
    const start =
      sinceSecs == null
        ? Math.min(allTimeStart, end - DAY_MS)
        : sinceSecs * 1000;
    const pad = Math.max(60_000, (end - start) * 0.15);
    view = { a: start - pad, b: Math.min(nowMs, end + pad) };
  }

  const span = view.b - view.a;
  const bucketMs =
    BUCKET_LADDER_MS.find((ms) => span / ms <= MAX_BARS) ??
    BUCKET_LADDER_MS[BUCKET_LADDER_MS.length - 1];
  // Snapping to bucket boundaries keeps bucket identities (and the query key)
  // stable, so the last bar grows instead of every bar shifting sideways.
  let fromSecs = (Math.floor(view.a / bucketMs) * bucketMs) / 1000;
  const toSecs = (Math.ceil(view.b / bucketMs) * bucketMs) / 1000 - 1;
  // Snapping widens the window, so a view at the cap can spill one bucket past
  // it and the server would reject the range. Give up the oldest buckets.
  const overflow =
    bucketCountFor(fromSecs, toSecs, bucketMs) - MAX_HISTOGRAM_BUCKETS;
  if (overflow > 0) fromSecs += (overflow * bucketMs) / 1000;
  const range = useMemo<EventsHistogramRange>(
    () => ({ sinceSecs: fromSecs, untilSecs: toSecs, bucketMs }),
    [bucketMs, fromSecs, toSecs],
  );

  // The strip spans the whole view, so the list's own bounds stay out of its
  // query: a committed drag would otherwise blank the bars until a refetch.
  const base = {
    ...filters,
    since_unix_secs: undefined,
    until_unix_secs: undefined,
  };
  const options = {
    poll: follows && (bucketMs > 3_600_000 ? WIDE_VIEW_POLL_MS : true),
  };
  // The status classes exclude each other. "errors" also holds responses that
  // failed after a 2xx, which is what remains once 4xx and 5xx are taken out.
  const split = status == null || status === 'errors';
  // The frame is not known yet, so its counts would be thrown away.
  const waiting = oldest.isPending && !zoomed;
  const total = useEventsHistogram(base, waiting ? null : range, options);
  const client = useEventsHistogram(
    { ...base, status_class: '4xx' },
    split && !waiting ? range : null,
    options,
  );
  const server = useEventsHistogram(
    { ...base, status_class: '5xx' },
    split && !waiting ? range : null,
    options,
  );
  const errors = useEventsHistogram(
    { ...base, status_class: 'errors' },
    status == null && !waiting ? range : null,
    options,
  );

  // While a new frame loads, bars of the old one stay only where they fit it:
  // same bar width, and at most the newest bar missing.
  const fits = ({ data, isPlaceholderData }: typeof total) => {
    if (!isPlaceholderData || data === undefined) return true;
    const first = data.buckets.at(0);
    const last = data.buckets.at(-1);
    const bucketSecs = bucketMs / 1000;
    return (
      data.bucket_ms === bucketMs &&
      first !== undefined &&
      last !== undefined &&
      first.bucket_start_unix_secs <= fromSecs &&
      last.bucket_start_unix_secs + 2 * bucketSecs > toSecs
    );
  };
  const loading =
    waiting ||
    (total.data === undefined && total.isPending) ||
    !fits(total) ||
    (split && !(fits(client) && fits(server))) ||
    (status == null && !fits(errors));

  const splitFailed =
    split && (client.isError || server.isError || errors.isError);
  const buckets = useMemo<StripBucket[]>(() => {
    const countsByStart = (data: typeof client.data) =>
      new Map(
        data?.buckets.map((bucket) => [
          bucket.bucket_start_unix_secs,
          bucket.total_count,
        ]),
      );
    const clientCounts = countsByStart(client.data);
    const serverCounts = countsByStart(server.data);
    const errorCounts = countsByStart(errors.data);
    return (total.data?.buckets ?? []).map((bucket) => {
      const at = bucket.bucket_start_unix_secs;
      const count = bucket.total_count;
      const bar = { startMs: at * 1000, total: count };
      if (status === '4xx')
        return { ...bar, client: count, server: 0, stream: 0 };
      if (status === '5xx')
        return { ...bar, client: 0, server: count, stream: 0 };
      if (!split || splitFailed) {
        // The server's own error count: 5xx and streams that broke.
        return status == null
          ? { ...bar, client: 0, server: bucket.error_count, stream: 0 }
          : { ...bar, client: 0, server: 0, stream: bucket.error_count };
      }
      const clientCount = clientCounts.get(at) ?? 0;
      const serverCount = serverCounts.get(at) ?? 0;
      const failed = status === 'errors' ? count : (errorCounts.get(at) ?? 0);
      return {
        ...bar,
        client: clientCount,
        server: serverCount,
        stream: Math.max(0, failed - clientCount - serverCount),
      };
    });
  }, [
    client.data,
    errors.data,
    server.data,
    split,
    splitFailed,
    status,
    total.data,
  ]);

  const selection =
    preset == null
      ? {
          a: (sinceSecs ?? 0) * 1000,
          b: untilSecs == null ? nowMs : untilSecs * 1000,
        }
      : null;

  return (
    <TimeRangeStrip
      buckets={loading ? NO_BUCKETS : buckets}
      bucketMs={bucketMs}
      view={view}
      maxSpanMs={MAX_VIEW_MS}
      // "All" does not say how far back the requests go.
      nameSpan={preset === 'all'}
      selection={selection}
      loading={loading}
      failed={total.isError && total.data === undefined}
      coverageNote={
        // Without any bars the chart itself says that it failed.
        total.isError
          ? total.data && 'Could not be refreshed'
          : splitFailed
            ? '4xx responses not counted'
            : null
      }
      onViewChange={(next) => {
        const now = Date.now();
        const width = Math.min(next.b - next.a, MAX_VIEW_MS);
        const end = Math.min(next.b, now);
        onZoom({
          view: { a: Math.max(0, end - width), b: end },
          follow: now - end <= Math.max(bucketMs, 5_000),
        });
      }}
      onSelectionCommit={(next) => {
        const shown = { view, follow: follows };
        if (next == null) {
          onClear();
          return;
        }
        const nowSecs = Math.floor(Date.now() / 1000);
        const end = Math.min(nowSecs, Math.ceil(next.b / 1000));
        onRange(
          {
            since: Math.max(1, Math.floor(next.a / 1000)),
            // An edge inside the last bar means "until now", so it is dropped
            // rather than frozen.
            until: end >= nowSecs - bucketMs / 1000 ? undefined : end,
          },
          shown,
        );
      }}
      onFit={zoomed && preset !== null ? () => onZoom(null) : undefined}
      onRetry={() => void total.refetch()}
    />
  );
}
