import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import type React from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import {
  UpstreamConnectDialog,
  type UpstreamConnectTarget,
} from '../components/upstreams/connect/UpstreamConnectDialog';
import * as api from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import type { CouponInventoryResponse } from '../lib/couponInventory';
import type { Upstream } from '../lib/queries';
import * as queries from '../lib/queries';
import { pendingQuery } from '../lib/test-utils/hook-results';
import { ENROLLED_SESSION_POLICY } from '../lib/test-utils/sessionPolicy';
import { createSdkTestAgent } from '../lib/test-utils/ui-sdk';
import * as requestEventsFeed from '../lib/useRequestEventsFeed';
import { Route } from './upstreams';

let searchState: {
  selectedId?: string;
  action?: 'new' | 'reconnect';
  wifIdentity?: string;
  wifProvider?: 'anthropic' | 'openai' | 'gemini' | 'xai';
  q?: string;
} = {};
const navigateMock = vi.fn();

vi.mock('@tanstack/react-router', async () => {
  const actual = (await vi.importActual('@tanstack/react-router')) as Record<
    string,
    unknown
  >;
  return {
    ...actual,
    Link: ({ children }: { children: React.ReactNode }) => (
      <a href="/">{children}</a>
    ),
    useNavigate: () => navigateMock,
  };
});
vi.mock('../lib/useRequestEventsFeed', () => ({
  useRequestEventsFeed: vi.fn(),
}));

vi.mock('../lib/queries', async () => {
  const actual = (await vi.importActual('../lib/queries')) as typeof queries;
  return {
    ...actual,
    useCompleteOauthDraft: vi.fn(),
    useCreateFromOauthDraft: vi.fn(),
    useCreateUpstream: vi.fn(),
    useDeleteUpstream: vi.fn(),
    useInstallUpstreamApiKey: vi.fn(),
    useOAuthComplete: vi.fn(),
    useOAuthStart: vi.fn(),
    usePrincipalNameMap: vi.fn(),
    useStartOauthDraft: vi.fn(),
    useStatus: vi.fn(),
    useSubscriptionQuotaLatest: vi.fn(),
    useSubscriptionQuotaSeries: vi.fn(),
    useTriggerSubscriptionMetadataRefresh: vi.fn(),
    useUpdateUpstreamWarmupSettings: vi.fn(),
    useUpstreamOAuthStatus: vi.fn(),
    useUpstreamCatalog: vi.fn(),
    useUpstreamSubscriptionMetadata: vi.fn(),
    useUpstreamKeyUsage: vi.fn(),
    useUpstreams: vi.fn(),
    useUsage: vi.fn(),
  };
});

// The connect dialog's reconnect path calls the metadata-refresh endpoint
// through this raw API function (not a hook) to learn which Claude account
// came back. The API-key path classifies keys through `preflightApiKey`.
vi.mock('../lib/api', async () => {
  const actual = (await vi.importActual('../lib/api')) as typeof api;
  return {
    ...actual,
    preflightApiKey: vi.fn(),
    triggerSubscriptionMetadataRefresh: vi.fn(),
  };
});

vi.mock('../components/upstreams/InlineNameEditor', () => ({
  // Display-mode stub: keeps the name text and the edit affordance contract
  // (clickable title text) without pulling the mutation hook into this suite.
  InlineNameEditor: ({
    upstream,
    className,
  }: {
    upstream: { name: string };
    className?: string;
  }) => (
    <span className={className} title="Click to edit name">
      {upstream.name}
    </span>
  ),
}));

vi.mock('../components/upstreams/warmup/WarmupCardMinimal', () => ({
  WarmupCardMinimal: () => (
    <div data-testid="warmup-card-stub" className="min-h-28" />
  ),
}));

const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: false } },
});
const Component = Route.options.component as React.ComponentType;

const upstream: Upstream = {
  id: 'upstream-1',
  name: 'OAuth Primary',
  kind: 'anthropic_oauth',
  enabled: true,
  spec_revision: 1,
  base_url: null,
  warmup_enabled: true,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
};

const apiKeyUpstream: Upstream = {
  ...upstream,
  id: 'upstream-2',
  name: 'API Key Backup',
  kind: 'anthropic_api_key',
  warmup_enabled: false,
  // Checked and working, so the row is not flagged "Key not verified".
  api_key_access: {
    verified: true,
    checked_at_unix_secs: 1_700_000_000,
    key_class: 'workspace_bound',
    inference: 'ok',
    workspace: { mode: 'bound' },
    workspace_list: 'not_applicable',
    usage_report: 'not_applicable',
    key_type: 'workspace',
    last_error: null,
  },
};

const secondOauthUpstream: Upstream = {
  ...upstream,
  id: 'upstream-3',
  name: 'OAuth Secondary',
  spec_revision: 2,
};

const NOW_UNIX_SECS = Date.UTC(2026, 5, 18, 0, 0, 1) / 1000;

function queryResult(data: unknown, overrides: Record<string, unknown> = {}) {
  return {
    data,
    isLoading: false,
    isPending: false,
    isPlaceholderData: false,
    ...overrides,
  } as never;
}
function feedState(overrides: Record<string, unknown> = {}) {
  return {
    rows: [],
    filteredRows: [],
    pageRows: [],
    firstPageEvents: [],
    historyFilters: {},
    loading: false,
    isFetching: false,
    error: null,
    page: 0,
    pageCount: 1,
    pageSize: 50,
    totalRows: 0,
    hasMore: false,
    loadingNext: false,
    previousPage: vi.fn(),
    nextPage: vi.fn().mockResolvedValue(undefined),
    refresh: vi.fn(),
    live: {},
    liveEnabled: true,
    tailStatus: 'live',
    statusLabel: 'Live',
    statusColor: 'ok',
    liveFlashIds: new Set<string>(),
    ...overrides,
  } as never;
}

function quotaSnapshot(window: '5h' | '7d', utilization: number) {
  return {
    window,
    state: 'fresh',
    source: 'api',
    utilization,
    status: null,
    resets_at_unix_secs: NOW_UNIX_SECS + 3_600,
    surpassed_threshold: false,
    representative_claim: null,
    disabled_reason: null,
    extra_usage_enabled: null,
    extra_usage_monthly_limit: null,
    extra_usage_used_credits: null,
    observed_at_unix_millis: NOW_UNIX_SECS * 1_000,
    age_secs: 0,
  };
}

function quotaLatestData(
  target: Upstream,
  utilization: number,
  additionalUpstreams: unknown[] = [],
) {
  return {
    now_unix_secs: NOW_UNIX_SECS,
    max_staleness_secs: 300,
    upstreams: [
      {
        upstream_id: target.id,
        upstream_name: target.name,
        windows: [
          quotaSnapshot('5h', utilization),
          quotaSnapshot('7d', utilization / 2),
        ],
      },
      ...additionalUpstreams,
    ],
  };
}

function quotaSeriesData(
  target: Upstream,
  utilization: number,
  rangeSecs = 604_800,
) {
  const since = NOW_UNIX_SECS - rangeSecs;
  return {
    since_unix_secs: since,
    until_unix_secs: NOW_UNIX_SECS,
    bucket_secs: 1_800,
    source: 'merged',
    series: [
      {
        upstream_id: target.id,
        upstream_name: target.name,
        window: '5h',
        buckets: [
          {
            bucket_start_unix_secs: since + 1_800,
            utilization_last: utilization,
          },
        ],
        markers: [],
      },
      {
        upstream_id: target.id,
        upstream_name: target.name,
        window: '7d',
        buckets: [
          {
            bucket_start_unix_secs: since + 1_800,
            utilization_last: utilization / 2,
          },
        ],
        markers: [],
      },
    ],
  };
}

function metadataData(target: Upstream, plan: string, accountEmail: string) {
  return {
    upstream_id: target.id,
    subscription_metadata: {
      organization_role: 'member',
      workspace_role: 'user',
    },
    organization_metadata: {
      organization_type: plan,
      rate_limit_tier: 'tier-1',
      account_display_name: target.name,
      account_email: accountEmail,
      organization_name: `${target.name} Org`,
      billing_type: 'invoice',
      has_extra_usage_enabled: false,
    },
  };
}

function oauthProjection(
  overrides: Partial<api.OAuthReconnectProjection> = {},
): api.OAuthReconnectProjection {
  return {
    has_credentials: true,
    status: 'active',
    expires_at_unix_secs: 2_000_000_000,
    refresh_token_present: true,
    refresh_token_expires_at_unix_secs: 2_100_000_000,
    mode: 'refreshing',
    can_refresh: true,
    ...overrides,
  };
}

function oauthStatusData(
  target: Upstream,
  scope: string,
  overrides: Partial<api.UpstreamOAuthStatusResponse> = {},
): api.UpstreamOAuthStatusResponse {
  return {
    ...oauthProjection(),
    upstream_id: target.id,
    kind: target.kind,
    scopes: [scope],
    ...overrides,
  };
}

function mockOAuthCredential(
  target: Upstream,
  scope: string,
  overrides: Partial<api.OAuthReconnectProjection> = {},
  otherUpstreams: readonly Upstream[] = [apiKeyUpstream],
) {
  const projection = oauthProjection(overrides);
  vi.mocked(queries.useUpstreams).mockReturnValue(
    queryResult({
      upstreams: [
        { ...target, oauth_reconnect: projection },
        ...otherUpstreams,
      ],
    }),
  );
  vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
    queryResult(oauthStatusData(target, scope, projection)),
  );
}

function usageData(key: string, bucketTokens: number, costMicros: number) {
  return {
    range: '24h',
    step: 'hour',
    group_by: 'model',
    series: [
      {
        key,
        buckets: [
          {
            bucket_start_unix_secs: NOW_UNIX_SECS - 3_600,
            request_count: 1,
            input_tokens: bucketTokens,
            output_tokens: 0,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
            error_count: 0,
            virtual_cost_micros: costMicros,
            latency_ms_sum: 100,
            latency_count: 1,
          },
        ],
      },
    ],
  };
}

function recentData(model: string) {
  return {
    events: [
      {
        event_id: `event-${model}`,
        request_id: `request-${model}`,
        ts: NOW_UNIX_SECS - 30,
        ts_ms: (NOW_UNIX_SECS - 30) * 1_000,
        event_kind: 'messages',
        model,
        status: 200,
        duration_ms: 100,
      },
    ],
  };
}
function recentRows(model: string) {
  return recentData(model).events.map((event) => ({
    ...event,
    _phase: 'final' as const,
  }));
}

function mutationResult() {
  const mutateAsync = vi.fn();
  return {
    mutate: vi.fn(),
    mutateAsync,
    isPending: false,
    reset: vi.fn(),
  };
}
function routeElement(client = queryClient) {
  Object.assign(Route, { useSearch: () => searchState });
  return (
    <QueryClientProvider client={client}>
      <Component />
    </QueryClientProvider>
  );
}

function renderRoute() {
  return render(routeElement());
}

function statusNoticeNamed(title: string): HTMLElement {
  const detail = screen.getByTestId('upstream-detail-pane');
  const titleNode = within(detail).getByText(title, { exact: true });
  const notice = titleNode.closest('[role="status"]');
  if (!(notice instanceof HTMLElement)) {
    throw new Error(`Status notice not found: ${title}`);
  }
  return notice;
}

const OAUTH_AUTHORIZE_URL =
  'https://claude.ai/oauth/authorize?state=draft-oauth-state';
const OAUTH_STATE_TOKEN = 'draft-state-token';
// Paste-relevant code: URL-safe and comfortably above the parser's minimum.
const OAUTH_CODE = 'oauthcode-1234567890abcdef';

/** A mutation promise that never settles, keeping the submitted state live. */
function inFlight<T>(): Promise<T> {
  return Promise.withResolvers<T>().promise;
}

function draftCompleteResult(
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    state_token: OAUTH_STATE_TOKEN,
    suggested_name: 'OAuth Account',
    subscription_metadata: null,
    organization_metadata: null,
    mode: 'long_lived_365d',
    long_lived_fallback: false,
    fallback_reason: null,
    granted_expires_in_secs: 365 * 86_400,
    ...overrides,
  };
}

function subscriptionMetadataResponse(
  target: Upstream,
  account: { email: string; uuid: string; name?: string },
) {
  return {
    upstream_id: target.id,
    subscription_metadata: {
      upstream_id: target.id,
      organization_uuid: `org-${account.uuid}`,
      organization_role: 'member',
      workspace_role: 'user',
      observed_at_unix_millis: NOW_UNIX_SECS * 1_000,
      last_error: null,
      raw_roles: null,
      raw_bootstrap: null,
    },
    organization_metadata: {
      organization_uuid: `org-${account.uuid}`,
      organization_name: `${account.name ?? target.name} Org`,
      organization_type: 'claude_max',
      rate_limit_tier: 'tier-1',
      has_extra_usage_enabled: false,
      billing_type: 'invoice',
      subscription_created_at_unix_secs: null,
      account_email: account.email,
      account_display_name: account.name ?? target.name,
      account_uuid: account.uuid,
      overage_credit_amount_minor_units: null,
      overage_credit_currency: null,
      overage_credit_granted: null,
      overage_credit_eligible: null,
      observed_at_unix_millis: NOW_UNIX_SECS * 1_000,
      last_error: null,
      raw_profile: null,
      raw_overage_grant: null,
    },
  };
}

// The dialog pre-fetches the authorize URL so "Sign in with Claude" is a plain
// link, then waits for the pasted code on the next step.
async function openCreateToSignIn() {
  fireEvent.click(screen.getByRole('button', { name: 'Add upstream' }));
  return continueToSignIn();
}

/** From the open "New upstream" dialog's provider step to the sign-in step. */
async function continueToSignIn() {
  const dialog = screen.getByRole('dialog', { name: 'New upstream' });
  fireEvent.click(within(dialog).getByRole('button', { name: /Anthropic/ }));
  fireEvent.click(within(dialog).getByRole('button', { name: /Subscription/ }));
  // The 'Link valid for' timer only renders once the draft session is ready.
  await within(dialog).findByText(/Link valid for/);
  return dialog;
}

// The connect dialog alone, for behavior the dialog owns end to end. The
// /upstreams route behind it adds a full page render and page-wide queries per
// opening without changing what the dialog shows.
function renderConnectDialog(target: UpstreamConnectTarget) {
  return render(
    <QueryClientProvider client={queryClient}>
      <UpstreamConnectDialog
        target={target}
        onClose={vi.fn()}
        onCreated={vi.fn()}
      />
    </QueryClientProvider>,
  );
}

