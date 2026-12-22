import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import type * as ReactRouterModule from '@tanstack/react-router';
import { cleanup, render, screen } from '@testing-library/react';
import {
  type AnchorHTMLAttributes,
  createElement,
  type ReactNode,
} from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  ApiError,
  type AuthSession,
  type DashboardUsageResponse,
  type LatestResponse,
  type QuotaSnapshot,
} from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import { PreviewProvider, type PreviewSearch } from '../lib/previewControls';
import type * as ProvidersModule from '../lib/providers';
import type { ProviderFamily } from '../lib/providers';
import * as queries from '../lib/queries';
import {
  failedQuery,
  pendingQuery,
  successQuery,
} from '../lib/test-utils/hook-results';
import { MultiProviderOverview } from './MultiProviderOverview';

const overviewMocks = vi.hoisted(() => ({
  providers: ['anthropic', 'openai', 'gemini'] as ProviderFamily[],
  previewSearch: {} as PreviewSearch,
  navigate: vi.fn(),
  inventoryQuery: vi.fn(),
  reconnectQuery: vi.fn(() => ({ nudges: new Map() })),
}));

vi.mock('@tanstack/react-router', async (importOriginal) => ({
  ...(await importOriginal<typeof ReactRouterModule>()),
  useNavigate: () => overviewMocks.navigate,
  useRouterState: () => overviewMocks.previewSearch,
  useSearch: () => ({ range: '24h' }),
  Link: ({
    to,
    search,
    children,
    ...props
  }: AnchorHTMLAttributes<HTMLAnchorElement> & {
    to: string;
    search?: Record<string, string>;
    children?: ReactNode;
  }) =>
    createElement(
      'a',
      {
        ...props,
        href: search ? `${to}?${new URLSearchParams(search).toString()}` : to,
      },
      children,
    ),
}));

vi.mock('../lib/queries', async (importOriginal) => ({
  ...(await importOriginal<typeof queries>()),
  usePrincipalNameMap: vi.fn(),
  usePrincipals: vi.fn(),
  useUpstreams: vi.fn(),
  useUsage: vi.fn(),
  usePrincipalTotalsByProvider: vi.fn(),
  useCreditHistory: vi.fn(),
  useStatus: vi.fn(),
  useSubscriptionQuotaLatest: vi.fn(),
  useSubscriptionQuotaPoolHistory: vi.fn(),
}));
vi.mock('../lib/oauthReconnect', () => ({
  useOAuthReconnectNudges: overviewMocks.reconnectQuery,
  isTerminalOAuthReconnectReason: () => false,
}));
vi.mock('../lib/providers', async (importOriginal) => ({
  ...(await importOriginal<typeof ProvidersModule>()),
  useInstallation: () => ({ providers: overviewMocks.providers }),
}));
// Mock the polling boundary: the real inventory hook calls its module-local
// fleet reader, so replacing only that exported reader cannot intercept it.
vi.mock('../lib/usePolledData', () => ({
  usePolledData: () => overviewMocks.inventoryQuery(),
}));
vi.mock('../lib/useRequestEventsFeed', () => ({
  useRequestEventsFeed: () => ({}),
}));
vi.mock('../components/ui/RequestEventsFeed', () => ({
  FeedLiveStatus: () => null,
  RequestEventsFeed: () => null,
}));
afterEach(cleanup);

const NOW = 1_700_000_000;
const QUOTA_RESTRICTED_SESSION: AuthSession = {
  authority: 'https://example.test',
  auth_mode: 'external',
  kind: 'human',
  provider_id: 'test',
  subject: 'viewer',
  email: null,
  display_name: null,
  actor_id: 'viewer',
  actor_etag: 1,
  mode: 'enforce',
  permissions: ['upstreams:read', 'usage:read'],
  catalog_epoch: 1,
  settings_etag: 1,
  expires_at_unix_secs: null,
};

function page(session?: AuthSession) {
  const overview = (
    <PreviewProvider>
      <MultiProviderOverview />
    </PreviewProvider>
  );
  return (
    <QueryClientProvider client={new QueryClient()}>
      {session ? (
        <AuthSessionProvider session={session} refreshSession={async () => {}}>
          {overview}
        </AuthSessionProvider>
      ) : (
        overview
      )}
    </QueryClientProvider>
  );
}

function withoutGeminiSubscription() {
  const inventory = vi.mocked(queries.useUpstreams).getMockImplementation()?.()
    .data;
  vi.mocked(queries.useUpstreams).mockReturnValue(
    successQuery({
      upstreams: (inventory?.upstreams ?? []).filter(
        (upstream) => upstream.kind !== 'gemini_oauth',
      ),
    }),
  );
}

