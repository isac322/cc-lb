import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {
  type ComponentProps,
  createContext,
  type ReactNode,
  useContext,
  useSyncExternalStore,
} from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type * as RequestEventsTableModule from '../components/ui/RequestEventsTable';
import DefaultOverviewPage, {
  PoolQuotaLegend,
  ProviderOverviewPage,
  type TopPrincipal,
  TopPrincipalsSection,
  ValueTile,
} from '../designs/default/OverviewPage';
import type {
  AggregateResponse,
  DashboardSummaryResponse,
  DashboardUsageResponse,
  PoolHistoryResponse,
  RequestEvent,
  Upstream,
  UsageBucket,
} from '../lib/api';
import { getWindowColor } from '../lib/colors';
import * as queries from '../lib/queries';
import { pendingQuery, successQuery } from '../lib/test-utils/hook-results';
import type { LiveEventMap } from '../lib/upsertReducer';
import * as liveEvents from '../lib/useLiveEventStream';
import { PrincipalProviderTable } from '../overview/PrincipalProviderTable';
import { ProviderPoolCard } from '../overview/ProviderPoolCard';

vi.mock('../lib/queries', async () => {
  const actual = await vi.importActual<typeof queries>('../lib/queries');
  return {
    ...actual,
    usePrincipalNameMap: vi.fn(),
    usePrincipals: vi.fn(),
    useRecentEventsPage: vi.fn(),
    recentEventsPageQueryOptions: vi.fn(),
    useSubscriptionQuotaAggregate: vi.fn(),
    useSubscriptionQuotaPoolHistory: vi.fn(),
    useSummary: vi.fn(),
    useUsage: vi.fn(),
    useUpstreams: vi.fn(),
  };
});
vi.mock('../lib/useLiveEventStream', () => ({
  useLiveEventStream: vi.fn(),
}));

// The upstream strip's grid and its data hook belong to the Upstreams page;
// the Overview only decides where the strip goes and what an empty pool says.
vi.mock('../components/upstreams/UpstreamUsageTable', () => ({
  useUpstreamUsageData: () => ({
    rows: [],
    isLoading: false,
    quotaPending: false,
    statusPending: false,
    usagePending: false,
    quotaError: false,
  }),
  UpstreamUsageTable: ({ empty }: { empty?: ReactNode }) => <>{empty}</>,
}));

// Every test renders the real table unless it opts into the row-only table.
// The context is read only while the mocked table renders, after module init.
vi.mock('../components/ui/RequestEventsTable', async (importOriginal) => {
  const actual = await importOriginal<typeof RequestEventsTableModule>();
  return {
    ...actual,
    RequestEventsTable: (
      props: ComponentProps<typeof actual.RequestEventsTable>,
    ) => {
      if (!useContext(RowOnlyRequestEventsTableContext)) {
        return <actual.RequestEventsTable {...props} />;
      }
      return (
        <table>
          <tbody>
            {props.events.map((event) => {
              const eventKey = event.event_id ?? event.request_id;
              return (
                <tr aria-label={`View request ${eventKey}`} key={eventKey}>
                  <td>{eventKey}</td>
                </tr>
              );
            })}
            {props.events.length > 0 && props.sentinelRef && (
              <tr ref={props.sentinelRef}>
                <td />
              </tr>
            )}
          </tbody>
        </table>
      );
    },
  };
});

const RowOnlyRequestEventsTableContext = createContext(false);

/**
 * Swaps only the table leaf for bare rows. The feed, its paging and live merge
 * stay real, so a test that walks hundreds of rows asserts which rows show
 * without paying for each row's full presentation.
 */
function RowOnlyRequestEventsTable({ children }: { children: ReactNode }) {
  return (
    <RowOnlyRequestEventsTableContext.Provider value={true}>
      {children}
    </RowOnlyRequestEventsTableContext.Provider>
  );
}

// jsdom has no IntersectionObserver; capture the callback so tests drive the
// feed's load-more sentinel like a real scroll would.
const observerMock = vi.hoisted(() => ({
  callback: null as IntersectionObserverCallback | null,
}));
global.IntersectionObserver = class IntersectionObserver {
  constructor(callback: IntersectionObserverCallback) {
    observerMock.callback = callback;
  }
  observe() {}
  unobserve() {}
  disconnect() {}
} as unknown as typeof global.IntersectionObserver;

/** Simulates the scroll sentinel entering the table's scroll slot. */
function intersectSentinel() {
  const callback = observerMock.callback;
  if (callback === null) throw new Error('No IntersectionObserver was created');
  callback(
    [{ isIntersecting: true } as IntersectionObserverEntry],
    {} as IntersectionObserver,
  );
}

// The Overview links to other routes and keeps its range in the URL; render
// router links as plain anchors and back the search params with a tiny store
// so the page can mount without a RouterProvider.
const routerMock = vi.hoisted(() => ({
  search: { range: '24h' } as Record<string, unknown>,
  listeners: new Set<() => void>(),
  navigate: undefined as unknown as ReturnType<typeof vi.fn>,
}));

vi.mock('@tanstack/react-router', async () => {
  const actual = await vi.importActual<Record<string, unknown>>(
    '@tanstack/react-router',
  );
  const { useSyncExternalStore } =
    await vi.importActual<typeof import('react')>('react');
  const subscribe = (listener: () => void) => {
    routerMock.listeners.add(listener);
    return () => routerMock.listeners.delete(listener);
  };
  routerMock.navigate = vi.fn(
    ({
      search,
    }: {
      search:
        | Record<string, unknown>
        | ((prev: Record<string, unknown>) => Record<string, unknown>);
    }) => {
      routerMock.search =
        typeof search === 'function' ? search(routerMock.search) : search;
      for (const listener of routerMock.listeners) listener();
    },
  );
  return {
    ...actual,
    useNavigate: () => routerMock.navigate,
    useSearch: () => useSyncExternalStore(subscribe, () => routerMock.search),
    Link: ({
      to,
      search,
      children,
      ...rest
    }: {
      to: string;
      search?: Record<string, string>;
      children?: ReactNode;
    }) => (
      <a
        href={search ? `${to}?${new URLSearchParams(search).toString()}` : to}
        {...rest}
      >
        {children}
      </a>
    ),
  };
});

const rechartsMock = vi.hoisted(() => ({
  areaChartRenderCount: 0,
  data: [] as readonly Record<string, unknown>[],
  /** When set, the Tooltip mock renders its `content` with this hover. */
  tooltip: null as null | {
    label: number;
    payload: readonly Record<string, unknown>[];
  },
}));

vi.mock('recharts', () => ({
  AreaChart: ({
    children,
    className,
    data = [],
  }: {
    children?: ReactNode;
    className?: string;
    data?: readonly Record<string, unknown>[];
  }) => {
    rechartsMock.areaChartRenderCount += 1;
    rechartsMock.data = data;
    return (
      <svg className={className} data-testid="pool-quota-area-chart">
        {children}
      </svg>
    );
  },
  Area: ({
    dataKey,
    stroke,
    strokeDasharray,
    fill,
  }: {
    dataKey: string;
    stroke?: string;
    strokeDasharray?: string;
    fill?: string;
  }) => {
    const path = rechartsMock.data
      .map(
        (row) =>
          `${String(row.unix)}:${String(row[dataKey] === null ? '' : row[dataKey])}`,
      )
      .join('|');
    // A fill-only area (no stroke) is the pool chart's fill pass.
    const role = stroke === 'none' ? 'fill' : 'area';
    return (
      <path
        d={path}
        data-testid={`pool-quota-${role}-${dataKey}`}
        fill={fill}
        stroke={stroke}
        strokeDasharray={strokeDasharray}
      />
    );
  },
  XAxis: ({ domain }: { domain: readonly number[] }) => (
    <g data-domain={JSON.stringify(domain)} data-testid="pool-quota-x-axis" />
  ),
  ResponsiveContainer: ({ children }: { children?: ReactNode }) => children,
  CartesianGrid: () => null,
  ReferenceArea: () => null,
  ReferenceLine: () => null,
  Tooltip: ({
    content,
  }: {
    content?: (props: Record<string, unknown>) => ReactNode;
  }) =>
    rechartsMock.tooltip && content ? (
      <foreignObject data-testid="pool-quota-tooltip">
        {content({ active: true, ...rechartsMock.tooltip })}
      </foreignObject>
    ) : null,
  YAxis: () => null,
}));

// OAuthReconnectSummary runs its own react-query hooks; give the page the
// same provider the app shell supplies. Mount the incumbent overview directly:
// the route now selects the adaptive design when no design is supplied.
const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: false } },
});
const OverviewPage = () => (
  <QueryClientProvider client={queryClient}>
    <DefaultOverviewPage />
  </QueryClientProvider>
);

const KPI_TIMESTAMPS = [
  Date.UTC(2026, 7, 17, 13, 30) / 1000,
  Date.UTC(2026, 7, 17, 14, 30) / 1000,
  Date.UTC(2026, 7, 17, 15, 30) / 1000,
] as const;