function pasteStep(dialog: HTMLElement) {
  fireEvent.click(
    within(dialog).getByRole('button', { name: 'I already have a code' }),
  );
  const input = within(dialog).getByRole('textbox', {
    name: 'Authorization code',
  });
  fireEvent.change(input, { target: { value: OAUTH_CODE } });
  fireEvent.keyDown(input, { key: 'Enter' });
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ['Date'],
    now: new Date('2026-06-18T00:00:01.000Z'),
  });
  vi.clearAllMocks();
  queryClient.clear();
  // The quota-history range is the shared persisted preset; reset it.
  window.localStorage.clear();
  searchState = { selectedId: upstream.id };

  vi.mocked(queries.useUpstreams).mockReturnValue({
    data: { upstreams: [upstream, apiKeyUpstream] },
    isLoading: false,
    isPending: false,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue({
    data: undefined,
    isLoading: true,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.useSubscriptionQuotaSeries).mockReturnValue({
    data: undefined,
    isLoading: true,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.useUsage).mockReturnValue({
    data: undefined,
    isLoading: true,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.useUpstreamKeyUsage).mockReturnValue(pendingQuery());
  vi.mocked(queries.useStatus).mockReturnValue({
    data: undefined,
    isLoading: true,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue({
    data: undefined,
    isLoading: true,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue({
    data: undefined,
    isLoading: true,
    isPending: true,
    isPlaceholderData: false,
  } as never);
  vi.mocked(requestEventsFeed.useRequestEventsFeed).mockReturnValue(
    feedState({ loading: true }),
  );
  vi.mocked(queries.usePrincipalNameMap).mockReturnValue(new Map());

  vi.mocked(queries.useUpdateUpstreamWarmupSettings).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(queries.useDeleteUpstream).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(queries.useOAuthStart).mockReturnValue(mutationResult() as never);
  vi.mocked(queries.useOAuthComplete).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(queries.useTriggerSubscriptionMetadataRefresh).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(queries.useCreateUpstream).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(queries.useInstallUpstreamApiKey).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(queries.useStartOauthDraft).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(queries.useCompleteOauthDraft).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(queries.useCreateFromOauthDraft).mockReturnValue(
    mutationResult() as never,
  );
  vi.mocked(api.triggerSubscriptionMetadataRefresh).mockResolvedValue({
    upstream_id: upstream.id,
    subscription_metadata: null,
    organization_metadata: null,
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe('/upstreams disabled list rows', () => {
  test.each([false, true])(
    'keeps disabled state accessible and quota hidden when selected=%s',
    (selected) => {
      const disabledUpstream = { ...upstream, enabled: false };
      searchState = selected ? { selectedId: upstream.id } : {};
      vi.mocked(queries.useUpstreams).mockReturnValue(
        queryResult({ upstreams: [disabledUpstream, apiKeyUpstream] }),
      );
      vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
        queryResult(quotaLatestData(disabledUpstream, 0.42)),
      );
      vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
        queryResult({ organization_metadata: null }),
      );
      renderRoute();

      const row = screen.getByRole('button', {
        name: /OAuth Primary.*Disabled/,
      });
      const label = within(row).getByText('Disabled', { exact: true });
      expect(label.className).toBe('sr-only');
      expect(row.querySelector('svg.lucide-power-off')).not.toBeNull();
      expect(row.querySelector('.grayscale.opacity-40')).not.toBeNull();
      expect(within(row).queryByTestId('upstream-row-quota')).toBeNull();
      expect(row.textContent).not.toContain('42%');
      expect(row.querySelector('[class*="opacity-80"]')).toBeNull();
      expect(row.querySelector('[class*="opacity-70"]')).toBeNull();
      expect(within(row).getByText(upstream.name).className).toContain(
        selected ? 'text-text' : 'text-text-muted',
      );
      expect(row.getAttribute('aria-current')).toBe(selected ? 'true' : null);
      const visibleCopy = row.cloneNode(true) as HTMLElement;
      visibleCopy.querySelector('.sr-only')?.remove();
      expect(visibleCopy.textContent).not.toContain('Disabled');
    },
  );

  test('enabled rows keep their quota facts without a disabled marker', () => {
    searchState = {};
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      queryResult(quotaLatestData(upstream, 0.42)),
    );
    renderRoute();

    const row = screen.getByRole('button', { name: /OAuth Primary/ });
    expect(within(row).getByTestId('upstream-row-quota')).toBeDefined();
    expect(row.querySelector('svg.lucide-power-off')).toBeNull();
    expect(within(row).queryByText('Disabled', { exact: true })).toBeNull();
  });
});

describe('/upstreams provider account metadata', () => {
  function setSearchVisibility(state: DocumentVisibilityState) {
    Object.defineProperty(document, 'visibilityState', {
      value: state,
      configurable: true,
    });
    document.dispatchEvent(new Event('visibilitychange'));
  }

  async function renderPlanInventory(
    initialPlan: Upstream['subscription_plan'],
    initialGrant = true,
  ) {
    vi.useFakeTimers();
    act(() => setSearchVisibility('visible'));
    const actualQueries =
      await vi.importActual<typeof queries>('../lib/queries');
    vi.mocked(queries.useUpstreams).mockImplementation(
      actualQueries.useUpstreams,
    );
    vi.mocked(queries.useUpstreamSubscriptionMetadata).mockImplementation(
      actualQueries.useUpstreamSubscriptionMetadata,
    );
    searchState = { q: 'Google AI Ultra' };
    let plan:
      | Upstream['subscription_plan']
      | Promise<Upstream['subscription_plan']> = initialPlan;
    let granted = initialGrant;
    const inventoryUrl = '/admin/v1/upstreams';
    const metadataUrl = `/admin/v1/upstreams/${upstream.id}/subscription-metadata`;
    const get = vi.spyOn(api, 'getJson').mockImplementation(async (path) => {
      if (path === inventoryUrl) {
        const projected = await plan;
        return {
          upstreams: [
            {
              ...upstream,
              kind: 'gemini_oauth',
              ...(projected === undefined
                ? {}
                : { subscription_plan: projected }),
            },
            ...Array.from({ length: 7 }, (_, index) => ({
              ...upstream,
              kind: 'gemini_oauth',
              id: `backfill-oauth-${index}`,
              name: `Backfill backup ${index}`,
            })),
          ],
        };
      }
      if (path === metadataUrl) {
        if (!granted) {
          throw new api.ApiError(403, 'forbidden', null, 'Permission required');
        }
        const detailPlan = await plan;
        return {
          upstream_id: upstream.id,
          subscription_metadata: null,
          organization_metadata: null,
          account_email: 'detail-only@example.com',
          plan: detailPlan?.plan,
          plan_name: detailPlan?.plan_name,
        } satisfies api.SubscriptionMetadataResponse;
      }
      if (path === '/admin/v1/upstreams/limit-resets') {
        return { upstreams: [] } satisfies CouponInventoryResponse;
      }
      throw new Error(`Unexpected plan-search GET: ${path}`);
    });
    function tree(mayReadAccount: boolean) {
      return (
        <AuthSessionProvider
          session={{
            ...ENROLLED_SESSION_POLICY,
            authority: 'https://access.example.test',
            subject: 'operator',
            kind: 'human',
            provider_id: 'test',
            email: null,
            display_name: null,
            mode: 'enforce',
            permissions: mayReadAccount
              ? ['upstreams:read', 'upstreams:read_account']
              : ['upstreams:read'],
            expires_at_unix_secs: null,
            auth_mode: 'external',
          }}
          refreshSession={async () => {}}
        >
          {routeElement()}
        </AuthSessionProvider>
      );
    }
    const rendered = render(tree(granted));
    const advance = async (ms = 1) => {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ms);
      });
    };
    await advance();
    return {
      advance,
      inventoryCount: () =>
        get.mock.calls.filter(([path]) => path === inventoryUrl).length,
      metadataPaths: () =>
        get.mock.calls
          .map(([path]) => path)
          .filter((path) => path.endsWith('/subscription-metadata')),
      metadataUrl,
      setPlan: (value: typeof plan) => {
        plan = value;
      },
      rerender: (mayReadAccount = granted) => {
        granted = mayReadAccount;
        rendered.rerender(tree(granted));
      },
      dispose: () => {
        rendered.unmount();
        act(() => setSearchVisibility('visible'));
      },
    };
  }

  const ultraPlan = { plan: 'g1-ultra-tier', plan_name: 'Google AI Ultra' };
  const inventoryInterval = queries.POLLING_INTERVALS.UPSTREAMS_MS;
  const planRow = () => screen.queryByRole('button', { name: /OAuth Primary/ });

  test('polls the inventory for backfill and fetches account detail only when selected', async () => {
    const inventory = await renderPlanInventory(null);
    try {
      expect(planRow()).toBeNull();
      expect(inventory.inventoryCount()).toBe(1);
      expect(inventory.metadataPaths()).toEqual([]);
      inventory.setPlan(ultraPlan);
      await inventory.advance(inventoryInterval);
      expect(
        within(screen.getByRole('button', { name: /OAuth Primary/ })).getByText(
          'Google AI Ultra',
        ),
      ).toBeDefined();
      expect(inventory.inventoryCount()).toBe(2);
      expect(inventory.metadataPaths()).toEqual([]);

      searchState.selectedId = upstream.id;
      inventory.rerender();
      await inventory.advance();
      expect(screen.getByText('detail-only@example.com')).toBeDefined();
      expect(inventory.metadataPaths()).toEqual([inventory.metadataUrl]);

      inventory.rerender(false);
      expect(screen.queryByText('detail-only@example.com')).toBeNull();
    } finally {
      inventory.dispose();
    }
  });

  test('pauses inventory polling while hidden and refreshes plan search on return', async () => {
    const inventory = await renderPlanInventory({ plan: 'free-tier' });
    try {
      act(() => setSearchVisibility('hidden'));
      inventory.setPlan(ultraPlan);
      await inventory.advance(inventoryInterval * 3);
      expect(inventory.inventoryCount()).toBe(1);
      expect(planRow()).toBeNull();

      act(() => setSearchVisibility('visible'));
      await inventory.advance();
      expect(
        within(screen.getByRole('button', { name: /OAuth Primary/ })).getByText(
          'Google AI Ultra',
        ),
      ).toBeDefined();
      expect(inventory.inventoryCount()).toBe(2);
      expect(inventory.metadataPaths()).toEqual([]);
    } finally {
      inventory.dispose();
    }
  });

  test.each([undefined, null])(
    'clears the plan when a later inventory response has projection %s',
    async (nextPlan) => {
      const inventory = await renderPlanInventory(ultraPlan);
      try {
        expect(planRow()).not.toBeNull();
        const pending = Promise.withResolvers<Upstream['subscription_plan']>();
        inventory.setPlan(pending.promise);
        await inventory.advance(inventoryInterval);
        expect(planRow()).not.toBeNull();
        pending.resolve(nextPlan);
        await inventory.advance();
        expect(planRow()).toBeNull();

        searchState = {};
        inventory.rerender();
        expect(
          within(
            screen.getByRole('button', { name: /OAuth Primary/ }),
          ).getByText('Subscription'),
        ).toBeDefined();
        expect(inventory.metadataPaths()).toEqual([]);
      } finally {
        inventory.dispose();
      }
    },
  );

  test('a viewer gets no fleet detail GETs and retains the selected account denial', async () => {
    const inventory = await renderPlanInventory(undefined, false);
    try {
      expect(planRow()).toBeNull();
      expect(inventory.metadataPaths()).toEqual([]);

      searchState = { selectedId: upstream.id };
      inventory.rerender();
      await inventory.advance();
      expect(inventory.metadataPaths()).toEqual([]);
      expect(
        within(screen.getByTestId('upstream-metadata-strip')).getByText(
          'Permission required',
        ),
      ).toBeDefined();
      expect(screen.queryByText('detail-only@example.com')).toBeNull();
    } finally {
      inventory.dispose();
    }
  });

  test('clears a projected search match on grant loss before another list response', async () => {
    const inventory = await renderPlanInventory(ultraPlan);
    try {
      expect(planRow()).not.toBeNull();
      inventory.rerender(false);
      expect(planRow()).toBeNull();
      searchState = {};
      inventory.rerender(false);
      expect(
        within(screen.getByRole('button', { name: /OAuth Primary/ })).getByText(
          'Subscription',
        ),
      ).toBeDefined();
      expect(inventory.metadataPaths()).toEqual([]);
    } finally {
      inventory.dispose();
    }
  });

  test.each([
    [
      'anthropic_oauth',
      'Claude Ultra',
      {
        organization_metadata: {
          organization_type: 'claude_max',
          rate_limit_tier: 'default_claude_max_20x',
        },
      },
    ],
    ['openai_oauth', 'ChatGPT Pro 200', { plan: 'pro' }],
    ['openai_oauth', 'ChatGPT Proto', { plan: '__proto__' }],
    [
      'gemini_oauth',
      'Google AI Ultra',
      { plan: 'g1-ultra-tier', plan_name: 'Google AI Ultra' },
    ],
  ] as const)(
    'finds %s by the projected plan shown in its row',
    (kind, label, metadata) => {
      searchState = { q: label };
      vi.mocked(queries.useUpstreams).mockReturnValue(
        queryResult({
          upstreams: [
            { ...upstream, kind, subscription_plan: metadata },
            ...Array.from({ length: 7 }, (_, index) => ({
              ...apiKeyUpstream,
              id: `api-${index}`,
              name: `Backup ${index}`,
            })),
          ],
        }),
      );
      renderRoute();
      const row = screen.getByRole('button', { name: /OAuth Primary/ });
      expect(within(row).getByText(label)).toBeDefined();
      expect(screen.queryByRole('button', { name: /Backup 0/ })).toBeNull();
      expect(screen.getByText('Showing 1 of 8')).toBeDefined();
    },
  );

  test.each(['anthropic_oauth', 'openai_oauth', 'gemini_oauth'] as const)(
    'keeps %s known plan truthful while disabled',
    (kind) => {
      vi.mocked(queries.useUpstreams).mockReturnValue(
        queryResult({ upstreams: [{ ...upstream, kind, enabled: false }] }),
      );
      const label =
        kind === 'anthropic_oauth'
          ? 'Claude Ultra'
          : kind === 'openai_oauth'
            ? 'ChatGPT Team'
            : 'Google AI Ultra';
      vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
        queryResult({
          organization_metadata:
            kind === 'anthropic_oauth'
              ? {
                  organization_type: 'claude_max',
                  rate_limit_tier: 'default_claude_max_20x',
                }
              : null,
          subscription_metadata: null,
          plan: kind === 'openai_oauth' ? 'team' : 'g1-ultra-tier',
          plan_name: kind === 'gemini_oauth' ? 'Google AI Ultra' : null,
        }),
      );
      renderRoute();
      const header = document.querySelector(
        '[data-detail-header]',
      ) as HTMLElement;
      expect(within(header).getByText(label)).toBeDefined();
      expect(
        (within(header).getByRole('switch') as HTMLInputElement).checked,
      ).toBe(false);
      expect(
        screen.getByRole('button', { name: /OAuth Primary.*Disabled/ }),
      ).toBeDefined();
    },
  );

  test.each([
    [
      'anthropic_oauth',
      'Claude Ultra',
      {
        organization_metadata: {
          organization_type: 'claude_max',
          rate_limit_tier: 'default_claude_max_20x',
        },
      },
    ],
    ['openai_oauth', 'ChatGPT Future Plan', { plan: 'future_plan' }],
    ['gemini_oauth', 'Future Tier', { plan: 'future-tier' }],
  ] as const)(
    'keeps %s list caption and detail badge consistent',
    (kind, label, metadata) => {
      vi.mocked(queries.useUpstreams).mockReturnValue(
        queryResult({
          upstreams: [{ ...upstream, kind, subscription_plan: metadata }],
        }),
      );
      vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
        queryResult({
          subscription_metadata: null,
          organization_metadata: null,
          ...metadata,
        }),
      );
      renderRoute();
      const row = screen.getByRole('button', {
        name: new RegExp(upstream.name),
      });
      const header = document.querySelector(
        '[data-detail-header]',
      ) as HTMLElement;
      expect(within(row).getByText(label)).toBeDefined();
      expect(within(header).getByText(label)).toBeDefined();
    },
  );

  test('keeps Anthropic organization and remaining account facts in their existing surfaces', () => {
    vi.mocked(queries.useUpstreams).mockReturnValue(
      queryResult({ upstreams: [upstream] }),
    );
    vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
      queryResult({
        ...metadataData(upstream, 'claude_max', 'operator@example.com'),
        organization_metadata: {
          ...metadataData(upstream, 'claude_max', 'operator@example.com')
            .organization_metadata,
          rate_limit_tier: 'default_claude_max_20x',
          account_display_name: 'Example Operator',
          organization_name: 'Example Organization',
        },
      }),
    );
    renderRoute();
    const header = document.querySelector(
      '[data-detail-header]',
    ) as HTMLElement;
    expect(within(header).getByText('Claude Ultra')).toBeDefined();
    expect(within(header).getByText('operator@example.com')).toBeDefined();
    expect(within(header).getByText('Example Organization')).toBeDefined();
    const facts = screen.getByTestId('upstream-metadata-strip');
    expect(within(facts).getByText('Example Operator')).toBeDefined();
    expect(within(facts).getByText('member')).toBeDefined();
    expect(screen.getAllByText('operator@example.com')).toHaveLength(1);
    expect(screen.getAllByText('Example Organization')).toHaveLength(1);
  });

  test.each([
    ['openai_oauth', 'ChatGPT Pro 200', 'Workspace', 'account-team-123'],
    ['gemini_oauth', 'Google AI Ultra', 'Project', 'gemini-project-123'],
  ] as const)(
    'puts %s identity in the header and remaining stable facts in metadata',
    (kind, plan, scope, scopeId) => {
      const subscription = { ...upstream, kind };
      vi.mocked(queries.useUpstreams).mockReturnValue({
        data: { upstreams: [subscription] },
        isLoading: false,
        isPending: false,
      } as never);
      vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
        queryResult({
          organization_metadata: null,
          subscription_metadata: null,
          account_email: 'operator@example.com',
          account_id: kind === 'openai_oauth' ? scopeId : null,
          project_id: kind === 'gemini_oauth' ? scopeId : null,
          account_name: 'Example Operator',
          plan: kind === 'openai_oauth' ? 'pro' : 'g1-ultra-tier',
          plan_name: kind === 'gemini_oauth' ? 'Google AI Ultra' : null,
        }),
      );

      renderRoute();

      const header = document.querySelector(
        '[data-detail-header]',
      ) as HTMLElement;
      expect(within(header).getByText('operator@example.com')).toBeDefined();
      expect(within(header).getByText(plan)).toBeDefined();
      expect(within(header).getByText(`${scope}: ${scopeId}`)).toBeDefined();
      const facts = screen.getByTestId('upstream-metadata-strip');
      expect(within(facts).getByText('Account name')).toBeDefined();
      expect(within(facts).getByText('Example Operator')).toBeDefined();
      expect(screen.getAllByText('operator@example.com')).toHaveLength(1);
      expect(screen.getAllByText('Example Operator')).toHaveLength(1);
      const connection = screen.getByTestId('provider-oauth-connection');
      expect(within(connection).getByText('Endpoint')).toBeDefined();
      expect(connection.textContent).not.toContain('operator@example.com');
      expect(connection.textContent).not.toContain(scopeId);
      expect(connection.textContent).not.toContain(plan);
      expect(
        screen.queryByRole('button', { name: 'Refresh subscription metadata' }),
      ).toBeNull();
    },
  );

  test('shows the Grok plan, team, quota and reported subscription credits', () => {
    const grok = {
      ...upstream,
      kind: 'xai_oauth' as const,
      warmup_enabled: false,
    };
    vi.mocked(queries.useUpstreams).mockReturnValue(
      queryResult({ upstreams: [grok] }),
    );
    vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
      queryResult({
        upstream_id: grok.id,
        organization_metadata: null,
        subscription_metadata: {
          upstream_id: grok.id,
          organization_uuid: null,
          organization_role: 'MEMBER',
          workspace_role: null,
          observed_at_unix_millis: 1,
          last_error: null,
          raw_roles: null,
          raw_bootstrap: null,
        },
        account_name: 'Avery Lee',
        account_email: 'operator@example.test',
        account_team_name: 'Sample Team',
        plan: 'SuperGrokPlus',
        plan_name: 'SuperGrok Plus',
        xai_credit_balances: {
          prepaid_usd_cents: 1234,
          on_demand_used_usd_cents: 0,
          on_demand_cap_usd_cents: 5000,
        },
      }),
    );
    renderRoute();
    const header = document.querySelector(
      '[data-detail-header]',
    ) as HTMLElement;
    expect(within(header).getByText('SuperGrok Plus')).toBeDefined();
    expect(within(header).getByText('operator@example.test')).toBeDefined();
    expect(within(header).getByText('Team: Sample Team')).toBeDefined();
    const metadata = screen.getByTestId('upstream-metadata-strip');
    expect(within(metadata).getByText('Avery Lee')).toBeDefined();
    expect(within(metadata).getByText('MEMBER')).toBeDefined();
    expect(screen.getByText('Quota history')).toBeDefined();
    expect(screen.getByText('$12.34')).toBeDefined();
    expect(screen.getByText('$0.00 / $50.00')).toBeDefined();
    expect(screen.queryByRole('button', { name: /reset limits/i })).toBeNull();
  });

  test('shows a Muse Code sign-in as healthy without a reported lifetime', () => {
    const muse = {
      ...upstream,
      kind: 'muse_oauth' as const,
      warmup_enabled: false,
    };
    mockOAuthCredential(muse, 'none', {
      mode: null,
      can_refresh: false,
      refresh_token_present: false,
      expires_at_unix_secs: null,
      refresh_token_expires_at_unix_secs: null,
    });
    renderRoute();
    const connection = screen
      .getByTestId('provider-oauth-connection')
      .closest('section') as HTMLElement;
    expect(within(connection).getByText('Connected')).toBeDefined();
    expect(
      within(connection).getByRole('button', { name: 'Reconnect' }),
    ).toBeDefined();
    expect(screen.queryByText('Reconnect required')).toBeNull();
    expect(
      screen.getByRole('button', { name: 'Muse Code subscription routing' }),
    ).toBeDefined();
    expect(screen.queryByRole('button', { name: /reset limits/i })).toBeNull();
  });

  test('separates an inactive Muse plan from exhaustion and a rejected credential', () => {
    const muse = {
      ...upstream,
      kind: 'muse_oauth' as const,
      warmup_enabled: false,
    };
    const showQuota = (
      utilization: number | null,
      disabled_reason: string | null,
    ) => {
      mockOAuthCredential(muse, 'none');
      vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
        queryResult({
          now_unix_secs: NOW_UNIX_SECS,
          max_staleness_secs: 300,
          upstreams: [
            {
              upstream_id: muse.id,
              upstream_name: muse.name,
              windows: (['muse_5h', 'muse_7d'] as const).map((window) => ({
                ...quotaSnapshot('5h', 0),
                window,
                utilization,
                resets_at_unix_secs: null,
                disabled_reason,
              })),
            },
          ],
        }),
      );
      renderRoute();
    };

    showQuota(null, 'subscription_inactive');
    expect(
      screen.getByText(/Meta reports no active Muse Code plan/),
    ).toBeDefined();
    expect(screen.queryByText('Reconnect required')).toBeNull();
    cleanup();

    showQuota(1, null);
    expect(screen.queryByText('Plan inactive')).toBeNull();
  });

  test('shows only reported Grok windows per row and gives the peak its pace color', () => {
    const weekly = {
      ...upstream,
      id: 'grok-weekly',
      name: 'Grok weekly',
      kind: 'xai_oauth' as const,
    };
    const monthly = { ...weekly, id: 'grok-monthly', name: 'Grok monthly' };
    vi.mocked(queries.useUpstreams).mockReturnValue(
      queryResult({ upstreams: [weekly, monthly] }),
    );
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      queryResult({
        now_unix_secs: NOW_UNIX_SECS,
        max_staleness_secs: 300,
        upstreams: [
          {
            upstream_id: weekly.id,
            upstream_name: weekly.name,
            windows: [
              {
                ...quotaSnapshot('7d', 0.73),
                window: 'xai_weekly' as const,
                resets_at_unix_secs: NOW_UNIX_SECS + 3 * 86_400,
              },
              {
                ...quotaSnapshot('7d', 0),
                window: 'xai_monthly' as const,
                state: 'absent' as const,
                utilization: null,
              },
            ],
          },
          {
            upstream_id: monthly.id,
            upstream_name: monthly.name,
            windows: [
              { ...quotaSnapshot('7d', 0.56), window: 'xai_monthly' as const },
              {
                ...quotaSnapshot('7d', 0),
                window: 'xai_weekly' as const,
                state: 'absent' as const,
                utilization: null,
              },
            ],
          },
        ],
      }),
    );
    renderRoute();
    const weeklyRow = screen.getByRole('button', { name: /Grok weekly/ });
    const monthlyRow = screen.getByRole('button', { name: /Grok monthly/ });
    expect(within(weeklyRow).getByText('7d', { exact: true })).toBeDefined();
    expect(within(monthlyRow).getByText('1mo', { exact: true })).toBeDefined();
    expect(within(weeklyRow).queryByText(/1mo/)).toBeNull();
    expect(within(monthlyRow).queryByText(/7d/)).toBeNull();
    expect(within(weeklyRow).getAllByText('73%')).toHaveLength(2);
    expect(
      within(weeklyRow)
        .getAllByText('73%')
        .every((node) => node.classList.contains('text-warn-text')),
    ).toBe(true);
    expect(within(monthlyRow).getAllByText('56%')).toHaveLength(2);
  });
});

