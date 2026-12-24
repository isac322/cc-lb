// The real Upstreams page, router and queries over a fake admin server. Tests
// state what the server answers and read what the operator sees.
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router';
import { render } from '@testing-library/react';
import { vi } from 'vitest';
import { Route } from '../../routes/upstreams';
import type {
  AuthSession,
  LatestResponse,
  QuotaSnapshot,
  Upstream,
  UpstreamKeyUsageResponse,
  UpstreamOAuthStatusResponse,
} from '../api';
import { AuthSessionProvider } from '../authSession';
import { UpstreamStatesProvider } from '../hooks/useUpstreamStates';
import { isOAuthUpstreamKind } from '../providers';
import { ENROLLED_SESSION_POLICY } from './sessionPolicy';

export const HOUR = 3_600;
export const DAY = 24 * HOUR;
export const nowSecs = () => Math.floor(Date.now() / 1000);

/** A turned-on upstream that serves; subscriptions renew themselves. */
export function upstreamOf(
  kind: Upstream['kind'],
  name: string,
  overrides: Partial<Upstream> = {},
): Upstream {
  const oauth = isOAuthUpstreamKind(kind);
  return {
    id: `id-${name}`,
    name,
    kind,
    enabled: true,
    spec_revision: 1,
    base_url: null,
    credential_mode: oauth ? 'oauth' : 'stored_secret',
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
    ...(oauth
      ? {
          oauth_reconnect: {
            status: 'active',
            has_credentials: true,
            can_refresh: true,
            mode: 'refreshing',
            expires_at_unix_secs: nowSecs() + 8 * HOUR,
            refresh_token_present: true,
            refresh_token_expires_at_unix_secs: nowSecs() + 30 * DAY,
          },
        }
      : {
          api_key_access: {
            verified: true,
            checked_at_unix_secs: nowSecs() - HOUR,
            key_class: 'org_scoped',
            key_type: 'service_account',
            inference: 'ok',
            workspace: { mode: 'selected', id: 'wrkspc_01', name: 'Main' },
            workspace_list: 'ok',
            usage_report: 'ok',
            last_error: null,
          },
        }),
    ...overrides,
  } as Upstream;
}

/** A fresh reading of one limit, resetting in two hours unless told. */
export function reading(
  window: QuotaSnapshot['window'],
  usedPct: number | null,
  overrides: Partial<QuotaSnapshot> = {},
): QuotaSnapshot {
  return {
    window,
    state: usedPct === null ? 'unobserved' : 'fresh',
    source: 'api',
    utilization: usedPct === null ? null : usedPct / 100,
    status: 'allowed',
    resets_at_unix_secs: usedPct === null ? null : nowSecs() + 2 * HOUR,
    surpassed_threshold: null,
    representative_claim: null,
    disabled_reason: null,
    extra_usage_enabled: null,
    extra_usage_monthly_limit: null,
    extra_usage_used_credits: null,
    observed_at_unix_millis: usedPct === null ? null : Date.now() - 1_000,
    age_secs: usedPct === null ? null : 1,
    ...overrides,
  } as QuotaSnapshot;
}

export function keyUsage(
  overrides: Partial<UpstreamKeyUsageResponse> = {},
): UpstreamKeyUsageResponse {
  return {
    range: '7d',
    step: 'hour',
    group_by: 'model',
    window_start_unix_secs: nowSecs() - 7 * DAY,
    window_end_unix_secs: nowSecs(),
    series: [],
    observed: true,
    source: 'real',
    attribution: 'api_key',
    attribution_workspace_id: null,
    stale: false,
    last_reported_unix_secs: nowSecs(),
    totals: { cost_usd_micros: 0, cost_is_estimate: true },
    fix: null,
    month: {
      start_unix_secs: Date.UTC(2026, 9, 1) / 1000,
      end_unix_secs: Date.UTC(2026, 10, 1) / 1000,
      tokens: 1_200,
      cost_usd_micros: 40_000,
      billing_stop: null,
    },
    ...overrides,
  } as UpstreamKeyUsageResponse;
}

/** An HTTP answer other than 200 with a body. */
export class Answer {
  constructor(
    readonly status: number,
    readonly body: unknown = {},
  ) {}
}

type Reply = unknown | ((request: Request, url: URL) => unknown);

export interface FakeServer {
  upstreams: Upstream[];
  /** Limit readings by upstream name. */
  latest: Record<string, QuotaSnapshot[]>;
  /** Fields next to `windows` in a latest answer, by upstream name. */
  latestExtra: Record<string, object>;
  /** Answers by path under /admin/v1, optionally after "POST ". Wins over defaults. */
  replies: Record<string, Reply>;
  requests: { method: string; path: string; url: URL; body: unknown }[];
}