function kpiTooltipTimestamp(timestamp: number): string {
  const date = new Date(timestamp * 1000);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')} ${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}

function tooltipRows(testId: string): string[] {
  return Array.from(
    screen.getByTestId(testId).children,
    (row) => row.textContent ?? '',
  );
}

function rangeOption(group: string, name: string): HTMLElement {
  return within(screen.getByRole('radiogroup', { name: group })).getByRole(
    'radio',
    { name },
  );
}

function usageBucket(
  bucketStart: number,
  overrides: Partial<UsageBucket>,
): UsageBucket {
  return {
    bucket_start_unix_secs: bucketStart,
    request_count: 0,
    input_tokens: 0,
    output_tokens: 0,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
    error_count: 0,
    virtual_cost_micros: 0,
    latency_ms_sum: 0,
    latency_count: 0,
    priced_request_count:
      overrides.priced_request_count === undefined &&
      overrides.unpriced_request_count === undefined &&
      overrides.unmetered_request_count === undefined
        ? (overrides.request_count ?? 0)
        : 0,
    ...overrides,
  };
}

function usageResult(
  series: DashboardUsageResponse['series'],
): ReturnType<typeof queries.useUsage> {
  return successQuery<DashboardUsageResponse>({
    range: '24h',
    step: 'hour',
    group_by: 'principal',
    window_start_unix_secs: KPI_TIMESTAMPS[0],
    window_end_unix_secs: KPI_TIMESTAMPS[2] + 60,
    series,
    observed: true,
  });
}

const SUMMARY_BUCKETS = [
  usageBucket(KPI_TIMESTAMPS[0], {
    request_count: 120,
    input_tokens: 100,
    output_tokens: 50,
    cache_creation_input_tokens: 300,
    cache_read_input_tokens: 600,
    error_count: 6,
    virtual_cost_micros: 1_000_000,
    latency_ms_sum: 12_000,
    latency_count: 120,
  }),
  usageBucket(KPI_TIMESTAMPS[1], {
    request_count: 180,
    input_tokens: 300,
    output_tokens: 100,
    cache_creation_input_tokens: 100,
    cache_read_input_tokens: 400,
    error_count: 18,
    virtual_cost_micros: 2_500_000,
    latency_ms_sum: 36_000,
    latency_count: 180,
  }),
  usageBucket(KPI_TIMESTAMPS[2], {
    request_count: 240,
    output_tokens: 30,
    virtual_cost_micros: 4_000_000,
    latency_ms_sum: 72_000,
    latency_count: 240,
  }),
];

const SUMMARY_FIXTURE: DashboardSummaryResponse = {
  range: '24h',
  step: 'minute',
  window_start_unix_secs: KPI_TIMESTAMPS[0],
  window_end_unix_secs: KPI_TIMESTAMPS[2] + 60,
  totals: {
    request_count: 540,
    input_tokens: 400,
    output_tokens: 180,
    cache_creation_input_tokens: 400,
    cache_read_input_tokens: 1_000,
    error_count: 24,
    error_rate: 24 / 540,
    virtual_cost_micros: 7_500_000,
    avg_latency_ms: 200,
    pricing_completeness: 'priced',
    priced_request_count: 540,
  },
  sparkline: { buckets: SUMMARY_BUCKETS },
  observed: true,
};

const PRINCIPAL_USAGE_FIXTURE: DashboardUsageResponse = {
  range: '24h',
  step: 'hour',
  group_by: 'principal',
  window_start_unix_secs: KPI_TIMESTAMPS[0],
  window_end_unix_secs: KPI_TIMESTAMPS[2] + 60,
  observed: true,
  series: [
    {
      key: 'principal-alpha',
      buckets: [
        usageBucket(KPI_TIMESTAMPS[0], {
          request_count: 10,
          input_tokens: 50,
          output_tokens: 100,
          cache_creation_input_tokens: 150,
          cache_read_input_tokens: 800,
          virtual_cost_micros: 1_000_000,
          cost_input_micros: 300_000,
          cost_output_micros: 400_000,
          cost_cache_creation_5m_micros: 150_000,
          cost_cache_creation_1h_micros: 0,
          cost_cache_read_micros: 150_000,
        }),
        // Rolled up before per-category cost was persisted: its $2.00 has to
        // land in the unattributed remainder instead of being split.
        usageBucket(KPI_TIMESTAMPS[1], {
          request_count: 20,
          input_tokens: 150,
          output_tokens: 100,
          cache_creation_input_tokens: 50,
          cache_read_input_tokens: 1_200,
          virtual_cost_micros: 2_000_000,
        }),
      ],
    },
  ],
};

const POOL_HISTORY_NOW = Date.UTC(2026, 7, 17, 15, 30) / 1000;

function poolHistoryResponse(
  nowUnixSecs: number,
  utilizationPercent: number,
  seriesUnixSecs = nowUnixSecs - 86400 + 30,
  rangeSecs = 86400,
): PoolHistoryResponse & { readonly range_secs: number } {
  return {
    range_secs: rangeSecs,
    now_unix_secs: nowUnixSecs,
    windows: [
      { window: '5h', value: utilizationPercent },
      { window: '7d', value: utilizationPercent + 10 },
      { window: '7d_fable', value: utilizationPercent + 20 },
    ].map(({ window, value }) => ({
      window,
      latest: {
        snapshot_at_unix_secs: nowUnixSecs - 30,
        utilization: value / 100,
        utilization_percent: value,
        contributing_upstreams: 1,
        eligible_upstreams: 1,
        stale_upstreams: 0,
        max_observed_at_unix_millis: (nowUnixSecs - 30) * 1000,
      },
      series: [
        {
          snapshot_at_unix_secs: seriesUnixSecs,
          utilization_percent: value,
        },
      ],
    })),
  };
}

function aggregateResponse(
  nowUnixSecs: number,
  utilizationPercent: number,
): AggregateResponse {
  return {
    now_unix_secs: nowUnixSecs,
    window_anchor_unix_secs: nowUnixSecs,
    max_staleness_secs: 300,
    upstream_count: 1,
    caveats: [],
    windows: ['5h', '7d', '7d_fable'].map((window) => ({
      window,
      cc_window_start_unix_secs: nowUnixSecs - 3600,
      cc_window_reset_unix_secs: nowUnixSecs + 3600,
      pool_pace_fraction: null,
      next_reset_unix_secs: nowUnixSecs + 3600,
      used_tokens: 100,
      utilization: utilizationPercent / 100,
      utilization_percent: utilizationPercent,
      capacity_to_now_tokens_estimate: 500,
      projected_capacity_tokens_estimate: 1000,
      remaining_to_now_tokens_estimate: 400,
      confidence: 'high',
      contributing_upstreams: 1,
      stale_upstreams: 0,
      missing_capacity_upstreams: 0,
      provider_lots: [
        {
          upstream_id: 'upstream-1',
          upstream_name: 'Upstream One',
          window,
          source: 'oauth',
          state: 'ready',
          provider_start_unix_secs: nowUnixSecs - 3600,
          provider_reset_unix_secs: nowUnixSecs + 3600,
          observed_at_unix_millis: nowUnixSecs * 1000,
          utilization: utilizationPercent / 100,
          capacity_estimate_tokens: 1000,
          used_before_cc_window_tokens: 0,
          capacity_to_now_tokens_estimate: 500,
          projected_capacity_tokens_estimate: 1000,
          confidence: 'high',
          capacity_ratio: 1,
        },
      ],
      caveats: [],
    })),
  };
}

function mockRequestEventsFeed(
  events: readonly RequestEvent[] = [],
  {
    liveEventsMap = new Map(),
    version = 0,
  }: {
    liveEventsMap?: LiveEventMap;
    version?: number;
  } = {},
) {
  vi.mocked(queries.useRecentEventsPage).mockReturnValue({
    data: {
      events,
      observed: true,
      count: events.length,
      limit: 500,
    },
    isPending: false,
    isPlaceholderData: false,
    isFetching: false,
    error: null,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.recentEventsPageQueryOptions).mockImplementation(
    (_filters, pageParam) =>
      ({
        queryKey: ['events', pageParam],
        queryFn: async () => ({
          events: [],
          observed: true,
          count: 0,
          limit: 500,
        }),
      }) as never,
  );
  vi.mocked(liveEvents.useLiveEventStream).mockReturnValue({
    error: null,
    eventsMap: liveEventsMap,
    forceReconnect: vi.fn(),
    lastActivityAt: null,
    lastCursor: null,
    malformedFrameCount: 0,
    permanentFailure: false,
    permanentFailureSince: null,
    reconnectAttempts: 0,
    status: 'idle',
    version,
  });
}

function finalLiveEvent(index: number): RequestEvent {
  return {
    duration_ms: 10,
    event_id: `live-${index}`,
    event_kind: 'messages',
    model: `model-${index}`,
    request_id: `request-${index}`,
    status: 200,
    ts: index,
  };
}

function mockPendingOverviewQueries() {
  vi.mocked(queries.useSummary).mockReturnValue({
    data: undefined,
    isPending: true,
  } as never);
  vi.mocked(queries.useUsage).mockReturnValue({
    data: undefined,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.usePrincipalNameMap).mockReturnValue(new Map());
  vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
    data: undefined,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
    data: undefined,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  mockRequestEventsFeed();
}

function mockResolvedEmptyQuotaQueries() {
  vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
    data: {
      now_unix_secs: POOL_HISTORY_NOW,
      window_anchor_unix_secs: POOL_HISTORY_NOW,
      max_staleness_secs: 300,
      upstream_count: 0,
      windows: [],
      caveats: [],
    },
    isPending: false,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
    data: {
      now_unix_secs: POOL_HISTORY_NOW,
      windows: [],
      range_secs: 86400,
    },
    isPending: false,
    isPlaceholderData: false,
  } as never);
}

function mockResolvedKpiQueries({
  zeroPromptDenominator = false,
}: {
  zeroPromptDenominator?: boolean;
} = {}) {
  mockPendingOverviewQueries();
  mockResolvedEmptyQuotaQueries();

  const summaryData = zeroPromptDenominator
    ? {
        ...SUMMARY_FIXTURE,
        totals: {
          ...SUMMARY_FIXTURE.totals,
          input_tokens: 0,
          cache_creation_input_tokens: 0,
          cache_read_input_tokens: 0,
        },
        sparkline: {
          buckets: SUMMARY_BUCKETS.map((bucket) => ({
            ...bucket,
            input_tokens: 0,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
          })),
        },
      }
    : SUMMARY_FIXTURE;
  const principalData = zeroPromptDenominator
    ? {
        ...PRINCIPAL_USAGE_FIXTURE,
        series: PRINCIPAL_USAGE_FIXTURE.series.map((series) => ({
          ...series,
          buckets: series.buckets.map((bucket) => ({
            ...bucket,
            input_tokens: 0,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
          })),
        })),
      }
    : PRINCIPAL_USAGE_FIXTURE;

  vi.mocked(queries.useSummary).mockReturnValue({
    data: summaryData,
    isPending: false,
  } as never);
  vi.mocked(queries.useUsage).mockReturnValue({
    data: principalData,
    isPending: false,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.usePrincipalNameMap).mockReturnValue(
    new Map([['principal-alpha', 'Principal Alpha']]),
  );
}

/**
 * 30 principals with requests plus 3 known principals without any: cost
 * falls from Team 01 to Team 30, requests rise, tokens peak at Team 15.
 */
function mockManyPrincipals() {
  mockResolvedKpiQueries();
  const ids = Array.from(
    { length: 30 },
    (_, index) => `${String(index + 1).padStart(2, '0')}`,
  );
  const series = ids.map((id, index) => ({
    key: `principal-${id}`,
    buckets: [
      usageBucket(KPI_TIMESTAMPS[0], {
        request_count: index + 1,
        input_tokens: 1_000 - Math.abs(index - 14) * 10,
        virtual_cost_micros: (30 - index) * 100_000,
        cost_input_micros: (30 - index) * 40_000,
        cost_output_micros: (30 - index) * 30_000,
        cost_cache_creation_5m_micros: (30 - index) * 10_000,
        cost_cache_creation_1h_micros: (30 - index) * 10_000,
        cost_cache_read_micros: (30 - index) * 10_000,
      }),
    ],
  }));
  vi.mocked(queries.useUsage).mockReturnValue({
    data: { ...PRINCIPAL_USAGE_FIXTURE, series },
    isPending: false,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.usePrincipalNameMap).mockReturnValue(
    new Map([
      ...ids.map((id) => [`principal-${id}`, `Team ${id}`] as const),
      ['idle-1', 'Idle one'],
      ['idle-2', 'Idle two'],
      ['idle-3', 'Idle three'],
    ]),
  );
}

type UpstreamsData = { upstreams: Upstream[] };
type PrincipalsData = { principals: queries.Principal[] };

function principal(
  overrides: Partial<queries.Principal> = {},
): queries.Principal {
  return {
    id: 'principal-alpha',
    name: 'Principal Alpha',
    kind: 'machine',
    enabled: true,
    revision: 1,
    allowed_models: [],
    allowed_upstreams: [],
    default_limits: [],
    ...overrides,
  };
}

const OVERVIEW_UPSTREAMS: Upstream[] = (
  ['anthropic_api_key', 'openai_api_key', 'gemini_api_key'] as const
).map((kind) => ({
  id: kind,
  name: kind,
  kind,
  enabled: true,
  spec_revision: 1,
  base_url: null,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
}));

beforeEach(() => {
  vi.clearAllMocks();
  // The shared range persists in storage; start every test from its default.
  window.localStorage.clear();
  routerMock.search = { range: '24h' };
  rechartsMock.areaChartRenderCount = 0;
  rechartsMock.tooltip = null;
  observerMock.callback = null;
  // Configured API-key upstreams keep overview tests outside the first-run gate
  // without starting the reconnect summary's OAuth queries.
  vi.mocked(queries.usePrincipals).mockReturnValue(
    successQuery<PrincipalsData>({ principals: [principal()] }),
  );
  vi.mocked(queries.useUpstreams).mockReturnValue({
    data: { upstreams: OVERVIEW_UPSTREAMS },
    isPending: false,
    isPlaceholderData: false,
  } as never);
});

afterEach(() => {
  cleanup();
});

describe('Overview upstream gate', () => {
  function mockNoRequests() {
    mockResolvedKpiQueries();
    vi.mocked(queries.useSummary).mockReturnValue(
      successQuery<DashboardSummaryResponse>({
        ...SUMMARY_FIXTURE,
        totals: { ...SUMMARY_FIXTURE.totals, request_count: 0 },
        sparkline: { buckets: [] },
      }),
    );
    vi.mocked(queries.useUsage).mockReturnValue(
      successQuery<DashboardUsageResponse>({
        ...PRINCIPAL_USAGE_FIXTURE,
        series: [],
      }),
    );
    mockRequestEventsFeed();
  }

  it.each([
    { provider: 'openai', label: 'OpenAI' },
    { provider: 'gemini', label: 'Gemini' },
    { provider: 'anthropic', label: 'Anthropic' },
  ] as const)(
    'shows the $label pool without requests and keeps setup in the principal area',
    ({ provider, label }) => {
      mockNoRequests();
      vi.mocked(queries.useUpstreams).mockReturnValue(
        successQuery<UpstreamsData>({
          upstreams: OVERVIEW_UPSTREAMS.filter(
            (upstream) => upstream.kind === `${provider}_api_key`,
          ),
        }),
      );

      render(
        <QueryClientProvider client={queryClient}>
          <ProviderOverviewPage provider={provider} />
        </QueryClientProvider>,
      );

      expect(screen.getByTestId('pool-quota-card')).toBeDefined();
      expect(screen.getByTestId('overview-traffic')).toBeDefined();
      expect(
        screen.queryByRole('heading', { name: 'Set up the pool' }),
      ).toBeNull();
      const principals = screen.getByTestId('overview-principal-area');
      expect(
        within(principals).getByText(
          `No requests through ${label} upstreams yet.`,
        ),
      ).toBeDefined();
      expect(
        within(principals)
          .getByRole('link', { name: 'Issue a proxy key and send a request' })
          .getAttribute('href'),
      ).toBe('/principals');
    },
  );

  it.each([undefined, 'anthropic', 'openai', 'gemini'] as const)(
    'shows the checklist only when the %s scope has no upstream',
    (provider) => {
      mockNoRequests();
      vi.mocked(queries.useUpstreams).mockReturnValue(
        successQuery<UpstreamsData>({
          upstreams:
            provider === undefined
              ? []
              : OVERVIEW_UPSTREAMS.filter(
                  (upstream) => upstream.kind !== `${provider}_api_key`,
                ),
        }),
      );

      render(
        <QueryClientProvider client={queryClient}>
          <ProviderOverviewPage provider={provider} />
        </QueryClientProvider>,
      );

      expect(
        screen.getByRole('heading', { name: 'Set up the pool' }),
      ).toBeDefined();
      expect(screen.queryByTestId('overview-usage-group')).toBeNull();
      expect(screen.queryByTestId('overview-top-principals')).toBeNull();
    },
  );

  it('keeps the main overview visible without a principal and links to creation', () => {
    mockNoRequests();
    vi.mocked(queries.usePrincipals).mockReturnValue(
      successQuery<PrincipalsData>({ principals: [] }),
    );

    render(<OverviewPage />);

    expect(screen.getByTestId('pool-quota-card')).toBeDefined();
    expect(screen.getByTestId('overview-traffic')).toBeDefined();
    expect(
      screen.queryByRole('heading', { name: 'Set up the pool' }),
    ).toBeNull();
    const principals = screen.getByTestId('overview-principal-area');
    expect(
      within(principals)
        .getByRole('link', { name: 'Create a principal' })
        .getAttribute('href'),
    ).toBe('/principals?action=new');
  });

  it.each(['upstreams', 'principals', 'requests'])(
    'shows neither checklist nor setup nudge while %s are loading',
    (source) => {
      mockNoRequests();
      if (source === 'upstreams') {
        vi.mocked(queries.useUpstreams).mockReturnValue(
          pendingQuery<UpstreamsData>(),
        );
      } else if (source === 'principals') {
        vi.mocked(queries.usePrincipals).mockReturnValue(
          pendingQuery<PrincipalsData>(),
        );
      } else {
        vi.mocked(queries.useSummary).mockReturnValue(
          pendingQuery<DashboardSummaryResponse>(),
        );
      }

      render(<OverviewPage />);

      expect(
        screen.queryByRole('heading', { name: 'Set up the pool' }),
      ).toBeNull();
      expect(
        screen.queryByRole('link', { name: 'Create a principal' }),
      ).toBeNull();
      expect(
        screen.queryByRole('link', {
          name: 'Issue a proxy key and send a request',
        }),
      ).toBeNull();
      expect(screen.getByTestId('overview-traffic')).toBeDefined();
    },
  );

  it('shows the usual principal ranking after a request is seen', () => {
    mockResolvedKpiQueries();

    render(<OverviewPage />);

    expect(screen.getByTestId('overview-top-principals')).toBeDefined();
    expect(
      screen.queryByRole('link', {
        name: 'Issue a proxy key and send a request',
      }),
    ).toBeNull();
    expect(
      screen.queryByRole('heading', { name: 'Set up the pool' }),
    ).toBeNull();
  });
});

describe('Pool quota aligned readout', () => {
  it.each([
    {
      provider: 'anthropic',
      windows: ['5h', '7d', '7d_fable'],
      labels: ['5h', '7d', '7d (Fable)'],
    },
    {
      provider: 'openai',
      windows: ['5h', '7d'],
      labels: ['5h', '7d'],
    },
    {
      provider: 'gemini',
      windows: ['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d'],
      labels: ['Gemini 5h', 'Gemini 7d', 'Claude·OSS 5h', 'Claude·OSS 7d'],
    },
  ])(
    'aligns $provider windows under one set of column headings',
    ({ windows, labels }) => {
      render(
        <PoolQuotaLegend
          latest={Object.fromEntries(windows.map((window) => [window, 28]))}
          nowUnixSecs={0}
          resets={Object.fromEntries(
            windows.map((window) => [window, 4 * 3600 + 17 * 60]),
          )}
          windows={windows}
        />,
      );
      const legend = screen.getByTestId('pool-quota-legend');
      const grid = legend.querySelector('[data-slot="pool-quota-legend-grid"]');
      const header = legend.querySelector(
        '[data-slot="pool-quota-legend-header"]',
      );
      expect(within(legend).getAllByText('Used')).toHaveLength(1);
      expect(within(legend).getAllByText('Resets in')).toHaveLength(1);
      // Every heading cell stays in the grid flow, one per row column.
      expect(
        [...(header?.children ?? [])].map((cell) => cell.textContent),
      ).toEqual(['', '', 'Used', 'Resets in']);
      expect(header?.querySelector('.sr-only')).toBeNull();
      const rows = screen.getAllByTestId('pool-quota-legend-slot');
      expect(rows.map((row) => row.dataset.window)).toEqual(windows);
      expect(grid?.children).toHaveLength(windows.length + 1);
      for (const [index, row] of rows.entries()) {
        expect(row.className).toContain('col-span-full grid grid-cols-subgrid');
        expect(header?.className).toContain('grid-cols-subgrid');
        expect(row.children).toHaveLength(4);
        expect(row.children.item(0)?.textContent).toBe(labels.at(index));
        expect(
          row.querySelector('[data-slot="pool-quota-legend-used"]')
            ?.textContent,
        ).toBe('28%');
        const reset = row.querySelector(
          '[data-slot="pool-quota-legend-reset"]',
        );
        expect(reset?.textContent).toBe('4h 17m');
        expect(reset?.getAttribute('title')).toMatch(/^Resets /);
        expect(row.getAttribute('aria-label')).toContain(
          'window, 28% used, resets in 4h 17m',
        );
        expect(row.textContent).not.toMatch(/used|resets in/);
      }
    },
  );

  it('renders only the OpenAI window with quota data', () => {
    const aggregate = aggregateResponse(POOL_HISTORY_NOW, 60);
    const history = poolHistoryResponse(POOL_HISTORY_NOW, 18);
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: {
        ...aggregate,
        windows: aggregate.windows.filter((entry) => entry.window === '7d'),
      },
      isPending: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: {
        ...history,
        windows: history.windows.filter((entry) => entry.window === '7d'),
      },
      isPending: false,
    } as never);
    render(
      <ProviderPoolCard hasSubscription provider="openai" rangeSecs={86400} />,
    );
    const rows = screen.getAllByTestId('pool-quota-legend-slot');
    expect(rows.map((row) => row.dataset.window)).toEqual(['7d']);
    expect(screen.queryByText('5h')).toBeNull();
    expect(
      rows[0]?.querySelector('[data-slot="pool-quota-legend-used"]')
        ?.textContent,
    ).toBe('28%');
  });

  it('renders only 5h and 7d when an Anthropic pool has no Fable data', () => {
    const aggregate = aggregateResponse(POOL_HISTORY_NOW, 60);
    const history = poolHistoryResponse(POOL_HISTORY_NOW, 18);
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: {
        ...aggregate,
        windows: aggregate.windows.filter(
          (entry) => entry.window !== '7d_fable',
        ),
      },
      isPending: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: {
        ...history,
        windows: history.windows.filter((entry) => entry.window !== '7d_fable'),
      },
      isPending: false,
    } as never);

    render(
      <ProviderPoolCard
        hasSubscription
        provider="anthropic"
        rangeSecs={86400}
      />,
    );

    expect(
      screen
        .getAllByTestId('pool-quota-legend-slot')
        .map((row) => row.dataset.window),
    ).toEqual(['5h', '7d']);
    expect(screen.queryByText('7d (Fable)')).toBeNull();
  });

  it('renders all three Anthropic windows when Fable data is present', () => {
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregateResponse(POOL_HISTORY_NOW, 60),
      isPending: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: poolHistoryResponse(POOL_HISTORY_NOW, 18),
      isPending: false,
    } as never);

    render(
      <ProviderPoolCard
        hasSubscription
        provider="anthropic"
        rangeSecs={86400}
      />,
    );

    expect(screen.getAllByTestId('pool-quota-legend-slot')).toHaveLength(3);
    expect(screen.getByText('7d (Fable)')).toBeDefined();
  });

  it('keeps the Anthropic default window rows while loading', () => {
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: undefined,
      isPending: true,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: undefined,
      isPending: true,
    } as never);

    render(
      <ProviderPoolCard
        hasSubscription
        provider="anthropic"
        rangeSecs={86400}
      />,
    );

    expect(
      screen
        .getAllByTestId('pool-quota-legend-slot')
        .map((row) => row.dataset.window),
    ).toEqual(['5h', '7d', '7d_fable']);
    expect(screen.getAllByTestId('pool-quota-legend-slot')).toHaveLength(3);
    expect(screen.getAllByText('7d (Fable)')).toHaveLength(1);
    expect(
      screen
        .getAllByTestId('pool-quota-legend-slot')
        .every((row) => row.querySelector('.skeleton') !== null),
    ).toBe(true);
  });
});