describe('/upstreams Gemini list geometry', () => {
  test('keeps the subscription caption above a fixed two-by-two quota grid', () => {
    const gemini: Upstream = {
      ...upstream,
      id: 'gemini-1',
      name: 'Google AI Ultra',
      kind: 'gemini_oauth',
      subscription_plan: {
        plan: 'g1-ultra-tier',
        plan_name: 'Google AI Ultra',
      },
    };
    const geminiApiKey: Upstream = {
      ...apiKeyUpstream,
      id: 'gemini-api',
      name: 'Gemini API',
      kind: 'gemini_api_key',
    };
    vi.mocked(queries.useUpstreams).mockReturnValue(
      queryResult({ upstreams: [gemini, geminiApiKey, upstream] }),
    );
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      queryResult({
        now_unix_secs: NOW_UNIX_SECS,
        max_staleness_secs: 300,
        upstreams: [
          {
            upstream_id: gemini.id,
            upstream_name: gemini.name,
            windows: [
              { ...quotaSnapshot('5h', 0.25), window: 'gemini_5h' },
              { ...quotaSnapshot('7d', 0.5), window: 'third_party_7d' },
            ],
          },
        ],
      }),
    );
    renderRoute();

    const row = screen.getByRole('button', { name: /Google AI Ultra/ });
    const quota = within(row).getByTestId('upstream-row-quota');
    expect(quota.className).toContain('grid-cols-2');
    expect(quota.className).not.toMatch(/(?:md|lg|xl|2xl):grid-cols/);
    expect(quota.parentElement?.parentElement?.className).toContain('flex-col');
    const caption = quota.parentElement?.previousElementSibling;
    expect(caption?.className).toContain('shrink-0');
    expect(caption?.textContent).toBe('Google AI Ultra');
    expect(caption?.querySelector('svg')).not.toBeNull();
    expect(
      Array.from(quota.children, (cell) => cell.getAttribute('data-window')),
    ).toEqual(['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d']);
    // Unread siblings of reported group windows stay as `No reading` placeholders.
    for (const window of ['gemini_7d', 'third_party_5h']) {
      const cell = quota.querySelector<HTMLElement>(
        `[data-window="${window}"]`,
      );
      expect(cell?.className).not.toContain('invisible');
      expect(cell?.getAttribute('aria-hidden')).toBeNull();
      expect(cell?.getAttribute('data-placeholder')).toBe('no-reading');
      expect(cell?.getAttribute('title')).toMatch(/: No reading$/);
      expect(cell?.textContent).toMatch(/—No reading$/);
      expect(cell?.querySelector('.sr-only')?.textContent).toBe('No reading');
      expect(cell?.querySelector('[role="meter"]')).toBeNull();
      expect(cell?.textContent).not.toContain('%');
    }
    expect(
      quota.querySelector('[data-window="gemini_5h"]')?.textContent,
    ).toContain('25%');
    const apiKeyRow = screen.getByRole('button', { name: /Gemini API/ });
    expect(within(apiKeyRow).queryByTestId('upstream-row-quota')).toBeNull();
    const anthropicRow = screen.getByRole('button', { name: /OAuth Primary/ });
    const anthropicQuota =
      within(anthropicRow).getByTestId('upstream-row-quota');
    expect(
      anthropicQuota.parentElement?.parentElement?.className,
    ).not.toContain('flex-col');
  });

  test('shows Gemini quota slots and peak usage', () => {
    searchState = {};
    const gemini: Upstream = {
      ...upstream,
      id: 'antigravity-1',
      name: 'Antigravity account',
      kind: 'gemini_oauth',
    };
    vi.mocked(queries.useUpstreams).mockReturnValue(
      queryResult({ upstreams: [gemini] }),
    );
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      queryResult({
        now_unix_secs: NOW_UNIX_SECS,
        max_staleness_secs: 300,
        upstreams: [
          {
            upstream_id: gemini.id,
            upstream_name: gemini.name,
            windows: [
              { ...quotaSnapshot('5h', 0.5), window: 'third_party_5h' },
              { ...quotaSnapshot('5h', 0.25), window: 'gemini_7d' },
              { ...quotaSnapshot('5h', 0.75), window: 'gemini_5h' },
              { ...quotaSnapshot('5h', 0.5), window: 'third_party_7d' },
            ],
          },
        ],
      }),
    );
    renderRoute();
    const row = screen.getByRole('button', { name: /Antigravity account/ });
    const quota = within(row).getByTestId('upstream-row-quota');
    expect(
      Array.from(quota.children, (cell) => cell.getAttribute('data-window')),
    ).toEqual(['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d']);
    expect(within(quota).getByText('Gemini 5h')).toBeDefined();
    expect(within(quota).getByText('Gemini 7d')).toBeDefined();
    expect(within(quota).getByText('Claude·OSS 5h')).toBeDefined();
    expect(within(quota).getByText('Claude·OSS 7d')).toBeDefined();
    expect(row.textContent).toContain('75%');
  });
});

