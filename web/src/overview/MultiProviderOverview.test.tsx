import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import type * as ReactRouterModule from '@tanstack/react-router';
import { cleanup, render, screen } from '@testing-library/react';
import {
  type AnchorHTMLAttributes,
  createElement,
  type ReactNode,
} from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError, type DashboardUsageResponse } from '../lib/api';
import type { CouponInventoryResponse } from '../lib/couponInventory';
import type * as CouponNudgeModule from '../lib/couponNudge';
import type * as LimitResetsModule from '../lib/limitResets';
import type * as ProvidersModule from '../lib/providers';
import type { ProviderFamily } from '../lib/providers';
import * as queries from '../lib/queries';
import { failedQuery, successQuery } from '../lib/test-utils/hook-results';
import { MultiProviderOverview } from './MultiProviderOverview';

const overviewMocks = vi.hoisted(() => ({
  providers: ['anthropic', 'openai', 'gemini'] as ProviderFamily[],
  navigate: vi.fn(),
  inventoryQuery: vi.fn(),
}));

vi.mock('@tanstack/react-router', async (importOriginal) => ({
  ...(await importOriginal<typeof ReactRouterModule>()),
  useNavigate: () => overviewMocks.navigate,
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
  useStatus: vi.fn(),
  useSubscriptionQuotaLatest: vi.fn(),
  useUpstreamOAuthStatus: vi.fn(),
}));
vi.mock('../lib/oauthReconnect', () => ({
  useOAuthReconnectNudges: () => ({ nudges: new Map() }),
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
vi.mock('../lib/couponNudge', async (importOriginal) => ({
  ...(await importOriginal<typeof CouponNudgeModule>()),
  useCouponNow: () => Date.parse('2026-11-12T12:00:00Z'),
}));
vi.mock('../lib/limitResets', async (importOriginal) => ({
  ...(await importOriginal<typeof LimitResetsModule>()),
  useLimitResets: () => successQuery(COUPON_FLEET.upstreams[0]),
}));
// The actual Overview, shared upstream table and action dialog stay real.
vi.mock('./ProviderPoolCard', () => ({ ProviderPoolCard: () => null }));
vi.mock('../lib/useRequestEventsFeed', () => ({
  useRequestEventsFeed: () => ({}),
}));
vi.mock('../components/ui/RequestEventsFeed', () => ({
  FeedLiveStatus: () => null,
  RequestEventsFeed: () => null,
}));
afterEach(cleanup);

const COUPON_FLEET: CouponInventoryResponse = {
  upstreams: [
    ...['claude-main', 'claude-duplicate'].map((upstream_id) => ({
      upstream_id,
      provider: 'anthropic' as const,
      account_id: 'same-account',
      organization_id: 'same-organization',
      openai: null,
      cedar_ember: {
        eligible: true,
        ineligible_reason: null,
        at_limit: null,
        grants: [
          {
            id: 'weekly-grant',
            label: 'Provider weekly reset',
            type: 'weekly',
            gives_back_weekly: false,
            unavailable_reason: null,
            resets_total: 4,
            resets_left: 3,
            starts_at: null,
            ends_at: null,
            clears: ['7d'],
            paused: true,
            usable_now: false,
            use_requires_limit: true,
            percent_used: {},
            blocking: [],
          },
        ],
        next_grant_id: null,
        weekly_resets_at: null,
        cooldown_until: null,
      },
    })),
    {
      upstream_id: 'codex-main',
      provider: 'openai',
      account_id: 'codex-account',
      organization_id: null,
      cedar_ember: null,
      openai: { available_count: 2, credits: [] },
    },
  ],
};

function page() {
  return createElement(
    QueryClientProvider,
    { client: new QueryClient() },
    createElement(MultiProviderOverview),
  );
}

describe('MultiProviderOverview layout & usage surface', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    overviewMocks.providers = ['anthropic', 'openai', 'gemini'];
    vi.mocked(queries.usePrincipalNameMap).mockReturnValue(
      new Map([['person', 'Person']]),
    );
    vi.mocked(queries.useUpstreams).mockReturnValue(
      successQuery({
        upstreams: [
          ['claude-main', 'anthropic_oauth'],
          ['claude-duplicate', 'anthropic_oauth'],
          ['codex-main', 'openai_oauth'],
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
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      successQuery({
        upstreams: [],
        now_unix_secs: 0,
        max_staleness_secs: 300,
      }),
    );
    vi.mocked(queries.useStatus).mockReturnValue(
      successQuery({
        version: 'test',
        git_sha: 'test',
        uptime_secs: 0,
        generation: 1,
        build: { rust_version: 'test', profile: 'test', target: 'test' },
        upstreams: ['claude-main', 'claude-duplicate', 'codex-main', 'key'].map(
          (id) => ({
            id,
            name: id,
            status: 'active',
            last_apply_at_unix_secs: null,
            last_apply_error: null,
          }),
        ),
      }),
    );
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
      successQuery({
        upstream_id: 'claude-main',
        kind: 'anthropic_oauth',
        has_credentials: true,
        status: 'connected',
        expires_at_unix_secs: null,
        refresh_token_present: false,
        refresh_token_expires_at_unix_secs: null,
        mode: null,
        can_refresh: false,
        scopes: [],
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
    overviewMocks.inventoryQuery.mockReturnValue(successQuery(COUPON_FLEET));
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