describe('Provider pool observation freshness', () => {
  const providers = [
    { provider: 'openai', window: '5h' },
    { provider: 'gemini', window: 'gemini_5h' },
    { provider: 'gemini', window: 'third_party_7d' },
  ] as const;
  // Query subscriptions, not parent prop changes, refresh memoized pool cards.
  // Publish immutable snapshots so recovery exercises that same update path.
  const readingListeners = new Set<() => void>();
  let aggregateReading = successQuery(aggregateResponse(POOL_HISTORY_NOW, 92));
  let historyReading = successQuery(poolHistoryResponse(POOL_HISTORY_NOW, 40));
  const subscribeToReadings = (listener: () => void) => {
    readingListeners.add(listener);
    return () => readingListeners.delete(listener);
  };

  function mockProviderReading(
    window: string,
    value: number | null,
    series: Array<[number, number | null]>,
    {
      age = 30,
      stale = 0,
      now = POOL_HISTORY_NOW,
      rangeSecs = 86400,
    }: { age?: number; stale?: number; now?: number; rangeSecs?: number } = {},
  ) {
    // The live aggregate still has its existing weighting; it must not supply
    // the provider history's current fresh-only value.
    const aggregate = aggregateResponse(now, 92);
    const nextAggregate = successQuery<AggregateResponse>({
      ...aggregate,
      windows: aggregate.windows.slice(0, 1).map((entry) => ({
        ...entry,
        window,
        provider_lots: [
          {
            ...entry.provider_lots[0],
            window,
            state: 'stale',
            observed_at_unix_millis: (now - 86400) * 1000,
          },
          {
            ...entry.provider_lots[0],
            window,
            observed_at_unix_millis: now * 1000,
          },
        ],
      })),
    });
    const nextHistory = successQuery<
      PoolHistoryResponse & { readonly range_secs: number }
    >({
      now_unix_secs: now,
      range_secs: rangeSecs,
      windows: [
        {
          window,
          latest: {
            snapshot_at_unix_secs: now,
            utilization: value == null ? null : value / 100,
            utilization_percent: value,
            contributing_upstreams: value == null ? 0 : 1,
            eligible_upstreams: 2,
            stale_upstreams: stale,
            missing_observation_upstreams: 0,
            max_observed_at_unix_millis: value == null ? null : now * 1000,
            oldest_observed_at_unix_millis: (now - age) * 1000,
            max_staleness_secs: 300,
          },
          series: series.map(
            ([snapshot_at_unix_secs, utilization_percent]) => ({
              snapshot_at_unix_secs,
              utilization_percent,
            }),
          ),
        },
      ],
    });
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockImplementation(() =>
      useSyncExternalStore(subscribeToReadings, () => aggregateReading),
    );
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockImplementation(() =>
      useSyncExternalStore(subscribeToReadings, () => historyReading),
    );
    act(() => {
      aggregateReading = nextAggregate;
      historyReading = nextHistory;
      for (const listener of readingListeners) listener();
    });
  }

  describe.each(['compact', 'full'] as const)(
    '%s bounded persisted history',
    (surface) => {
      beforeEach(() => {
        routerMock.search = { range: '1h' };
        if (surface === 'full') mockResolvedKpiQueries();
      });

      function renderHistory(provider: 'openai' | 'gemini') {
        if (surface === 'compact') {
          render(
            <ProviderPoolCard
              compact
              hasSubscription
              provider={provider}
              rangeSecs={3600}
            />,
          );
          return screen.getByTestId(`provider-pool-${provider}`);
        }
        render(
          <QueryClientProvider client={queryClient}>
            <ProviderOverviewPage provider={provider} />
          </QueryClientProvider>,
        );
        return screen.getByTestId('pool-quota-card');
      }

      it.each(providers)(
        'retains the $provider $window hourly predecessor at the one-hour left boundary',
        ({ provider, window }) => {
          // The 1800s query quantum fetches [0, 5400], while the display is
          // [900, 4500]. Both persisted hourly samples describe healthy 40%.
          mockProviderReading(
            window,
            40,
            [
              [0, 40],
              [3600, 40],
            ],
            { now: 4500, rangeSecs: 3600 },
          );
          const card = renderHistory(provider);
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('900:40|3600:40|4500:40');
          expect(
            card.querySelector('[data-slot="pool-quota-legend-used"]')
              ?.textContent,
          ).toBe('40%');
        },
      );

      it.each(providers)(
        'advances the $provider $window fresh unchanged tail on query refresh without adding snapshots',
        ({ provider, window }) => {
          const series: Array<[number, number | null]> = [
            [900, 40],
            [4500, 40],
          ];
          mockProviderReading(window, 40, series, {
            now: 7200,
            age: 120,
            rangeSecs: 3600,
          });
          const card = renderHistory(provider);
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('3600:40|4500:40|7200:40');
          expect(
            card.querySelector('[data-slot="pool-quota-legend-used"]')
              ?.textContent,
          ).toBe('40%');
          if (surface === 'compact') {
            expect(
              card.querySelector('[data-slot="provider-pool-headline"]')
                ?.textContent,
            ).toBe('40%used');
          }

          mockProviderReading(window, 40, series, {
            now: 7260,
            age: 180,
            rangeSecs: 3600,
          });
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('3660:40|4500:40|7260:40');
          expect(
            card.querySelector('[data-slot="pool-quota-legend-used"]')
              ?.textContent,
          ).toBe('40%');
          expect(card.querySelector('[data-slot="warn-hint"]')).toBeNull();
          if (surface === 'compact') {
            expect(
              card.querySelector('[data-slot="provider-pool-headline"]')
                ?.textContent,
            ).toBe('40%used');
          }
        },
      );

      it.each(providers)(
        'extends the $provider $window numeric recovery without filling the interior null',
        ({ provider, window }) => {
          const series: Array<[number, number | null]> = [
            [900, 40],
            [3900, null],
            [4500, 40],
          ];
          mockProviderReading(window, null, series, {
            now: 7200,
            age: 600,
            stale: 2,
            rangeSecs: 3600,
          });
          const card = renderHistory(provider);
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('3600:40|3900:|4500:40');

          mockProviderReading(window, 40, series, {
            now: 7200,
            rangeSecs: 3600,
          });
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('3600:40|3900:|4500:40|7200:40');
          expect(
            card.querySelector('[data-slot="pool-quota-legend-used"]')
              ?.textContent,
          ).toBe('40%');
          expect(card.querySelector('[data-slot="warn-hint"]')).toBeNull();
        },
      );

      it.each(providers)(
        'does not extend the $provider $window matching numeric tail with a stale observation',
        ({ provider, window }) => {
          mockProviderReading(
            window,
            40,
            [
              [900, 40],
              [4500, 40],
            ],
            { now: 7200, age: 600, stale: 1, rangeSecs: 3600 },
          );
          const card = renderHistory(provider);
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('3600:40|4500:40');
          expect(
            card.querySelector('[data-slot="pool-quota-legend-used"]')
              ?.textContent,
          ).toBe('40%');
          expect(card.querySelector('[data-slot="warn-hint"]')).not.toBeNull();
        },
      );

      it.each(providers)(
        'preserves the $provider $window null predecessor instead of the live recovery',
        ({ provider, window }) => {
          mockProviderReading(
            window,
            64,
            [
              [0, null],
              [3600, 40],
            ],
            { now: 4500, rangeSecs: 3600 },
          );
          const card = renderHistory(provider);
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('900:|3600:40');
          expect(
            card.querySelector('[data-slot="pool-quota-legend-used"]')
              ?.textContent,
          ).toBe('64%');
        },
      );

      it.each(providers)(
        'keeps the $provider $window explicit boundary null and rejects an older-than-heartbeat predecessor',
        ({ provider, window }) => {
          const series: Array<[number, number | null]> = [
            [0, 40],
            [900, null],
            [3600, 40],
          ];
          mockProviderReading(window, 64, series, {
            now: 4500,
            rangeSecs: 3600,
          });
          const card = renderHistory(provider);
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('900:|3600:40');

          mockProviderReading(
            window,
            64,
            [
              [-301, 40],
              [3600, 40],
            ],
            { now: 4500, rangeSecs: 3600 },
          );
          expect(
            within(card)
              .getByTestId(`pool-quota-area-${window}`)
              .getAttribute('d'),
          ).toBe('3600:40');

          mockProviderReading(window, 64, [[0, 40]], {
            now: 4500,
            rangeSecs: 3600,
          });
          expect(
            within(card).getByText('No timeline data yet for this range'),
          ).toBeDefined();
        },
      );
    },
  );

  it.each(providers)(
    'keeps $provider $window current with empty or null history, ignoring historical lots',
    ({ provider, window }) => {
      mockProviderReading(window, 23, []);
      const { rerender } = render(
        <ProviderPoolCard
          compact
          hasSubscription
          provider={provider}
          rangeSecs={86400}
        />,
      );
      const card = screen.getByTestId(`provider-pool-${provider}`);
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('23%');
      expect(
        card.querySelector('[data-slot="provider-pool-headline"]')?.textContent,
      ).toBe('23%used');
      expect(card.textContent).not.toContain('Provider data');
      expect(card.querySelector('[data-slot="warn-hint"]')).toBeNull();
      expect(
        within(card).getByText('No timeline data yet for this range'),
      ).toBeDefined();

      mockProviderReading(window, 23, [[POOL_HISTORY_NOW - 60, null]]);
      rerender(
        <ProviderPoolCard
          compact
          hasSubscription
          provider={provider}
          rangeSecs={86400}
        />,
      );
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('23%');
      expect(
        within(card).getByTestId(`pool-quota-area-${window}`).getAttribute('d'),
      ).toBe(`${POOL_HISTORY_NOW - 60}:`);
    },
  );

  it.each(providers)(
    'shows mixed $provider $window fresh-only usage and the oldest member age',
    ({ provider, window }) => {
      mockProviderReading(window, 31, [[POOL_HISTORY_NOW - 60, 88]], {
        age: 600,
        stale: 1,
      });
      render(
        <ProviderPoolCard
          compact
          hasSubscription
          provider={provider}
          rangeSecs={86400}
        />,
      );
      const card = screen.getByTestId(`provider-pool-${provider}`);
      expect(
        card.querySelector('[data-slot="provider-pool-headline"]')?.textContent,
      ).toBe('31%used');
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('31%');
      expect(
        card.querySelector('[data-slot="warn-hint"]')?.className,
      ).toContain('text-warn-text');
      expect(
        within(card).getByTestId(`pool-quota-area-${window}`).getAttribute('d'),
      ).toBe(`${POOL_HISTORY_NOW - 60}:88`);
    },
  );

  it.each(providers)(
    'keeps $provider $window stale gaps through unchanged recovery without a stale headline fallback',
    ({ provider, window }) => {
      const series: Array<[number, number | null]> = [
        [POOL_HISTORY_NOW - 120, 64],
        [POOL_HISTORY_NOW - 60, null],
      ];
      mockProviderReading(window, null, series, { age: 600, stale: 2 });
      const { rerender } = render(
        <ProviderPoolCard
          compact
          hasSubscription
          provider={provider}
          rangeSecs={86400}
        />,
      );
      const card = screen.getByTestId(`provider-pool-${provider}`);
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('—');
      expect(
        within(card).getByLabelText('Current pool usage unavailable')
          .textContent,
      ).toBe('—');
      expect(card.querySelector('[data-slot="warn-hint"]')).not.toBeNull();
      expect(
        within(card).getByTestId(`pool-quota-area-${window}`).getAttribute('d'),
      ).toBe(`${POOL_HISTORY_NOW - 120}:64|${POOL_HISTORY_NOW - 60}:`);

      mockProviderReading(window, 64, series);
      rerender(
        <ProviderPoolCard
          compact
          hasSubscription
          provider={provider}
          rangeSecs={86400}
        />,
      );
      expect(
        card.querySelector('[data-slot="provider-pool-headline"]')?.textContent,
      ).toBe('64%used');
      expect(card.querySelector('[data-slot="warn-hint"]')).toBeNull();
      expect(
        within(card).getByTestId(`pool-quota-area-${window}`).getAttribute('d'),
      ).toBe(`${POOL_HISTORY_NOW - 120}:64|${POOL_HISTORY_NOW - 60}:`);

      rerender(
        <ProviderPoolCard
          hasSubscription
          provider={provider}
          rangeSecs={86400}
        />,
      );
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('64%');
      expect(
        within(card).getByTestId(`pool-quota-area-${window}`).getAttribute('d'),
      ).toBe(`${POOL_HISTORY_NOW - 120}:64|${POOL_HISTORY_NOW - 60}:`);
    },
  );

  it.each(providers)(
    'keeps the full $provider $window page aligned with compact freshness and retained gaps',
    ({ provider, window }) => {
      mockResolvedKpiQueries();
      mockProviderReading(window, 23, []);
      const { rerender } = render(
        <QueryClientProvider client={queryClient}>
          <ProviderOverviewPage provider={provider} />
        </QueryClientProvider>,
      );
      const card = screen.getByTestId('pool-quota-card');
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('23%');
      expect(card.querySelector('[data-slot="warn-hint"]')).toBeNull();
      expect(
        within(card).getByText('No timeline data yet for this range'),
      ).toBeDefined();

      const series: Array<[number, number | null]> = [
        [POOL_HISTORY_NOW - 120, 64],
        [POOL_HISTORY_NOW - 60, null],
      ];
      mockProviderReading(window, 31, series, { age: 600, stale: 1 });
      rerender(
        <QueryClientProvider client={queryClient}>
          <ProviderOverviewPage provider={provider} />
        </QueryClientProvider>,
      );
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('31%');
      expect(
        card.querySelector('[data-slot="warn-hint"]')?.className,
      ).toContain('text-warn-text');

      mockProviderReading(window, null, series, { age: 600, stale: 2 });
      rerender(
        <QueryClientProvider client={queryClient}>
          <ProviderOverviewPage provider={provider} />
        </QueryClientProvider>,
      );
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('—');
      expect(card.querySelector('[data-slot="warn-hint"]')).not.toBeNull();
      expect(
        within(card).getByTestId(`pool-quota-area-${window}`).getAttribute('d'),
      ).toBe(`${POOL_HISTORY_NOW - 120}:64|${POOL_HISTORY_NOW - 60}:`);

      mockProviderReading(window, 64, series);
      rerender(
        <QueryClientProvider client={queryClient}>
          <ProviderOverviewPage provider={provider} />
        </QueryClientProvider>,
      );
      expect(
        card.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
      ).toBe('64%');
      expect(card.querySelector('[data-slot="warn-hint"]')).toBeNull();
      expect(
        within(card).getByTestId(`pool-quota-area-${window}`).getAttribute('d'),
      ).toBe(`${POOL_HISTORY_NOW - 120}:64|${POOL_HISTORY_NOW - 60}:`);
    },
  );

  it('preserves healthy Anthropic history headline and boundary carry', () => {
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue(
      successQuery(aggregateResponse(POOL_HISTORY_NOW, 92)),
    );
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue(
      successQuery(
        poolHistoryResponse(POOL_HISTORY_NOW, 18, POOL_HISTORY_NOW - 60),
      ),
    );
    render(
      <ProviderPoolCard
        compact
        hasSubscription
        provider="anthropic"
        rangeSecs={86400}
      />,
    );
    const card = screen.getByTestId('provider-pool-anthropic');
    expect(
      card.querySelector('[data-slot="provider-pool-headline"]')?.textContent,
    ).toBe('38%used');
    expect(card.querySelector('[data-slot="warn-hint"]')).toBeNull();
    expect(
      within(card).getByTestId('pool-quota-area-7d_fable').getAttribute('d'),
    ).toBe(`${POOL_HISTORY_NOW - 60}:38|${POOL_HISTORY_NOW}:38`);
  });
});