describe('/upstreams provider-scoped quota windows', () => {
  test('keeps an accessible inert 5h cell for a mixed Anthropic fleet', () => {
    const weekly = {
      ...upstream,
      id: 'weekly-claude',
      name: 'Weekly Claude',
    };
    const normal = {
      ...secondOauthUpstream,
      name: 'Normal Claude',
    };
    vi.mocked(queries.useUpstreams).mockReturnValue(
      queryResult({ upstreams: [weekly, normal] }),
    );
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      queryResult({
        now_unix_secs: NOW_UNIX_SECS,
        max_staleness_secs: 300,
        upstreams: [
          {
            upstream_id: weekly.id,
            upstream_name: weekly.name,
            windows: [
              { ...quotaSnapshot('5h', 0), state: 'absent', utilization: null },
              quotaSnapshot('7d', 0.2),
            ],
          },
          {
            upstream_id: normal.id,
            upstream_name: normal.name,
            windows: [quotaSnapshot('5h', 0.4), quotaSnapshot('7d', 0.3)],
          },
        ],
      }),
    );

    renderRoute();

    const weeklyRow = screen.getByRole('button', { name: /Weekly Claude/ });
    const weeklyQuota = within(weeklyRow).getByTestId('upstream-row-quota');
    expect(
      Array.from(weeklyQuota.children, (cell) =>
        cell.getAttribute('data-window'),
      ),
    ).toEqual(['5h', '7d', '7d_fable']);
    expect(within(weeklyQuota).getByText('No 5h window')).toBeDefined();
    const normalRow = screen.getByRole('button', { name: /Normal Claude/ });
    expect(within(normalRow).getByText('5h')).toBeDefined();
  });
});

describe('/upstreams quota request cadence', () => {
  test('keeps a stable series range identity across wall-clock ticks', () => {
    vi.setSystemTime(new Date('2026-06-18T00:00:01.000Z'));
    renderRoute();

    const firstSeriesParams = vi
      .mocked(queries.useSubscriptionQuotaSeries)
      .mock.calls.at(-1)?.[0];

    cleanup();
    vi.clearAllMocks();
    vi.setSystemTime(new Date('2026-06-18T00:01:01.000Z'));
    renderRoute();

    const secondSeriesParams = vi
      .mocked(queries.useSubscriptionQuotaSeries)
      .mock.calls.at(-1)?.[0];

    expect(firstSeriesParams).toMatchObject({
      rangeSecs: 604800,
      bucketSecs: 1800,
    });
    expect(secondSeriesParams).toEqual(firstSeriesParams);
  });

  test('updates the series range identity when the visible range changes', () => {
    renderRoute();

    fireEvent.click(screen.getByRole('radio', { name: '1h' }));

    const seriesParams = vi
      .mocked(queries.useSubscriptionQuotaSeries)
      .mock.calls.at(-1)?.[0];

    expect(seriesParams).toMatchObject({
      rangeSecs: 3600,
      bucketSecs: 60,
    });
  });

  test('reads the shared persisted preset and writes it on selection', async () => {
    const sdk = createSdkTestAgent();
    window.localStorage.setItem('cclb.timeRange', '24h');
    const first = renderRoute();
    expect(
      vi.mocked(queries.useSubscriptionQuotaSeries).mock.calls.at(-1)?.[0],
    ).toMatchObject({ rangeSecs: 86400, bucketSecs: 300 });

    fireEvent.click(screen.getByRole('radio', { name: '6h' }));
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('6h');

    // A reload (fresh mount) restores the selection from storage.
    first.unmount();
    renderRoute();
    expect(
      screen.getByRole('radio', { name: '6h' }).getAttribute('aria-checked'),
    ).toBe('true');
    expect(
      vi.mocked(queries.useSubscriptionQuotaSeries).mock.calls.at(-1)?.[0],
    ).toMatchObject({ rangeSecs: 21600, bucketSecs: 60 });

    const [range] = await sdk.query({
      kind: 'radio',
      text: 'Quota history range',
    });
    expect(range).toMatchObject({
      value: '6h',
      actions: expect.arrayContaining(['setValue']),
    });
    await sdk.act([{ ref: range!.ref, action: 'setValue', args: ['7d'] }]);
    expect(
      screen.getByRole('radio', { name: '7d' }).getAttribute('aria-checked'),
    ).toBe('true');
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('7d');
    expect(
      vi.mocked(queries.useSubscriptionQuotaSeries).mock.calls.at(-1)?.[0],
    ).toMatchObject({ rangeSecs: 604800, bucketSecs: 1800 });
  });
});

