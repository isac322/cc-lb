// The real Overview and provider pages, router and queries over the fake admin
// server of `upstreamsPage`.
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  type AnyRoute,
  type AnyRouter,
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router';
import { render } from '@testing-library/react';
import { vi } from 'vitest';
import { Route as OverviewRoute } from '../../routes/index';
import { Route as ProviderRoute } from '../../routes/providers.$provider';
import type {
  AuthSession,
  DashboardSummaryResponse,
  PoolHistoryCurrent,
  PoolHistoryResponse,
  PoolHistoryWindowResponse,
  UsageBucket,
} from '../api';
import { AuthSessionProvider } from '../authSession';
import { UpstreamStatesProvider } from '../hooks/useUpstreamStates';
import type { ProviderFamily } from '../providers';
import { sessionWith } from './sessionPolicy';
import {
  type Answer,
  DAY,
  type FakeServer,
  fakeServer,
  HOUR,
  nowSecs,
} from './upstreamsPage';

export function bucket(overrides: Partial<UsageBucket> = {}): UsageBucket {
  const requests = overrides.request_count ?? 0;
  return {
    bucket_start_unix_secs: nowSecs() - HOUR,
    request_count: requests,
    input_tokens: 0,
    output_tokens: 0,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
    error_count: 0,
    virtual_cost_micros: 0,
    latency_ms_sum: 0,
    latency_count: 0,
    priced_request_count: requests,
    unpriced_request_count: 0,
    unmetered_request_count: 0,
    ...overrides,
  };
}

export function summary(
  totals: Partial<DashboardSummaryResponse['totals']> = {},
  buckets: UsageBucket[] = [],
): DashboardSummaryResponse {
  return {
    range: '7d',
    step: 'hour',
    window_start_unix_secs: nowSecs() - 7 * DAY,
    window_end_unix_secs: nowSecs(),
    totals: {
      request_count: 0,
      input_tokens: 0,
      output_tokens: 0,
      cache_creation_input_tokens: 0,
      cache_read_input_tokens: 0,
      error_count: 0,
      error_rate: 0,
      virtual_cost_micros: 0,
      avg_latency_ms: 0,
      pricing_completeness: 'priced',
      ...totals,
    },
    sparkline: { buckets },
    observed: true,
  };
}

export function poolWindow(
  window: string,
  usedPct: number | null,
  current: Partial<PoolHistoryCurrent> = {},
): PoolHistoryWindowResponse {
  return {
    window,
    latest: null,
    current: {
      snapshot_at_unix_secs: nowSecs(),
      utilization: usedPct === null ? null : usedPct / 100,
      utilization_percent: usedPct,
      contributing_upstreams: usedPct === null ? 0 : 1,
      eligible_upstreams: 1,
      stale_upstreams: 0,
      max_observed_at_unix_millis: Date.now(),
      pool_pace_fraction: 0.5,
      next_reset_unix_secs: nowSecs() + 2 * HOUR + 30,
      ...current,
    },
    series: [],
  };
}

export function pool(
  windows: PoolHistoryWindowResponse[],
  overrides: Partial<PoolHistoryResponse> = {},
): PoolHistoryResponse {
  return {
    now_unix_secs: nowSecs(),
    range_secs: 7 * DAY,
    weighting: 'equal',
    windows,
    ...overrides,
  };
}

/** Usage of one provider by principal id. */
export type PrincipalUse = Record<string, Partial<UsageBucket>>;

export interface OverviewServer extends FakeServer {
  pools: Partial<Record<ProviderFamily, PoolHistoryResponse | Answer>>;
  summary: DashboardSummaryResponse;
  /** A number is the status the provider's part failed with. */
  use: Partial<Record<ProviderFamily, PrincipalUse | number>>;
  /** Spend by upstream name. */
  spend: Record<string, Partial<UsageBucket>>;
  /** Principal id to name. */
  principals: Record<string, string>;
}

function usage(groupBy: string, series: PrincipalUse) {
  return {
    range: '7d',
    step: 'hour',
    group_by: groupBy,
    window_start_unix_secs: nowSecs() - 7 * DAY,
    window_end_unix_secs: nowSecs(),
    observed: true,
    series: Object.entries(series).map(([key, value]) => ({
      key,
      buckets: [bucket(value)],
    })),
  };
}

export function overviewServer(
  init: Partial<OverviewServer> = {},
): OverviewServer {
  const { replies, ...rest } = init;
  const server = fakeServer({
    pools: {},
    summary: summary(),
    use: {},
    spend: {},
    principals: {},
    ...rest,
  } as Partial<FakeServer>) as OverviewServer;
  server.replies = {
    'dashboard/summary': () => server.summary,
    'dashboard/usage': (_request: Request, url: URL) => {
      const { searchParams } = url;
      if (searchParams.get('by_provider') !== 'true') {
        return usage('upstream', server.spend);
      }
      const asked = (searchParams.get('providers') ?? '').split(',');
      return {
        providers: Object.fromEntries(
          asked.map((provider) => {
            const use = server.use[provider as ProviderFamily] ?? {};
            return [
              provider,
              typeof use === 'number'
                ? { status: use, error: 'failed' }
                : { data: usage('principal', use) },
            ];
          }),
        ),
      };
    },
    'subscription-quotas/pool-history': (_request: Request, url: URL) =>
      server.pools[url.searchParams.get('provider') as ProviderFamily] ??
      pool([]),
    'upstreams/limit-resets': () => ({ upstreams: [] }),
    principals: () => ({
      principals: Object.entries(server.principals).map(([id, name]) => ({
        id,
        name,
        kind: 'human',
        enabled: true,
        revision: 1,
        allowed_models: [],
        allowed_upstreams: [],
        default_limits: [],
      })),
    }),
    ...replies,
  };
  return server;
}

/** The queries sent to `path`, oldest first. */
export const asked = (server: FakeServer, path: string): URLSearchParams[] =>
  server.requests
    .filter((request) => request.path === path)
    .map(({ url }) => url.searchParams);

/** Renders `path`; `permissions` enforces a role. */
export async function renderOverview(
  path = '/',
  { permissions }: { permissions?: string[] } = {},
) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const session = permissions
    ? sessionWith(permissions)
    : ({ ...sessionWith([]), mode: 'off' } satisfies AuthSession);
  const root = createRootRoute({
    component: () => (
      <UpstreamStatesProvider>
        <Outlet />
      </UpstreamStatesProvider>
    ),
  });
  const own = [
    OverviewRoute.update({
      id: '/',
      path: '/',
      getParentRoute: () => root,
    } as never),
    ProviderRoute.update({
      id: '/providers/$provider',
      path: '/providers/$provider',
      getParentRoute: () => root,
    } as never),
  ];
  const others = ['/principals', '/upstreams', '/logs', '/connect'].map(
    (other) => createRoute({ getParentRoute: () => root, path: other }),
  );
  const router = createRouter({
    routeTree: root.addChildren([
      ...own,
      ...others,
    ] as never) as unknown as AnyRoute,
    history: createMemoryHistory({ initialEntries: [path] }),
  });
  await router.load();
  const view = render(
    <QueryClientProvider client={client}>
      <AuthSessionProvider session={session} refreshSession={vi.fn()}>
        <RouterProvider router={router as never} />
      </AuthSessionProvider>
    </QueryClientProvider>,
  );
  return { ...view, router: router as AnyRouter, client };
}