describe('MultiProviderOverview layout & usage surface', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    overviewMocks.providers = ['anthropic', 'openai', 'gemini'];
    overviewMocks.previewSearch = {};
    vi.mocked(queries.usePrincipalNameMap).mockReturnValue(
      new Map([['person', 'Person']]),
    );
    vi.mocked(queries.useUpstreams).mockReturnValue(
      successQuery({
        upstreams: [
          ['claude-main', 'anthropic_oauth'],
          ['claude-duplicate', 'anthropic_oauth'],
          ['codex-main', 'openai_oauth'],
          ['gemini-main', 'gemini_oauth'],
          ['key', 'anthropic_api_key'],
        ].map(([id, kind]) => ({
          id,
          name: id,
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
        })) as queries.Upstream[],
      }),
    );
    vi.mocked(queries.useCreditHistory).mockReturnValue(pendingQuery());
    vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockImplementation(
      ({ provider, rangeSecs }) =>
        successQuery({
          now_unix_secs: NOW,
          range_secs: rangeSecs,
          windows:
            provider === 'gemini'
              ? [
                  {
                    window: 'gemini_5h',
                    latest: null,
                    current: {
                      snapshot_at_unix_secs: NOW,
                      next_reset_unix_secs: NOW + 3600,
                      pool_pace_fraction: 0.5,
                      utilization: 0.9,
                      utilization_percent: 90,
                      contributing_upstreams: 1,
                      eligible_upstreams: 1,
                      stale_upstreams: 0,
                      max_observed_at_unix_millis: NOW * 1000,
                      oldest_observed_at_unix_millis: NOW * 1000,
                      max_staleness_secs: 300,
                      missing_observation_upstreams: 0,
                    },
                    series: [],
                  },
                ]
              : [],
        }),
    );
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      successQuery({
        upstreams: [],
        now_unix_secs: 0,
        max_staleness_secs: 300,
      }),
    );
    const emptyUsage: DashboardUsageResponse = {
      range: '24h',
      step: 'hour',
      group_by: 'principal',
      window_start_unix_secs: 0,
      window_end_unix_secs: 1,
      series: [],
      observed: false,
    };
    vi.mocked(queries.useUsage).mockReturnValue(successQuery(emptyUsage));
    vi.mocked(queries.usePrincipalTotalsByProvider).mockImplementation(
      (_range, _step, providers) =>
        successQuery({
          providers: Object.fromEntries(
            providers.map((provider) => [provider, { data: emptyUsage }]),
          ),
        }),
    );
    overviewMocks.inventoryQuery.mockReturnValue(
      successQuery({ upstreams: [] }),
    );
  });

  it('renders Usage frame, max-2-col Pool quota usage, Principal usage, and Latest requests without Upstreams section', () => {
    render(page());
    const headings = screen
      .getAllByRole('heading')
      .map((heading) => heading.textContent);
    expect(headings).toContain('Usage');
    expect(headings).toContain('Pool quota usage');
    expect(headings).toContain('Principal usage');
    expect(headings).toContain('Latest requests');
    expect(headings).not.toContain('Upstreams');
    expect(headings.indexOf('Pool quota usage')).toBeLessThan(
      headings.indexOf('Principal usage'),
    );
    expect(headings.indexOf('Principal usage')).toBeLessThan(
      headings.indexOf('Latest requests'),
    );
    expect(screen.queryByTestId('upstream-usage-row')).toBeNull();
    expect(queries.usePrincipals).not.toHaveBeenCalled();

    const usageGroup = screen.getByTestId('multi-usage-group');
    expect(usageGroup.innerHTML).toContain('md:grid-cols-2');
    expect(usageGroup.innerHTML).not.toContain('lg:grid-cols-3');
  });

  it('does not load unused upstream usage, status, coupons or credit history', () => {
    render(page());
    expect(queries.useUsage).not.toHaveBeenCalled();
    expect(queries.useStatus).not.toHaveBeenCalled();
    expect(overviewMocks.inventoryQuery).not.toHaveBeenCalled();
    expect(overviewMocks.reconnectQuery).not.toHaveBeenCalled();
    expect(queries.useCreditHistory).not.toHaveBeenCalled();
  });

  it('checks retained readings for Gemini subscription accounts only', () => {
    render(page());
    expect(queries.useSubscriptionQuotaLatest).toHaveBeenCalledExactlyOnceWith({
      upstreamIds: 'gemini-main',
      windows: 'gemini_5h,gemini_7d,third_party_5h,third_party_7d',
      source: 'merged',
      enabled: true,
      refetchInterval: 5_000,
    });
  });

  it('does not request Gemini retained readings outside the provider lens', () => {
    overviewMocks.previewSearch = { provider: 'openai' };
    render(page());
    expect(
      vi
        .mocked(queries.useSubscriptionQuotaLatest)
        .mock.calls.filter(([params]) => params.enabled !== false),
    ).toHaveLength(0);
    expect(
      queries.usePrincipalTotalsByProvider,
    ).toHaveBeenCalledExactlyOnceWith('24h', 'hour', ['openai']);
  });

  it('does not request retained readings without a Gemini subscription pool', () => {
    overviewMocks.providers = ['anthropic', 'openai'];
    withoutGeminiSubscription();
    render(page());
    expect(
      vi
        .mocked(queries.useSubscriptionQuotaLatest)
        .mock.calls.filter(([params]) => params.enabled !== false),
    ).toHaveLength(0);
  });

  it('preserves the Gemini pool figure and retained-reading caveat across a latest-query failure', () => {
    const snapshot: QuotaSnapshot = {
      window: 'gemini_5h',
      state: 'fresh',
      source: 'api',
      utilization: 0.5,
      status: null,
      resets_at_unix_secs: NOW + 3600,
      surpassed_threshold: null,
      representative_claim: null,
      disabled_reason: null,
      extra_usage_enabled: null,
      extra_usage_monthly_limit: null,
      extra_usage_used_credits: null,
      observed_at_unix_millis: (NOW - 60) * 1000,
      age_secs: 60,
    };
    const latest: LatestResponse = {
      now_unix_secs: NOW,
      max_staleness_secs: 300,
      upstreams: ['gemini-main', 'outside-inventory'].map((id) => ({
        upstream_id: id,
        upstream_name: id,
        windows: [snapshot],
        period_unknown_meters: [
          {
            group: 'gemini',
            remaining_fraction: 0.5,
            utilization: 0.5,
            reset_time_unix_secs: null,
            origin: 'retrieve_user_quota_summary',
            source: 'api',
            state: 'fresh',
            observed_at_unix_millis: NOW * 1000,
            age_secs: 0,
          },
        ],
      })),
    };
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      successQuery(latest),
    );
    const { rerender } = render(page());
    const legend = () =>
      screen
        .getByTestId('provider-pool-gemini')
        .querySelector('[data-window="gemini_5h"]');
    expect(legend()?.textContent).toContain('90%');
    expect(
      legend()
        ?.querySelector('[data-slot="warn-hint"]')
        ?.getAttribute('aria-label'),
    ).toContain("1 account's reading is from an earlier poll");

    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      failedQuery(
        new ApiError(500, 'storage_error', null, 'Quota unavailable'),
      ),
    );
    rerender(page());
    expect(legend()?.textContent).toContain('90%');
    expect(
      legend()
        ?.querySelector('[data-slot="warn-hint"]')
        ?.getAttribute('aria-label'),
    ).toContain("Couldn't check for retained readings");
  });

  it.each([
    QUOTA_RESTRICTED_SESSION,
    {
      ...QUOTA_RESTRICTED_SESSION,
      mode: 'shadow' as const,
      view_as: {
        role_id: 'support',
        role_name: 'Support',
        role_kind: 'custom' as const,
      },
    },
  ])(
    'shows one quotas permission state without a Gemini latest read (%#)',
    (session) => {
      overviewMocks.providers = ['anthropic', 'openai'];
      withoutGeminiSubscription();
      render(page(session));
      expect(screen.getAllByText('Permission required')).toHaveLength(1);
      expect(screen.queryByTestId('provider-pool-openai')).toBeNull();
      expect(
        vi
          .mocked(queries.useSubscriptionQuotaLatest)
          .mock.calls.filter(([params]) => params.enabled !== false),
      ).toHaveLength(0);
    },
  );

  it('shows the pool quota as a permission state, not a load failure, when quotas are denied', () => {
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      failedQuery(new ApiError(403, 'forbidden', null, 'Permission required')),
    );
    render(page());
    expect(screen.getAllByText('Permission required')).toHaveLength(1);
    expect(
      screen.queryByText(
        'Quota data could not be loaded. Refresh to try again.',
      ),
    ).toBeNull();
  });

  it('shows the Muse request-usage column but no pool card without a subscription', () => {
    overviewMocks.providers = ['anthropic', 'muse'];
    render(page());
    expect(
      screen.getByRole('columnheader', { name: 'Muse (Meta)' }),
    ).toBeDefined();
    expect(screen.queryByTestId('provider-pool-muse')).toBeNull();
  });

  it('shows the xAI request-usage column when the provider is installed', () => {
    overviewMocks.providers = ['anthropic', 'openai', 'gemini', 'xai'];
    render(page());
    expect(
      screen.getByRole('columnheader', { name: 'xAI (Grok)' }),
    ).toBeDefined();
    expect(
      vi
        .mocked(queries.useUsage)
        .mock.calls.filter(([, , group]) => group === 'principal'),
    ).toHaveLength(0);
    expect(
      queries.usePrincipalTotalsByProvider,
    ).toHaveBeenCalledExactlyOnceWith('24h', 'hour', [
      'anthropic',
      'openai',
      'gemini',
      'xai',
    ]);
  });

  it.each([403, 500])(
    'preserves the whole-table state when one family returns %i',
    (status) => {
      const batch = vi
        .mocked(queries.usePrincipalTotalsByProvider)
        .getMockImplementation()?.('24h', 'hour', overviewMocks.providers);
      vi.mocked(queries.usePrincipalTotalsByProvider).mockReturnValue(
        successQuery({
          providers: {
            ...batch?.data?.providers,
            openai: {
              status,
              error: status === 403 ? 'forbidden' : 'storage_error',
            },
          },
        }),
      );
      render(page());
      expect(
        screen.getByText(
          status === 403
            ? 'Permission required'
            : 'Principal usage could not be loaded. Refresh to try again.',
        ),
      ).toBeDefined();
      expect(screen.queryByRole('columnheader', { name: 'OpenAI' })).toBeNull();
    },
  );
});