describe('/upstreams cold-load geometry', () => {
  test('renders a structured detail shell before desktop auto-selection', () => {
    searchState = {};
    vi.mocked(queries.useUpstreams).mockReturnValue({
      data: undefined,
      isLoading: true,
      isPending: true,
      isPlaceholderData: false,
    } as never);

    renderRoute();

    const shell = screen.getByTestId('upstream-detail-loading-shell');
    expect(
      within(shell).getByTestId('upstream-detail-loading-metadata').className,
    ).toContain('min-h-9');
    expect(
      within(shell).getByTestId('quota-history-legend-slot').className,
    ).toContain('min-h-5');
    expect(
      within(within(shell).getByTestId('quota-snapshot-grid')).getAllByTestId(
        'quota-snapshot-skeleton-card',
      ),
    ).toHaveLength(3);
    const rangeControl = within(shell).getByTestId(
      'quota-history-range-control',
    );
    expect(rangeControl.className).toContain('p-0.5');
    expect(rangeControl.children).toHaveLength(4);
    for (const rangeItem of rangeControl.children) {
      expect(rangeItem.className).toContain('md:h-[1.625rem]');
    }
    expect(within(shell).queryByText('Timestamp')).toBeNull();
    expect(within(shell).queryByTestId('warmup-card')).toBeNull();
    expect(within(shell).queryByTestId('oauth-status-card-body')).toBeNull();
    expect(screen.getAllByTestId('upstream-list-loading-row')).toHaveLength(4);
    expect(screen.queryByText('Select an upstream')).toBeNull();
  });

  test('reserves metadata, chart legend, snapshots, OAuth, and requests while queries are pending', () => {
    renderRoute();

    const metadata = screen.getByTestId('upstream-metadata-strip');
    expect(metadata.className).toContain('min-h-9');
    const metadataLoading = within(metadata).getByTestId(
      'upstream-metadata-loading',
    );
    expect(metadataLoading.querySelectorAll('.skeleton')).toHaveLength(8);

    const legend = screen.getByTestId('quota-history-legend-slot');
    expect(legend.className).toContain('min-h-5');
    expect(legend.querySelectorAll('.skeleton')).toHaveLength(2);

    const snapshotGrid = screen.getByTestId('quota-snapshot-grid');
    expect(
      within(snapshotGrid).getAllByTestId('quota-snapshot-skeleton-card'),
    ).toHaveLength(3);
    expect(screen.queryByText(/No subscription quota data/)).toBeNull();

    const oauthBody = screen.getByTestId('oauth-status-card-body');
    const oauthGrid = within(oauthBody).getByTestId(
      'oauth-status-loading-grid',
    );
    expect(oauthGrid.className).toContain('space-y-3');

    const requestTable = screen.getByText('Timestamp').closest('table');
    expect(requestTable).not.toBeNull();
    expect(requestTable?.querySelectorAll('tbody tr')).toHaveLength(5);
    expect(requestTable?.querySelector('thead')?.textContent).not.toContain(
      'Upstream',
    );
    expect(screen.queryByText('—%')).toBeNull();
    // Pending quota reserves the row's usage figures; an API-key row has
    // no subscription quota to wait for and reads as its kind at once.
    const oauthListRow = screen.getByRole('button', {
      name: /OAuth Primary/,
    });
    expect(
      oauthListRow.querySelectorAll('.skeleton').length,
    ).toBeGreaterThanOrEqual(2);
    const apiKeyListRow = screen.getByRole('button', {
      name: /API Key Backup/,
    });
    expect(apiKeyListRow.querySelectorAll('.skeleton')).toHaveLength(0);
    expect(within(apiKeyListRow).getByText('API key')).toBeDefined();
  });

  test('retains the reserved slots after empty and loaded queries resolve', () => {
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue({
      data: {
        now_unix_secs: 1_800_000_000,
        max_staleness_secs: 300,
        upstreams: [],
      },
      isLoading: false,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useSubscriptionQuotaSeries).mockReturnValue({
      data: { series: [] },
      isLoading: false,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue({
      data: {
        upstream_id: upstream.id,
        subscription_metadata: null,
        organization_metadata: null,
      },
      isLoading: false,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue({
      data: {
        upstream_id: upstream.id,
        kind: upstream.kind,
        has_credentials: true,
        status: 'valid',
        expires_at_unix_secs: 2_000_000_000,
        refresh_token_present: true,
        refresh_token_expires_at_unix_secs: 2_100_000_000,
        mode: 'refreshing',
        can_refresh: true,
        scopes: ['user:inference'],
      },
      isLoading: false,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    vi.mocked(requestEventsFeed.useRequestEventsFeed).mockReturnValue(
      feedState(),
    );

    renderRoute();

    expect(screen.getByTestId('upstream-metadata-strip').className).toContain(
      'min-h-9',
    );
    expect(screen.queryByTestId('quota-history-legend-slot')).toBeNull();
    const rangeControl = screen.getByTestId('quota-history-range-control');
    const rangeItems = within(rangeControl).getAllByRole('radio');
    expect(rangeItems).toHaveLength(4);
    for (const rangeItem of rangeItems) {
      expect(rangeItem.className).toContain('md:h-[1.625rem]');
    }
    const loadedOauthGrid = screen.getByTestId('oauth-status-loaded-grid');
    expect(loadedOauthGrid.className).toContain('space-y-3');
    expect(
      screen.getByText('No recent requests for this upstream'),
    ).toBeDefined();
  });
});

describe('/upstreams desktop auto-select', () => {
  test('waits for quota before picking the first row of the usage-ranked list', () => {
    const originalMatchMedia = window.matchMedia;
    Object.defineProperty(window, 'matchMedia', {
      writable: true,
      value: vi.fn().mockReturnValue({ matches: true }),
    });
    try {
      searchState = {};
      vi.mocked(queries.useStatus).mockReturnValue(
        queryResult({ upstreams: [] }),
      );

      const view = renderRoute();
      // Quota still loading: the ranking is not final, so nothing is picked.
      expect(navigateMock).not.toHaveBeenCalled();

      vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
        queryResult(quotaLatestData(upstream, 0.42)),
      );
      view.rerender(routeElement());

      expect(navigateMock).toHaveBeenCalledTimes(1);
      const { search } = navigateMock.mock.calls[0][0] as {
        search: (previous: object) => { selectedId?: string };
      };
      expect(search({}).selectedId).toBe(upstream.id);
    } finally {
      Object.defineProperty(window, 'matchMedia', {
        writable: true,
        value: originalMatchMedia,
      });
    }
  });
});

describe('/upstreams refresh retention', () => {
  test('keeps OAuth detail data during a delayed range refresh and swaps it only after success', () => {
    let phase: 'old' | 'new' = 'old';
    let isPlaceholderData = false;
    const phaseData = {
      old: {
        utilization: 0.42,
        accountEmail: 'old@example.com',
        scope: 'old-scope',
        requestModel: 'old-quota-model',
      },
      new: {
        utilization: 0.68,
        accountEmail: 'new@example.com',
        scope: 'new-scope',
        requestModel: 'new-quota-model',
      },
    } as const;

    vi.mocked(queries.useStatus).mockImplementation(() =>
      queryResult(
        {
          upstreams: [
            {
              id: upstream.id,
              status: 'active',
              last_apply_error: null,
            },
            {
              id: apiKeyUpstream.id,
              status: 'active',
              last_apply_error: null,
            },
          ],
        },
        { isPlaceholderData },
      ),
    );
    vi.mocked(queries.useSubscriptionQuotaLatest).mockImplementation(() =>
      queryResult(quotaLatestData(upstream, phaseData[phase].utilization), {
        isPlaceholderData,
      }),
    );
    vi.mocked(queries.useSubscriptionQuotaSeries).mockImplementation(() =>
      queryResult(
        quotaSeriesData(
          upstream,
          phaseData[phase].utilization,
          phase === 'old' ? 604_800 : 3_600,
        ),
        { isPlaceholderData },
      ),
    );
    vi.mocked(queries.useUpstreamSubscriptionMetadata).mockImplementation(() =>
      queryResult(
        metadataData(
          upstream,
          phase === 'old' ? 'Pro-old' : 'Pro-new',
          phaseData[phase].accountEmail,
        ),
        { isPlaceholderData },
      ),
    );
    vi.mocked(queries.useUpstreamOAuthStatus).mockImplementation(() =>
      queryResult(oauthStatusData(upstream, phaseData[phase].scope), {
        isPlaceholderData,
      }),
    );
    vi.mocked(requestEventsFeed.useRequestEventsFeed).mockImplementation(() =>
      feedState({ pageRows: recentRows(phaseData[phase].requestModel) }),
    );

    const view = renderRoute();

    expect(screen.getByText(/old@example\.com/)).toBeDefined();
    expect(screen.getByText('old-scope')).toBeDefined();
    expect(screen.getByText('old-quota-model')).toBeDefined();
    expect(screen.getByTestId('quota-snapshot-grid').textContent).toContain(
      '42%',
    );
    const oauthSidebarRow = screen.getByRole('button', {
      name: /OAuth Primary/,
    });
    expect(oauthSidebarRow.textContent).toContain('42%');
    expect(
      screen.getByTestId('quota-history-legend-slot').textContent,
    ).toContain('5h');

    isPlaceholderData = true;
    const oneHourRange = screen.getByRole('radio', { name: '1h' });
    fireEvent.click(oneHourRange);
    expect(oneHourRange.getAttribute('aria-checked')).toBe('true');

    expect(screen.getByText(/old@example\.com/)).toBeDefined();
    expect(screen.getByText('old-scope')).toBeDefined();
    expect(screen.getByText('old-quota-model')).toBeDefined();
    expect(screen.getByTestId('quota-snapshot-grid').textContent).toContain(
      '42%',
    );
    expect(
      screen.getByTestId('quota-history-legend-slot').textContent,
    ).toContain('5h');
    expect(
      screen
        .getByTestId('upstream-metadata-strip')
        .querySelectorAll('.skeleton'),
    ).toHaveLength(0);
    expect(
      screen
        .getByTestId('quota-history-legend-slot')
        .querySelectorAll('.skeleton'),
    ).toHaveLength(0);
    expect(
      screen.getByTestId('quota-snapshot-grid').querySelectorAll('.skeleton'),
    ).toHaveLength(0);
    expect(
      screen
        .getByTestId('oauth-status-card-body')
        .querySelectorAll('.skeleton'),
    ).toHaveLength(0);
    expect(oauthSidebarRow.querySelectorAll('.skeleton')).toHaveLength(0);

    phase = 'new';
    isPlaceholderData = false;
    view.rerender(routeElement());

    expect(screen.queryByText(/old@example\.com/)).toBeNull();
    expect(screen.queryByText('old-scope')).toBeNull();
    expect(screen.queryByText('old-quota-model')).toBeNull();
    expect(screen.getByText(/new@example\.com/)).toBeDefined();
    expect(screen.getByText('new-scope')).toBeDefined();
    expect(screen.getByText('new-quota-model')).toBeDefined();
    expect(screen.getByTestId('quota-snapshot-grid').textContent).toContain(
      '68%',
    );
  });

  test('keeps API usage, the list row, and recent rows during placeholder refresh', () => {
    searchState = { selectedId: apiKeyUpstream.id };
    let phase: 'old' | 'new' = 'old';
    let isPlaceholderData = false;

    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      queryResult({
        now_unix_secs: NOW_UNIX_SECS,
        max_staleness_secs: 300,
        upstreams: [],
      }),
    );
    vi.mocked(queries.useStatus).mockReturnValue(
      queryResult({
        upstreams: [
          {
            id: upstream.id,
            status: 'active',
            last_apply_error: null,
          },
          {
            id: apiKeyUpstream.id,
            status: 'active',
            last_apply_error: null,
          },
        ],
      }),
    );
    vi.mocked(queries.useUsage).mockImplementation((_range, _step, groupBy) => {
      const old = phase === 'old';
      const data =
        groupBy === 'upstream'
          ? usageData(
              apiKeyUpstream.id,
              old ? 100 : 200,
              old ? 1_500_000 : 2_500_000,
            )
          : usageData(
              old ? 'old-usage-model' : 'new-usage-model',
              old ? 100 : 200,
              old ? 1_500_000 : 2_500_000,
            );
      return queryResult(data, { isPlaceholderData });
    });
    // The API usage card reads the key's own usage endpoint.
    vi.mocked(queries.useUpstreamKeyUsage).mockImplementation(() => {
      const old = phase === 'old';
      return queryResult(
        {
          ...usageData(
            old ? 'old-usage-model' : 'new-usage-model',
            old ? 100 : 200,
            old ? 1_500_000 : 2_500_000,
          ),
          source: 'estimated',
          attribution: 'api_key',
          stale: false,
          totals: {
            cost_usd_micros: old ? 1_500_000 : 2_500_000,
            cost_is_estimate: true,
          },
          fix: { code: 'key_workspace_scoped_usage_unavailable' },
          month: {
            start_unix_secs: 1_759_276_800,
            end_unix_secs: 1_761_955_200,
            tokens: old ? 100 : 200,
            cost_usd_micros: old ? 1_500_000 : 2_500_000,
            billing_stop: null,
          },
        },
        { isPlaceholderData },
      );
    });
    vi.mocked(requestEventsFeed.useRequestEventsFeed).mockImplementation(() =>
      feedState({
        pageRows: recentRows(
          phase === 'old' ? 'old-request-model' : 'new-request-model',
        ),
      }),
    );

    const view = renderRoute();

    expect(screen.getByText('old-usage-model')).toBeDefined();
    expect(screen.getByText('old-request-model')).toBeDefined();
    const apiSidebarRow = screen.getByRole('button', {
      name: /API Key Backup/,
    });

    isPlaceholderData = true;
    // The shared preset starts at 7d; moving to 24h is a real range change.
    fireEvent.click(screen.getByRole('radio', { name: '24h' }));

    expect(screen.getByText('old-usage-model')).toBeDefined();
    expect(screen.getByText('old-request-model')).toBeDefined();
    expect(
      screen.getByTestId('api-usage-card').querySelectorAll('.skeleton'),
    ).toHaveLength(0);
    expect(apiSidebarRow.querySelectorAll('.skeleton')).toHaveLength(0);

    phase = 'new';
    isPlaceholderData = false;
    view.rerender(routeElement());

    expect(screen.queryByText('old-usage-model')).toBeNull();
    expect(screen.queryByText('old-request-model')).toBeNull();
    expect(screen.getByText('new-usage-model')).toBeDefined();
    expect(screen.getByText('new-request-model')).toBeDefined();
  });

  test('resets detail-local state but keeps the shared range after selection changes', () => {
    vi.mocked(queries.useUpstreams).mockReturnValue(
      queryResult({ upstreams: [upstream, secondOauthUpstream] }),
    );
    vi.mocked(queries.useStatus).mockReturnValue(
      queryResult({
        upstreams: [
          {
            id: upstream.id,
            status: 'active',
            last_apply_error: null,
          },
          {
            id: secondOauthUpstream.id,
            status: 'active',
            last_apply_error: null,
          },
        ],
      }),
    );
    vi.mocked(queries.useSubscriptionQuotaLatest).mockReturnValue(
      queryResult(quotaLatestData(upstream, 0.42)),
    );
    vi.mocked(queries.useSubscriptionQuotaSeries).mockImplementation(
      (options) =>
        options.upstreamIds === upstream.id
          ? queryResult(quotaSeriesData(upstream, 0.42))
          : queryResult(undefined, { isLoading: true, isPending: true }),
    );
    vi.mocked(queries.useUpstreamSubscriptionMetadata).mockImplementation(
      (upstreamId) =>
        upstreamId === upstream.id
          ? queryResult(
              metadataData(
                upstream,
                'Identity-old',
                'identity-old@example.com',
              ),
            )
          : queryResult(undefined, { isLoading: true, isPending: true }),
    );
    vi.mocked(queries.useUpstreamOAuthStatus).mockImplementation(
      (upstreamId) =>
        upstreamId === upstream.id
          ? queryResult(oauthStatusData(upstream, 'identity-old-scope'))
          : queryResult(undefined, { isLoading: true, isPending: true }),
    );
    vi.mocked(requestEventsFeed.useRequestEventsFeed).mockImplementation(
      (options) =>
        options?.filters?.upstream_id === upstream.id
          ? feedState({ pageRows: recentRows('identity-old-model') })
          : feedState({ loading: true }),
    );

    const view = renderRoute();
    expect(screen.getByText(/identity-old@example\.com/)).toBeDefined();
    expect(screen.getByText('identity-old-scope')).toBeDefined();
    expect(screen.getByText('identity-old-model')).toBeDefined();

    const oneHourRange = screen.getByRole('radio', { name: '1h' });
    fireEvent.click(oneHourRange);
    expect(oneHourRange.getAttribute('aria-checked')).toBe('true');

    searchState = { selectedId: secondOauthUpstream.id };
    view.rerender(routeElement());

    // The range is the shared preset, not detail-local: it carries over.
    const keptRangeControl = screen.getByTestId('quota-history-range-control');
    expect(
      within(keptRangeControl)
        .getByRole('radio', { name: '1h' })
        .getAttribute('aria-checked'),
    ).toBe('true');
    expect(
      within(keptRangeControl)
        .getByRole('radio', { name: '7d' })
        .getAttribute('aria-checked'),
    ).toBe('false');
    expect(screen.queryByText(/identity-old@example\.com/)).toBeNull();
    expect(screen.queryByText('identity-old-scope')).toBeNull();
    expect(screen.queryByText('identity-old-model')).toBeNull();
    expect(
      screen.queryByTestId('quota-snapshot-grid')?.textContent ?? '',
    ).not.toContain('42%');
    expect(screen.getByTestId('upstream-metadata-loading')).toBeDefined();
    expect(
      screen
        .getByTestId('quota-history-legend-slot')
        .querySelectorAll('.skeleton'),
    ).toHaveLength(2);
    expect(screen.getByTestId('oauth-status-loading-grid')).toBeDefined();
    const requestTable = screen.getByText('Timestamp').closest('table');
    expect(requestTable?.querySelectorAll('tbody tr')).toHaveLength(5);
    expect(requestEventsFeed.useRequestEventsFeed).toHaveBeenLastCalledWith({
      filters: {
        upstream_id: secondOauthUpstream.id,
        event_kind_set: ['messages', 'completions'],
      },
      providers: ['anthropic'],
      mode: 'infinite',
      initialHistoryLimit: 500,
      pageSize: 50,
      maxRetained: 500,
    });
    expect(
      screen.getByText(
        `No subscription quota data for ${secondOauthUpstream.name}`,
      ),
    ).toBeDefined();
  });
});

describe('/upstreams mutation pending UX', () => {
  test('creating an API-key upstream locks the modal through credential installation', async () => {
    const shell = Promise.withResolvers<Upstream>();
    const create = vi.fn().mockReturnValue(shell.promise);
    const install = vi.fn().mockReturnValue(inFlight());
    vi.mocked(queries.useInstallUpstreamApiKey).mockReturnValue({
      ...mutationResult(),
      mutateAsync: install,
    } as never);
    vi.mocked(queries.useCreateUpstream).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: create,
      isPending: false,
      reset: vi.fn(),
    } as never);
    // A workspace-bound key: the check goes straight to Finish.
    vi.mocked(api.preflightApiKey).mockResolvedValue({
      verdict: 'ok',
      key_class: 'workspace_bound',
      inference: 'ok',
      workspace: { mode: 'bound', id: 'wrkspc_01TestBound4f2a' },
      workspace_list: 'not_applicable',
      usage_report: 'not_applicable',
      key_type: 'workspace',
      remediation: [{ code: 'key_workspace_scoped_usage_unavailable' }],
    });

    const view = renderRoute();
    fireEvent.click(screen.getByRole('button', { name: 'Add upstream' }));

    let dialog = screen.getByRole('dialog', { name: 'New upstream' });
    fireEvent.click(within(dialog).getByRole('button', { name: /Anthropic/ }));
    fireEvent.click(within(dialog).getByRole('button', { name: /API key/ }));
    fireEvent.change(within(dialog).getByPlaceholderText(/sk-ant-/), {
      target: { value: 'sk-ant-api03-test' },
    });
    // The endpoint is a named reveal link; Base URL is never shown by default.
    expect(
      within(dialog).queryByRole('textbox', { name: /Base URL/ }),
    ).toBeNull();
    expect(
      within(dialog)
        .getByRole('button', { name: 'Use a custom endpoint' })
        .getAttribute('aria-expanded'),
    ).toBe('false');
    await act(async () => {
      fireEvent.click(
        within(dialog).getByRole('button', { name: 'Check key' }),
      );
    });
    await within(dialog).findByRole('heading', { name: 'Key verified' });
    expect(api.preflightApiKey).toHaveBeenCalledTimes(1);
    expect(vi.mocked(api.preflightApiKey).mock.calls[0]?.[0]).toEqual({
      api_key_value: 'sk-ant-api03-test',
    });

    // Finish: the name is prefilled; Add upstream submits once.
    expect(
      within(dialog).getByRole('heading', { name: 'Key verified' }),
    ).toBeDefined();
    // Finish speaks Access's vocabulary for the same key state.
    expect(within(dialog).getByText('Key accepted')).toBeDefined();
    expect(within(dialog).queryByText('Working')).toBeNull();
    const nameInput = within(dialog).getByRole('textbox', {
      name: /Upstream name/,
    }) as HTMLInputElement;
    expect(nameInput.value).toBe('Anthropic API key');
    fireEvent.change(nameInput, { target: { value: 'api-key-primary' } });
    fireEvent.click(within(dialog).getByTestId('upstream-connect-submit'));
    expect(create).toHaveBeenCalledTimes(1);
    expect(create).toHaveBeenCalledWith({
      name: 'api-key-primary',
      kind: 'anthropic_api_key',
    });
    expect(install).not.toHaveBeenCalled();

    vi.mocked(queries.useCreateUpstream).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: create,
      isPending: true,
      reset: vi.fn(),
    } as never);
    view.rerender(routeElement());

    dialog = screen.getByRole('dialog', { name: 'New upstream' });
    const adding = within(dialog).getByTestId('upstream-connect-submit');
    expect(adding.textContent).toContain('Adding…');
    expect(adding.hasAttribute('disabled')).toBe(true);
    expect(adding.getAttribute('aria-busy')).toBe('true');
    expect(adding.querySelector('svg.animate-spin')).not.toBeNull();
    expect(
      within(dialog)
        .getByRole('button', { name: 'Back' })
        .hasAttribute('disabled'),
    ).toBe(true);
    expect(
      within(dialog)
        .getByRole('button', { name: 'Cancel' })
        .hasAttribute('disabled'),
    ).toBe(true);
    expect(
      within(dialog)
        .getByRole('button', { name: 'Close dialog' })
        .hasAttribute('disabled'),
    ).toBe(true);
    for (const control of within(dialog).getAllByRole('textbox')) {
      expect(control.hasAttribute('disabled')).toBe(true);
    }

    fireEvent.click(adding);
    fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
    expect(create).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('dialog', { name: 'New upstream' })).toBeDefined();

    await act(async () => {
      shell.resolve(apiKeyUpstream);
    });
    expect(install).toHaveBeenCalledExactlyOnceWith({
      id: apiKeyUpstream.id,
      spec_revision: apiKeyUpstream.spec_revision,
      body: {
        api_key_value: 'sk-ant-api03-test',
        clear_workspace_id: true,
        skip_preflight: undefined,
      },
    });

    vi.mocked(queries.useCreateUpstream).mockReturnValue(
      mutationResult() as never,
    );
    vi.mocked(queries.useInstallUpstreamApiKey).mockReturnValue({
      ...mutationResult(),
      mutateAsync: install,
      isPending: true,
    } as never);
    view.rerender(routeElement());

    expect(
      within(dialog)
        .getByTestId('upstream-connect-submit')
        .hasAttribute('disabled'),
    ).toBe(true);
    fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
    expect(screen.getByRole('dialog', { name: 'New upstream' })).toBeDefined();
  });

  test('OAuth final save retains its account context and submits once while pending', async () => {
    const startDraft = vi.fn().mockResolvedValue({
      authorize_url: OAUTH_AUTHORIZE_URL,
      state_token: OAUTH_STATE_TOKEN,
    });
    const completeDraft = vi.fn().mockResolvedValue(
      draftCompleteResult({
        organization_metadata: subscriptionMetadataResponse(upstream, {
          email: 'alice@example.com',
          uuid: 'acct-a',
        }).organization_metadata,
      }),
    );
    const createFromDraft = vi.fn().mockReturnValue(inFlight());
    vi.mocked(queries.useStartOauthDraft).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: startDraft,
      isPending: false,
      reset: vi.fn(),
    } as never);
    vi.mocked(queries.useCompleteOauthDraft).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: completeDraft,
      isPending: false,
      reset: vi.fn(),
    } as never);
    vi.mocked(queries.useCreateFromOauthDraft).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: createFromDraft,
      isPending: false,
      reset: vi.fn(),
    } as never);

    const view = renderRoute();
    const dialog = await openCreateToSignIn();

    // The authorize URL is the sign-in link's target — never rendered as raw
    // text — and the draft's state token stays internal.
    const signIn = within(dialog).getByRole('link', {
      name: 'Sign in with Claude',
    });
    expect(signIn.getAttribute('href')).toBe(OAUTH_AUTHORIZE_URL);
    expect(within(dialog).queryByText(OAUTH_AUTHORIZE_URL)).toBeNull();
    expect(within(dialog).queryByText(OAUTH_STATE_TOKEN)).toBeNull();

    // A pasted code that parses cleanly submits without pressing Connect.
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'I already have a code' }),
    );
    const input = within(dialog).getByRole('textbox', {
      name: 'Authorization code',
    });
    fireEvent.paste(input, {
      clipboardData: { getData: () => OAUTH_CODE },
    });
    await within(dialog).findByText('Signed in');

    expect(startDraft).toHaveBeenCalledTimes(1);
    expect(startDraft).toHaveBeenCalledWith();
    expect(completeDraft).toHaveBeenCalledTimes(1);
    expect(completeDraft).toHaveBeenCalledWith({
      state_token: OAUTH_STATE_TOKEN,
      code: OAUTH_CODE,
    });

    // The finish step keeps the exchanged account visible alongside the name.
    expect(within(dialog).getByText('alice@example.com')).toBeDefined();
    const nameInput = within(dialog).getByRole('textbox', {
      name: /Upstream name/,
    }) as HTMLInputElement;
    expect(nameInput.value).toBe('OAuth Account');
    fireEvent.change(nameInput, { target: { value: 'Renamed OAuth' } });

    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Add upstream' }),
    );
    expect(createFromDraft).toHaveBeenCalledTimes(1);
    // The edited name wins over the suggested one; the draft token travels.
    expect(createFromDraft).toHaveBeenCalledWith({
      state_token: OAUTH_STATE_TOKEN,
      name: 'Renamed OAuth',
    });

    vi.mocked(queries.useCreateFromOauthDraft).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: createFromDraft,
      isPending: true,
      reset: vi.fn(),
    } as never);
    view.rerender(routeElement());

    // The account card stays rendered while the save is in flight.
    expect(within(dialog).getByText('alice@example.com')).toBeDefined();
    const adding = within(dialog).getByRole('button', { name: 'Adding…' });
    expect(adding.hasAttribute('disabled')).toBe(true);
    expect(adding.getAttribute('aria-busy')).toBe('true');
    expect(adding.querySelector('svg.animate-spin')).not.toBeNull();
    expect(
      within(dialog)
        .getByRole('button', { name: 'Close dialog' })
        .hasAttribute('disabled'),
    ).toBe(true);
    expect(
      within(dialog)
        .getByRole('textbox', { name: /Upstream name/ })
        .hasAttribute('disabled'),
    ).toBe(true);

    fireEvent.click(adding);
    fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
    expect(createFromDraft).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('dialog', { name: 'New upstream' })).toBeDefined();
  });

  test('toggle asks for confirmation, then shows progress and prevents a second change', () => {
    const mutate = vi.fn();
    vi.mocked(queries.useUpdateUpstreamWarmupSettings).mockReturnValue({
      mutate,
      isPending: false,
      variables: undefined,
      reset: vi.fn(),
    } as never);

    const view = renderRoute();
    const toggle = screen.getByRole('switch', { name: 'Enabled' });
    fireEvent.click(toggle);

    // The switch alone never changes the pool: it opens a confirmation that
    // names the impact, including the warm-up side effect.
    expect(mutate).not.toHaveBeenCalled();
    const confirm = screen.getByRole('alertdialog', {
      name: 'Disable upstream?',
    });
    expect(confirm.textContent).toContain('will stop receiving requests.');
    expect(confirm.textContent).toContain('Warm-up is turned off too.');
    fireEvent.click(within(confirm).getByRole('button', { name: 'Disable' }));

    expect(mutate).toHaveBeenCalledTimes(1);
    expect(mutate).toHaveBeenCalledWith(
      {
        id: upstream.id,
        body: { enabled: false, warmup_enabled: false },
        spec_revision: upstream.spec_revision,
      },
      expect.anything(),
    );

    vi.mocked(queries.useUpdateUpstreamWarmupSettings).mockReturnValue({
      mutate,
      isPending: true,
      variables: { body: { enabled: false } },
      reset: vi.fn(),
    } as never);
    view.rerender(routeElement());

    const pendingToggle = screen.getByRole('switch', { name: 'Enabled' });
    expect(pendingToggle.hasAttribute('disabled')).toBe(true);
    const status = screen.getByTestId('detail-enabled-pending');
    expect(status.getAttribute('role')).toBe('status');
    expect(status.textContent).toContain('Disabling...');
    expect(status.querySelector('svg.animate-spin')).not.toBeNull();

    fireEvent.click(pendingToggle);
    expect(mutate).toHaveBeenCalledTimes(1);
  });

  test('OAuth start shows progress and completion locks the authorization modal', async () => {
    mockOAuthCredential(upstream, 'user:inference', {
      has_credentials: false,
      status: 'missing',
      expires_at_unix_secs: null,
      refresh_token_present: false,
      refresh_token_expires_at_unix_secs: null,
      mode: null,
      can_refresh: false,
    });
    // The session auto-starts when the dialog opens, so deferred promises let
    // the test observe the in-flight phases deterministically.
    const startResolution = Promise.withResolvers<{
      authorize_url: string;
      state_token: string;
      revision: number;
    }>();
    const completeResolution = Promise.withResolvers<{
      upstream_id: string;
      expires_at_unix_secs: number;
      access_token_fingerprint: string;
      mode: string;
      long_lived_fallback: boolean;
      fallback_reason: null;
      granted_expires_in_secs: null;
    }>();
    const start = vi.fn().mockReturnValue(startResolution.promise);
    const complete = vi.fn().mockReturnValue(completeResolution.promise);
    vi.mocked(queries.useOAuthStart).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: start,
      isPending: false,
      reset: vi.fn(),
    } as never);
    vi.mocked(queries.useOAuthComplete).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: complete,
      isPending: false,
      reset: vi.fn(),
    } as never);

    renderRoute();

    // The reconnect notice is the prominent entry point; the OAuth card keeps
    // its own Connect button, so scope the click to the notice's status role.
    const reconnectNotice = statusNoticeNamed('OAuth not connected');
    expect(
      within(reconnectNotice).getByText('OAuth not connected'),
    ).toBeDefined();
    fireEvent.click(
      within(reconnectNotice).getByRole('button', { name: 'Connect' }),
    );

    // First connection for this upstream, so the dialog says Connect.
    const dialog = screen.getByRole('dialog', {
      name: 'Connect OAuth Primary',
    });
    expect(start).toHaveBeenCalledTimes(1);
    // The start request carries no mode: cc-lb always requests the
    // long-lived grant and decides the outcome itself.
    expect(start).toHaveBeenCalledWith({ id: upstream.id });

    // While the draft is in flight the sign-in control shows progress and
    // stays inert.
    const preparing = within(dialog).getByText('Preparing sign-in…');
    expect(preparing.querySelector('svg.animate-spin')).not.toBeNull();
    expect(preparing.closest('a')).toBeNull();
    expect(
      within(dialog).queryByRole('link', { name: 'Sign in with Claude' }),
    ).toBeNull();

    await act(async () => {
      startResolution.resolve({
        authorize_url: OAUTH_AUTHORIZE_URL,
        state_token: OAUTH_STATE_TOKEN,
        revision: 2,
      });
    });

    const signIn = within(dialog).getByRole('link', {
      name: 'Sign in with Claude',
    });
    expect(signIn.getAttribute('href')).toBe(OAUTH_AUTHORIZE_URL);
    expect(signIn.getAttribute('target')).toBe('_blank');
    expect(within(dialog).queryByText(OAUTH_AUTHORIZE_URL)).toBeNull();
    expect(within(dialog).queryByText(OAUTH_STATE_TOKEN)).toBeNull();

    // Typing a code (not pasting) waits for the Connect click.
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'I already have a code' }),
    );
    const codeInput = within(dialog).getByRole('textbox', {
      name: 'Authorization code',
    });
    fireEvent.change(codeInput, { target: { value: OAUTH_CODE } });
    expect(complete).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole('button', { name: 'Connect' }));
    expect(complete).toHaveBeenCalledTimes(1);
    expect(complete).toHaveBeenCalledWith({
      id: upstream.id,
      state_token: OAUTH_STATE_TOKEN,
      code: OAUTH_CODE,
    });

    // While the exchange is in flight the dialog locks: input, Connect, Back
    // and Cancel all stay disabled and dismissal is blocked.
    const connecting = within(dialog).getByRole('button', {
      name: 'Connecting…',
    });
    expect(connecting.hasAttribute('disabled')).toBe(true);
    expect(connecting.getAttribute('aria-busy')).toBe('true');
    expect(connecting.querySelector('svg.animate-spin')).not.toBeNull();
    for (const control of [
      within(dialog).getByRole('textbox', { name: 'Authorization code' }),
      within(dialog).getByRole('button', { name: 'Back' }),
      within(dialog).getByRole('button', { name: 'Cancel' }),
      within(dialog).getByRole('button', { name: 'Close dialog' }),
    ]) {
      expect(control.hasAttribute('disabled')).toBe(true);
    }

    fireEvent.click(connecting);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
    expect(complete).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole('dialog', { name: 'Connect OAuth Primary' }),
    ).toBeDefined();

    // A successful exchange keeps the dialog open on its success step.
    await act(async () => {
      completeResolution.resolve({
        upstream_id: upstream.id,
        expires_at_unix_secs: NOW_UNIX_SECS + 3_600,
        access_token_fingerprint: 'fp',
        mode: 'long_lived_365d',
        long_lived_fallback: false,
        fallback_reason: null,
        granted_expires_in_secs: null,
      });
    });
    await within(dialog).findByText('Connected');
    expect(within(dialog).getByRole('button', { name: 'Done' })).toBeDefined();
    expect(api.triggerSubscriptionMetadataRefresh).toHaveBeenCalledWith(
      upstream.id,
    );
  });

  test('delete confirmation remains open and locked until deletion succeeds', () => {
    const mutate = vi.fn();
    vi.mocked(queries.useDeleteUpstream).mockReturnValue({
      mutate,
      isPending: false,
      reset: vi.fn(),
    } as never);

    const view = renderRoute();
    fireEvent.click(screen.getByRole('button', { name: 'Delete' }));

    let dialog = screen.getByRole('alertdialog', {
      name: 'Delete upstream?',
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Delete' }));
    expect(mutate).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole('alertdialog', { name: 'Delete upstream?' }),
    ).toBeDefined();

    vi.mocked(queries.useDeleteUpstream).mockReturnValue({
      mutate,
      isPending: true,
      reset: vi.fn(),
    } as never);
    view.rerender(routeElement());

    dialog = screen.getByRole('alertdialog', { name: 'Delete upstream?' });
    expect(within(dialog).getByText('OAuth Primary')).toBeDefined();
    expect(
      within(dialog)
        .getByRole('button', { name: 'Cancel' })
        .hasAttribute('disabled'),
    ).toBe(true);
    const deleting = within(dialog).getByRole('button', {
      name: 'Deleting...',
    });
    expect(deleting.hasAttribute('disabled')).toBe(true);
    expect(deleting.getAttribute('aria-busy')).toBe('true');
    expect(deleting.querySelector('svg.animate-spin')).not.toBeNull();

    fireEvent.click(deleting);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
    expect(mutate).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole('alertdialog', { name: 'Delete upstream?' }),
    ).toBeDefined();
  });
});