describe('Overview pool quota usage', () => {
  it('leads with the pool chart, legend reads used with its reset, captions qualify it', () => {
    const base = aggregateResponse(POOL_HISTORY_NOW, 60);
    const used: Record<string, number> = { '5h': 12, '7d': 83, '7d_fable': 97 };
    const aggregate: AggregateResponse = {
      ...base,
      windows: base.windows.map((entry) => ({
        ...entry,
        utilization_percent: used[entry.window] ?? null,
        missing_capacity_upstreams: entry.window === '7d' ? 2 : 0,
        provider_lots: entry.provider_lots.map((lot) => ({
          ...lot,
          state: 'stale',
        })),
      })),
    };
    const history = poolHistoryResponse(POOL_HISTORY_NOW, 12);
    history.windows = history.windows.map((entry) => ({
      ...entry,
      latest: entry.latest
        ? { ...entry.latest, utilization_percent: used[entry.window] ?? null }
        : null,
    }));
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: history,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    render(<OverviewPage />);

    // Usage first: the range-scoped group leads, and the sections it does
    // not govern follow it.
    expect(
      screen
        .getAllByRole('heading', { level: 2 })
        .map((heading) => heading.textContent),
    ).toEqual(['Usage', 'Upstreams', 'Latest requests']);
    const group = screen.getByRole('region', { name: 'Usage' });
    expect(
      within(group)
        .getAllByRole('heading', { level: 3 })
        .map((heading) => heading.textContent),
    ).toEqual(['Pool quota usage', 'Traffic', 'Top principals']);

    const slots = screen.getAllByTestId('pool-quota-legend-slot');
    expect(slots.map((slot) => slot.getAttribute('aria-label'))).toEqual([
      '5-hour window, 12% used, resets in 1h',
      '7-day window, 83% used, resets in 1h',
      '7-day (Fable) window, 97% used, resets in 1h',
    ]);
    expect(
      slots.map(
        (slot) =>
          slot.querySelector('[data-slot="pool-quota-legend-used"]')
            ?.textContent,
      ),
    ).toEqual(['12%', '83%', '97%']);
    expect(
      slots.map(
        (slot) =>
          slot.querySelector('[data-slot="pool-quota-legend-reset"]')
            ?.textContent,
      ),
    ).toEqual(['1h', '1h', '1h']);
    for (const slot of slots) {
      expect(slot.textContent).not.toMatch(/used|resets in/);
    }

    const quotaCard = screen.getByTestId('pool-quota-card');
    expect(quotaCard.querySelector('[data-slot="warn-hint"]')).not.toBeNull();
    fireEvent.focus(
      within(quotaCard).getByRole('button', {
        name: 'How the pool figure is weighted',
      }),
    );
    expect(screen.getByText('Plan-weighted across upstreams')).toBeDefined();
    expect(screen.getByText('Capacity unknown for 2 upstreams')).toBeDefined();
    expect(screen.getByTestId('pool-quota-card').textContent).not.toMatch(
      /left|headroom/i,
    );
  });

  it('carries unchanged pool usage through a polling refresh to the new right edge', () => {
    const initialNow = POOL_HISTORY_NOW;
    const refreshedNow = initialNow + 60;
    const snapshot = initialNow - 300;
    const initialAggregate = aggregateResponse(initialNow, 24);
    const initialHistory = poolHistoryResponse(initialNow, 24, snapshot, 86400);
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: initialAggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: initialHistory,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    const { rerender } = render(<OverviewPage />);
    expect(screen.getByTestId('pool-quota-area-5h').getAttribute('d')).toBe(
      `${snapshot}:24|${initialNow}:24`,
    );
    expect(screen.getByTestId('pool-quota-card').textContent).not.toMatch(
      /snapshots ·|→|across upstreams/,
    );
    const refreshedAggregate = aggregateResponse(refreshedNow, 24);
    const refreshedHistory = poolHistoryResponse(
      refreshedNow,
      24,
      snapshot,
      86400,
    );
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: refreshedAggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: refreshedHistory,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    rerender(<OverviewPage />);

    expect(screen.getByTestId('pool-quota-area-5h').getAttribute('d')).toBe(
      `${snapshot}:24|${refreshedNow}:24`,
    );
  });

  it('carries the raw latest utilization at the right edge when the final bucket preserves a higher peak', () => {
    const now = POOL_HISTORY_NOW;
    const bucketStart = now - 120;
    const latestAt = now - 30;
    const aggregate = aggregateResponse(now, 20);
    aggregate.windows = aggregate.windows.filter(
      (entry) => entry.window === '7d_fable',
    );
    const history = poolHistoryResponse(now, 40, bucketStart, 86400);
    history.windows = history.windows
      .filter((entry) => entry.window === '7d_fable')
      .map((entry) => ({
        ...entry,
        latest: entry.latest
          ? {
              ...entry.latest,
              snapshot_at_unix_secs: latestAt,
              utilization: 0.2,
              utilization_percent: 20,
            }
          : null,
        series: [
          {
            snapshot_at_unix_secs: bucketStart,
            utilization_percent: 40,
          },
        ],
      }));
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: history,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    render(<OverviewPage />);

    expect(
      screen.getByTestId('pool-quota-area-7d_fable').getAttribute('d'),
    ).toBe(`${bucketStart}:40|${now}:20`);
    expect(
      screen.getByTestId('pool-quota-legend-slot').getAttribute('aria-label'),
    ).toBe('7-day (Fable) window, 20% used, resets in 1h');
  });

  it('clamps a pre-range pool snapshot across an idle 1h range', () => {
    routerMock.search = { range: '1h' };
    const now = POOL_HISTORY_NOW;
    const rangeSecs = 3600;
    const rangeStart = now - rangeSecs;
    const snapshot = rangeStart - 300;
    const aggregate = aggregateResponse(now, 27);
    aggregate.windows = aggregate.windows.filter(
      (entry) => entry.window === '5h',
    );
    const history = poolHistoryResponse(now, 27, snapshot, rangeSecs);
    history.windows = history.windows.filter((entry) => entry.window === '5h');
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: history,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    render(<OverviewPage />);

    const card = screen.getByTestId('pool-quota-card');
    expect(screen.getByTestId('pool-quota-area-5h').getAttribute('d')).toBe(
      `${rangeStart}:27|${now}:27`,
    );
    expect(
      card
        .querySelector('[data-testid="pool-quota-legend-slot"]')
        ?.getAttribute('aria-label'),
    ).toBe('5-hour window, 27% used, resets in 1h');
    expect(card.textContent).not.toContain(
      'No timeline data yet for this range',
    );
    expect(card.textContent).not.toContain('No reading');
  });

  it('does not carry an outage-old snapshot to the right edge or across an idle range', () => {
    routerMock.search = { range: '1h' };
    const now = POOL_HISTORY_NOW;
    const rangeSecs = 3600;
    const staleSnapshot = now - 7200;
    const aggregate = aggregateResponse(now, 27);
    const history = poolHistoryResponse(now, 27, now - 3900, rangeSecs);
    history.windows = history.windows.map((entry) => ({
      ...entry,
      latest: entry.latest
        ? {
            ...entry.latest,
            snapshot_at_unix_secs: staleSnapshot,
            max_observed_at_unix_millis: staleSnapshot * 1000,
          }
        : null,
    }));
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: history,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    render(<OverviewPage />);

    const card = screen.getByTestId('pool-quota-card');
    expect(card.textContent).toContain('No timeline data yet for this range');
  });

  it('omits the absent 5h window from the pool legend and chart', () => {
    const returnedWindows: Record<string, true> = {
      '7d': true,
      '7d_fable': true,
    };
    const aggregate = aggregateResponse(POOL_HISTORY_NOW, 40);
    aggregate.windows = aggregate.windows.filter(
      (entry) => returnedWindows[entry.window] === true,
    );
    const history = poolHistoryResponse(POOL_HISTORY_NOW, 40);
    history.windows = history.windows.filter(
      (entry) => returnedWindows[entry.window] === true,
    );
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: history,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    render(<OverviewPage />);

    const card = screen.getByTestId('pool-quota-card');
    expect(
      Array.from(
        card.querySelectorAll('[data-testid="pool-quota-legend-slot"]'),
        (slot) => slot.getAttribute('data-window'),
      ),
    ).toEqual(['7d', '7d_fable']);
    expect(card.textContent).not.toContain('No reading');
    expect(screen.queryByTestId('pool-quota-area-5h')).toBeNull();
    expect(screen.queryByTestId('pool-quota-fill-5h')).toBeNull();
    expect(rechartsMock.data.every((row) => !('5h' in row))).toBe(true);
  });

  it('keeps 5h in a mixed sparse-window pool response', () => {
    const returnedWindows: Record<string, true> = { '5h': true, '7d': true };
    const aggregate = aggregateResponse(POOL_HISTORY_NOW, 40);
    aggregate.windows = aggregate.windows.filter(
      (entry) => returnedWindows[entry.window] === true,
    );
    const history = poolHistoryResponse(POOL_HISTORY_NOW, 40);
    history.windows = history.windows.filter(
      (entry) => returnedWindows[entry.window] === true,
    );
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: history,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    render(<OverviewPage />);

    const card = screen.getByTestId('pool-quota-card');
    expect(
      Array.from(
        card.querySelectorAll('[data-testid="pool-quota-legend-slot"]'),
        (slot) => slot.getAttribute('data-window'),
      ),
    ).toEqual(['5h', '7d']);
    expect(within(card).getByTestId('pool-quota-area-5h')).toBeDefined();
    expect(screen.queryByTestId('pool-quota-area-7d_fable')).toBeNull();
    expect(rechartsMock.data.every((row) => !('7d_fable' in row))).toBe(true);
  });

  it('fills each window in its window color and paints every stroke above every fill', () => {
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: poolHistoryResponse(POOL_HISTORY_NOW, 12),
      isPending: false,
      isPlaceholderData: false,
    } as never);

    render(<OverviewPage />);

    const slot = screen.getByTestId('pool-quota-chart-slot');
    const paths = Array.from(slot.querySelectorAll('path'));
    const fills = paths.filter((path) =>
      path.getAttribute('data-testid')?.startsWith('pool-quota-fill-'),
    );
    const strokes = paths.filter((path) =>
      path.getAttribute('data-testid')?.startsWith('pool-quota-area-'),
    );
    expect(fills).toHaveLength(3);
    expect(strokes).toHaveLength(3);
    // No fill may cover a stroke: the fill pass paints first.
    expect(paths.indexOf(fills.at(-1)!)).toBeLessThan(
      paths.indexOf(strokes[0]!),
    );
    for (const window of ['5h', '7d', '7d_fable']) {
      const stroke = within(slot).getByTestId(`pool-quota-area-${window}`);
      expect(stroke.getAttribute('stroke')).toBe(getWindowColor(window).stroke);
      expect(stroke.getAttribute('stroke-dasharray')).toBeNull();
      expect(stroke.getAttribute('fill')).toBe('none');
      const fill = within(slot)
        .getByTestId(`pool-quota-fill-${window}`)
        .getAttribute('fill');
      const gradientId = /^url\(#(.+)\)$/.exec(fill ?? '')?.[1];
      expect(gradientId).toBeDefined();
      expect(
        slot.querySelector(`linearGradient[id="${gradientId}"]`),
      ).not.toBeNull();
    }
  });

  it('lists each window once in the hover tooltip, in legend order', () => {
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: poolHistoryResponse(POOL_HISTORY_NOW, 12),
      isPending: false,
      isPlaceholderData: false,
    } as never);
    // What Recharts hands custom content: an entry for every Area in paint
    // order, the fill pass (`tooltipType="none"`) included.
    const values: Record<string, number> = {
      '7d': 66,
      '7d_fable': 62,
      '5h': 14,
    };
    rechartsMock.tooltip = {
      label: POOL_HISTORY_NOW - 60,
      payload: [
        ...Object.entries(values).map(([dataKey, value]) => ({
          dataKey,
          value,
          type: 'none',
        })),
        ...Object.entries(values).map(([dataKey, value]) => ({
          dataKey,
          value,
        })),
      ],
    };

    render(<OverviewPage />);

    const rows = within(screen.getByTestId('pool-quota-tooltip')).getAllByText(
      /% used$/,
    );
    expect(rows.map((row) => row.parentElement?.textContent)).toEqual([
      '5h window14% used',
      '7d window66% used',
      '7d (Fable) window62% used',
    ]);
  });

  it('links to the upstreams page from the upstreams table section', () => {
    mockResolvedKpiQueries();
    render(<OverviewPage />);
    expect(
      screen
        .getByRole('link', { name: 'Manage upstreams' })
        .getAttribute('href'),
    ).toBe('/upstreams');
  });
  it('filters the single-provider Overview legend to present windows', () => {
    mockResolvedKpiQueries();
    const base = aggregateResponse(POOL_HISTORY_NOW, 60);
    const history = poolHistoryResponse(POOL_HISTORY_NOW, 18);
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: {
        ...base,
        windows: base.windows.filter((entry) => entry.window !== '7d_fable'),
      },
      isPending: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: {
        ...history,
        windows: history.windows.filter((entry) => entry.window !== '7d_fable'),
      },
      isPending: false,
    } as never);
    render(
      <QueryClientProvider client={queryClient}>
        <ProviderOverviewPage provider="anthropic" />
      </QueryClientProvider>,
    );
    const slots = screen.getAllByTestId('pool-quota-legend-slot');
    expect(slots.map((slot) => slot.dataset.window)).toEqual(['5h', '7d']);
    expect(screen.queryByText('7d (Fable)')).toBeNull();
  });
});