/** Installs a fake admin server as `fetch`. */
export function fakeServer(init: Partial<FakeServer> = {}): FakeServer {
  const server: FakeServer = {
    upstreams: [],
    latest: {},
    latestExtra: {},
    replies: {},
    requests: [],
    ...init,
  };
  const defaults = (path: string): unknown => {
    const byId = path.match(/^upstreams\/([^/]+)\/(.+)$/);
    const upstream = server.upstreams.find(({ id }) => id === byId?.[1]);
    if (byId && !upstream) return new Answer(404, { error: 'not_found' });
    switch (byId ? byId[2] : path) {
      case 'upstreams':
        return { upstreams: server.upstreams };
      case 'status':
        return {
          version: '1.0.0',
          git_sha: 'abc',
          uptime_secs: 1,
          build: { rust_version: '1', profile: 'release', target: 'test' },
          generation: 1,
          upstreams: server.upstreams.map(({ id, name, enabled, status }) => ({
            id,
            name,
            status: enabled ? 'active' : 'disabled',
            last_apply_at_unix_secs: null,
            last_apply_error: status.last_apply_error,
          })),
        };
      case 'upstreams/catalog':
        return {
          providers: [],
          wif_runtime: { enabled: false, identities: [] },
        };
      case 'subscription-quotas/latest':
        return {
          now_unix_secs: nowSecs(),
          max_staleness_secs: 1_800,
          upstreams: Object.entries(server.latest).map(([name, windows]) => ({
            upstream_id: `id-${name}`,
            upstream_name: name,
            windows,
            ...server.latestExtra[name],
          })),
        } satisfies LatestResponse;
      case 'subscription-quotas/series':
        return {
          since_unix_secs: nowSecs() - 7 * DAY,
          until_unix_secs: nowSecs(),
          bucket_secs: 1_800,
          series: [],
        };
      case 'subscription-quotas/credit-history':
        return { upstreams: [] };
      case 'dashboard/usage':
        return { range: '7d', step: 'hour', group_by: 'upstream', series: [] };
      case 'principals':
        return { principals: [] };
      case 'events/recent':
        return { events: [], next_cursor: null };
      case 'usage':
        return keyUsage();
      case 'oauth/status':
        return {
          upstream_id: upstream?.id,
          kind: upstream?.kind,
          scopes: ['user:inference'],
          ...upstream?.oauth_reconnect,
        } as UpstreamOAuthStatusResponse;
      default:
        return new Answer(404, { error: 'not_found' });
    }
  };
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = new Request(new URL(String(input), 'http://cc-lb.test'), {
        ...init,
        signal: undefined,
      });
      const url = new URL(request.url);
      const path = url.pathname.replace('/admin/v1/', '');
      const text = await request.clone().text();
      server.requests.push({
        method: request.method,
        path,
        url,
        body: text ? JSON.parse(text) : undefined,
      });
      const key = request.method === 'GET' ? path : `${request.method} ${path}`;
      let reply: unknown = server.replies[key];
      if (typeof reply === 'function') reply = await reply(request, url);
      reply ??=
        request.method === 'GET'
          ? defaults(path)
          : new Answer(500, { error: `unexpected ${key}` });
      const answer = reply instanceof Answer ? reply : new Answer(200, reply);
      return new Response(
        answer.status === 204 ? null : JSON.stringify(answer.body),
        {
          status: answer.status,
          headers: { 'Content-Type': 'application/json' },
        },
      );
    }),
  );
  return server;
}

/**
 * Renders the page at `search`, e.g. `?selectedId=id-main`. `permissions`
 * enforces a role; without it every operation is allowed.
 */
export async function renderUpstreams(
  search = '',
  { permissions }: { permissions?: AuthSession['permissions'] } = {},
) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const session = {
    ...ENROLLED_SESSION_POLICY,
    ...(permissions ? { mode: 'enforce', permissions } : {}),
  } as AuthSession;
  const root = createRootRoute({
    component: () => (
      <UpstreamStatesProvider>
        <Outlet />
      </UpstreamStatesProvider>
    ),
  });
  const route = Route.update({
    id: '/upstreams',
    path: '/upstreams',
    getParentRoute: () => root,
  } as never);
  const router = createRouter({
    routeTree: root.addChildren([route as never]),
    history: createMemoryHistory({ initialEntries: [`/upstreams${search}`] }),
  });
  await router.load();
  const view = render(
    <QueryClientProvider client={client}>
      <AuthSessionProvider session={session} refreshSession={vi.fn()}>
        <RouterProvider router={router as never} />
      </AuthSessionProvider>
    </QueryClientProvider>,
  );
  return { ...view, router, client };
}