describe('/upstreams OAuth card', () => {
  function mockOAuthStatus(refreshTokenExpiresAt: number | null) {
    mockOAuthCredential(upstream, 'user:inference', {
      refresh_token_expires_at_unix_secs: refreshTokenExpiresAt,
    });
  }

  test('shows the refresh-token expiry as a relative time when known', () => {
    mockOAuthStatus(Math.floor(Date.now() / 1000) + 29 * 24 * 60 * 60);

    renderRoute();

    const expiry = screen.getByTestId('oauth-refresh-token-expiry');
    expect(expiry.textContent).toContain('Expires');
    expect(expiry.textContent).toMatch(/in \d+ (weeks?|months?|days?)/);
  });

  test('omits the refresh-token expiry when the endpoint never reported one', () => {
    mockOAuthStatus(null);

    renderRoute();

    expect(screen.queryByTestId('oauth-refresh-token-expiry')).toBeNull();
    expect(screen.getByTestId('oauth-status-loaded-grid')).toBeDefined();
  });

  test.each([
    'status_400_retryable',
    'status_429',
    'status_503',
    'network',
    'storage',
    'parse',
  ])(
    'shows an observed non-terminal renewal failure %s as retrying',
    (last_apply_error) => {
      mockOAuthCredential(
        { ...upstream, status: { ...upstream.status, last_apply_error } },
        'user:inference',
      );

      renderRoute();

      expect(screen.getByTestId('oauth-current-status').textContent).toBe(
        'Retrying',
      );
      expect(screen.queryByRole('alert')).toBeNull();
    },
  );

  test('a renewable elapsed access token is renewing, not disconnected', () => {
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
      queryResult(
        oauthStatusData(upstream, 'user:inference', {
          status: 'expired',
          expires_at_unix_secs: Math.floor(Date.now() / 1000) - 1,
        }),
      ),
    );
    renderRoute();

    expect(screen.getByTestId('oauth-current-status').textContent).toBe(
      'Renewing',
    );
    expect(screen.queryByRole('alert')).toBeNull();
  });

  test('an expired access token without renewal is an expired login', () => {
    mockOAuthCredential(upstream, 'user:inference', {
      status: 'expired',
      expires_at_unix_secs: Math.floor(Date.now() / 1000) - 1,
      refresh_token_present: false,
      refresh_token_expires_at_unix_secs: null,
    });
    renderRoute();

    expect(screen.getByTestId('oauth-current-status').textContent).toBe(
      'Login expired',
    );
    expect(screen.getByRole('alert')).toBeDefined();
  });

  test('unknown credential mode does not imply a usable credential', () => {
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
      queryResult(oauthStatusData(upstream, 'user:inference', { mode: null })),
    );
    renderRoute();

    expect(screen.getByTestId('oauth-current-status').textContent).toBe(
      'Unknown',
    );
  });

  test('a failed credential lookup does not imply the account is disconnected', () => {
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue({
      data: undefined,
      isPending: false,
      isError: true,
    } as never);
    renderRoute();

    expect(screen.getByTestId('oauth-current-status').textContent).toBe(
      'Unavailable',
    );
    expect(
      screen.getByText(/Credential status could not be loaded/),
    ).toBeDefined();
    expect(
      screen.queryByText(/Use Connect to authorize this upstream/),
    ).toBeNull();
  });

  test('unreadable stored credentials remain a reconnect error', () => {
    mockOAuthCredential(upstream, 'user:inference', {
      status: 'corrupted',
      expires_at_unix_secs: null,
      refresh_token_present: false,
      refresh_token_expires_at_unix_secs: null,
      mode: null,
      can_refresh: false,
    });
    renderRoute();

    expect(screen.getByTestId('oauth-current-status').textContent).toBe(
      'Reconnect required',
    );
    expect(
      within(screen.getByRole('alert')).getByRole('button', {
        name: 'Reconnect',
      }),
    ).toBeDefined();
  });

  test.each([true, false])(
    'a known terminal failure outranks a failed credential read (cached detail: %s)',
    (cached) => {
      mockOAuthCredential(
        {
          ...upstream,
          status: { ...upstream.status, last_apply_error: 'status_401' },
        },
        'user:inference',
      );
      vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
        queryResult(
          cached ? oauthStatusData(upstream, 'user:inference') : undefined,
          {
            isError: true,
            error: new api.ApiError(500, 'internal', null, 'Unavailable'),
          },
        ),
      );
      renderRoute();

      expect(screen.getByTestId('oauth-current-status').textContent).toBe(
        'Reconnect required',
      );
      expect(
        within(screen.getByRole('alert')).getByRole('button', {
          name: 'Reconnect',
        }),
      ).toBeDefined();
      expect(
        screen.getByText(/Credential status could not be loaded/),
      ).toBeDefined();
    },
  );

  test.each(['status_400', 'status_401', 'refresh_token_expired'])(
    'a terminal renewal failure %s stays actionable until the live record clears',
    (last_apply_error) => {
      // The runtime /status snapshot reports no error; only the upstream
      // record's live last_apply_error drives the classifier.
      vi.mocked(queries.useStatus).mockReturnValue({
        data: {
          upstreams: [
            {
              id: upstream.id,
              name: upstream.name,
              status: 'applied',
              last_apply_at_unix_secs: NOW_UNIX_SECS,
              last_apply_error: null,
            },
          ],
        },
        isLoading: false,
        isPending: false,
        isPlaceholderData: false,
      } as never);
      const failingUpstream: Upstream = {
        ...upstream,
        status: { ...upstream.status, last_apply_error },
      };
      mockOAuthCredential(failingUpstream, 'user:inference');

      const view = renderRoute();

      const notice = screen.getByRole('alert');
      expect(
        within(notice).getByRole('button', { name: 'Reconnect' }),
      ).toBeDefined();
      expect(screen.getByTestId('oauth-current-status').textContent).toBe(
        last_apply_error === 'refresh_token_expired'
          ? 'Login expired'
          : 'Reconnect required',
      );

      mockOAuthCredential(upstream, 'user:inference');
      view.rerender(routeElement());

      expect(screen.queryByRole('alert')).toBeNull();
      expect(screen.getByTestId('oauth-current-status').textContent).toBe(
        'Connected',
      );
    },
  );
});