describe('Overview loading geometry', () => {
  it('keeps ValueTile value, sub, and sparkline slots fixed', () => {
    const { container, rerender } = render(
      <ValueTile
        chartId="request-rate"
        chartLabel="Req/s"
        label="requests"
        loading
        spark={[]}
        sub="12 / 24h"
        value="12"
      />,
    );

    const tileClassName = container.firstElementChild?.className;
    const valueClassName = container.querySelector(
      '[data-slot="value"]',
    )?.className;
    const subClassName =
      container.querySelector('[data-slot="sub"]')?.className;
    const sparklineClassName = container.querySelector(
      '[data-slot="sparkline"]',
    )?.className;

    expect(
      container.querySelector('[data-slot="value"] .skeleton'),
    ).not.toBeNull();
    expect(
      container.querySelector('[data-slot="sub"] .skeleton'),
    ).not.toBeNull();
    expect(
      container.querySelector('[data-slot="sparkline"] .skeleton'),
    ).not.toBeNull();
    expect(valueClassName).toContain('h-9');
    expect(subClassName).toContain('h-4');
    expect(sparklineClassName).toContain('h-8');
    expect(screen.queryByText('12')).toBeNull();
    expect(screen.queryByText('12 / 24h')).toBeNull();

    rerender(
      <ValueTile
        chartId="request-rate"
        chartLabel="Req/s"
        label="requests"
        loading={false}
        spark={[]}
        sub="12 / 24h"
        value="12"
      />,
    );

    expect(container.firstElementChild?.className).toBe(tileClassName);
    expect(container.querySelector('[data-slot="value"]')?.className).toBe(
      valueClassName,
    );
    expect(container.querySelector('[data-slot="sub"]')?.className).toBe(
      subClassName,
    );
    expect(container.querySelector('[data-slot="sparkline"]')?.className).toBe(
      sparklineClassName,
    );
    expect(
      container.querySelector('[data-slot="sparkline"] .skeleton'),
    ).toBeNull();
    expect(screen.getByText('12')).toBeDefined();
    expect(screen.getByText('12 / 24h')).toBeDefined();
  });

  it('draws a second series as a dashed line with gaps and reads both figures with units', () => {
    render(
      <ValueTile
        activeIndex={1}
        chartId="two-series"
        formatChartValue={(value) => `${value} tokens`}
        label="two series"
        secondary={{
          color: 'var(--color-series-cache-create-5m)',
          format: (value) => `${value ?? '—'}% cache miss`,
        }}
        spark={[
          { secondaryValue: null, timestamp: KPI_TIMESTAMPS[0], value: 100 },
          { secondaryValue: 7, timestamp: KPI_TIMESTAMPS[1], value: 200 },
        ]}
        sparkColor="var(--color-text-muted)"
        value="312"
      />,
    );

    const primary = screen.getByTestId('pool-quota-area-value');
    const secondary = screen.getByTestId('pool-quota-area-secondary');
    expect(primary.getAttribute('stroke')).toBe('var(--color-text-muted)');
    expect(primary.getAttribute('stroke-dasharray')).toBeNull();
    expect(secondary.getAttribute('stroke')).toBe(
      'var(--color-series-cache-create-5m)',
    );
    expect(secondary.getAttribute('stroke-dasharray')).not.toBeNull();
    // A bucket without a ratio is a gap, not a zero.
    expect(secondary.getAttribute('d')).toBe('undefined:|undefined:7');
    expect(tooltipRows('overview-kpi-tooltip-two-series').slice(1)).toEqual([
      '200 tokens',
      '7% cache miss',
    ]);
  });

  // Mounts the whole page with 30 rows of meters and popovers: slow in jsdom.
  it('ranks the top ten by cost and expands in place to every principal with a name filter', {
    timeout: 30_000,
  }, () => {
    mockManyPrincipals();

    render(<OverviewPage />);

    const group = screen.getByRole('region', { name: 'Top principals' });
    let rows = within(group).getAllByTestId('top-principal-row');
    expect(rows).toHaveLength(10);
    expect(rows[0]?.textContent).toContain('Team 01');
    expect(rows[9]?.textContent).toContain('Team 10');
    // $3.00 of the pool's $46.50.
    expect(within(rows[0]!).getByText('6.5%')).toBeDefined();
    expect(
      within(rows[0]!)
        .getByRole('link', { name: 'Team 01' })
        .getAttribute('href'),
    ).toBe('/principals?selectedId=principal-01');
    expect(within(group).queryByText(/others/)).toBeNull();
    expect(within(group).getByText('3 idle principals')).toBeDefined();
    expect(
      within(group).queryByRole('searchbox', {
        name: 'Filter principals by name',
      }),
    ).toBeNull();
    expect(
      within(group)
        .getByRole('link', { name: 'View all principals' })
        .getAttribute('href'),
    ).toBe('/principals?sort=active');

    const showAll = within(group).getByRole('button', {
      name: 'Show all 30 principals',
    });
    expect(showAll.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(showAll);

    rows = within(group).getAllByTestId('top-principal-row');
    expect(rows).toHaveLength(30);
    expect(rows[29]?.textContent).toContain('Team 30');
    for (const name of ['Team 06', 'Team 11', 'Team 30']) {
      expect(costBar(costTrigger(name))).not.toEqual([]);
      expect(within(group).queryByText(COST_NOTE)).toBeNull();
    }
    const filter = within(group).getByRole('searchbox', {
      name: 'Filter principals by name',
    });
    fireEvent.change(filter, { target: { value: 'team 2' } });
    expect(
      within(group)
        .getAllByTestId('top-principal-row')
        .map((row) => within(row).getByRole('link').textContent),
    ).toEqual([
      'Team 20',
      'Team 21',
      'Team 22',
      'Team 23',
      'Team 24',
      'Team 25',
      'Team 26',
      'Team 27',
      'Team 28',
      'Team 29',
    ]);
    fireEvent.change(filter, { target: { value: 'zzz' } });
    expect(within(group).queryAllByTestId('top-principal-row')).toHaveLength(0);
    expect(within(group).getByText('No principals match "zzz"')).toBeDefined();

    const showTop = within(group).getByRole('button', { name: 'Show top 10' });
    expect(showTop.getAttribute('aria-expanded')).toBe('true');
    fireEvent.click(showTop);
    expect(within(group).getAllByTestId('top-principal-row')).toHaveLength(10);
    expect(
      within(group).queryByRole('searchbox', {
        name: 'Filter principals by name',
      }),
    ).toBeNull();
  });

  // Mounts the whole page with 30 rows of meters and popovers: slow in jsdom.
  it('sorts principals from the Requests, Tokens and Cost headers', {
    timeout: 30_000,
  }, () => {
    mockManyPrincipals();

    render(<OverviewPage />);

    const group = screen.getByRole('region', { name: 'Top principals' });
    const header = (name: string) =>
      within(group).getByRole('button', { name }).closest('th')!;
    const firstRow = () =>
      within(within(group).getAllByTestId('top-principal-row')[0]!).getByRole(
        'link',
      ).textContent;

    expect(header('Cost').getAttribute('aria-sort')).toBe('descending');
    expect(header('Requests').getAttribute('aria-sort')).toBe('none');
    expect(header('Tokens').getAttribute('aria-sort')).toBe('none');
    expect(firstRow()).toBe('Team 01');

    fireEvent.click(within(group).getByRole('button', { name: 'Requests' }));
    expect(header('Requests').getAttribute('aria-sort')).toBe('descending');
    expect(header('Cost').getAttribute('aria-sort')).toBe('none');
    expect(firstRow()).toBe('Team 30');

    fireEvent.click(within(group).getByRole('button', { name: 'Requests' }));
    expect(header('Requests').getAttribute('aria-sort')).toBe('ascending');
    expect(firstRow()).toBe('Team 01');

    fireEvent.click(within(group).getByRole('button', { name: 'Tokens' }));
    expect(header('Tokens').getAttribute('aria-sort')).toBe('descending');
    expect(header('Requests').getAttribute('aria-sort')).toBe('none');
    expect(firstRow()).toBe('Team 15');

    fireEvent.click(within(group).getByRole('button', { name: 'Cost' }));
    expect(header('Cost').getAttribute('aria-sort')).toBe('descending');
    expect(firstRow()).toBe('Team 01');
  });

  it('lists only principals with requests and needs no expander for a short list', () => {
    mockResolvedKpiQueries();
    render(<OverviewPage />);

    const group = screen.getByRole('region', { name: 'Top principals' });
    expect(within(group).getAllByTestId('top-principal-row')).toHaveLength(1);
    expect(within(group).queryByRole('button', { name: /^Show / })).toBeNull();
    expect(within(group).queryByText(/had no requests/)).toBeNull();
  });

  it('keeps the principal section mounted across loading, empty and loaded states', () => {
    const { rerender } = render(
      <TopPrincipalsSection loading principals={[]} rangeWords="last 24h" />,
    );

    const section = screen.getByRole('region', { name: 'Top principals' });
    expect(screen.getAllByTestId('top-principal-skeleton-row')).toHaveLength(5);
    expect(screen.queryByText(/Loading/)).toBeNull();
    expect(screen.queryByText(/Ranked by virtual cost/)).toBeNull();

    rerender(
      <TopPrincipalsSection
        loading={false}
        principals={[]}
        rangeWords="last 24h"
      />,
    );

    expect(screen.getByRole('region', { name: 'Top principals' })).toBe(
      section,
    );
    expect(screen.getByText('No usage in the last 24h')).toBeDefined();

    rerender(
      <TopPrincipalsSection
        loading={false}
        principals={[
          {
            cache_hit_ratio: null,
            cost_components_micros: null,
            cost_micros: 1_250_000,
            id: 'principal-1',
            name: 'Primary principal',
            requests: 12,
            share_pct: 100,
            tokens: 345,
          },
        ]}
        rangeWords="last 24h"
      />,
    );

    expect(screen.getByRole('region', { name: 'Top principals' })).toBe(
      section,
    );
    expect(screen.queryAllByTestId('top-principal-skeleton-row')).toHaveLength(
      0,
    );
    expect(screen.getByText('Primary principal')).toBeDefined();
  });

  it('renders pending Overview KPIs and principals without fake values or loading text', () => {
    mockPendingOverviewQueries();

    render(<OverviewPage />);

    for (const label of [
      'Requests/s',
      'Tokens',
      'Cost at list price',
      'Avg latency',
      'Error rate',
    ]) {
      const tile = within(screen.getByTestId('overview-kpi-strip'))
        .getByText(label)
        .closest('[data-slot="kpi-tile"]');
      expect(tile?.textContent).toBe(label);
      expect(
        tile?.querySelector('[data-slot="value"] .skeleton'),
      ).not.toBeNull();
      expect(
        tile?.querySelector('[data-slot="sparkline"] .skeleton'),
      ).not.toBeNull();
    }

    expect(screen.queryByText('Loading top principals…')).toBeNull();
    expect(screen.getAllByTestId('top-principal-skeleton-row')).toHaveLength(5);
  });

  it.each([
    ['aggregate', true, false],
    ['history', false, true],
  ])(
    'keeps the pool chart structured while the %s query is pending',
    (_queryName, aggregatePending, historyPending) => {
      mockPendingOverviewQueries();
      vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
        data: aggregatePending ? undefined : { upstream_count: 0, windows: [] },
        isPending: aggregatePending,
        isPlaceholderData: false,
      } as never);
      vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
        data: historyPending ? undefined : { windows: [], range_secs: 86400 },
        isPending: historyPending,
        isPlaceholderData: false,
      } as never);

      render(<OverviewPage />);

      const card = screen.getByTestId('pool-quota-card');
      expect(card.getAttribute('aria-busy')).toBe('true');
      // Pending is not "no reading": nothing claims the pool is empty.
      expect(card.textContent).not.toContain('No reading');
      expect(card.textContent).not.toContain('No timeline data yet');
      const legendSlots = card.querySelectorAll(
        '[data-testid="pool-quota-legend-slot"]',
      );
      expect(
        Array.from(legendSlots, (slot) => slot.textContent?.trim()),
      ).toEqual(['5h', '7d', '7d (Fable)']);
      for (const slot of legendSlots) {
        expect(slot.querySelector('.skeleton')).not.toBeNull();
      }

      const chartSlot = screen.getByTestId('pool-quota-chart-slot');
      expect(chartSlot.className).toContain('lg:h-[320px]');
      expect(chartSlot.querySelector('.skeleton')).not.toBeNull();
    },
  );

  it('keeps the pool chart mounted when pending resolves to legitimate no-data', () => {
    mockPendingOverviewQueries();

    const { rerender } = render(<OverviewPage />);
    const pendingCard = screen.getByTestId('pool-quota-card');
    const pendingChartSlot = screen.getByTestId('pool-quota-chart-slot');

    mockResolvedEmptyQuotaQueries();
    rerender(<OverviewPage />);

    const resolvedCard = screen.getByTestId('pool-quota-card');
    expect(resolvedCard).toBe(pendingCard);
    expect(resolvedCard.getAttribute('aria-busy')).toBe('false');
    const legendSlots = resolvedCard.querySelectorAll(
      '[data-testid="pool-quota-legend-slot"]',
    );
    expect(legendSlots).toHaveLength(0);
    expect(resolvedCard.textContent).not.toContain('No reading');
    expect(screen.getByTestId('pool-quota-chart-slot')).toBe(pendingChartSlot);
    expect(resolvedCard.querySelectorAll('.skeleton')).toHaveLength(0);
    expect(resolvedCard.textContent).toContain(
      'No timeline data yet for this range',
    );
  });

  it('keeps successful quota and principal content mounted through a placeholder refresh', () => {
    vi.useFakeTimers();
    vi.setSystemTime(POOL_HISTORY_NOW * 1000);
    try {
      const initialAggregate = aggregateResponse(POOL_HISTORY_NOW, 20);
      const initialHistory = poolHistoryResponse(POOL_HISTORY_NOW, 20);
      mockResolvedKpiQueries();
      vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
        data: initialAggregate,
        isPending: false,
        isPlaceholderData: false,
      } as never);
      vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
        data: initialHistory,
        isPending: false,
        isPlaceholderData: false,
      } as never);

      const { rerender } = render(<OverviewPage />);
      const quotaCard = screen.getByTestId('pool-quota-card');
      const chartSlot = screen.getByTestId('pool-quota-chart-slot');
      const chartInstance = chartSlot.firstElementChild;
      expect(chartInstance).not.toBeNull();
      const principalRow = screen.getByTestId('top-principal-row');

      expect(quotaCard.getAttribute('aria-busy')).toBe('false');
      expect(quotaCard.querySelector('.skeleton')).toBeNull();
      expect(quotaCard.textContent).not.toContain(
        'No timeline data yet for this range',
      );
      expect(
        quotaCard
          .querySelectorAll('[data-testid="pool-quota-legend-slot"]')[0]
          ?.getAttribute('aria-label'),
      ).toBe('5-hour window, 20% used, resets in 1h');
      expect(principalRow.textContent).toContain('Principal Alpha');
      expect(principalRow.textContent).toContain('$3.00');

      vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
        data: initialAggregate,
        isPending: false,
        isPlaceholderData: true,
      } as never);
      vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
        data: initialHistory,
        isPending: false,
        isPlaceholderData: true,
      } as never);
      vi.mocked(queries.useUsage).mockReturnValue({
        data: PRINCIPAL_USAGE_FIXTURE,
        isPending: false,
        isPlaceholderData: true,
      } as never);

      act(() => vi.advanceTimersByTime(60_000));
      rerender(<OverviewPage />);

      expect(screen.getByTestId('pool-quota-card')).toBe(quotaCard);
      expect(screen.getByTestId('pool-quota-chart-slot')).toBe(chartSlot);
      expect(chartSlot.firstElementChild).toBe(chartInstance);
      expect(quotaCard.getAttribute('aria-busy')).toBe('false');
      expect(quotaCard.querySelector('.skeleton')).toBeNull();
      expect(quotaCard.textContent).not.toContain(
        'No timeline data yet for this range',
      );
      expect(
        quotaCard
          .querySelectorAll('[data-testid="pool-quota-legend-slot"]')[0]
          ?.getAttribute('aria-label'),
      ).toBe('5-hour window, 20% used, resets in 1h');
      expect(screen.getByTestId('top-principal-row')).toBe(principalRow);
      expect(screen.queryByTestId('top-principal-skeleton-row')).toBeNull();
      expect(principalRow.textContent).toContain('$3.00');

      const refreshedPrincipalUsage: DashboardUsageResponse = {
        ...PRINCIPAL_USAGE_FIXTURE,
        series: PRINCIPAL_USAGE_FIXTURE.series.map((series) => ({
          ...series,
          buckets: series.buckets.map((bucket, index) => ({
            ...bucket,
            virtual_cost_micros: index === 0 ? 4_000_000 : 5_000_000,
          })),
        })),
      };
      vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
        data: aggregateResponse(POOL_HISTORY_NOW + 60, 55),
        isPending: false,
        isPlaceholderData: false,
      } as never);
      vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
        data: poolHistoryResponse(POOL_HISTORY_NOW + 60, 55),
        isPending: false,
        isPlaceholderData: false,
      } as never);
      vi.mocked(queries.useUsage).mockReturnValue({
        data: refreshedPrincipalUsage,
        isPending: false,
        isPlaceholderData: false,
      } as never);

      rerender(<OverviewPage />);

      expect(chartSlot.firstElementChild).toBe(chartInstance);
      expect(
        quotaCard
          .querySelectorAll('[data-testid="pool-quota-legend-slot"]')[0]
          ?.getAttribute('aria-label'),
      ).toBe('5-hour window, 55% used, resets in 1h');
      expect(screen.getByTestId('top-principal-row')).toBe(principalRow);
      expect(principalRow.textContent).toContain('$9.00');
    } finally {
      vi.useRealTimers();
    }
  });

  it('drives every usage query from one range and keeps the pool plot context while 1h expands to 7d', () => {
    const initialAggregate = aggregateResponse(POOL_HISTORY_NOW, 20);
    const initialHistory = poolHistoryResponse(
      POOL_HISTORY_NOW,
      20,
      POOL_HISTORY_NOW - 1800,
    );
    mockResolvedKpiQueries();
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: initialAggregate,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: initialHistory,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    const { rerender } = render(<OverviewPage />);
    const quotaCard = screen.getByTestId('pool-quota-card');
    const chartSlot = screen.getByTestId('pool-quota-chart-slot');
    const chartInstance = chartSlot.firstElementChild;
    expect(chartInstance).not.toBeNull();
    const principalRow = screen.getByTestId('top-principal-row');

    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: initialAggregate,
      isPending: false,
      isPlaceholderData: true,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: initialHistory,
      isPending: false,
      isPlaceholderData: true,
    } as never);
    vi.mocked(queries.useUsage).mockReturnValue({
      data: PRINCIPAL_USAGE_FIXTURE,
      isPending: false,
      isPlaceholderData: true,
    } as never);

    expect(screen.getAllByRole('radiogroup')).toHaveLength(1);
    fireEvent.click(rangeOption('Usage range', '1h'));
    // The one control drives every usage query, in the URL, and keeps the
    // reader's place: the router must not reset the scroll to the top.
    expect(routerMock.navigate).toHaveBeenLastCalledWith(
      expect.objectContaining({ replace: true, resetScroll: false }),
    );
    expect(routerMock.search).toEqual({ range: '1h' });
    expect(vi.mocked(queries.useSummary)).toHaveBeenLastCalledWith('1h');
    expect(vi.mocked(queries.useUsage)).toHaveBeenLastCalledWith(
      '1h',
      'minute',
      'principal',
      undefined,
      'totals',
    );
    expect(
      vi.mocked(queries.useSubscriptionQuotaPoolHistory),
    ).toHaveBeenLastCalledWith(expect.objectContaining({ rangeSecs: 3600 }));
    // The range control's words no longer repeat under each inner title.
    expect(
      screen.queryByText(
        /Used per window across the pool|Requests, tokens, cost|Ranked by virtual cost/,
      ),
    ).toBeNull();

    const oneHourHistory = poolHistoryResponse(
      POOL_HISTORY_NOW + 60,
      35,
      POOL_HISTORY_NOW - 900,
      3600,
    );
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregateResponse(POOL_HISTORY_NOW + 60, 35),
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: oneHourHistory,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useUsage).mockReturnValue({
      data: PRINCIPAL_USAGE_FIXTURE,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    rerender(<OverviewPage />);

    const oneHourDomain = screen
      .getByTestId('pool-quota-x-axis')
      .getAttribute('data-domain');
    const oneHourPath = screen
      .getByTestId('pool-quota-area-5h')
      .getAttribute('d');
    expect(oneHourDomain).toBe(
      JSON.stringify([
        oneHourHistory.now_unix_secs - oneHourHistory.range_secs,
        oneHourHistory.now_unix_secs,
      ]),
    );

    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregateResponse(POOL_HISTORY_NOW + 60, 35),
      isPending: false,
      isPlaceholderData: true,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: oneHourHistory,
      isPending: false,
      isPlaceholderData: true,
    } as never);
    vi.mocked(queries.useUsage).mockReturnValue({
      data: PRINCIPAL_USAGE_FIXTURE,
      isPending: false,
      isPlaceholderData: true,
    } as never);

    const sevenDayOption = rangeOption('Usage range', '7d');
    fireEvent.click(sevenDayOption);

    expect(sevenDayOption.getAttribute('aria-checked')).toBe('true');
    expect(chartSlot.firstElementChild).toBe(chartInstance);
    expect(
      screen.getByTestId('pool-quota-x-axis').getAttribute('data-domain'),
    ).toBe(oneHourDomain);
    expect(screen.getByTestId('pool-quota-area-5h').getAttribute('d')).toBe(
      oneHourPath,
    );
    expect(quotaCard.querySelector('.skeleton')).toBeNull();
    expect(screen.getByTestId('top-principal-row')).toBe(principalRow);

    const sevenDayHistory = poolHistoryResponse(
      POOL_HISTORY_NOW + 120,
      55,
      POOL_HISTORY_NOW - 6 * 86400,
      604800,
    );
    vi.mocked(queries.useSubscriptionQuotaAggregate).mockReturnValue({
      data: aggregateResponse(POOL_HISTORY_NOW + 120, 55),
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue({
      data: sevenDayHistory,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useUsage).mockReturnValue({
      data: PRINCIPAL_USAGE_FIXTURE,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    rerender(<OverviewPage />);

    expect(chartSlot.firstElementChild).toBe(chartInstance);
    expect(
      screen.getByTestId('pool-quota-x-axis').getAttribute('data-domain'),
    ).toBe(
      JSON.stringify([
        sevenDayHistory.now_unix_secs - sevenDayHistory.range_secs,
        sevenDayHistory.now_unix_secs,
      ]),
    );
    expect(screen.getByTestId('pool-quota-area-5h').getAttribute('d')).not.toBe(
      oneHourPath,
    );
    expect(
      quotaCard
        .querySelectorAll('[data-testid="pool-quota-legend-slot"]')[0]
        ?.getAttribute('aria-label'),
    ).toBe('5-hour window, 55% used, resets in 1h');
    expect(screen.getByTestId('top-principal-row')).toBe(principalRow);
  });

  it('without a URL range follows the shared 7d default and a stored preset, and a selection writes both', () => {
    mockResolvedKpiQueries();
    routerMock.search = {};
    const first = render(<OverviewPage />);
    // No `?range=` and nothing stored: the shared 7d default scopes the group.
    expect(rangeOption('Usage range', '7d').getAttribute('aria-checked')).toBe(
      'true',
    );
    expect(vi.mocked(queries.useSummary)).toHaveBeenLastCalledWith('7d');
    first.unmount();

    // A preset chosen on another non-Logs surface (persisted) governs a
    // fresh Overview load that carries no URL range.
    window.localStorage.setItem('cclb.timeRange', '6h');
    mockResolvedKpiQueries();
    render(<OverviewPage />);
    expect(rangeOption('Usage range', '6h').getAttribute('aria-checked')).toBe(
      'true',
    );
    expect(vi.mocked(queries.useSummary)).toHaveBeenLastCalledWith('6h');
    expect(
      vi.mocked(queries.useSubscriptionQuotaPoolHistory),
    ).toHaveBeenLastCalledWith(expect.objectContaining({ rangeSecs: 21600 }));

    // Choosing a preset updates the shared store and keeps the URL explicit.
    fireEvent.click(rangeOption('Usage range', '1h'));
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('1h');
    expect(routerMock.search).toEqual({ range: '1h' });
    expect(vi.mocked(queries.useSummary)).toHaveBeenLastCalledWith('1h');
  });

  it('lets an explicit URL range own the view over the shared preset', () => {
    mockResolvedKpiQueries();
    window.localStorage.setItem('cclb.timeRange', '7d');
    routerMock.search = { range: '1h' };
    render(<OverviewPage />);
    expect(rangeOption('Usage range', '1h').getAttribute('aria-checked')).toBe(
      'true',
    );
    expect(vi.mocked(queries.useSummary)).toHaveBeenLastCalledWith('1h');
    // Reading the URL range never writes the shared store back.
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('7d');
  });

  it('shows the latest-requests feed its own live tail status', () => {
    mockResolvedKpiQueries();
    vi.mocked(liveEvents.useLiveEventStream).mockReturnValue({
      error: null,
      eventsMap: new Map(),
      forceReconnect: vi.fn(),
      lastActivityAt: null,
      lastCursor: null,
      malformedFrameCount: 0,
      permanentFailure: false,
      permanentFailureSince: null,
      reconnectAttempts: 0,
      status: 'live',
      version: 0,
    });
    render(<OverviewPage />);
    const status = document.querySelector('[data-feed-status]');
    expect(status?.getAttribute('role')).toBe('status');
    expect(status?.getAttribute('data-feed-status')).toBe('live');
    expect(status?.textContent).toBe('Live');
  });

  const RETAINED_HISTORY = Array.from({ length: 500 }, (_, index) => ({
    duration_ms: 10,
    event_kind: 'messages' as const,
    model: 'test-model',
    request_id: `request-${500 - index}`,
    status: 200,
    ts: 500 - index,
  }));

  it('mounts only the newest 50 retained requests in the real table', () => {
    mockResolvedKpiQueries();
    mockRequestEventsFeed(RETAINED_HISTORY);
    render(<OverviewPage />);

    const table = screen
      .getByLabelText('View request request-500')
      .closest('table');
    if (table === null) throw new Error('Expected latest requests table');
    expect(
      Array.from(
        table.querySelectorAll<HTMLTableRowElement>(
          'tbody tr[aria-label^="View request "]',
        ),
        (row) => row.getAttribute('aria-label'),
      ),
    ).toEqual(
      RETAINED_HISTORY.slice(0, 50).map(
        (event) => `View request ${event.request_id}`,
      ),
    );
  });

  it('scrolls the newest requests up to the retained 500, then trims the oldest for live arrivals', () => {
    mockResolvedKpiQueries();
    const history = RETAINED_HISTORY;
    mockRequestEventsFeed(history);
    const { rerender } = render(<OverviewPage />, {
      wrapper: RowOnlyRequestEventsTable,
    });

    const table = screen
      .getByLabelText('View request request-500')
      .closest('table');
    if (table === null) throw new Error('Expected latest requests table');
    const rowIds = () =>
      Array.from(
        table.querySelectorAll<HTMLTableRowElement>(
          'tbody tr[aria-label^="View request "]',
        ),
        (row) => row.getAttribute('aria-label'),
      );
    const labels = (events: typeof history) =>
      events.map((event) => `View request ${event.request_id}`);
    // Scrolling reveals 50 more rows per pass; the feed stops at the 500-row
    // retention cap with no page controls.
    expect(rowIds()).toEqual(labels(history.slice(0, 50)));
    expect(
      screen.getByRole('link', { name: 'Open logs' }).getAttribute('href'),
    ).toBe('/logs');
    expect(
      screen.queryByRole('navigation', { name: 'Log pagination' }),
    ).toBeNull();

    act(() => intersectSentinel());
    expect(rowIds()).toEqual(labels(history.slice(0, 100)));
    for (let pass = 1; pass < 9; pass += 1) {
      act(() => intersectSentinel());
    }
    expect(rowIds()).toEqual(labels(history));
    // At the cap the sentinel never asks the backend for older pages.
    act(() => intersectSentinel());
    expect(rowIds()).toEqual(labels(history));
    expect(queries.recentEventsPageQueryOptions).not.toHaveBeenCalled();

    const liveMap: LiveEventMap = new Map([
      ['live-501', { phase: 'final', event: finalLiveEvent(501) }],
    ]);
    mockRequestEventsFeed(history, { liveEventsMap: liveMap, version: 1 });
    rerender(<OverviewPage />);

    // The cap still holds: the live arrival takes the head and pushes the
    // oldest retained row out.
    expect(rowIds()).toEqual([
      'View request live-501',
      ...labels(history.slice(0, 499)),
    ]);
  });

  it('charts zero traffic instead of collapsing the strip when the range has no requests', () => {
    mockResolvedKpiQueries();
    vi.mocked(queries.useSummary).mockReturnValue({
      data: {
        ...SUMMARY_FIXTURE,
        totals: { ...SUMMARY_FIXTURE.totals, request_count: 0 },
        sparkline: { buckets: [] },
      },
      isPending: false,
    } as never);

    render(<OverviewPage />);

    const strip = screen.getByTestId('overview-kpi-strip');
    expect(strip.textContent).not.toContain('No requests in the');
    expect(strip.querySelectorAll('[data-slot="kpi-tile"]')).toHaveLength(5);
    // Cost, latency and error rate have no value without requests.
    for (const chartId of ['cost', 'latency', 'error-rate']) {
      const value = screen
        .getByTestId(`overview-kpi-${chartId}`)
        .querySelector('[data-slot="value"]');
      expect(value?.textContent).toBe('—');
    }
  });

  it('reads a missing value on hover over zero-request buckets', () => {
    mockResolvedKpiQueries();
    // The API returns zero-filled buckets for a range without requests.
    vi.mocked(queries.useSummary).mockReturnValue({
      data: {
        ...SUMMARY_FIXTURE,
        totals: { ...SUMMARY_FIXTURE.totals, request_count: 0 },
        sparkline: {
          buckets: KPI_TIMESTAMPS.map((timestamp) =>
            usageBucket(timestamp, {}),
          ),
        },
      },
      isPending: false,
    } as never);

    render(<OverviewPage />);

    for (const [chartId, label] of [
      ['cost', 'Cost —'],
      ['latency', 'Avg latency —'],
      ['error-rate', 'Error rate —'],
    ] as const) {
      const chart = screen.getByTestId(`overview-kpi-chart-${chartId}`);
      fireEvent.mouseMove(chart, { clientX: 0, clientY: 0 });
      expect(tooltipRows(`overview-kpi-tooltip-${chartId}`)).toEqual([
        kpiTooltipTimestamp(KPI_TIMESTAMPS[0]),
        label,
      ]);
    }
  });

  it('requests only messages events and shows no other categories from mixed data', () => {
    mockResolvedKpiQueries();
    const historical = {
      duration_ms: 10,
      event_kind: 'messages' as const,
      model: 'historical-model',
      request_id: 'historical-1',
      status: 200,
      ts: 5,
    };
    const liveMap: LiveEventMap = new Map([
      ['live-1', { phase: 'final', event: finalLiveEvent(1) }],
    ]);
    mockRequestEventsFeed([historical], { liveEventsMap: liveMap, version: 4 });

    render(<OverviewPage />);

    expect(screen.getByLabelText('View request live-1')).toBeDefined();
    expect(screen.getByLabelText('View request historical-1')).toBeDefined();
    expect(screen.queryByLabelText('View request live-2')).toBeNull();
    expect(screen.queryByLabelText('View request live-3')).toBeNull();
    expect(screen.queryByLabelText('View request live-4')).toBeNull();
  });

  it('keeps live rows while the shared feed marks only new arrivals', () => {
    mockResolvedKpiQueries();
    const liveMap: LiveEventMap = new Map([
      ['live-1', { phase: 'final', event: finalLiveEvent(1) }],
    ]);
    mockRequestEventsFeed([], { liveEventsMap: liveMap, version: 1 });
    const { rerender } = render(<OverviewPage />);
    const initialChartRenderCount = rechartsMock.areaChartRenderCount;

    liveMap.set('live-2', {
      phase: 'final',
      event: finalLiveEvent(2),
    });
    mockRequestEventsFeed([], { liveEventsMap: liveMap, version: 2 });
    rerender(<OverviewPage />);

    expect(rechartsMock.areaChartRenderCount).toBe(initialChartRenderCount);
    expect(screen.getByLabelText('View request live-1')).toBeDefined();
    expect(screen.getByLabelText('View request live-2').className).toContain(
      'flash-in',
    );

    liveMap.set('live-1', {
      phase: 'final',
      event: { ...finalLiveEvent(1), status: 201 },
    });
    mockRequestEventsFeed([], { liveEventsMap: liveMap, version: 3 });
    rerender(<OverviewPage />);

    expect(
      screen.getByLabelText('View request live-1').className,
    ).not.toContain('flash-in');
    expect(
      screen.getByLabelText('View request live-2').className,
    ).not.toContain('flash-in');
  });
});

describe('Overview KPI details', () => {
  it('renders cache averages and synchronizes all KPI tooltips by bucket index', () => {
    mockResolvedKpiQueries();
    render(<OverviewPage />);

    // Tokens is the total of every token kind; cache miss is the range's
    // (fresh input + cache writes) / prompt tokens: 800 / 1,800.
    const tokensTile = screen.getByTestId('overview-kpi-tokens');
    // The tile reads compact (`2.0k`, same unit as the token tables); the
    // exact figure rides along for screen readers and hover.
    const tokensValue = tokensTile.querySelector(
      '[data-slot="value"] > span',
    ) as HTMLElement;
    expect(tokensValue.textContent).toContain('2.0k');
    expect(tokensValue.title).toBe('1,980 tokens');
    expect(tokensValue.textContent).toContain('1,980 tokens');
    expect(screen.getByTestId('overview-kpi-tokens-legend').textContent).toBe(
      'TotalCache miss 44.4%',
    );
    // The legend carries the cache-miss figure; no second line repeats it.
    expect(tokensTile.querySelector('[data-slot="sub"]')).toBeNull();
    expect(screen.queryAllByTestId(/^overview-kpi-tooltip-/)).toHaveLength(0);

    const requestChart = screen.getByTestId('overview-kpi-chart-request-rate');
    vi.spyOn(requestChart, 'getBoundingClientRect').mockReturnValue({
      bottom: 42,
      height: 32,
      left: 10,
      right: 210,
      top: 10,
      width: 200,
      x: 10,
      y: 10,
      toJSON: () => ({}),
    });
    fireEvent.mouseMove(requestChart, { clientX: -10, clientY: 26 });
    expect(tooltipRows('overview-kpi-tooltip-request-rate')).toEqual([
      kpiTooltipTimestamp(KPI_TIMESTAMPS[0]),
      'Req/s 2',
    ]);

    fireEvent.mouseMove(requestChart, { clientX: 230, clientY: 26 });
    expect(tooltipRows('overview-kpi-tooltip-request-rate')).toEqual([
      kpiTooltipTimestamp(KPI_TIMESTAMPS[2]),
      'Req/s 4',
    ]);

    fireEvent.mouseMove(requestChart, { clientX: 110, clientY: 26 });
    const tooltipTimestamp = kpiTooltipTimestamp(KPI_TIMESTAMPS[1]);
    const chartIds = [
      'request-rate',
      'tokens',
      'cost',
      'latency',
      'error-rate',
    ] as const;

    for (const chartId of chartIds) {
      expect(screen.getByTestId(`overview-kpi-${chartId}`)).toBeDefined();
      expect(screen.getByTestId(`overview-kpi-chart-${chartId}`)).toBeDefined();
    }
    expect(screen.queryAllByTestId(/^overview-kpi-tooltip-/)).toHaveLength(5);

    expect(tooltipRows('overview-kpi-tooltip-request-rate')).toEqual([
      tooltipTimestamp,
      'Req/s 3',
    ]);
    // Bucket 1: 300 + 100 + 100 + 400 tokens; (300 + 100) / 800 missed.
    expect(tooltipRows('overview-kpi-tooltip-tokens')).toEqual([
      tooltipTimestamp,
      '900 tokens',
      '50.0% cache miss',
    ]);
    expect(tooltipRows('overview-kpi-tooltip-cost')).toEqual([
      tooltipTimestamp,
      'Cost $2.50',
    ]);
    expect(tooltipRows('overview-kpi-tooltip-latency')).toEqual([
      tooltipTimestamp,
      'Avg latency 200ms',
    ]);
    expect(tooltipRows('overview-kpi-tooltip-error-rate')).toEqual([
      tooltipTimestamp,
      'Error rate 10.00%',
    ]);

    fireEvent.mouseLeave(requestChart);
    expect(screen.queryAllByTestId(/^overview-kpi-tooltip-/)).toHaveLength(0);
  });

  it('updates cache metrics when resolved query data changes', () => {
    mockResolvedKpiQueries();
    const { rerender } = render(<OverviewPage />);

    const legend = () =>
      screen.getByTestId('overview-kpi-tokens-legend').textContent;
    expect(legend()).toContain('Cache miss 44.4%');

    const requestChart = screen.getByTestId('overview-kpi-chart-request-rate');
    vi.spyOn(requestChart, 'getBoundingClientRect').mockReturnValue({
      bottom: 42,
      height: 32,
      left: 10,
      right: 210,
      top: 10,
      width: 200,
      x: 10,
      y: 10,
      toJSON: () => ({}),
    });
    fireEvent.mouseMove(requestChart, { clientX: 110, clientY: 26 });
    expect(tooltipRows('overview-kpi-tooltip-tokens')).toContain(
      '50.0% cache miss',
    );

    const updatedSummary: DashboardSummaryResponse = {
      ...SUMMARY_FIXTURE,
      totals: {
        ...SUMMARY_FIXTURE.totals,
        input_tokens: 300,
        cache_creation_input_tokens: 300,
        cache_read_input_tokens: 1_400,
      },
      sparkline: {
        buckets: SUMMARY_BUCKETS.map((bucket, index) => ({
          ...bucket,
          input_tokens: 100,
          cache_creation_input_tokens: 100,
          cache_read_input_tokens: index === 0 ? 200 : index === 1 ? 800 : 400,
        })),
      },
    };
    const updatedPrincipalUsage: DashboardUsageResponse = {
      ...PRINCIPAL_USAGE_FIXTURE,
      series: PRINCIPAL_USAGE_FIXTURE.series.map((series) => ({
        ...series,
        buckets: series.buckets.map((bucket, index) => ({
          ...bucket,
          input_tokens: index === 0 ? 50 : 400,
          cache_creation_input_tokens: index === 0 ? 50 : 100,
          cache_read_input_tokens: index === 0 ? 400 : 1_000,
        })),
      })),
    };
    vi.mocked(queries.useSummary).mockReturnValue({
      data: updatedSummary,
      isPending: false,
    } as never);
    vi.mocked(queries.useUsage).mockReturnValue({
      data: updatedPrincipalUsage,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    rerender(<OverviewPage />);

    // 600 / 2,000 over the range; bucket 1 is (100 + 100) / 1,000.
    expect(legend()).toContain('Cache miss 30.0%');
    expect(legend()).not.toContain('44.4%');
    expect(tooltipRows('overview-kpi-tooltip-tokens').slice(1)).toEqual([
      '1.1k tokens',
      '20.0% cache miss',
    ]);
  });

  it('renders dashes when cache ratios have a zero prompt denominator', () => {
    mockResolvedKpiQueries({ zeroPromptDenominator: true });
    render(<OverviewPage />);

    expect(
      screen.getByTestId('overview-kpi-tokens-legend').textContent,
    ).toContain('Cache miss —');

    const requestChart = screen.getByTestId('overview-kpi-chart-request-rate');
    vi.spyOn(requestChart, 'getBoundingClientRect').mockReturnValue({
      bottom: 42,
      height: 32,
      left: 10,
      right: 210,
      top: 10,
      width: 200,
      x: 10,
      y: 10,
      toJSON: () => ({}),
    });
    fireEvent.mouseMove(requestChart, { clientX: 110, clientY: 26 });

    expect(tooltipRows('overview-kpi-tooltip-tokens')).toEqual([
      kpiTooltipTimestamp(KPI_TIMESTAMPS[1]),
      '100 tokens',
      '— cache miss',
    ]);
  });
});

describe('Overview OAuth reconnect summary', () => {
  const oauthUpstream: Upstream = {
    id: 'oauth-1',
    name: 'OAuth Primary',
    kind: 'anthropic_oauth',
    enabled: true,
    spec_revision: 1,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  };

  it('warns instead of going silent when the OAuth status check fails', async () => {
    mockResolvedKpiQueries();
    vi.mocked(queries.useUpstreams).mockReturnValue({
      data: { upstreams: [oauthUpstream] },
      isPending: false,
      isPlaceholderData: false,
    } as never);

    render(<OverviewPage />);

    // jsdom cannot reach the status endpoint, so the real nudge query errors
    // and the summary must surface that rather than rendering nothing.
    expect(await screen.findByText('OAuth status check failed')).toBeDefined();
    expect(
      screen.getByTestId('overview-kpi-tokens-legend').textContent,
    ).toContain('Cache miss 44.4%');
  });
});

const COST_NOTE =
  'Unsplit / total-only (unlisted models, server tools, images, or legacy rows)';

const COMPLETE_PRINCIPAL: TopPrincipal = {
  cache_hit_ratio: 0.875,
  cost_components_micros: {
    input: 400_000,
    output: 300_000,
    cache_create_5m: 100_000,
    cache_create_1h: 100_000,
    cache_read: 100_000,
    cache_write_30m: 0,
    cache_write_12h: 0,
  },
  cost_micros: 1_000_000,
  id: 'principal-complete',
  name: 'Complete principal',
  requests: 12,
  share_pct: 62.5,
  tokens: 345,
};

/** $0.80 recorded, $0.60 of it attributed: the rest is a legacy remainder. */
const PARTIAL_PRINCIPAL: TopPrincipal = {
  ...COMPLETE_PRINCIPAL,
  cost_components_micros: {
    input: 200_000,
    output: 200_000,
    cache_create_5m: 0,
    cache_create_1h: 0,
    cache_read: 200_000,
    cache_write_30m: 0,
    cache_write_12h: 0,
  },
  cost_micros: 800_000,
  id: 'principal-partial',
  name: 'Partial principal',
};

const UNRECORDED_PRINCIPAL: TopPrincipal = {
  ...COMPLETE_PRINCIPAL,
  cost_components_micros: null,
  cost_micros: 500_000,
  id: 'principal-unrecorded',
  name: 'Unrecorded principal',
};

function costTrigger(name: string): HTMLButtonElement {
  return screen.getByRole<HTMLButtonElement>('button', {
    name: new RegExp(`^${name} cost .*, show breakdown$`),
  });
}

/** The cost bar's drawn segments as `color width` pairs, in paint order. */
function costBar(trigger: HTMLElement): string[] {
  return Array.from(
    trigger.querySelectorAll<HTMLElement>('[data-cell-bar] span'),
    (segment) => `${segment.style.backgroundColor} ${segment.style.width}`,
  );
}

function costTrackWidth(trigger: HTMLElement): string {
  return (
    trigger.querySelector<HTMLElement>('[data-cell-bar] > div')?.style.width ??
    ''
  );
}

/** Every figure the open breakdown shows, in order. */
function costDetailValues(): string[] {
  return Array.from(
    screen.getByTestId('top-principal-cost-details').querySelectorAll('span'),
    (span) => span.textContent ?? '',
  ).filter((text) => text.length > 0);
}

function renderPrincipals(principals: readonly TopPrincipal[]) {
  return render(
    <TopPrincipalsSection
      loading={false}
      principals={principals}
      rangeWords="last 24h"
    />,
  );
}

describe.each(['single-provider', 'multi-provider'] as const)(
  '%s principal usage row navigation',
  (surface) => {
    function renderRow() {
      if (surface === 'single-provider') {
        renderPrincipals([COMPLETE_PRINCIPAL]);
        return screen.getByTestId('top-principal-row');
      }
      render(
        <PrincipalProviderTable
          error={false}
          loading={false}
          providers={['anthropic', 'openai', 'gemini']}
          rows={[
            {
              id: COMPLETE_PRINCIPAL.id,
              name: COMPLETE_PRINCIPAL.name,
              providers: {
                anthropic: {
                  costMicros: 1_000_000,
                  cacheHitRatio: 0.87,
                  requests: 12,
                  tokens: 345,
                  promptTokens: 300,
                },
              },
              totalCostMicros: 1_000_000,
              totalRequests: 12,
              totalTokens: 345,
              totalCacheHitRatio: 0.87,
              sharePct: 100,
            },
          ]}
        />,
      );
      return screen.getByTestId('multi-provider-principal-row');
    }

    it('navigates to the principal detail when a non-name cell or row spacing is clicked', () => {
      const row = renderRow();
      const cells = within(row).getAllByRole('cell');
      for (const cell of cells.slice(1)) {
        fireEvent.click(cell);
        expect(routerMock.navigate).toHaveBeenLastCalledWith({
          to: '/principals',
          search: { selectedId: COMPLETE_PRINCIPAL.id },
        });
      }
      fireEvent.click(row);
      expect(routerMock.navigate).toHaveBeenCalledTimes(cells.length);
      expect(within(row).getByRole('link').getAttribute('href')).toBe(
        `/principals?selectedId=${COMPLETE_PRINCIPAL.id}`,
      );
    });

    it.each([{ metaKey: true }, { ctrlKey: true }, { button: 1 }])(
      'opens non-name cell navigation in a new tab for %j',
      (pointer) => {
        const row = renderRow();
        const cell = within(row).getAllByRole('cell').at(-1);
        if (!cell) throw new Error('Missing principal usage cell');
        const open = vi.spyOn(window, 'open').mockReturnValue(null);
        try {
          if ('button' in pointer) {
            fireEvent(
              cell,
              new MouseEvent('auxclick', {
                bubbles: true,
                cancelable: true,
                ...pointer,
              }),
            );
          } else {
            fireEvent.click(cell, pointer);
          }
          expect(open).toHaveBeenCalledWith(
            within(row).getByRole<HTMLAnchorElement>('link').href,
            '_blank',
            'noopener,noreferrer',
          );
          expect(routerMock.navigate).not.toHaveBeenCalled();
        } finally {
          open.mockRestore();
        }
      },
    );

    it('keeps text selection from navigating and leaves the name link as the tab stop', () => {
      const row = renderRow();
      const cell = within(row).getAllByRole('cell').at(-1);
      if (!cell) throw new Error('Missing principal usage cell');
      const selection = window.getSelection();
      if (!selection) throw new Error('Missing text selection');
      const range = document.createRange();
      range.selectNodeContents(cell);
      selection.addRange(range);
      try {
        fireEvent.click(cell);
        expect(routerMock.navigate).not.toHaveBeenCalled();
        expect(within(row).getByRole<HTMLAnchorElement>('link').tabIndex).toBe(
          0,
        );
        expect(row.tabIndex).toBe(-1);
      } finally {
        selection.removeAllRanges();
      }
    });
  },
);

describe('Top principal cost breakdown and cache hit', () => {
  it('reads requests, tokens, cache hit, cost and share in one row', () => {
    renderPrincipals([COMPLETE_PRINCIPAL]);

    const cells = within(screen.getByTestId('top-principal-row')).getAllByRole(
      'cell',
    );
    expect(within(cells[0]!).getByRole('link').textContent).toBe(
      'Complete principal',
    );
    expect(cells.slice(1).map((cell) => cell.textContent)).toEqual([
      '12',
      '345',
      '87%',
      '$1.00',
      '62.5%',
    ]);
  });

  it('keeps principal costs at two decimals while exposing exact micros', () => {
    renderPrincipals([
      {
        ...COMPLETE_PRINCIPAL,
        id: 'cost-zero',
        name: 'Zero cost',
        cost_micros: 0,
      },
      {
        ...COMPLETE_PRINCIPAL,
        id: 'cost-integer',
        name: 'Integer cost',
        cost_micros: 12_000_000,
      },
      {
        ...COMPLETE_PRINCIPAL,
        id: 'cost-fraction',
        name: 'Fraction cost',
        cost_micros: 12_340_000,
      },
      {
        ...UNRECORDED_PRINCIPAL,
        id: 'cost-subcent',
        name: 'Sub-cent cost',
        cost_micros: 1_234,
      },
      {
        ...COMPLETE_PRINCIPAL,
        id: 'cost-large',
        name: 'Large cost',
        cost_micros: 12_345_678_900_000,
      },
    ]);

    expect(costTrigger('Zero cost').textContent).toContain('$0.00');
    expect(costTrigger('Integer cost').textContent).toContain('$12.00');
    expect(costTrigger('Fraction cost').textContent).toContain('$12.34');
    expect(costTrigger('Sub-cent cost').textContent).toContain('$0.00');
    expect(costTrigger('Large cost').textContent).toContain('$12,345,678.90');
    expect(costTrigger('Sub-cent cost').getAttribute('aria-label')).toContain(
      '$0.001234',
    );

    fireEvent.click(costTrigger('Sub-cent cost'));
    expect(costDetailValues()).toEqual(['Total', '$0.001234']);
  });

  it('keeps compact token units aligned and categorically distinct', () => {
    renderPrincipals([
      {
        ...COMPLETE_PRINCIPAL,
        id: 'tokens-k',
        name: 'Tokens k',
        tokens: 1_000,
      },
      {
        ...COMPLETE_PRINCIPAL,
        id: 'tokens-m',
        name: 'Tokens M',
        tokens: 1_000_000,
      },
      {
        ...COMPLETE_PRINCIPAL,
        id: 'tokens-b',
        name: 'Tokens B',
        tokens: 1_000_000_000,
      },
    ]);

    const unitStyle = (name: string, unit: string) => {
      const row = screen
        .getByRole('link', { name })
        .closest<HTMLElement>('[data-testid="top-principal-row"]');
      if (!row) throw new Error(`Missing top principal row for ${name}`);
      const tokenCell = within(row).getAllByRole('cell')[2]!;
      return Array.from(tokenCell.querySelectorAll('span'))
        .find((span) => span.textContent === unit)
        ?.getAttribute('style');
    };

    expect(unitStyle('Tokens k', 'k')).toBeTruthy();
    expect(unitStyle('Tokens M', 'M')).toBeTruthy();
    expect(unitStyle('Tokens B', 'B')).toBeTruthy();
    const colors = [
      unitStyle('Tokens k', 'k'),
      unitStyle('Tokens M', 'M'),
      unitStyle('Tokens B', 'B'),
    ];
    expect(colors[0]).not.toBe(colors[1]);
    expect(colors[0]).not.toBe(colors[2]);
    expect(colors[1]).not.toBe(colors[2]);
  });

  it('draws the cost bar in the request table categories, order and colors', () => {
    renderPrincipals([COMPLETE_PRINCIPAL]);

    expect(costBar(costTrigger('Complete principal'))).toEqual([
      'var(--color-series-cache-read) 10%',
      'var(--color-series-cache-create-5m) 10%',
      'var(--color-series-cache-create-1h) 10%',
      'var(--color-series-input) 40%',
      'var(--color-series-output) 30%',
    ]);
  });

  it('scales relative cost bars to the highest active principal', () => {
    renderPrincipals([
      { ...COMPLETE_PRINCIPAL, name: 'Highest', cost_micros: 1_000_000 },
      {
        ...PARTIAL_PRINCIPAL,
        name: 'Half',
        cost_micros: 500_000,
        cost_components_micros: {
          ...PARTIAL_PRINCIPAL.cost_components_micros!,
          input: 100_000,
          output: 100_000,
          cache_read: 300_000,
        },
      },
      {
        ...UNRECORDED_PRINCIPAL,
        name: 'Zero',
        cost_micros: 0,
        cost_components_micros: {
          input: 0,
          output: 0,
          cache_create_5m: 0,
          cache_create_1h: 0,
          cache_read: 0,
          cache_write_30m: 0,
          cache_write_12h: 0,
        },
      },
    ]);

    expect(costTrackWidth(costTrigger('Highest'))).toBe('100%');
    expect(costTrackWidth(costTrigger('Half'))).toBe('50%');
    expect(costTrackWidth(costTrigger('Zero'))).toBe('');
    expect(costBar(costTrigger('Half'))).toEqual([
      'var(--color-series-cache-read) 60%',
      'var(--color-series-input) 20%',
      'var(--color-series-output) 20%',
    ]);

    fireEvent.click(screen.getByRole('button', { name: 'Requests' }));
    expect(costTrackWidth(costTrigger('Half'))).toBe('50%');
  });

  it('opens the exact breakdown from the keyboard', async () => {
    const user = userEvent.setup();
    renderPrincipals([COMPLETE_PRINCIPAL]);
    const trigger = costTrigger('Complete principal');

    expect(trigger.getAttribute('aria-label')).toBe(
      'Complete principal cost $1.0000, show breakdown',
    );
    expect(screen.queryByTestId('top-principal-cost-details')).toBeNull();
    trigger.focus();
    await user.keyboard('{Enter}');

    expect(costDetailValues()).toEqual([
      'Cache read',
      '$0.1000',
      '10%',
      'Cache create 5m',
      '$0.1000',
      '10%',
      'Cache create 1h',
      '$0.1000',
      '10%',
      'Input',
      '$0.4000',
      '40%',
      'Output',
      '$0.3000',
      '30%',
      'Total',
      '$1.0000',
    ]);
  });

  it('opens the same breakdown after the hover delay', () => {
    vi.useFakeTimers();
    try {
      renderPrincipals([COMPLETE_PRINCIPAL]);
      const trigger = costTrigger('Complete principal');
      fireEvent.mouseEnter(trigger);
      fireEvent.mouseMove(trigger);

      act(() => vi.advanceTimersByTime(199));
      expect(screen.queryByTestId('top-principal-cost-details')).toBeNull();

      act(() => vi.advanceTimersByTime(1));
      expect(costDetailValues()).toContain('Cache create 5m');
      expect(costDetailValues()).toContain('$1.0000');
    } finally {
      vi.useRealTimers();
    }
  });

  it('draws and lists an unattributed remainder when the total outruns the categories', () => {
    renderPrincipals([PARTIAL_PRINCIPAL]);
    const trigger = costTrigger('Partial principal');

    expect(costBar(trigger)).toEqual([
      'var(--color-series-cache-read) 25%',
      'var(--color-series-input) 25%',
      'var(--color-series-output) 25%',
      'var(--color-neutral) 25%',
    ]);
    fireEvent.click(trigger);
    expect(costDetailValues()).toEqual([
      'Cache read',
      '$0.2000',
      '25%',
      'Input',
      '$0.2000',
      '25%',
      'Output',
      '$0.2000',
      '25%',
      'Unsplit / total-only',
      '$0.2000',
      '25%',
      'Total',
      '$0.8000',
    ]);
  });

  it('leaves bare track and says so when no category cost was recorded', () => {
    renderPrincipals([UNRECORDED_PRINCIPAL]);
    const trigger = costTrigger('Unrecorded principal');

    expect(costBar(trigger)).toEqual([]);
    fireEvent.click(trigger);
    expect(screen.getByText(COST_NOTE)).toBeDefined();
    expect(costDetailValues()).toEqual(['Total', '$0.5000']);
  });

  it('rounds the cache hit down and shows a dash without prompt tokens', () => {
    renderPrincipals([
      { ...COMPLETE_PRINCIPAL, cache_hit_ratio: 0.999 },
      {
        ...PARTIAL_PRINCIPAL,
        cache_hit_ratio: null,
      },
    ]);
    const [cached, uncached] = screen.getAllByTestId('top-principal-row');

    // A partial hit never reads as a full one.
    expect(within(cached!).getAllByRole('cell')[3]!.textContent).toBe('99%');
    expect(within(uncached!).getAllByRole('cell')[3]!.textContent).toBe(
      '—No prompt tokens',
    );
    // Phones fold the figure into the name cell's second line.
    expect(
      cached!.querySelector('[data-slot="principal-cache-hit"]')!.textContent,
    ).toBe('99% cache hit');
    expect(
      uncached!.querySelector('[data-slot="principal-cache-hit"]')!.textContent,
    ).toBe('No prompt tokens');
  });

  it('sorts by cache hit with principals that sent no prompt tokens last either way', () => {
    renderPrincipals([
      { ...COMPLETE_PRINCIPAL, id: 'a', name: 'Low', cache_hit_ratio: 0.2 },
      { ...COMPLETE_PRINCIPAL, id: 'b', name: 'None', cache_hit_ratio: null },

      { ...COMPLETE_PRINCIPAL, id: 'c', name: 'High', cache_hit_ratio: 0.9 },
    ]);
    const order = () =>
      screen
        .getAllByTestId('top-principal-row')
        .map((row) => within(row).getByRole('link').textContent);
    const header = () =>
      screen.getByRole('button', { name: 'Cache hit' }).closest('th')!;

    fireEvent.click(screen.getByRole('button', { name: 'Cache hit' }));
    expect(header().getAttribute('aria-sort')).toBe('descending');
    expect(order()).toEqual(['High', 'Low', 'None']);

    fireEvent.click(screen.getByRole('button', { name: 'Cache hit' }));
    expect(header().getAttribute('aria-sort')).toBe('ascending');
    expect(order()).toEqual(['Low', 'High', 'None']);
  });

  it('aggregates bucket components and prompt tokens and follows refreshed usage data', () => {
    mockResolvedKpiQueries();
    const { rerender } = render(<OverviewPage />);
    const row = screen.getByTestId('top-principal-row');

    // Cache read 2,000 of 2,400 prompt tokens over the two buckets.
    expect(within(row).getAllByRole('cell')[3]!.textContent).toBe('83%');
    // $1.00 of the window's $3.00 carries components; the pre-upgrade bucket's
    // $2.00 stays unattributed instead of being spread over the categories.
    fireEvent.click(costTrigger('Principal Alpha'));
    expect(costDetailValues()).toEqual([
      'Cache read',
      '$0.1500',
      '5%',
      'Cache create 5m',
      '$0.1500',
      '5%',
      'Input',
      '$0.3000',
      '10%',
      'Output',
      '$0.4000',
      '13%',
      'Unsplit / total-only',
      '$2.0000',
      '67%',
      'Total',
      '$3.0000',
    ]);
    // 1,100 + 1,500 tokens over the two buckets.
    expect(row.textContent).toContain('2.6k');

    // Same window, same total, same tokens: only the recorded split moves.
    const refreshed: DashboardUsageResponse = {
      ...PRINCIPAL_USAGE_FIXTURE,
      series: PRINCIPAL_USAGE_FIXTURE.series.map((series) => ({
        ...series,
        buckets: series.buckets.map((bucket, index) =>
          index === 0
            ? {
                ...bucket,
                cost_input_micros: 500_000,
                cost_output_micros: 300_000,
                cost_cache_creation_5m_micros: 100_000,
                cost_cache_creation_1h_micros: 100_000,
                cost_cache_read_micros: 0,
              }
            : bucket,
        ),
      })),
    };
    vi.mocked(queries.useUsage).mockReturnValue({
      data: refreshed,
      isPending: false,
      isPlaceholderData: false,
    } as never);

    rerender(<OverviewPage />);

    // The breakdown was never closed or re-opened: it re-rendered in place.
    expect(costDetailValues()).toEqual([
      'Cache create 5m',
      '$0.1000',
      '3%',
      'Cache create 1h',
      '$0.1000',
      '3%',
      'Input',
      '$0.5000',
      '17%',
      'Output',
      '$0.3000',
      '10%',
      'Unsplit / total-only',
      '$2.0000',
      '67%',
      'Total',
      '$3.0000',
    ]);
    expect(screen.getByTestId('top-principal-row').textContent).toContain(
      '2.6k',
    );
  });
});

describe('Overview list-price completeness', () => {
  it.each([
    ['legacy all-zero/native omitted', {}, '—', 'Price unknown'],
    [
      'legacy plus unpriced',
      { request_count: 2, unpriced_request_count: 1 },
      '—',
      'Price unknown',
    ],
    [
      'legacy plus auxiliary',
      { request_count: 2, unmetered_request_count: 1 },
      '—',
      'Price unknown',
    ],
    [
      'legacy plus priced zero',
      { request_count: 2, priced_request_count: 1 },
      '$0.00+',
      'Partly priced',
    ],
    [
      'positive legacy',
      { virtual_cost_micros: 2_500_000 },
      '$2.50+',
      'Partly priced',
    ],
  ] as const)(
    'keeps %s honest across the KPI, chart and principal',
    (_name, overrides, figure, caption) => {
      mockResolvedKpiQueries();
      const bucket = usageBucket(KPI_TIMESTAMPS[0], {
        request_count: 1,
        priced_request_count: 0,
        unpriced_request_count: 0,
        unmetered_request_count: 0,
        ...overrides,
      });
      vi.mocked(queries.useSummary).mockReturnValue(
        successQuery<DashboardSummaryResponse>({
          ...SUMMARY_FIXTURE,
          totals: {
            ...SUMMARY_FIXTURE.totals,
            ...bucket,
            pricing_completeness: undefined,
          },
          sparkline: { buckets: [bucket] },
        }),
      );
      vi.mocked(queries.useUsage).mockReturnValue(
        usageResult([{ key: 'principal-alpha', buckets: [bucket] }]),
      );
      render(<OverviewPage />);
      const tile = screen.getByTestId('overview-kpi-cost');
      expect(tile.textContent).toContain(figure);
      expect(tile.textContent).toContain(caption);
      expect(costTrigger('Principal Alpha').textContent).toBe(figure);
      expect(
        screen.getByRole('columnheader', { name: 'Known-cost share' }),
      ).toBeDefined();
      fireEvent.mouseMove(screen.getByTestId('overview-kpi-chart-cost'), {
        clientX: 0,
      });
      expect(
        screen.getByTestId('overview-kpi-tooltip-cost').textContent,
      ).toContain(caption);
      if (figure === '—') {
        expect(tile.textContent).not.toContain('$0.00');
        expect(
          screen.getByTestId('top-principal-row').lastElementChild?.textContent,
        ).toBe('—');
      }
    },
  );
  it.each([
    ['unpriced', 'List price unavailable'],
    ['unknown', 'Price unknown'],
  ] as const)(
    'keeps %s costs unavailable in the KPI, hover and principal ranking',
    (state, caption) => {
      mockResolvedKpiQueries();
      const pricing = {
        pricing_completeness: state,
        priced_request_count: 0,
        unpriced_request_count: state === 'unpriced' ? 1 : 0,
        unmetered_request_count: 0,
      };
      const bucket = usageBucket(KPI_TIMESTAMPS[0], {
        ...pricing,
        request_count: 1,
        input_tokens: 100,
      });
      vi.mocked(queries.useSummary).mockReturnValue(
        successQuery<DashboardSummaryResponse>({
          ...SUMMARY_FIXTURE,
          totals: {
            ...SUMMARY_FIXTURE.totals,
            ...pricing,
            request_count: 1,
            virtual_cost_micros: 0,
          },
          sparkline: { buckets: [bucket] },
        }),
      );
      vi.mocked(queries.useUsage).mockReturnValue(
        usageResult([{ key: 'principal-alpha', buckets: [bucket] }]),
      );
      render(<OverviewPage />);
      const tile = screen.getByTestId('overview-kpi-cost');
      expect(tile.textContent).toContain(caption);
      expect(within(tile).getByTitle(caption).textContent).toContain('—');
      expect(tile.textContent).not.toContain('$0.00');
      fireEvent.mouseMove(screen.getByTestId('overview-kpi-chart-cost'), {
        clientX: 0,
      });
      expect(
        screen.getByTestId('overview-kpi-tooltip-cost').textContent,
      ).toContain(caption);
      const row = screen.getByTestId('top-principal-row');
      expect(row.textContent).not.toContain('$0.00');
      expect(row.textContent).not.toContain('0.0%');
      fireEvent.click(costTrigger('Principal Alpha'));
      const popover = screen.getByTestId('top-principal-cost-details');
      expect(popover.textContent).toContain(`${caption} for this window`);
      expect(popover.textContent).not.toContain('Total');
      expect(popover.textContent).not.toContain('$0.0000');
    },
  );

  it.each([2_500_000, 9_000_000_000_000_000])(
    'qualifies partial totals and cost hover at %d micros without losing the suffix',
    (amount) => {
      mockResolvedKpiQueries();
      const pricing = {
        pricing_completeness: 'partial' as const,
        priced_request_count: 1,
        unpriced_request_count: 1,
        unmetered_request_count: 0,
      };
      const bucket = usageBucket(KPI_TIMESTAMPS[0], {
        ...pricing,
        request_count: 2,
        virtual_cost_micros: amount,
        input_tokens: 100,
      });
      vi.mocked(queries.useSummary).mockReturnValue(
        successQuery<DashboardSummaryResponse>({
          ...SUMMARY_FIXTURE,
          totals: { ...SUMMARY_FIXTURE.totals, ...bucket },
          sparkline: { buckets: [bucket] },
        }),
      );
      render(<OverviewPage />);
      const tile = screen.getByTestId('overview-kpi-cost');
      const value = `$${(amount / 1_000_000).toFixed(2)}`;
      const exact = `${value} (1 unpriced)`;
      expect(tile.textContent).toContain(`${value}+`);
      const figure = within(tile).getByTitle(exact);
      expect(figure.getAttribute('title')).toBe(exact);
      expect(within(figure).getByText(value, { exact: true }).className).toBe(
        'min-w-0 truncate',
      );
      expect(within(figure).getByText('+', { exact: true }).className).toBe(
        'shrink-0',
      );
      expect(within(figure).getByText(`(${exact})`).className).toBe('sr-only');
      expect(within(tile).getByText('1 unpriced').className).toBe(
        'text-caption text-text-faint',
      );
      fireEvent.mouseMove(screen.getByTestId('overview-kpi-chart-cost'), {
        clientX: 0,
      });
      expect(
        screen.getByTestId('overview-kpi-tooltip-cost').textContent,
      ).toContain(`Cost ${exact}`);
    },
  );

  it('keeps known-zero and unmetered totals distinct from no traffic', () => {
    mockResolvedKpiQueries();
    for (const state of ['known_zero', 'unmetered'] as const) {
      vi.mocked(queries.useSummary).mockReturnValue(
        successQuery<DashboardSummaryResponse>({
          ...SUMMARY_FIXTURE,
          totals: {
            ...SUMMARY_FIXTURE.totals,
            request_count: 1,
            virtual_cost_micros: 0,
            pricing_completeness: state,
          },
        }),
      );
      const view = render(<OverviewPage />);
      expect(screen.getByTestId('overview-kpi-cost').textContent).toContain(
        '$0.00',
      );
      expect(screen.getByTestId('overview-kpi-cost').textContent).not.toContain(
        'List price unavailable',
      );
      view.unmount();
    }
    vi.mocked(queries.useSummary).mockReturnValue(
      successQuery<DashboardSummaryResponse>({
        ...SUMMARY_FIXTURE,
        totals: {
          ...SUMMARY_FIXTURE.totals,
          request_count: 0,
          virtual_cost_micros: 0,
        },
      }),
    );
    render(<OverviewPage />);
    expect(screen.getByTestId('overview-kpi-strip').textContent).not.toContain(
      'No requests in the',
    );
  });

  it('sorts unknown principal amounts last both ways and keeps zero labels honest', () => {
    renderPrincipals([
      {
        ...COMPLETE_PRINCIPAL,
        id: 'unknown',
        name: 'Unknown',
        pricing_completeness: 'unknown',
        cost_micros: 0,
        share_pct: null,
      },
      {
        ...COMPLETE_PRINCIPAL,
        id: 'unpriced',
        name: 'Unpriced',
        pricing_completeness: 'unpriced',
        cost_micros: 0,
        share_pct: null,
      },
      {
        ...COMPLETE_PRINCIPAL,
        id: 'zero',
        name: 'Zero',
        pricing_completeness: 'known_zero',
        cost_micros: 0,
      },
      {
        ...COMPLETE_PRINCIPAL,
        id: 'partial',
        name: 'Partial',
        pricing_completeness: 'partial',
        request_count: 2,
        priced_request_count: 1,
        unpriced_request_count: 1,
        unmetered_request_count: 0,
        cost_micros: 1_000_000,
      },
    ]);
    const names = () =>
      screen
        .getAllByTestId('top-principal-row')
        .map((row) => within(row).getByRole('link').textContent);
    expect(names()).toEqual(['Partial', 'Zero', 'Unknown', 'Unpriced']);
    expect(costTrigger('Zero').getAttribute('aria-label')).toContain('$0.0000');
    expect(costTrigger('Zero').getAttribute('aria-label')).not.toContain(
      'No list price',
    );
    expect(costTrigger('Partial').textContent).toContain('$1.00+');
    expect(costTrigger('Partial').getAttribute('aria-label')).toContain(
      '1 unpriced',
    );
    fireEvent.click(screen.getByRole('button', { name: /^Cost$/ }));
    expect(names()).toEqual(['Zero', 'Partial', 'Unknown', 'Unpriced']);
  });

  it.each([undefined, 'known_zero', 'unmetered'] as const)(
    'keeps %s zero principal costs determinate',
    (pricing_completeness) => {
      renderPrincipals([
        {
          ...COMPLETE_PRINCIPAL,
          name: 'Zero principal',
          cost_micros: 0,
          pricing_completeness,
        },
      ]);
      const trigger = costTrigger('Zero principal');
      expect(trigger.textContent).toContain('$0.00');
      expect(trigger.getAttribute('aria-label')).toContain('$0.0000');
      expect(trigger.getAttribute('aria-label')).not.toContain('No list price');
    },
  );

  it('uses only determinate costs for principal shares', () => {
    mockResolvedKpiQueries();
    vi.mocked(queries.useUsage).mockReturnValue(
      usageResult([
        {
          key: 'principal-alpha',
          buckets: [
            usageBucket(KPI_TIMESTAMPS[0], {
              request_count: 2,
              priced_request_count: 1,
              unpriced_request_count: 1,
              unmetered_request_count: 0,
              virtual_cost_micros: 1_000_000,
            }),
          ],
        },
        {
          key: 'unpriced',
          buckets: [
            usageBucket(KPI_TIMESTAMPS[0], {
              request_count: 1,
              priced_request_count: 0,
              unpriced_request_count: 1,
              unmetered_request_count: 0,
            }),
          ],
        },
      ]),
    );
    render(<OverviewPage />);
    const rows = screen.getAllByTestId('top-principal-row');
    expect(rows[0].textContent).toContain('100.0%');
    expect(rows[1].lastElementChild?.textContent).toBe('—');
  });
});