describe('/upstreams essential provider connection facts', () => {
  function mockProviderCredential(
    kind: 'openai_oauth' | 'gemini_oauth',
    overrides: Partial<api.OAuthReconnectProjection> = {},
    lastApplyError: string | null = null,
  ) {
    const subscription: Upstream = {
      ...upstream,
      kind,
      status: { ...upstream.status, last_apply_error: lastApplyError },
    };
    vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
      queryResult({
        organization_metadata: null,
        subscription_metadata: null,
        account_email: 'operator@example.com',
        account_id: kind === 'openai_oauth' ? 'workspace-123' : null,
        project_id: kind === 'gemini_oauth' ? 'project-123' : null,
        plan: kind === 'openai_oauth' ? 'team' : 'standard-tier',
      }),
    );
    mockOAuthCredential(
      subscription,
      'openid profile email',
      {
        expires_at_unix_secs: NOW_UNIX_SECS + 3600,
        refresh_token_expires_at_unix_secs: null,
        ...overrides,
      },
      [],
    );
  }

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s shows only account identity and endpoint when healthy',
    (kind) => {
      mockProviderCredential(kind);
      renderRoute();

      const connection = screen.getByTestId('provider-oauth-connection');
      const header = document.querySelector(
        '[data-detail-header]',
      ) as HTMLElement;
      expect(within(header).getByText('operator@example.com')).toBeDefined();
      expect(
        within(header).getByText(
          kind === 'openai_oauth' ? 'ChatGPT Team' : 'Standard Tier',
        ),
      ).toBeDefined();
      expect(
        within(header).getByText(
          kind === 'openai_oauth'
            ? 'Workspace: workspace-123'
            : 'Project: project-123',
        ),
      ).toBeDefined();
      expect(connection.textContent).not.toContain('operator@example.com');
      expect(connection.textContent).not.toContain('workspace-123');
      expect(connection.textContent).not.toContain('project-123');
      expect(within(connection).getByText('Endpoint')).toBeDefined();
      expect(connection.textContent).not.toMatch(
        /connected|refresh|token|expir|rotate|scope|client|profile|Antigravity|Gemini CLI|long-lived/i,
      );
      expect(screen.queryByRole('heading', { name: 'Credential' })).toBeNull();
      expect(
        screen.queryByRole('heading', { name: 'Account metadata' }),
      ).toBeNull();
      expect(screen.queryByTestId('oauth-current-status')).toBeNull();
      expect(screen.queryByRole('alert')).toBeNull();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s keeps a valid access-only import free of renewal and reconnect warnings',
    (kind) => {
      mockProviderCredential(kind, {
        status: 'active',
        mode: 'long_lived_365d',
        can_refresh: false,
        refresh_token_present: false,
        refresh_token_expires_at_unix_secs: null,
        expires_at_unix_secs: NOW_UNIX_SECS + 3600,
      });
      renderRoute();

      expect(screen.getByTestId('provider-oauth-connection')).toBeDefined();
      expect(screen.queryByText('Sign-in incomplete')).toBeNull();
      expect(screen.queryByText('Renewal unavailable')).toBeNull();
      expect(screen.queryByTestId('oauth-current-status')).toBeNull();
      expect(screen.getAllByRole('button', { name: 'Reconnect' })).toHaveLength(
        1,
      );
      expect(screen.queryByRole('alert')).toBeNull();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s does not expose an automatically renewed access-token deadline',
    (kind) => {
      mockProviderCredential(kind, {
        status: 'expired',
        expires_at_unix_secs: NOW_UNIX_SECS - 1,
      });
      renderRoute();

      expect(screen.queryByText(/Expires|Renewing|Deadline:/)).toBeNull();
      expect(screen.queryByRole('alert')).toBeNull();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s omits unreported account fields rather than placeholder facts',
    (kind) => {
      mockProviderCredential(kind);
      vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
        queryResult({
          organization_metadata: null,
          subscription_metadata: null,
          account_email: null,
          account_id: null,
          project_id: null,
          plan: null,
        }),
      );
      renderRoute();

      const connection = screen.getByTestId('provider-oauth-connection');
      expect(connection.textContent).not.toMatch(
        /Not reported|Email|Plan|Tier|Workspace|Project/,
      );
      expect(within(connection).getByText('Endpoint')).toBeDefined();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s shows one concise refresh-failure notice without requiring reconnect',
    (kind) => {
      mockProviderCredential(kind, {}, 'network');
      renderRoute();

      const notice = screen
        .getByText('The latest account refresh failed.')
        .closest('[role="status"]') as HTMLElement;
      expect(within(notice).getByText('Refresh failing')).toBeDefined();
      expect(notice.textContent).toContain(
        'The latest account refresh failed.',
      );
      expect(within(notice).queryByRole('button')).toBeNull();
      expect(screen.queryByText('Last apply failed')).toBeNull();
      expect(screen.queryByText('network')).toBeNull();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s shows an actionable sign-in deadline once, without renewal mechanics',
    (kind) => {
      mockProviderCredential(kind, {
        refresh_token_expires_at_unix_secs: NOW_UNIX_SECS + 2 * 86_400,
      });
      renderRoute();

      const notice = statusNoticeNamed('Sign-in expires soon');
      expect(within(notice).getByText('Sign-in expires soon')).toBeDefined();
      expect(notice.textContent).toContain('Deadline:');
      expect(
        within(notice).getByRole('button', { name: 'Reconnect' }),
      ).toBeDefined();
      expect(notice.textContent).not.toMatch(/token|renew|rotate|OAuth/i);
      expect(screen.queryByTestId('oauth-refresh-token-expiry')).toBeNull();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s keeps a rejected sign-in actionable with one plain-word reason',
    (kind) => {
      mockProviderCredential(kind, {}, 'status_401');
      renderRoute();

      const notice = screen.getByRole('alert');
      expect(within(notice).getByText('Sign-in rejected')).toBeDefined();
      expect(notice.textContent).toContain(
        'The provider rejected this account sign-in.',
      );
      expect(notice.textContent).not.toMatch(
        /token|renew|rotate|OAuth|status_401/i,
      );
      const reconnect = within(notice).getByRole('button', {
        name: 'Reconnect',
      });
      expect(screen.getAllByRole('button', { name: 'Reconnect' })).toHaveLength(
        2,
      );
      fireEvent.click(reconnect);
      expect(screen.getByRole('dialog')).toBeDefined();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s reports unavailable status without inventing a healthy connection',
    (kind) => {
      mockProviderCredential(kind);
      vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
        queryResult(undefined, { isError: true }),
      );
      renderRoute();

      expect(
        screen.getByText(/Connection status could not be loaded/),
      ).toBeDefined();
      expect(screen.queryByText('Connected')).toBeNull();
      expect(screen.queryByText('Account not connected')).toBeNull();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s renders Reconnect on a healthy bound card and opens the dialog',
    (kind) => {
      mockProviderCredential(kind);
      renderRoute();

      expect(screen.queryByRole('alert')).toBeNull();
      const reconnect = screen.getByRole('button', { name: 'Reconnect' });
      fireEvent.click(reconnect);

      const dialog = screen.getByRole('dialog');
      expect(
        within(dialog).getByRole('heading', {
          name: `Reconnect ${upstream.name}`,
        }),
      ).toBeDefined();
    },
  );

  test.each(['openai_oauth', 'gemini_oauth'] as const)(
    '%s renders Connect when no credential is bound and opens the dialog',
    (kind) => {
      mockProviderCredential(kind, {
        status: 'missing',
        has_credentials: false,
        expires_at_unix_secs: null,
        refresh_token_present: false,
        refresh_token_expires_at_unix_secs: null,
      });
      renderRoute();

      expect(screen.getAllByRole('button', { name: 'Connect' })).toHaveLength(
        2,
      );
      const connectionSection = screen
        .getByRole('heading', { name: /^Connection/ })
        .closest('section') as HTMLElement;
      fireEvent.click(
        within(connectionSection).getByRole('button', { name: 'Connect' }),
      );

      const dialog = screen.getByRole('dialog');
      expect(
        within(dialog).getByRole('heading', {
          name: `Connect ${upstream.name}`,
        }),
      ).toBeDefined();
    },
  );

  test('keeps Anthropic refreshing copy unchanged', () => {
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
      queryResult(oauthStatusData(upstream, 'user:inference')),
    );
    renderRoute();

    const credential = screen.getByTestId('oauth-status-loaded-grid');
    fireEvent.click(
      within(credential).getByRole('button', {
        name: 'Credential mode details',
      }),
    );
    expect(
      screen.getByText(
        'Auto-refreshes while valid; reauthorize about every 30 days.',
      ),
    ).toBeDefined();
    expect(credential.textContent).not.toMatch(/OpenAI sign-in|Google sign-in/);
  });
});

describe('/upstreams long-lived OAuth credential', () => {
  test('shows a stored-but-unused refresh token and no expiry for a long-lived credential', () => {
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
      queryResult(
        oauthStatusData(upstream, 'user:inference', {
          mode: 'long_lived_365d',
          can_refresh: false,
          refresh_token_expires_at_unix_secs: null,
        }),
      ),
    );

    renderRoute();

    expect(screen.queryByTestId('oauth-refresh-token-expiry')).toBeNull();
    const refreshRow = screen.getByText('Refresh token')
      .parentElement as HTMLElement;
    expect(within(refreshRow).getByText('Stored, unused')).toBeDefined();
  });

  test('keeps the healthy Long-lived badge when the stored refresh-token clock has lapsed', () => {
    const now = Math.floor(Date.now() / 1000);
    mockOAuthCredential(upstream, 'user:inference', {
      mode: 'long_lived_365d',
      can_refresh: false,
      expires_at_unix_secs: now + 330 * 24 * 60 * 60,
      refresh_token_expires_at_unix_secs: now - 24 * 60 * 60,
    });

    renderRoute();

    expect(screen.getByText('Long-lived')).toBeDefined();
    expect(screen.queryByText('Login expired')).toBeNull();
    expect(screen.queryByTestId('oauth-refresh-token-expiry')).toBeNull();
  });

  test('labels the credential mode for long-lived and refreshing credentials', () => {
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
      queryResult(
        oauthStatusData(upstream, 'user:inference', {
          mode: 'long_lived_365d',
          can_refresh: false,
          refresh_token_expires_at_unix_secs: null,
        }),
      ),
    );

    renderRoute();
    expect(
      within(screen.getByTestId('oauth-credential-mode')).getByText(
        '365-day token',
      ),
    ).toBeDefined();

    cleanup();
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
      queryResult(oauthStatusData(upstream, 'user:inference')),
    );

    renderRoute();
    expect(
      within(screen.getByTestId('oauth-credential-mode')).getByText(
        'Refreshing',
      ),
    ).toBeDefined();
  });

  test('shows the fallback notice only when the long-lived exchange fell back', async () => {
    let fallbackReason: 'rejected' | 'clamped' | 'scope_rejected' | null = null;
    const startDraft = vi.fn().mockResolvedValue({
      authorize_url: OAUTH_AUTHORIZE_URL,
      state_token: OAUTH_STATE_TOKEN,
    });
    const completeDraft = vi.fn().mockImplementation(() =>
      Promise.resolve(
        draftCompleteResult({
          mode: fallbackReason === null ? 'long_lived_365d' : 'refreshing',
          long_lived_fallback: fallbackReason !== null,
          fallback_reason: fallbackReason,
        }),
      ),
    );
    vi.mocked(queries.useStartOauthDraft).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: startDraft,
      isPending: false,
      reset: vi.fn(),
    } as never);
    vi.mocked(queries.useCompleteOauthDraft).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: completeDraft,
      isPending: false,
      reset: vi.fn(),
    } as never);

    // Each case opens a fresh "New upstream" dialog; the notice is the
    // dialog's own success step, so the page behind it is not rendered.
    const completeHandshake = async () => {
      renderConnectDialog({ mode: 'create' });
      const dialog = await continueToSignIn();
      pasteStep(dialog);
      await within(dialog).findByText('Signed in');
      return dialog;
    };

    // A real year-long grant gets no fallback styling.
    let dialog = await completeHandshake();
    expect(
      within(dialog).queryByTestId('oauth-long-lived-fallback-notice'),
    ).toBeNull();
    expect(within(dialog).getByText(/Long-lived connection/)).toBeDefined();

    cleanup();
    fallbackReason = 'rejected';
    dialog = await completeHandshake();
    let notice = within(dialog).getByTestId('oauth-long-lived-fallback-notice');
    expect(notice.getAttribute('data-reason')).toBe('rejected');
    expect(notice.textContent).toContain('Connected — renews automatically');

    cleanup();
    fallbackReason = 'clamped';
    dialog = await completeHandshake();
    notice = within(dialog).getByTestId('oauth-long-lived-fallback-notice');
    expect(notice.getAttribute('data-reason')).toBe('clamped');

    cleanup();
    fallbackReason = 'scope_rejected';
    dialog = await completeHandshake();
    notice = within(dialog).getByTestId('oauth-long-lived-fallback-notice');
    expect(notice.getAttribute('data-reason')).toBe('scope_rejected');
    expect(notice.textContent).toContain('oauth.anthropic.scopes');
  });

  test('shows the fallback notice when a reconnect falls back to a refreshing credential', async () => {
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue({
      data: {
        upstream_id: upstream.id,
        kind: upstream.kind,
        has_credentials: false,
        status: 'missing',
        expires_at_unix_secs: null,
        refresh_token_present: false,
        refresh_token_expires_at_unix_secs: null,
        mode: null,
        can_refresh: false,
        scopes: [],
      },
      isLoading: false,
      isPending: false,
      isPlaceholderData: false,
    } as never);
    const start = vi.fn().mockResolvedValue({
      authorize_url: OAUTH_AUTHORIZE_URL,
      state_token: OAUTH_STATE_TOKEN,
      revision: 2,
    });
    const complete = vi.fn().mockResolvedValue({
      upstream_id: upstream.id,
      expires_at_unix_secs: NOW_UNIX_SECS + 3_600,
      access_token_fingerprint: 'fp',
      mode: 'refreshing',
      long_lived_fallback: true,
      fallback_reason: 'clamped',
      granted_expires_in_secs: 3_600,
    });
    vi.mocked(queries.useOAuthStart).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: start,
      isPending: false,
      reset: vi.fn(),
    } as never);
    vi.mocked(queries.useOAuthComplete).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: complete,
      isPending: false,
      reset: vi.fn(),
    } as never);

    // The dialog as the route opens it for the reconnect notice's Connect
    // button; the pending-UX test above covers that entry point itself.
    renderConnectDialog({ mode: 'reconnect', upstream });
    const dialog = screen.getByRole('dialog', {
      name: 'Connect OAuth Primary',
    });
    await within(dialog).findByText(/Link valid for/);
    pasteStep(dialog);
    expect(complete).toHaveBeenCalledTimes(1);

    // The modal stays open on the success step so the operator sees the
    // demotion, and the notice reports the exchange's own reason.
    const notice = await within(dialog).findByTestId(
      'oauth-long-lived-fallback-notice',
    );
    expect(notice.getAttribute('data-reason')).toBe('clamped');
    expect(notice.textContent).toContain('Connected — renews automatically');
    expect(within(dialog).getByText('Connected')).toBeDefined();
    expect(within(dialog).getByRole('button', { name: 'Done' })).toBeDefined();
  });

  test('nudges reconnect on the access-token clock and ignores the stored refresh token', () => {
    const now = Math.floor(Date.now() / 1000);
    mockOAuthCredential(upstream, 'user:inference', {
      mode: 'long_lived_365d',
      can_refresh: false,
      expires_at_unix_secs: now + 10 * 24 * 60 * 60,
      refresh_token_present: false,
      refresh_token_expires_at_unix_secs: null,
    });

    renderRoute();

    // Inside the 14-day window the access-token deadline drives the nudge.
    const notice = statusNoticeNamed('Long-lived token expiring soon');
    expect(
      within(notice).getByText('Long-lived token expiring soon'),
    ).toBeDefined();
    expect(
      within(notice).getByRole('button', { name: 'Reconnect' }),
    ).toBeDefined();
    // The credential keeps its conspicuous current state beside the notice.
    expect(screen.getByTestId('oauth-current-status').textContent).toBe(
      'Login expiring',
    );

    cleanup();
    mockOAuthCredential(upstream, 'user:inference', {
      mode: 'long_lived_365d',
      can_refresh: false,
      expires_at_unix_secs: now + 330 * 24 * 60 * 60,
      refresh_token_expires_at_unix_secs: now - 24 * 60 * 60,
    });

    renderRoute();

    // A lapsed refresh-token clock must not nudge a credential that never
    // uses it. The Credential card still has its own Reconnect action, so
    // absence is scoped to the nudge's visible title rather than all statuses.
    expect(
      screen.queryByText('Long-lived token expiring soon', { exact: true }),
    ).toBeNull();
    expect(screen.getByText('Long-lived')).toBeDefined();
  });
});

describe('/upstreams reconnect identity check', () => {
  const ALICE = {
    email: 'alice@example.com',
    uuid: 'acct-alice',
    name: 'Alice',
  };
  const BOB = { email: 'bob@example.com', uuid: 'acct-bob', name: 'Bob' };

  // A fully healthy, connected OAuth upstream: the card offers Reconnect and
  // no nudge notice is in the way.
  function mockConnectedUpstream(account: { email: string; uuid: string }) {
    vi.mocked(queries.useUpstreamOAuthStatus).mockReturnValue(
      queryResult(oauthStatusData(upstream, 'user:inference')),
    );
    vi.mocked(queries.useUpstreamSubscriptionMetadata).mockReturnValue(
      queryResult(subscriptionMetadataResponse(upstream, account)),
    );
  }

  function mockReconnectExchange() {
    const start = vi.fn().mockResolvedValue({
      authorize_url: OAUTH_AUTHORIZE_URL,
      state_token: OAUTH_STATE_TOKEN,
      revision: 2,
    });
    const complete = vi.fn().mockResolvedValue({
      upstream_id: upstream.id,
      expires_at_unix_secs: NOW_UNIX_SECS + 3_600,
      access_token_fingerprint: 'fp',
      mode: 'long_lived_365d',
      long_lived_fallback: false,
      fallback_reason: null,
      granted_expires_in_secs: null,
    });
    vi.mocked(queries.useOAuthStart).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: start,
      isPending: false,
      reset: vi.fn(),
    } as never);
    vi.mocked(queries.useOAuthComplete).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: complete,
      isPending: false,
      reset: vi.fn(),
    } as never);
    return { start, complete };
  }

  async function openReconnectDialog() {
    fireEvent.click(screen.getByRole('button', { name: 'Reconnect' }));
    const dialog = screen.getByRole('dialog', {
      name: 'Reconnect OAuth Primary',
    });
    await within(dialog).findByText(/Link valid for/);
    return dialog;
  }

  test('warns when the reconnect signs in a different Claude account', async () => {
    mockConnectedUpstream(ALICE);
    mockReconnectExchange();
    vi.mocked(api.triggerSubscriptionMetadataRefresh).mockResolvedValue(
      subscriptionMetadataResponse(upstream, BOB),
    );

    renderRoute();
    const dialog = await openReconnectDialog();

    // The previously connected account is shown up front as the expected
    // sign-in.
    expect(within(dialog).getByText('Sign in as')).toBeDefined();
    expect(within(dialog).getByText(ALICE.email)).toBeDefined();

    pasteStep(dialog);
    await within(dialog).findByText('Reconnected');

    expect(api.triggerSubscriptionMetadataRefresh).toHaveBeenCalledWith(
      upstream.id,
    );
    expect(
      within(dialog).getByText(/A different Claude account was connected/),
    ).toBeDefined();
    expect(
      within(dialog).getByText(
        /Traffic for this upstream now bills the new account/,
      ),
    ).toBeDefined();
    expect(
      within(dialog).getByText(
        /sign out of Claude, sign in as the original account/,
      ),
    ).toBeDefined();
    expect(within(dialog).getByText('Before')).toBeDefined();
    expect(within(dialog).getByText(ALICE.email)).toBeDefined();
    expect(within(dialog).getByText('Now')).toBeDefined();
    expect(within(dialog).getByText(BOB.email)).toBeDefined();
    expect(within(dialog).getByRole('button', { name: 'Done' })).toBeDefined();
  });

  test('confirms the same Claude account and updates the inventory after reconnect refresh', async () => {
    mockConnectedUpstream(ALICE);
    mockReconnectExchange();
    const actualQueries =
      await vi.importActual<typeof queries>('../lib/queries');
    vi.mocked(queries.useUpstreams).mockImplementation(
      actualQueries.useUpstreams,
    );
    vi.mocked(queries.useOAuthComplete).mockImplementation(
      actualQueries.useOAuthComplete,
    );
    const postJson = api.postJson;
    vi.spyOn(api, 'postJson').mockImplementation(
      async (path, body, options) => {
        if (path === `/admin/v1/upstreams/${upstream.id}/oauth/complete`) {
          return {
            upstream_id: upstream.id,
            expires_at_unix_secs: NOW_UNIX_SECS + 3_600,
            access_token_fingerprint: 'fp',
            mode: 'long_lived_365d',
            long_lived_fallback: false,
            fallback_reason: null,
            granted_expires_in_secs: null,
          };
        }
        return postJson(path, body, options);
      },
    );
    let plan = 'claude_pro';
    const getJson = api.getJson;
    const get = vi
      .spyOn(api, 'getJson')
      .mockImplementation(async (path, options) => {
        if (path === '/admin/v1/upstreams') {
          return {
            upstreams: [
              {
                ...upstream,
                oauth_reconnect: oauthProjection(),
                subscription_plan: {
                  organization_metadata: {
                    organization_type: plan,
                    rate_limit_tier: null,
                  },
                },
              },
            ],
          };
        }
        if (path === '/admin/v1/upstreams/limit-resets') {
          return { upstreams: [] } satisfies CouponInventoryResponse;
        }
        return getJson(path, options);
      });
    vi.mocked(api.triggerSubscriptionMetadataRefresh).mockImplementation(
      async () => {
        plan = 'claude_max';
        return subscriptionMetadataResponse(upstream, ALICE);
      },
    );

    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, staleTime: 10_000 } },
    });
    render(routeElement(client));
    const row = await screen.findByRole('button', { name: /OAuth Primary/ });
    expect(within(row).getByText('Claude Pro')).toBeDefined();
    const dialog = await openReconnectDialog();
    pasteStep(dialog);
    await within(dialog).findByText('Reconnected');

    expect(await within(row).findByText('Claude Max')).toBeDefined();
    expect(
      get.mock.calls.filter(([path]) => path === '/admin/v1/upstreams'),
    ).toHaveLength(2);
    expect(within(dialog).getByText(/Same account as before/)).toBeDefined();
    expect(within(dialog).queryByText(/different Claude account/)).toBeNull();
    // The success step hands the operator a focused Done button (jsdom cannot
    // exercise the dialog's focus trap, so presence is asserted here).
    expect(within(dialog).getByRole('button', { name: 'Done' })).toBeDefined();
  });
});

describe('/upstreams connect draft expiry', () => {
  test('an expired sign-in session replaces saving with a fresh sign-in', async () => {
    // The session timer ticks on setInterval, so fake it too for this test.
    vi.useFakeTimers({
      toFake: ['Date', 'setInterval', 'clearInterval'],
      now: new Date('2026-06-18T00:00:01.000Z'),
    });
    const startDraft = vi.fn().mockResolvedValue({
      authorize_url: OAUTH_AUTHORIZE_URL,
      state_token: OAUTH_STATE_TOKEN,
    });
    const completeDraft = vi.fn().mockResolvedValue(draftCompleteResult());
    vi.mocked(queries.useStartOauthDraft).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: startDraft,
      isPending: false,
      reset: vi.fn(),
    } as never);
    vi.mocked(queries.useCompleteOauthDraft).mockReturnValue({
      mutate: vi.fn(),
      mutateAsync: completeDraft,
      isPending: false,
      reset: vi.fn(),
    } as never);

    renderRoute();
    const dialog = await openCreateToSignIn();
    pasteStep(dialog);
    await within(dialog).findByText('Signed in');
    expect(
      within(dialog).getByRole('button', { name: 'Add upstream' }),
    ).toBeDefined();

    // The exchange's 15-minute window lapses while the operator hesitates.
    await act(async () => {
      vi.advanceTimersByTime(16 * 60 * 1_000);
    });

    const expired = within(dialog).getByRole('alert');
    expect(expired.textContent).toContain(
      'This sign-in expired before the upstream was added.',
    );
    expect(
      within(dialog).queryByRole('button', { name: 'Add upstream' }),
    ).toBeNull();

    // Recovering is one click: restart the session and land back on Sign in.
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Sign in again' }),
    );
    await within(dialog).findByText(/Link valid for/);
    expect(
      within(dialog).getByRole('link', { name: 'Sign in with Claude' }),
    ).toBeDefined();
    expect(
      within(dialog).queryByRole('textbox', { name: 'Authorization code' }),
    ).toBeNull();
  });
});
