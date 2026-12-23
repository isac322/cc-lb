import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  type Screen,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type React from 'react';
import { toast } from 'sonner';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { AuthSessionProvider } from '../lib/authSession';
import * as previewControls from '../lib/previewControls';
import type { ProviderFamily } from '../lib/providers';
import * as queries from '../lib/queries';
import { queryClient as appQueryClient } from '../lib/queryClient';
import {
  idleMutation,
  mutationContext,
  pendingQuery,
  successQuery,
} from '../lib/test-utils/hook-results';
import {
  createSdkTestAgent,
  createSdkUser,
  focusSdk,
} from '../lib/test-utils/ui-sdk';
import * as requestEventsFeed from '../lib/useRequestEventsFeed';
import { ApiKeysCard, Route, RouterSlotEditor } from './principals';

const navigateMock = vi.fn();
vi.mock('../lib/previewControls', async () => {
  const actual = await vi.importActual<typeof previewControls>(
    '../lib/previewControls',
  );
  return { ...actual, useProviderScope: vi.fn() };
});

vi.mock('@tanstack/react-router', async () => {
  const actual = await vi.importActual('@tanstack/react-router');
  return {
    ...actual,
    Link: ({
      children,
      to,
      search,
      ...rest
    }: {
      children: React.ReactNode;
      to?: string;
      search?: Record<string, string>;
      [key: string]: unknown;
    }) => {
      const base = typeof to === 'string' ? to : '#';
      const href = search
        ? `${base}?${new URLSearchParams(search).toString()}`
        : base;
      return (
        <a href={href} {...rest}>
          {children}
        </a>
      );
    },
    useLocation: (opts?: { select?: (loc: { hash: string }) => unknown }) => {
      const loc = {
        hash: typeof window !== 'undefined' ? window.location.hash : '',
      };
      return opts?.select ? opts.select(loc) : loc;
    },
    useNavigate: () => navigateMock,
  };
});
vi.mock('../lib/useRequestEventsFeed', () => ({
  useRequestEventsFeed: vi.fn(),
}));

vi.mock('../lib/queries', async () => {
  const actual = await vi.importActual<typeof queries>('../lib/queries');
  return {
    ...actual,
    usePluginChain: vi.fn(),
    usePluginRegistry: vi.fn(),
    useReorderChain: vi.fn(),
    useInsertChainEntry: vi.fn(),
    useDeleteChainEntry: vi.fn(),
    useRouterTerminalStrategy: vi.fn(),
    useUpdateRouterTerminalStrategy: vi.fn(),
    usePrincipals: vi.fn(),
    usePrincipalWritePending: vi.fn(),
    useCreatePrincipal: vi.fn(),
    useDeletePrincipal: vi.fn(),
    useTogglePrincipal: vi.fn(),
    useSetAllowedModels: vi.fn(),
    useStatus: vi.fn(),
    useUpdatePrincipalDefaultLimits: vi.fn(),
    useUpdatePrincipalCacheKeepalive: vi.fn(),
    useCacheKeepaliveSummary: vi.fn(),
    usePrincipalNameMap: vi.fn(),
    usePrincipalKeys: vi.fn(),
    useIssueKey: vi.fn(),
    useRevokeKey: vi.fn(),
    useUsage: vi.fn(),
    useUpstreams: vi.fn(),
    useFederationIssuers: vi.fn(),
    useFederationRules: vi.fn(),
    useFederationIdentities: vi.fn(),
    useUnlinkFederationIdentity: vi.fn(),
  };
});

const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: false } },
});

const Component = Route.options.component as React.ComponentType;

const principal: queries.Principal = {
  id: 'p-1',
  name: 'Ada',
  kind: 'human',
  enabled: true,
  revision: 1,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
  cache_keepalive: null,
};

const keepaliveUpstream: queries.Upstream = {
  id: 'upstream-anthropic',
  name: 'Anthropic',
  kind: 'anthropic_oauth',
  enabled: true,
  base_url: null,
  spec_revision: 1,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
};

function withProviders(ui: React.ReactElement) {
  return <QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>;
}

function renderWithProviders(ui: React.ReactElement) {
  return render(withProviders(ui));
}

function expectDisabledRadioButtons(
  scope: Pick<Screen, 'getAllByRole'>,
  count: number,
) {
  // SDK radios also render a hidden native input for form participation.
  const radios = scope
    .getAllByRole('radio', { hidden: true })
    .filter((radio) => radio instanceof HTMLButtonElement);
  expect(radios).toHaveLength(count);
  for (const radio of radios) {
    expect(radio.disabled).toBe(true);
  }
}

function principalFixture(
  overrides: Partial<queries.Principal> = {},
): queries.Principal {
  return {
    id: 'p-1',
    name: 'p-1',
    kind: 'machine',
    enabled: true,
    revision: 7,
    allowed_models: [],
    allowed_upstreams: [],
    default_limits: [],
    cache_keepalive: null,
    ...overrides,
  };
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

function renderPrincipalDetail(
  selectedPrincipal: queries.Principal = principalFixture(),
) {
  Object.assign(Route, {
    useSearch: () => ({ selectedId: selectedPrincipal.id }),
  });
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: { principals: [selectedPrincipal] },
    isLoading: false,
    isPending: false,
  } as never);
  return renderWithProviders(<Component />);
}

// Access rows are headed regions inside one card; every other heading names a
// card. Either way this scopes queries to the controls that heading owns.
// Match heading text, not `getByRole('heading', { name })`: that recomputes
// every heading's accessible name through jsdom's style cascade after each
// DOM mutation (50–250ms per call here), and this helper only scopes queries.
// Full text content, since some titles wrap their text in a span.
function cardNamed(title: string) {
  const card = screen
    .getByText(
      (_, heading) =>
        heading?.textContent?.replace(/\s+/g, ' ').trim() === title,
      { selector: 'h1, h2, h3, h4, h5, h6' },
    )
    .closest('section[aria-labelledby], .glass');
  if (!card) throw new Error(`Card not found: ${title}`);
  return within(card as HTMLElement);
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(previewControls.useProviderScope).mockReturnValue({
    providers: undefined,
  } as never);
  // The list's request counts follow the shared persisted range; reset it.
  window.localStorage.clear();
  navigateMock.mockReset();
  queryClient.clear();
  vi.mocked(queries.useUpstreams).mockReturnValue({
    data: { upstreams: [keepaliveUpstream] },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(queries.useStatus).mockReturnValue({
    data: {
      version: '0.11.0',
      git_sha: 'test',
      uptime_secs: 120,
      build: { rust_version: '1.99.1', profile: 'debug', target: 'test' },
      generation: 1,
      proxy_keys_disabled: false,
      upstreams: [],
    },
    isLoading: false,
    isPending: false,
  } as never);
  Object.assign(Route, { useSearch: () => ({}) });
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: { principals: [] },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(queries.usePrincipalWritePending).mockReturnValue(0);
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: { entries: [] },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: { entries: [] },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(queries.useRouterTerminalStrategy).mockReturnValue({
    data: { strategy: 'first-pick', revision: 1 },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(requestEventsFeed.useRequestEventsFeed).mockReturnValue(
    feedState({ loading: true }),
  );
  vi.mocked(queries.usePrincipalNameMap).mockReturnValue(new Map());
  vi.mocked(queries.usePrincipalKeys).mockReturnValue({
    data: { keys: [] },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(queries.useCacheKeepaliveSummary).mockReturnValue({
    data: undefined,
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(queries.useUsage).mockReturnValue({
    data: { series: [] },
    isLoading: false,
    isPending: false,
  } as never);

  vi.mocked(queries.useCreatePrincipal).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useDeletePrincipal).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useTogglePrincipal).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useSetAllowedModels).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useUpdatePrincipalDefaultLimits).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useUpdatePrincipalCacheKeepalive).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useUpdateRouterTerminalStrategy).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useIssueKey).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useRevokeKey).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [] },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [] },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationIdentities).mockReturnValue({
    data: { identities: [] },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useUnlinkFederationIdentity).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);

  Object.defineProperty(window, 'matchMedia', {
    writable: true,
    value: vi.fn().mockReturnValue({
      matches: false,
      media: '',
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }),
  });
});

afterEach(() => {
  cleanup();
});

test('pending principals keep the mobile list, desktop detail shell, and shared row geometry', () => {
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: undefined,
    isLoading: true,
  } as never);

  const loadingView = renderWithProviders(<Component />);

  expect(screen.queryByText('0 principals')).toBeNull();
  expect(screen.queryByText('Select a principal')).toBeNull();
  expect(screen.getByTestId('principal-count-skeleton')).toBeDefined();

  const rowGeometryClasses = [
    'w-full',
    'min-h-[52px]',
    'text-left',
    'px-3',
    'rounded-sm',
  ];
  const loadingCards = screen.getAllByTestId('principal-list-skeleton');
  expect(loadingCards).toHaveLength(4);
  for (const card of loadingCards) {
    for (const className of rowGeometryClasses) {
      expect(card.className).toContain(className);
    }
    expect(card.querySelectorAll('.skeleton')).toHaveLength(4);
  }

  const listPane = screen.getByText('Principals').closest('aside');
  expect(listPane?.className).toContain('flex');
  expect(listPane?.className).not.toContain('hidden');

  const detailShell = screen.getByRole('status', {
    name: 'Loading principal details',
  });
  const detailPane = screen.getByTestId('principal-detail-pane');
  expect(detailPane.contains(detailShell)).toBe(true);
  expect(detailPane?.className).toContain('hidden');
  expect(detailPane?.className).toContain('md:flex');
  expect(detailShell.querySelectorAll('[data-detail-section]')).toHaveLength(4);
  expect(detailShell.querySelectorAll('.skeleton').length).toBeGreaterThan(15);

  loadingView.unmount();
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: { principals: [principal] },
    isLoading: false,
  } as never);

  renderWithProviders(<Component />);

  expect(screen.getByText('1 principal')).toBeDefined();
  const loadedRow = screen.getByRole('button', { name: /Ada/ });
  for (const className of rowGeometryClasses) {
    expect(loadedRow.className).toContain(className);
  }
});

test('principal detail follows thin identity record reading order and opens Policy drawer on demand', () => {
  renderPrincipalDetail();

  const pane = screen
    .getByRole('heading', { level: 2, name: 'p-1' })
    .closest('[data-detail-pane]') as HTMLElement;
  const sectionTitles = Array.from(
    pane.querySelectorAll('[data-detail-section]'),
  ).map((section) =>
    document
      .getElementById(section.getAttribute('aria-labelledby') ?? '')
      ?.textContent?.trim(),
  );
  expect(sectionTitles).toEqual([
    'Usage',
    'Proxy keys',
    'Access',
    'Policy & overrides',
    'Cache keepaliveOff',
    'Federation',
  ]);
  // 500-row Recent requests feed is gone; Open in Logs sits in Usage.
  expect(
    screen.queryByRole('heading', { name: /^Recent requests/ }),
  ).toBeNull();
  expect(screen.getByRole('link', { name: /Open in Logs/ })).toBeDefined();
  // Policy drawer mounts Router & Shape on demand.
  fireEvent.click(screen.getByTestId('open-policy-drawer'));
  expect(cardNamed('Shape').getByText('None')).toBeDefined();
});

test('changing principal usage range through the SDK keeps the query scoped to that principal', async () => {
  const sdk = createSdkTestAgent();
  vi.mocked(previewControls.useProviderScope).mockReturnValue({
    previewProviders: undefined,
    scope: 'all',
    providers: undefined,
  });
  window.localStorage.setItem('cclb.timeRange', '7d');
  renderPrincipalDetail();

  const [range] = await sdk.query({ kind: 'radio', text: 'Usage time range' });
  expect(range).toMatchObject({
    value: '7d',
    actions: expect.arrayContaining(['setValue']),
  });
  expect(queries.useUsage).toHaveBeenCalledWith(
    '7d',
    'hour',
    'provider',
    undefined,
    'totals',
    { providers: undefined, principalId: 'p-1' },
  );

  await sdk.act([{ ref: range!.ref, action: 'setValue', args: ['1h'] }]);

  const group = screen.getByRole('radiogroup', { name: 'Usage time range' });
  expect(
    within(group)
      .getByRole('radio', { name: '1h' })
      .getAttribute('aria-checked'),
  ).toBe('true');
  expect(window.localStorage.getItem('cclb.timeRange')).toBe('1h');
  expect(queries.useUsage).toHaveBeenCalledWith(
    '1h',
    'minute',
    'provider',
    undefined,
    'totals',
    { providers: undefined, principalId: 'p-1' },
  );
});

const subscriptionPlugin = {
  id: 'subscription-preference-id',
  name: 'subscription-preference',
  original_filename: 'builtin://subscription-preference',
  description: 'Prefer subscription upstreams',
  usage: 'Router filter',
  hook_metadata: {},
  label: null,
  size_bytes: 0,
  refcount: 0,
  revision: 1,
  uploaded_at_unix_secs: 0,
  metadata: null,
  sha256_hex: '',
  supported_slots: ['router'],
} satisfies queries.PluginEntry;
const subscriptionEntry = {
  id: 'entry-subscription-preference',
  principal_id: 'p-1',
  slot: 'router',
  wasm_registry_id: subscriptionPlugin.id,
  order: 0,
  revision: 2,
  config: { urgency: 'saved' },
} satisfies queries.PluginChainEntry;

function subscriptionChain(saved = false) {
  vi.mocked(queries.usePluginRegistry).mockReturnValue(
    successQuery({ entries: [subscriptionPlugin] }),
  );
  vi.mocked(queries.usePluginChain).mockImplementation((_pid, slot) =>
    successQuery({
      entries: saved && slot === 'router' ? [subscriptionEntry] : [],
    }),
  );
}

function mockProviderScope(providers: readonly ProviderFamily[] | undefined) {
  vi.mocked(previewControls.useProviderScope).mockReturnValue({
    previewProviders: undefined,
    scope: providers?.[0] ?? 'all',
    providers,
  });
}

for (const provider of [
  'anthropic',
  'openai',
  'gemini',
  'xai',
  'muse',
] as const) {
  test.each([{ providers: undefined }, { providers: [provider] }])(
    `${provider} OAuth exposes subscription preference in scope %j`,
    ({ providers }) => {
      subscriptionChain(true);
      mockProviderScope(providers);
      vi.mocked(queries.useUpstreams).mockReturnValue(
        successQuery({
          upstreams: [
            {
              ...keepaliveUpstream,
              kind: `${provider}_oauth`,
            } satisfies queries.Upstream,
          ],
        }),
      );
      renderPrincipalDetail();
      fireEvent.click(screen.getByTestId('open-policy-drawer'));
      const toggle = cardNamed('Router').getByRole('switch', {
        name: 'Prefer subscription upstreams',
      }) as HTMLInputElement;
      expect(toggle.checked).toBe(true);
    },
  );
}

test.each(['gemini_api_key', 'vertex_api_key', 'vertex_credential'] as const)(
  '%s alone exposes Basic subscription preference',
  (kind) => {
    subscriptionChain(true);
    mockProviderScope(['gemini']);
    vi.mocked(queries.useUpstreams).mockReturnValue(
      successQuery({ upstreams: [{ ...keepaliveUpstream, kind }] }),
    );
    renderPrincipalDetail(
      principalFixture({ allowed_upstreams: [keepaliveUpstream.id] }),
    );
    fireEvent.click(screen.getByTestId('open-policy-drawer'));
    const toggle = cardNamed('Router').getByRole('switch', {
      name: 'Prefer Gemini cache reuse',
    }) as HTMLInputElement;
    expect(toggle.checked).toBe(true);
  },
);

for (const provider of ['anthropic', 'openai', 'xai'] as const) {
  test.each([{ providers: undefined }, { providers: [provider] }])(
    `${provider} API key hides subscription preference in scope %j`,
    ({ providers }) => {
      subscriptionChain(true);
      mockProviderScope(providers);
      vi.mocked(queries.useUpstreams).mockReturnValue(
        successQuery({
          upstreams: [
            {
              ...keepaliveUpstream,
              kind: `${provider}_api_key`,
            } satisfies queries.Upstream,
          ],
        }),
      );
      renderPrincipalDetail();
      fireEvent.click(screen.getByTestId('open-policy-drawer'));
      expect(cardNamed('Router').queryByRole('switch')).toBeNull();
    },
  );
}

test('xAI OAuth exposes the Router subscription preference even with other providers', () => {
  subscriptionChain(true);
  mockProviderScope(['xai']);
  vi.mocked(queries.useUpstreams).mockReturnValue(
    successQuery({
      upstreams: [
        { ...keepaliveUpstream, kind: 'xai_oauth' },
        { ...keepaliveUpstream, id: 'other-provider', kind: 'openai_oauth' },
      ],
    }),
  );
  renderPrincipalDetail();
  fireEvent.click(screen.getByTestId('open-policy-drawer'));
  const toggle = cardNamed('Router').getByRole('switch', {
    name: 'Prefer subscription upstreams',
  }) as HTMLInputElement;
  expect(toggle.checked).toBe(true);
});

test.each<{
  scope: readonly ProviderFamily[] | undefined;
  allowed: string[];
  label: string | null;
}>([
  { scope: undefined, allowed: [], label: 'Prefer subscription upstreams' },
  {
    scope: ['openai'],
    allowed: ['openai-oauth'],
    label: 'Prefer subscription upstreams',
  },
  { scope: ['gemini'], allowed: [], label: 'Prefer subscription upstreams' },
  {
    scope: ['gemini'],
    allowed: ['gemini-key'],
    label: 'Prefer Gemini cache reuse',
  },
  { scope: ['gemini'], allowed: ['anthropic-oauth'], label: null },
  { scope: ['openai'], allowed: ['anthropic-oauth'], label: null },
  { scope: ['openai'], allowed: ['gemini-key'], label: null },
  {
    scope: undefined,
    allowed: ['gemini-key'],
    label: 'Prefer Gemini cache reuse',
  },
])(
  'router preference reflects provider scope and allowlist: %j',
  ({ scope, allowed, label }) => {
    subscriptionChain();
    mockProviderScope(scope);
    vi.mocked(queries.useUpstreams).mockReturnValue(
      successQuery({
        upstreams: [
          { ...keepaliveUpstream, id: 'gemini-key', kind: 'gemini_api_key' },
          { ...keepaliveUpstream, id: 'anthropic-oauth' },
          { ...keepaliveUpstream, id: 'openai-oauth', kind: 'openai_oauth' },
        ] satisfies queries.Upstream[],
      }),
    );
    renderPrincipalDetail(principalFixture({ allowed_upstreams: allowed }));
    fireEvent.click(screen.getByTestId('open-policy-drawer'));
    expect(
      cardNamed('Router').queryByRole('switch')?.getAttribute('aria-label') ??
        null,
    ).toBe(label);
  },
);

test.each<{ kinds: queries.Upstream['kind'][] | undefined }>([
  { kinds: undefined },
  { kinds: [] },
  { kinds: ['anthropic_api_key', 'openai_api_key', 'xai_api_key'] },
])(
  'subscription preference stays hidden without quota or Gemini upstreams: %j',
  ({ kinds }) => {
    subscriptionChain();
    vi.mocked(queries.useUpstreams).mockReturnValue(
      kinds
        ? successQuery({
            upstreams: kinds.map((kind) => ({ ...keepaliveUpstream, kind })),
          })
        : pendingQuery(),
    );
    renderPrincipalDetail();
    fireEvent.click(screen.getByTestId('open-policy-drawer'));
    expect(cardNamed('Router').queryByRole('switch')).toBeNull();
  },
);

test('scope changes preserve the principal-wide saved chain in Advanced', () => {
  subscriptionChain(true);
  const insert = vi.fn();
  const del = vi.fn();
  vi.mocked(queries.useInsertChainEntry).mockReturnValue(
    idleMutation({ mutate: insert }),
  );
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue(
    idleMutation({ mutate: del }),
  );
  const view = renderPrincipalDetail();
  fireEvent.click(screen.getByTestId('open-policy-drawer'));
  expect(
    (cardNamed('Router').getByRole('switch') as HTMLInputElement).checked,
  ).toBe(true);
  mockProviderScope(['openai']);
  view.rerender(withProviders(<Component />));
  expect(cardNamed('Router').queryByRole('switch')).toBeNull();
  fireEvent.click(cardNamed('Router').getByRole('tab', { name: 'Advanced' }));
  expect(
    cardNamed('Router').getByRole('button', {
      name: /subscription-preference/,
    }),
  ).toBeDefined();
  expect(
    cardNamed('Router')
      .getByRole('button', { name: 'Remove filter' })
      .hasAttribute('disabled'),
  ).toBe(false);
  expect(insert).not.toHaveBeenCalled();
  expect(del).not.toHaveBeenCalled();
});

test.each(['openai_api_key', 'openai_oauth'] as const)(
  'principal detail exposes keepalive for a %s installation',
  (kind) => {
    vi.mocked(queries.useUpstreams).mockReturnValue({
      data: { upstreams: [{ ...keepaliveUpstream, kind }] },
      isLoading: false,
      isPending: false,
    } as never);
    renderPrincipalDetail();
    expect(
      screen.getByRole('heading', { name: /^Cache keepalive/ }),
    ).toBeDefined();
    expect(screen.getByRole('button', { name: 'Sessions' })).toBeDefined();
    expect(screen.getByRole('button', { name: 'Settings' })).toBeDefined();
  },
);

test('principal detail follows the effective provider scope for keepalive', () => {
  vi.mocked(queries.useUpstreams).mockReturnValue({
    data: {
      upstreams: [
        { ...keepaliveUpstream, id: 'anthropic-1', kind: 'anthropic_oauth' },
        { ...keepaliveUpstream, id: 'openai-1', kind: 'openai_api_key' },
      ],
    },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(previewControls.useProviderScope).mockReturnValue({
    providers: ['openai'],
  } as never);
  renderPrincipalDetail();
  expect(
    screen.getByRole('heading', { name: /^Cache keepalive/ }),
  ).toBeDefined();
});
test('principal detail hides keepalive when the active scope excludes capable upstreams', () => {
  vi.mocked(queries.useUpstreams).mockReturnValue({
    data: {
      upstreams: [
        { ...keepaliveUpstream, id: 'anthropic-1', kind: 'anthropic_oauth' },
      ],
    },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(previewControls.useProviderScope).mockReturnValue({
    providers: ['openai'],
  } as never);
  renderPrincipalDetail();
  expect(
    screen.queryByRole('heading', { name: /^Cache keepalive/ }),
  ).toBeNull();
});

test.each(['gemini_api_key', 'gemini_oauth'] as const)(
  'principal detail hides keepalive for a %s installation',
  (kind) => {
    vi.mocked(queries.useUpstreams).mockReturnValue({
      data: { upstreams: [{ ...keepaliveUpstream, kind }] },
      isLoading: false,
      isPending: false,
    } as never);
    renderPrincipalDetail();
    expect(
      screen.queryByRole('heading', { name: /^Cache keepalive/ }),
    ).toBeNull();
    expect(
      screen.getByRole('heading', { name: /^Policy & overrides/ }),
    ).toBeDefined();
  },
);

test('principal detail hides keepalive when no allowed upstream can provide it', () => {
  const selected = principalFixture({
    allowed_upstreams: ['gemini-1'],
  });
  vi.mocked(queries.useUpstreams).mockReturnValue({
    data: {
      upstreams: [
        { ...keepaliveUpstream, id: 'openai-1', kind: 'openai_api_key' },
        { ...keepaliveUpstream, id: 'gemini-1', kind: 'gemini_api_key' },
      ],
    },
    isLoading: false,
    isPending: false,
  } as never);
  renderPrincipalDetail(selected);
  expect(
    screen.queryByRole('heading', { name: /^Cache keepalive/ }),
  ).toBeNull();
});

test('API key loading keeps the table header and per-column skeleton rows', () => {
  vi.mocked(queries.usePrincipalKeys).mockReturnValue({
    data: undefined,
    isLoading: true,
  } as never);
  vi.mocked(queries.useIssueKey).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useRevokeKey).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [] },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [] },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationIdentities).mockReturnValue({
    data: { identities: [] },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useUnlinkFederationIdentity).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);

  const { container } = renderWithProviders(
    <ApiKeysCard principal={principal} />,
  );

  expect(screen.queryByText('No proxy keys issued.')).toBeNull();
  const slot = screen.getByTestId('api-keys-table-slot');
  expect(slot.className).toContain('min-h-32');
  expect(slot.querySelectorAll('thead th')).toHaveLength(7);
  const rows = slot.querySelectorAll('tbody tr');
  expect(rows).toHaveLength(3);
  for (const row of rows) {
    expect(row.getAttribute('aria-hidden')).toBe('true');
    expect(row.className).toContain('border-row');
    expect(row.querySelectorAll('td')).toHaveLength(7);
    expect(row.querySelectorAll('.skeleton')).toHaveLength(7);
  }
  expect(container.textContent).not.toContain('—');
});

test('renders ordered list with locked terminal row', () => {
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: {
      entries: [
        {
          id: 'entry-1',
          order: 100,
          wasm_registry_id: 'plugin-1',
          revision: 1,
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginChain>);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: {
      entries: [
        {
          id: 'plugin-1',
          name: 'My Plugin',
          metadata: {
            purpose: 'Purpose',
            keeps: 'Keeps',
            drops: 'Drops',
            empty_behavior: 'Empty behavior',
            examples: [],
          },
          sha256_hex: '',
        },
        {
          id: 'subscription-preference-id',
          name: 'subscription-preference',
          metadata: null,
          sha256_hex: '',
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginRegistry>);
  vi.mocked(queries.useRouterTerminalStrategy).mockReturnValue({
    data: { strategy: 'first-pick', revision: 1 },
    isLoading: false,
  } as unknown as ReturnType<typeof queries.useRouterTerminalStrategy>);
  vi.mocked(queries.useUpdateRouterTerminalStrategy).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useUpdateRouterTerminalStrategy>);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useReorderChain>);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useInsertChainEntry>);
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useDeleteChainEntry>);

  renderWithProviders(<RouterSlotEditor principal={principalFixture()} />);

  expect(screen.getByText('My Plugin')).toBeDefined();
  expect(screen.getByText('Terminal step')).toBeDefined();
});

test('loading router metadata keeps Basic selected and disables mutations', () => {
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: undefined,
    isLoading: true,
  } as never);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: undefined,
    isLoading: true,
  } as never);
  vi.mocked(queries.useRouterTerminalStrategy).mockReturnValue({
    data: undefined,
    isLoading: true,
  } as never);
  vi.mocked(queries.useUpdateRouterTerminalStrategy).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);

  renderWithProviders(<RouterSlotEditor principal={principalFixture()} />);

  const basicTab = screen.getByRole('tab', { name: 'Basic' });
  expect(basicTab.getAttribute('aria-disabled')).toBe('false');
  expect(basicTab.getAttribute('aria-selected')).toBe('true');
  expect(screen.getByRole('switch').hasAttribute('disabled')).toBe(true);
});

test('empty router chain keeps Basic available and enables subscription-preference', () => {
  subscriptionChain();
  const insertMock = vi.fn();
  const deleteMock = vi.fn();
  vi.mocked(queries.useInsertChainEntry).mockReturnValue(
    idleMutation({ mutate: insertMock }),
  );
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue(
    idleMutation({ mutate: deleteMock }),
  );
  const successToast = vi.spyOn(toast, 'success');
  renderWithProviders(<RouterSlotEditor principal={principalFixture()} />);

  expect(
    screen.getByRole('tab', { name: 'Basic' }).getAttribute('aria-disabled'),
  ).toBe('false');
  const toggle = screen.getByRole('switch') as HTMLInputElement;
  expect(toggle.checked).toBe(false);
  fireEvent.click(toggle);
  expect(insertMock).toHaveBeenCalledWith(
    {
      pid: 'p-1',
      body: {
        slot: 'router',
        wasm_registry_id: 'subscription-preference-id',
        order: 0,
      },
    },
    expect.anything(),
  );
  insertMock.mock.calls[0]![1].onSuccess(
    {
      ...subscriptionEntry,
      id: 'new-entry',
      revision: 9,
    } satisfies queries.PluginChainEntry,
    insertMock.mock.calls[0]![0],
    undefined,
    mutationContext,
  );
  const action = successToast.mock.calls[0]![1]?.action;
  if (!action || typeof action !== 'object' || !('onClick' in action)) {
    throw new Error('Expected a toast Undo action');
  }
  renderWithProviders(
    <button type="button" onClick={action.onClick}>
      Undo
    </button>,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
  expect(deleteMock).toHaveBeenCalledWith(
    { id: 'new-entry', revision: 9 },
    expect.anything(),
  );
  successToast.mockRestore();
});

test('toggles terminal strategy', async () => {
  const user = createSdkUser();
  const { sdk } = user;
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: {
      entries: [
        {
          id: 'entry-subscription-preference',
          order: 0,
          wasm_registry_id: 'subscription-preference-id',
          revision: 1,
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginChain>);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: {
      entries: [
        {
          id: 'subscription-preference-id',
          name: 'subscription-preference',
          metadata: null,
          sha256_hex: '',
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginRegistry>);
  const mutateMock = vi.fn();
  vi.mocked(queries.useRouterTerminalStrategy).mockReturnValue({
    data: { strategy: 'first-pick', revision: 1 },
    isLoading: false,
  } as unknown as ReturnType<typeof queries.useRouterTerminalStrategy>);
  vi.mocked(queries.useUpdateRouterTerminalStrategy).mockReturnValue({
    mutate: mutateMock,
    isPending: false,
  } as unknown as ReturnType<typeof queries.useUpdateRouterTerminalStrategy>);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useReorderChain>);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useInsertChainEntry>);
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useDeleteChainEntry>);

  renderWithProviders(<RouterSlotEditor principal={principalFixture()} />);
  const [tabs] = await sdk.query({ kind: 'tabs' });
  expect(tabs?.actions).toContain('setValue');
  await sdk.act([{ ref: tabs!.ref, action: 'setValue', args: ['advanced'] }]);
  expect(screen.getByText('Add filter')).toBeDefined();
  await sdk.act([{ ref: tabs!.ref, action: 'setValue', args: ['basic'] }]);
  expect(screen.queryByText('Add filter')).toBeNull();

  await user.click(screen.getByRole('radio', { name: /Random/ }));

  await waitFor(() => {
    expect(mutateMock).toHaveBeenCalledWith(
      { id: 'p-1', strategy: 'random', revision: 1 },
      expect.anything(),
    );
  });

  // Undo re-applies the previous strategy against the revision the forward
  // write returned.
  const successToast = vi.spyOn(toast, 'success');
  mutateMock.mock.calls[0][1].onSuccess({ strategy: 'random', revision: 2 });
  const action = successToast.mock.calls[0][1]?.action as unknown as {
    onClick: () => void;
  };
  action.onClick();
  expect(mutateMock).toHaveBeenLastCalledWith(
    { id: 'p-1', strategy: 'first-pick', revision: 2 },
    expect.anything(),
  );
  successToast.mockRestore();
});

test('complex chain forces Advanced and disables Basic with tooltip', () => {
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: {
      entries: [
        {
          id: 'entry-1',
          order: 100,
          wasm_registry_id: 'plugin-1',
          revision: 1,
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginChain>);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: {
      entries: [
        {
          id: 'plugin-1',
          name: 'My Plugin',
          metadata: null,
          sha256_hex: '',
        },
        {
          id: 'subscription-preference-id',
          name: 'subscription-preference',
          metadata: null,
          sha256_hex: '',
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginRegistry>);
  vi.mocked(queries.useRouterTerminalStrategy).mockReturnValue({
    data: { strategy: 'first-pick', revision: 1 },
    isLoading: false,
  } as unknown as ReturnType<typeof queries.useRouterTerminalStrategy>);
  vi.mocked(queries.useUpdateRouterTerminalStrategy).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useUpdateRouterTerminalStrategy>);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useReorderChain>);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useInsertChainEntry>);
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useDeleteChainEntry>);

  const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});
  const clearTimeoutSpy = vi.spyOn(globalThis, 'clearTimeout');
  vi.useFakeTimers();
  try {
    const view = renderWithProviders(
      <RouterSlotEditor principal={principalFixture()} />,
    );
    const basicTab = screen.getByRole('tab', { name: 'Basic' });
    expect(basicTab.getAttribute('aria-disabled')).toBe('true');

    fireEvent.click(basicTab);
    expect(screen.getByRole('button', { name: 'Dismiss' })).toBeDefined();
    expect(
      screen
        .getByRole('tab', { name: 'Advanced' })
        .getAttribute('aria-selected'),
    ).toBe('true');

    view.unmount();
    expect(clearTimeoutSpy).toHaveBeenCalled();
    vi.advanceTimersByTime(4500);
    expect(consoleError).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
    clearTimeoutSpy.mockRestore();
    consoleError.mockRestore();
  }
});

test('Subscription preference toggle removes the built-in chain entry', async () => {
  subscriptionChain(true);
  const deleteMock = vi.fn();
  const insertMock = vi.fn();
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue(
    idleMutation({ mutate: deleteMock }),
  );
  vi.mocked(queries.useInsertChainEntry).mockReturnValue(
    idleMutation({ mutate: insertMock }),
  );
  const successToast = vi.spyOn(toast, 'success');
  renderWithProviders(<RouterSlotEditor principal={principalFixture()} />);

  const toggle = screen.getByRole('switch') as HTMLInputElement;
  expect(toggle.checked).toBe(true);
  fireEvent.click(toggle);
  expect(deleteMock).toHaveBeenCalledWith(
    { id: 'entry-subscription-preference', revision: 2 },
    expect.anything(),
  );
  deleteMock.mock.calls[0]![1].onSuccess(
    undefined,
    deleteMock.mock.calls[0]![0],
    undefined,
    mutationContext,
  );
  const action = successToast.mock.calls[0]![1]?.action;
  if (!action || typeof action !== 'object' || !('onClick' in action)) {
    throw new Error('Expected a toast Undo action');
  }
  renderWithProviders(
    <button type="button" onClick={action.onClick}>
      Undo
    </button>,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
  expect(insertMock).toHaveBeenCalledWith(
    {
      pid: 'p-1',
      body: {
        slot: 'router',
        wasm_registry_id: 'subscription-preference-id',
        order: 0,
        config: { urgency: 'saved' },
      },
    },
    expect.anything(),
  );
  successToast.mockRestore();
});

test('picker disables already-in-chain entries', () => {
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: {
      entries: [
        {
          id: 'entry-cache',
          order: 0,
          wasm_registry_id: 'subscription-preference-id',
          revision: 1,
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginChain>);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: {
      entries: [
        {
          id: 'subscription-preference-id',
          name: 'subscription-preference',
          metadata: null,
          sha256_hex: '',
          supported_slots: ['router'],
        },
        {
          id: 'other-id',
          name: 'other-plugin',
          metadata: null,
          sha256_hex: '',
          supported_slots: ['router'],
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginRegistry>);
  vi.mocked(queries.useRouterTerminalStrategy).mockReturnValue({
    data: { strategy: 'first-pick', revision: 1 },
    isLoading: false,
  } as unknown as ReturnType<typeof queries.useRouterTerminalStrategy>);
  vi.mocked(queries.useUpdateRouterTerminalStrategy).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useUpdateRouterTerminalStrategy>);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useReorderChain>);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useInsertChainEntry>);
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useDeleteChainEntry>);

  renderWithProviders(<RouterSlotEditor principal={principalFixture()} />);

  // Switch to Advanced tab
  fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));

  // Open picker
  fireEvent.click(screen.getByText('Add filter'));

  const preferenceBtn = screen.getAllByRole('button', {
    name: /subscription-preference/,
  })[1];
  expect(preferenceBtn.hasAttribute('disabled')).toBe(true);
  expect(screen.getByText('Already in chain')).toBeDefined();

  const otherBtn = screen.getByRole('button', { name: /other-plugin/ });
  expect(otherBtn.hasAttribute('disabled')).toBe(false);
});

test('addFilter no-ops when entry is disabled', () => {
  const insertMock = vi.fn();
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: {
      entries: [
        {
          id: 'entry-cache',
          order: 0,
          wasm_registry_id: 'subscription-preference-id',
          revision: 1,
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginChain>);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: {
      entries: [
        {
          id: 'subscription-preference-id',
          name: 'subscription-preference',
          metadata: null,
          sha256_hex: '',
          supported_slots: ['router'],
        },
      ],
    },
  } as unknown as ReturnType<typeof queries.usePluginRegistry>);
  vi.mocked(queries.useRouterTerminalStrategy).mockReturnValue({
    data: { strategy: 'first-pick', revision: 1 },
    isLoading: false,
  } as unknown as ReturnType<typeof queries.useRouterTerminalStrategy>);
  vi.mocked(queries.useUpdateRouterTerminalStrategy).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useUpdateRouterTerminalStrategy>);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useReorderChain>);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: insertMock,
    isPending: false,
  } as unknown as ReturnType<typeof queries.useInsertChainEntry>);
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as unknown as ReturnType<typeof queries.useDeleteChainEntry>);

  renderWithProviders(<RouterSlotEditor principal={principalFixture()} />);

  // Switch to Advanced tab
  fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));

  // Open picker
  fireEvent.click(screen.getByText('Add filter'));

  const preferenceBtn = screen.getAllByRole('button', {
    name: /subscription-preference/,
  })[1];
  fireEvent.click(preferenceBtn);

  expect(insertMock).not.toHaveBeenCalled();
});

test('opens the new-principal modal from URL intent and consumes only the action', async () => {
  const search = { selectedId: principal.id, action: 'new' as const };
  Object.assign(Route, { useSearch: () => search });
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: undefined,
    isLoading: true,
    isPending: true,
  } as never);

  renderWithProviders(<Component />);

  expect(
    await screen.findByRole('dialog', { name: 'New principal' }),
  ).toBeDefined();
  await waitFor(() => expect(navigateMock).toHaveBeenCalledTimes(1));

  const navigation = navigateMock.mock.calls[0]?.[0] as {
    replace: boolean;
    search: (previous: typeof search) => {
      selectedId?: string;
      action?: 'new';
    };
  };
  expect(navigation.replace).toBe(true);
  expect(navigation.search(search)).toEqual({
    selectedId: principal.id,
    action: undefined,
  });
});

test('isolates allowed-model and default-limit drafts when principal identity changes', () => {
  const setAllowed = vi.fn();
  const updateLimits = vi.fn();
  const principalA = principalFixture({
    id: 'principal-a',
    name: 'Ada',
    revision: 3,
    allowed_models: ['a-server'],
    default_limits: [],
  });
  const principalB = principalFixture({
    id: 'principal-b',
    name: 'Grace',
    revision: 8,
    allowed_models: ['b-server'],
    default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 250 }],
  });
  let selectedId = principalA.id;
  Object.assign(Route, { useSearch: () => ({ selectedId }) });
  vi.mocked(queries.usePrincipals).mockImplementation(
    () =>
      ({
        data: { principals: [principalA, principalB] },
        isLoading: false,
        isPending: false,
      }) as never,
  );
  vi.mocked(queries.useSetAllowedModels).mockReturnValue({
    mutate: setAllowed,
    isPending: false,
  } as never);
  vi.mocked(queries.useUpdatePrincipalDefaultLimits).mockReturnValue({
    mutate: updateLimits,
    isPending: false,
  } as never);
  const view = renderWithProviders(<Component />);

  fireEvent.click(
    cardNamed('Allowed models').getByRole('button', { name: 'Edit' }),
  );
  fireEvent.change(cardNamed('Allowed models').getByRole('textbox'), {
    target: { value: 'a-draft' },
  });
  const expandLimitsBtn = screen.queryByRole('button', {
    name: '+ Default limits',
  });
  if (expandLimitsBtn) fireEvent.click(expandLimitsBtn);
  fireEvent.click(
    cardNamed('Default limits').getByRole('button', { name: 'Edit' }),
  );
  fireEvent.click(
    cardNamed('Default limits').getByRole('button', { name: 'Add limit' }),
  );

  selectedId = principalB.id;
  view.rerender(withProviders(<Component />));

  expect(screen.getByRole('heading', { name: principalB.name })).toBeDefined();
  const allowedModels = cardNamed('Allowed models');
  expect(allowedModels.queryByRole('textbox')).toBeNull();
  fireEvent.click(allowedModels.getByRole('button', { name: 'Edit' }));
  expect(
    (allowedModels.getByRole('textbox') as HTMLTextAreaElement).value,
  ).toBe('b-server');
  fireEvent.click(allowedModels.getByRole('button', { name: 'Save' }));

  const defaultLimits = cardNamed('Default limits');
  fireEvent.click(defaultLimits.getByRole('button', { name: 'Edit' }));
  expect(defaultLimits.getAllByRole('button', { name: 'Remove' })).toHaveLength(
    1,
  );
  fireEvent.click(defaultLimits.getByRole('button', { name: 'Save' }));

  expect(setAllowed).toHaveBeenCalledWith(
    {
      id: principalB.id,
      models: ['b-server'],
      expected_revision: principalB.revision,
    },
    expect.anything(),
  );
  expect(updateLimits).toHaveBeenCalledWith(
    {
      id: principalB.id,
      default_limits: principalB.default_limits,
      expected_revision: principalB.revision,
    },
    expect.anything(),
  );
});

test('keeps dirty drafts and their starting revision until cancel, then re-enters from latest server state', () => {
  const setAllowed = vi.fn();
  const updateLimits = vi.fn();
  let current = principalFixture({
    id: 'principal-a',
    name: 'Ada',
    revision: 7,
    allowed_models: ['server-old'],
    default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 100 }],
  });
  Object.assign(Route, { useSearch: () => ({ selectedId: current.id }) });
  vi.mocked(queries.usePrincipals).mockImplementation(
    () =>
      ({
        data: { principals: [current] },
        isLoading: false,
        isPending: false,
      }) as never,
  );
  vi.mocked(queries.useSetAllowedModels).mockReturnValue({
    mutate: setAllowed,
    isPending: false,
  } as never);
  vi.mocked(queries.useUpdatePrincipalDefaultLimits).mockReturnValue({
    mutate: updateLimits,
    isPending: false,
  } as never);
  const view = renderWithProviders(<Component />);

  fireEvent.click(
    cardNamed('Allowed models').getByRole('button', { name: 'Edit' }),
  );
  fireEvent.change(cardNamed('Allowed models').getByRole('textbox'), {
    target: { value: 'operator-draft' },
  });
  fireEvent.click(
    cardNamed('Default limits').getByRole('button', { name: 'Edit' }),
  );
  fireEvent.click(
    cardNamed('Default limits').getByRole('button', { name: 'Add limit' }),
  );

  current = {
    ...current,
    revision: 8,
    allowed_models: ['server-new'],
    default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 900 }],
  };
  view.rerender(withProviders(<Component />));

  const allowedModels = cardNamed('Allowed models');
  expect(
    (allowedModels.getByRole('textbox') as HTMLTextAreaElement).value,
  ).toBe('operator-draft');
  const defaultLimits = cardNamed('Default limits');
  expect(defaultLimits.getAllByRole('button', { name: 'Remove' })).toHaveLength(
    2,
  );

  fireEvent.click(allowedModels.getByRole('button', { name: 'Save' }));
  fireEvent.click(defaultLimits.getByRole('button', { name: 'Save' }));
  expect(setAllowed).toHaveBeenLastCalledWith(
    {
      id: current.id,
      models: ['operator-draft'],
      expected_revision: 7,
    },
    expect.anything(),
  );
  expect(updateLimits).toHaveBeenLastCalledWith(
    {
      id: current.id,
      default_limits: [
        { kind: 'requests', window_secs: 60, cap_micros: 100 },
        { kind: 'requests', window_secs: 60, cap_micros: 0 },
      ],
      expected_revision: 7,
    },
    expect.anything(),
  );

  fireEvent.click(allowedModels.getByRole('button', { name: 'Cancel' }));
  fireEvent.click(defaultLimits.getByRole('button', { name: 'Cancel' }));
  fireEvent.click(
    cardNamed('Allowed models').getByRole('button', { name: 'Edit' }),
  );
  fireEvent.click(
    cardNamed('Default limits').getByRole('button', { name: 'Edit' }),
  );

  expect(
    (cardNamed('Allowed models').getByRole('textbox') as HTMLTextAreaElement)
      .value,
  ).toBe('server-new');
  expect(
    cardNamed('Default limits').getAllByRole('button', { name: 'Remove' }),
  ).toHaveLength(1);

  setAllowed.mockClear();
  updateLimits.mockClear();
  fireEvent.click(
    cardNamed('Allowed models').getByRole('button', { name: 'Save' }),
  );
  fireEvent.click(
    cardNamed('Default limits').getByRole('button', { name: 'Save' }),
  );
  expect(setAllowed).toHaveBeenCalledWith(
    {
      id: current.id,
      models: ['server-new'],
      expected_revision: 8,
    },
    expect.anything(),
  );
  expect(updateLimits).toHaveBeenCalledWith(
    {
      id: current.id,
      default_limits: current.default_limits,
      expected_revision: 8,
    },
    expect.anything(),
  );
});

test('create pending locks the modal draft and dismissal controls', async () => {
  const user = createSdkUser();
  const mutate = vi.fn();
  vi.mocked(queries.useCreatePrincipal).mockReturnValue({
    mutate,
    isPending: false,
  } as never);

  const view = renderWithProviders(<Component />);
  fireEvent.click(screen.getByRole('button', { name: 'New' }));

  let dialog = screen.getByRole('dialog', { name: 'New principal' });
  fireEvent.change(within(dialog).getByPlaceholderText('engineering-shared'), {
    target: { value: 'engineering' },
  });
  fireEvent.click(
    within(dialog).getByRole('button', { name: /Default limits/ }),
  );
  fireEvent.click(within(dialog).getByRole('button', { name: 'Add limit' }));
  const createButton = within(dialog).getByRole('button', { name: 'Create' });
  fireEvent.click(createButton);
  fireEvent.click(createButton);
  expect(mutate).toHaveBeenCalledTimes(1);

  vi.mocked(queries.useCreatePrincipal).mockReturnValue({
    mutate,
    isPending: true,
  } as never);
  view.rerender(withProviders(<Component />));

  dialog = screen.getByRole('dialog', { name: 'New principal' });
  const creating = within(dialog).getByRole('button', { name: 'Creating...' });
  expect(creating.hasAttribute('disabled')).toBe(true);
  expect(creating.getAttribute('aria-busy')).toBe('true');
  expect(creating.querySelector('svg.animate-spin')).not.toBeNull();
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
  for (const control of [
    ...within(dialog).getAllByRole('textbox'),
    ...within(dialog).getAllByRole('combobox'),
    within(dialog).getByRole('button', { name: 'Remove' }),
    within(dialog).getByRole('button', { name: 'Add limit' }),
  ]) {
    expect(control.hasAttribute('disabled')).toBe(true);
  }

  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  focusSdk(dialog);
  await user.keyboard('{Escape}');
  expect(screen.getByRole('dialog', { name: 'New principal' })).toBeDefined();
});

test('toggle pending locks both principal header mutations', () => {
  vi.mocked(queries.useTogglePrincipal).mockReturnValue({
    mutate: vi.fn(),
    isPending: true,
  } as never);

  renderPrincipalDetail();

  const toggle = screen.getByRole('switch', { name: 'Enabled' });
  expect(toggle.hasAttribute('disabled')).toBe(true);
  const heading = screen.getByText('p-1', { selector: 'h2' });
  const detailHeader = heading.closest('header');
  if (!(detailHeader instanceof HTMLElement)) {
    throw new Error('Principal detail header not found');
  }
  const header = within(detailHeader);
  expect(header.getByRole('status').textContent).toContain('Disabling...');
  expect(
    header.getByRole('button', { name: 'Delete' }).hasAttribute('disabled'),
  ).toBe(true);
});

test('principal disable waits for confirmation before mutating', async () => {
  const user = createSdkUser();
  const { sdk } = user;
  const mutate = vi.fn();
  vi.mocked(queries.useTogglePrincipal).mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  renderPrincipalDetail(principalFixture({ name: 'example-principal' }));

  const toggle = screen.getByRole('switch', { name: 'Enabled' });
  focusSdk(toggle);
  await user.keyboard(' ');
  expect(mutate).not.toHaveBeenCalled();
  let dialog = screen.getByRole('alertdialog', { name: 'Disable principal?' });
  expect(dialog.textContent).toContain('example-principal');

  const [confirmation] = await sdk.query({
    kind: 'dialog',
    text: 'Disable principal?',
  });
  expect(confirmation?.actions).toContain('press');
  await sdk.act([
    { ref: confirmation!.ref, action: 'press', args: ['Cancel'] },
  ]);
  expect(
    screen.queryByRole('alertdialog', { name: 'Disable principal?' }),
  ).toBeNull();
  expect(mutate).not.toHaveBeenCalled();

  await user.click(toggle);
  dialog = screen.getByRole('alertdialog', { name: 'Disable principal?' });
  await user.click(within(dialog).getByRole('button', { name: 'Disable' }));
  expect(mutate).toHaveBeenCalledWith(
    { id: 'p-1', enabled: false, revision: 7 },
    expect.anything(),
  );
});

test('delete pending keeps principal confirmation context and locks actions', async () => {
  const user = createSdkUser();
  const mutate = vi.fn();
  vi.mocked(queries.useDeletePrincipal).mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  const view = renderPrincipalDetail();
  const principalToggle = screen.getByRole('switch', { name: 'Enabled' });
  const principalDelete = screen.getByRole('button', { name: 'Delete' });

  fireEvent.click(principalDelete);
  let dialog = screen.getByRole('alertdialog', { name: 'Delete principal?' });
  fireEvent.click(within(dialog).getByRole('button', { name: 'Delete' }));
  expect(mutate).toHaveBeenCalledTimes(1);

  vi.mocked(queries.useDeletePrincipal).mockReturnValue({
    mutate,
    isPending: true,
  } as never);
  view.rerender(withProviders(<Component />));

  dialog = screen.getByRole('alertdialog', { name: 'Delete principal?' });
  expect(
    within(dialog)
      .getByRole('button', { name: 'Cancel' })
      .hasAttribute('disabled'),
  ).toBe(true);
  const confirmation = within(dialog).getByRole('button', { name: 'Delete' });
  expect(confirmation.hasAttribute('disabled')).toBe(true);
  expect(confirmation.getAttribute('aria-busy')).toBe('true');
  expect(principalToggle.hasAttribute('disabled')).toBe(true);
  expect(principalDelete.hasAttribute('disabled')).toBe(true);

  focusSdk(dialog);
  await user.keyboard('{Escape}');
  expect(
    screen.getByRole('alertdialog', { name: 'Delete principal?' }),
  ).toBeDefined();
});

test('allowed-model pending locks its draft and shows saving progress', () => {
  const mutate = vi.fn();
  vi.mocked(queries.useSetAllowedModels).mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  const selectedPrincipal = principalFixture({
    allowed_models: ['gpt-5'],
  });
  const view = renderPrincipalDetail(selectedPrincipal);

  fireEvent.click(
    cardNamed('Allowed models').getByRole('button', { name: 'Edit' }),
  );
  vi.mocked(queries.useSetAllowedModels).mockReturnValue({
    mutate,
    isPending: true,
  } as never);
  view.rerender(withProviders(<Component />));

  const card = cardNamed('Allowed models');
  expect(card.getByRole('textbox').hasAttribute('disabled')).toBe(true);
  expect(
    card.getByRole('button', { name: 'Cancel' }).hasAttribute('disabled'),
  ).toBe(true);
  const saving = card.getByRole('button', { name: 'Saving...' });
  expect(saving.hasAttribute('disabled')).toBe(true);
  expect(saving.getAttribute('aria-busy')).toBe('true');
  expect(saving.querySelector('svg.animate-spin')).not.toBeNull();

  fireEvent.click(card.getByRole('button', { name: 'Cancel' }));
  expect(
    cardNamed('Allowed models').getByRole('button', { name: 'Saving...' }),
  ).toBeDefined();
});

test('default-limit pending locks every draft control and shows saving progress', () => {
  const mutate = vi.fn();
  vi.mocked(queries.useUpdatePrincipalDefaultLimits).mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  const selectedPrincipal = principalFixture({
    default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 100 }],
  });
  const view = renderPrincipalDetail(selectedPrincipal);

  fireEvent.click(
    cardNamed('Default limits').getByRole('button', { name: 'Edit' }),
  );
  vi.mocked(queries.useUpdatePrincipalDefaultLimits).mockReturnValue({
    mutate,
    isPending: true,
  } as never);
  view.rerender(withProviders(<Component />));

  const card = cardNamed('Default limits');
  for (const control of [
    card.getByRole('combobox'),
    ...card.getAllByRole('textbox'),
    card.getByRole('button', { name: 'Remove' }),
    card.getByRole('button', { name: 'Add limit' }),
    card.getByRole('button', { name: 'Cancel' }),
  ]) {
    expect(control.hasAttribute('disabled')).toBe(true);
  }
  const saving = card.getByRole('button', { name: 'Saving...' });
  expect(saving.hasAttribute('disabled')).toBe(true);
  expect(saving.getAttribute('aria-busy')).toBe('true');
  expect(saving.querySelector('svg.animate-spin')).not.toBeNull();
});

test('principal-wide pending writes lock every principal record control without borrowing progress labels', () => {
  const allowedMutate = vi.fn();
  const selectedPrincipal = principalFixture({
    allowed_models: ['gpt-5'],
    default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 100 }],
  });
  vi.mocked(queries.usePrincipalWritePending).mockReturnValue(1);
  vi.mocked(queries.useSetAllowedModels).mockReturnValue({
    mutate: allowedMutate,
    isPending: false,
  } as never);
  const view = renderPrincipalDetail(selectedPrincipal);

  const principalToggle = screen.getByRole('switch', { name: 'Enabled' });
  expect(principalToggle.hasAttribute('disabled')).toBe(true);
  expect(screen.queryByText(/Enabling\.\.\.|Disabling\.\.\./)).toBeNull();
  expect(
    screen.getByRole('button', { name: 'Delete' }).hasAttribute('disabled'),
  ).toBe(true);
  const unrestrictedSummary = screen.queryByTestId(
    'access-unrestricted-summary',
  );
  if (unrestrictedSummary) {
    fireEvent.click(screen.getByRole('button', { name: 'Models' }));
    fireEvent.click(screen.getByRole('button', { name: '+ Default limits' }));
  }
  expect(
    cardNamed('Allowed models')
      .getByRole('button', { name: 'Edit' })
      .hasAttribute('disabled'),
  ).toBe(true);
  expect(
    cardNamed('Default limits')
      .getByRole('button', { name: 'Edit' })
      .hasAttribute('disabled'),
  ).toBe(true);
  fireEvent.click(screen.getByTestId('open-policy-drawer'));
  expectDisabledRadioButtons(cardNamed('Router'), 2);
  const addFilter = cardNamed('Router')
    .getByText('Add filter')
    .closest('[role="button"]');
  expect(addFilter?.getAttribute('aria-disabled')).toBe('true');
  expectDisabledRadioButtons(cardNamed('Shape'), 1);
  expect(screen.queryByText('Updating strategy...')).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Close' }));

  vi.mocked(queries.usePrincipalWritePending).mockReturnValue(0);
  view.rerender(withProviders(<Component />));
  fireEvent.click(
    cardNamed('Allowed models').getByRole('button', { name: 'Edit' }),
  );
  fireEvent.click(
    cardNamed('Default limits').getByRole('button', { name: 'Edit' }),
  );

  vi.mocked(queries.usePrincipalWritePending).mockReturnValue(1);
  vi.mocked(queries.useSetAllowedModels).mockReturnValue({
    mutate: allowedMutate,
    isPending: true,
  } as never);
  view.rerender(withProviders(<Component />));

  const allowedModels = cardNamed('Allowed models');
  expect(allowedModels.getByRole('textbox').hasAttribute('disabled')).toBe(
    true,
  );
  expect(
    allowedModels
      .getByRole('button', { name: 'Cancel' })
      .hasAttribute('disabled'),
  ).toBe(true);
  const allowedSaving = allowedModels.getByRole('button', {
    name: 'Saving...',
  });
  expect(allowedSaving.hasAttribute('disabled')).toBe(true);
  expect(allowedSaving.getAttribute('aria-busy')).toBe('true');

  const defaultLimits = cardNamed('Default limits');
  for (const control of [
    defaultLimits.getByRole('combobox'),
    ...defaultLimits.getAllByRole('textbox'),
    defaultLimits.getByRole('button', { name: 'Remove' }),
    defaultLimits.getByRole('button', { name: 'Add limit' }),
    defaultLimits.getByRole('button', { name: 'Cancel' }),
    defaultLimits.getByRole('button', { name: 'Save' }),
  ]) {
    expect(control.hasAttribute('disabled')).toBe(true);
  }
  expect(defaultLimits.queryByRole('button', { name: 'Saving...' })).toBeNull();
  expect(screen.queryByText('Updating strategy...')).toBeNull();
});

test('router pending locks terminal, reorder, insert, and delete controls', () => {
  const entries = [
    {
      id: 'router-entry-1',
      order: 100,
      wasm_registry_id: 'router-plugin-1',
      revision: 1,
    },
    {
      id: 'router-entry-2',
      order: 200,
      wasm_registry_id: 'router-plugin-2',
      revision: 2,
    },
  ];
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: { entries },
    isLoading: false,
  } as never);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: {
      entries: [
        {
          id: 'router-plugin-1',
          name: 'Router One',
          metadata: null,
          sha256_hex: '',
          supported_slots: ['router'],
        },
        {
          id: 'router-plugin-2',
          name: 'Router Two',
          metadata: null,
          sha256_hex: '',
          supported_slots: ['router'],
        },
      ],
    },
    isLoading: false,
  } as never);
  const view = renderWithProviders(
    <RouterSlotEditor principal={principalFixture()} />,
  );
  fireEvent.click(screen.getByRole('tab', { name: 'Advanced' }));

  vi.mocked(queries.useUpdateRouterTerminalStrategy).mockReturnValue({
    mutate: vi.fn(),
    isPending: true,
  } as never);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: true,
  } as never);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: true,
  } as never);
  vi.mocked(queries.useDeleteChainEntry).mockReturnValue({
    mutate: vi.fn(),
    isPending: true,
  } as never);
  view.rerender(
    withProviders(<RouterSlotEditor principal={principalFixture()} />),
  );

  const terminalGroup = screen.getByRole('radiogroup');
  expect(terminalGroup.getAttribute('aria-busy')).toBe('true');
  expect(screen.getByText('Updating strategy...')).toBeDefined();
  expect(screen.getByText('Adding filter...')).toBeDefined();
  expectDisabledRadioButtons(within(terminalGroup), 2);
  for (const label of ['Move filter up', 'Move filter down', 'Remove filter']) {
    for (const button of screen.getAllByRole('button', { name: label })) {
      expect(button.hasAttribute('disabled')).toBe(true);
    }
  }
  const addFilter = screen.getByText('Adding...').closest('[role="button"]');
  expect(addFilter?.getAttribute('aria-disabled')).toBe('true');
});

test('router reorder locks subscription preference while its own write shows progress', () => {
  const insert = vi.fn();
  vi.mocked(queries.usePluginChain).mockReturnValue({
    data: { entries: [] },
    isLoading: false,
  } as never);
  vi.mocked(queries.usePluginRegistry).mockReturnValue({
    data: {
      entries: [
        {
          id: 'subscription-preference-id',
          name: 'subscription-preference',
          metadata: null,
          sha256_hex: '',
          supported_slots: ['router'],
        },
      ],
    },
    isLoading: false,
  } as never);
  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: true,
  } as never);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: insert,
    isPending: false,
  } as never);

  const view = renderWithProviders(
    <RouterSlotEditor principal={principalFixture()} />,
  );

  let subscriptionPreference = screen.getByRole('switch');
  expect(subscriptionPreference.hasAttribute('disabled')).toBe(true);
  expect(subscriptionPreference.getAttribute('aria-busy')).toBeNull();
  expect(screen.queryByText('Turning on...')).toBeNull();
  fireEvent.click(subscriptionPreference);
  expect(insert).not.toHaveBeenCalled();

  vi.mocked(queries.useReorderChain).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useInsertChainEntry).mockReturnValue({
    mutate: insert,
    isPending: true,
    variables: {
      pid: 'p-1',
      body: {
        slot: 'router',
        wasm_registry_id: 'subscription-preference-id',
        order: 0,
      },
    },
  } as never);
  view.rerender(
    withProviders(<RouterSlotEditor principal={principalFixture()} />),
  );

  subscriptionPreference = screen.getByRole('switch');
  expect(subscriptionPreference.hasAttribute('disabled')).toBe(true);
  expect(subscriptionPreference.getAttribute('aria-busy')).toBe('true');
  const progress = screen.getByRole('status');
  expect(progress.textContent).toContain('Turning on...');
  expect(progress.querySelector('svg.animate-spin')).not.toBeNull();
});

test('API-key issue pending locks actions, ignores dismissal, and submits once', () => {
  const mutate = vi.fn();
  vi.mocked(queries.useIssueKey).mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  const view = renderPrincipalDetail(principal);

  fireEvent.click(
    cardNamed('Proxy keys').getByRole('button', { name: 'Issue key' }),
  );
  let dialog = screen.getByRole('dialog', { name: 'Issue proxy key' });
  fireEvent.change(within(dialog).getByRole('textbox'), {
    target: { value: 'ci' },
  });
  const issueButton = within(dialog).getByRole('button', { name: 'Issue' });
  fireEvent.click(issueButton);
  fireEvent.click(issueButton);
  expect(mutate).toHaveBeenCalledTimes(1);

  vi.mocked(queries.useIssueKey).mockReturnValue({
    mutate,
    isPending: true,
  } as never);
  view.rerender(withProviders(<Component />));

  dialog = screen.getByRole('dialog', { name: 'Issue proxy key' });
  const issuing = within(dialog).getByRole('button', { name: 'Issuing...' });
  expect(issuing.hasAttribute('disabled')).toBe(true);
  expect(issuing.getAttribute('aria-busy')).toBe('true');
  expect(issuing.querySelector('svg.animate-spin')).not.toBeNull();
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
  expect(within(dialog).getByRole('textbox').hasAttribute('disabled')).toBe(
    true,
  );

  fireEvent.click(issuing);
  fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  fireEvent.click(within(dialog).getByRole('button', { name: 'Close dialog' }));
  fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });

  expect(mutate).toHaveBeenCalledTimes(1);
  expect(screen.getByRole('dialog', { name: 'Issue proxy key' })).toBeDefined();
});

test('issued API-key plaintext cannot be dismissed until Done', () => {
  const mutate = vi.fn(
    (
      _variables: unknown,
      options?: {
        onSuccess?: (result: { plaintext_key: string; key_id: string }) => void;
      },
    ) => {
      options?.onSuccess?.({
        plaintext_key: 'cc-secret-once',
        key_id: 'key-new',
      });
    },
  );
  vi.mocked(queries.useIssueKey).mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  renderPrincipalDetail(principal);

  fireEvent.click(
    cardNamed('Proxy keys').getByRole('button', { name: 'Issue key' }),
  );
  const issueDialog = screen.getByRole('dialog', { name: 'Issue proxy key' });
  fireEvent.click(within(issueDialog).getByRole('button', { name: 'Issue' }));

  const dialog = screen.getByRole('dialog', { name: 'Proxy key issued' });
  expect(within(dialog).getByText('cc-secret-once')).toBeDefined();
  const close = within(dialog).getByRole('button', { name: 'Close dialog' });
  expect(close.hasAttribute('disabled')).toBe(true);
  expect(close.getAttribute('aria-disabled')).toBe('true');

  fireEvent.click(close);
  expect(
    screen.getByRole('dialog', { name: 'Proxy key issued' }),
  ).toBeDefined();
  fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
  expect(
    screen.getByRole('dialog', { name: 'Proxy key issued' }),
  ).toBeDefined();
  const backdrop = document.querySelector('.bg-modal-backdrop');
  expect(backdrop).toBeInstanceOf(HTMLElement);
  fireEvent.click(backdrop as HTMLElement);
  expect(
    screen.getByRole('dialog', { name: 'Proxy key issued' }),
  ).toBeDefined();
  expect(screen.getByText('cc-secret-once')).toBeDefined();

  fireEvent.click(within(dialog).getByRole('button', { name: 'Done' }));
  expect(screen.queryByRole('dialog', { name: 'Proxy key issued' })).toBeNull();
  expect(screen.queryByText('cc-secret-once')).toBeNull();
});

test('API-key revoke pending preserves confirmation and locks row action', () => {
  const mutate = vi.fn();
  vi.mocked(queries.usePrincipalKeys).mockReturnValue({
    data: {
      keys: [
        {
          key_id: 'key-1',
          label: 'CI',
          last_4: '1234',
          issued_at_unix_secs: 1,
          last_used_at_unix_secs: null,
          revoked_at_unix_secs: null,
        },
      ],
    },
    isLoading: false,
  } as never);
  vi.mocked(queries.useRevokeKey).mockReturnValue({
    mutate,
    isPending: false,
  } as never);
  const view = renderPrincipalDetail(principal);
  const apiKeysCard = cardNamed('Proxy keys');
  const revokeButton = apiKeysCard.getByRole('button', {
    name: 'Revoke key CI (key-1)',
  });

  fireEvent.click(revokeButton);
  let dialog = screen.getByRole('alertdialog', { name: 'Revoke proxy key?' });
  fireEvent.click(within(dialog).getByRole('button', { name: 'Revoke' }));
  expect(mutate).toHaveBeenCalledTimes(1);

  vi.mocked(queries.useRevokeKey).mockReturnValue({
    mutate,
    isPending: true,
  } as never);
  view.rerender(withProviders(<Component />));

  expect(revokeButton.hasAttribute('disabled')).toBe(true);
  dialog = screen.getByRole('alertdialog', { name: 'Revoke proxy key?' });
  expect(
    within(dialog)
      .getByRole('button', { name: 'Cancel' })
      .hasAttribute('disabled'),
  ).toBe(true);
  const confirmation = within(dialog).getByRole('button', { name: 'Revoke' });
  expect(confirmation.hasAttribute('disabled')).toBe(true);
  expect(confirmation.getAttribute('aria-busy')).toBe('true');

  fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
  expect(
    screen.getByRole('alertdialog', { name: 'Revoke proxy key?' }),
  ).toBeDefined();
});

const BULK_KEYS = [
  {
    key_id: 'key-1',
    label: 'CI',
    last_4: '1a2b',
    issued_at_unix_secs: 1,
    last_used_at_unix_secs: null,
    revoked_at_unix_secs: null,
  },
  {
    key_id: 'key-2',
    label: 'Laptop',
    last_4: '9f00',
    issued_at_unix_secs: 1,
    last_used_at_unix_secs: null,
    revoked_at_unix_secs: null,
  },
  {
    key_id: 'key-3',
    label: 'Old',
    last_4: 'c3d4',
    issued_at_unix_secs: 1,
    last_used_at_unix_secs: null,
    revoked_at_unix_secs: 5,
  },
];

function renderBulkRevoke(
  mutateAsync: (vars: { id: string; key_id: string }) => Promise<unknown>,
) {
  vi.mocked(queries.usePrincipalKeys).mockReturnValue({
    data: { keys: BULK_KEYS },
    isLoading: false,
  } as never);
  vi.mocked(queries.useIssueKey).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  vi.mocked(queries.useRevokeKey).mockReturnValue({
    mutate: vi.fn(),
    mutateAsync,
    isPending: false,
  } as never);
  renderWithProviders(<ApiKeysCard principal={principal} />);
}

test('bulk revoke confirms the selected keys, then revokes each one', async () => {
  const mutateAsync = vi.fn().mockResolvedValue({});
  const success = vi.spyOn(toast, 'success');
  renderBulkRevoke(mutateAsync);

  // Revoked keys cannot be selected.
  expect(
    screen.queryByRole('checkbox', { name: 'Select key Old (key-3)' }),
  ).toBe(null);
  expect(screen.queryByRole('button', { name: /Revoke selected/ })).toBeNull();

  fireEvent.click(
    screen.getByRole('checkbox', { name: 'Select key CI (key-1)' }),
  );
  fireEvent.click(
    screen.getByRole('checkbox', { name: 'Select key Laptop (key-2)' }),
  );
  fireEvent.click(screen.getByRole('button', { name: 'Revoke selected (2)' }));

  const dialog = screen.getByRole('alertdialog', { name: 'Revoke 2 keys?' });
  expect(dialog.textContent).toContain(
    'Clients using ···1a2b, ···9f00 will get 401 immediately.',
  );
  fireEvent.click(within(dialog).getByRole('button', { name: 'Revoke' }));

  await waitFor(() => expect(success).toHaveBeenCalledWith('2 keys revoked'));
  expect(mutateAsync).toHaveBeenCalledTimes(2);
  expect(mutateAsync).toHaveBeenCalledWith({ id: 'p-1', key_id: 'key-1' });
  expect(mutateAsync).toHaveBeenCalledWith({ id: 'p-1', key_id: 'key-2' });
  await waitFor(() =>
    expect(
      screen.queryByRole('button', { name: /Revoke selected/ }),
    ).toBeNull(),
  );
});

test('bulk revoke cancel revokes nothing', () => {
  const mutateAsync = vi.fn().mockResolvedValue({});
  renderBulkRevoke(mutateAsync);

  fireEvent.click(
    screen.getByRole('checkbox', { name: 'Select all active keys' }),
  );
  fireEvent.click(screen.getByRole('button', { name: 'Revoke selected (2)' }));
  const dialog = screen.getByRole('alertdialog', { name: 'Revoke 2 keys?' });
  fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));

  expect(mutateAsync).not.toHaveBeenCalled();
  expect(
    screen.getByRole('button', { name: 'Revoke selected (2)' }),
  ).toBeDefined();
});

test('bulk revoke reports partial failures in exactly one toast', async () => {
  // Real revoke hook on the app client, so the global MutationCache error
  // toast is live: a per-key failure toast would show up as a second call.
  const actual = await vi.importActual<typeof queries>('../lib/queries');
  vi.mocked(queries.useRevokeKey).mockImplementation(actual.useRevokeKey);
  vi.mocked(queries.usePrincipalKeys).mockReturnValue({
    data: { keys: BULK_KEYS },
    isLoading: false,
  } as never);
  vi.mocked(queries.useIssueKey).mockReturnValue({
    mutate: vi.fn(),
    isPending: false,
  } as never);
  const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
    const url = input instanceof Request ? input.url : String(input);
    return url.endsWith('/keys/key-2/revoke')
      ? new Response(JSON.stringify({ message: 'boom' }), { status: 500 })
      : new Response('{}', { status: 200 });
  });
  vi.stubGlobal('fetch', fetchMock);
  const error = vi.spyOn(toast, 'error');

  let view: ReturnType<typeof render> | undefined;
  try {
    view = render(
      <QueryClientProvider client={appQueryClient}>
        <ApiKeysCard principal={principal} />
      </QueryClientProvider>,
    );

    fireEvent.click(
      screen.getByRole('checkbox', { name: 'Select all active keys' }),
    );
    fireEvent.click(
      screen.getByRole('button', { name: 'Revoke selected (2)' }),
    );
    const dialog = screen.getByRole('alertdialog', { name: 'Revoke 2 keys?' });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Revoke' }));

    await waitFor(() =>
      expect(error).toHaveBeenCalledWith(
        'Revoked 1 of 2 keys. Failed: ···9f00',
      ),
    );
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(error).toHaveBeenCalledTimes(1);
  } finally {
    view?.unmount();
    vi.unstubAllGlobals();
    appQueryClient.clear();
  }
});

test('LimitsEditor displays 7-day hint and clamps window_secs above 604,800', () => {
  const updateLimits = vi.fn();
  vi.mocked(queries.useUpdatePrincipalDefaultLimits).mockReturnValue({
    mutate: updateLimits,
    isPending: false,
  } as never);
  const selected = principalFixture({
    id: 'principal-window-clamp',
    revision: 4,
    default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 100 }],
  });

  renderPrincipalDetail(selected);
  const defaultLimits = cardNamed('Default limits');
  fireEvent.click(defaultLimits.getByRole('button', { name: 'Edit' }));

  expect(
    defaultLimits.getByRole('button', { name: 'Window (sec) info' }),
  ).toBeDefined();
  const [windowInput] = defaultLimits.getAllByRole(
    'textbox',
  ) as HTMLInputElement[];
  fireEvent.change(windowInput, { target: { value: '999999' } });
  fireEvent.blur(windowInput);
  fireEvent.click(defaultLimits.getByRole('button', { name: 'Save' }));

  expect(updateLimits).toHaveBeenCalledWith(
    {
      id: selected.id,
      default_limits: [
        { kind: 'requests', window_secs: 604_800, cap_micros: 100 },
      ],
      expected_revision: 4,
    },
    expect.anything(),
  );
});

const federationIssuersFixture: queries.FederationIssuer[] = [
  {
    id: 'iss-active',
    name: 'gke-demo',
    issuer_url: 'https://issuer.example.test/cluster',
    audiences: [
      'https://proxy.example.test/app',
      'https://proxy.example.test/measure',
    ],
    enabled: true,
    seeded_by_config: false,
    revision: 1,
    created_at_unix_secs: 1_700_000_000,
    updated_at_unix_secs: 1_700_000_000,
  },
  {
    id: 'iss-disabled',
    name: 'gke-legacy',
    issuer_url: 'https://legacy.example.test/cluster',
    audiences: ['https://proxy.example.test'],
    enabled: false,
    seeded_by_config: false,
    revision: 1,
    created_at_unix_secs: 1_700_000_000,
    updated_at_unix_secs: 1_700_000_000,
  },
];

function ruleFixture(
  overrides: Partial<queries.FederationRule>,
): queries.FederationRule {
  return {
    id: 'rule-default',
    issuer_id: 'iss-active',
    name: 'default-rule',
    match_claims: {},
    mapping_mode: 'explicit_principal',
    target_principal_id: 'p-1',
    jit_template: null,
    token_ttl_secs: 900,
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1_700_000_000,
    updated_at_unix_secs: 1_700_000_000,
    ...overrides,
  };
}

test('Federation section displays explicit_principal rules targeting this principal and omits unrelated rules', () => {
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: federationIssuersFixture },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        ruleFixture({
          id: 'rule-app',
          name: 'app-worker-rule',
          issuer_id: 'iss-active',
          target_principal_id: 'p-1',
          match_claims: {
            sub_exact: 'system:serviceaccount:workloads:runner',
            audiences_any: ['https://proxy.example.test/app'],
          },
          token_ttl_secs: 600,
        }),
        ruleFixture({
          id: 'rule-measure',
          name: 'measure-worker-rule',
          issuer_id: 'iss-active',
          target_principal_id: 'p-2',
          match_claims: {
            sub_exact: 'system:serviceaccount:workloads:runner',
            audiences_any: ['https://proxy.example.test/measure'],
          },
        }),
        ruleFixture({
          id: 'rule-jit',
          name: 'human-jit-rule',
          issuer_id: 'iss-active',
          mapping_mode: 'jit_human',
          target_principal_id: null,
          match_claims: { email_domain: 'example.test' },
        }),
      ],
    },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);

  renderPrincipalDetail(principalFixture({ id: 'p-1', name: 'app-worker' }));
  const card = cardNamed('Federation');

  expect(card.getByText('Targeting rules (1)')).toBeDefined();
  expect(card.getByText('app-worker-rule')).toBeDefined();
  expect(card.getByText('rule-app')).toBeDefined();
  expect(card.getByText('gke-demo')).toBeDefined();
  expect(card.getByText('https://issuer.example.test/cluster')).toBeDefined();
  expect(
    card.getByText(
      'sub=system:serviceaccount:workloads:runner · aud:[https://proxy.example.test/app]',
    ),
  ).toBeDefined();
  expect(card.getByText('600s')).toBeDefined();

  // Exception-first: active rule/issuer do not repeat Enabled badges.
  expect(card.queryByText('Enabled')).toBeNull();
  expect(card.queryByText('Disabled')).toBeNull();
  expect(card.queryByText('Issuer disabled')).toBeNull();

  // Unrelated principal rule, JIT rule, empty state, and Unlink are absent.
  expect(card.queryByText('measure-worker-rule')).toBeNull();
  expect(card.queryByText('human-jit-rule')).toBeNull();
  expect(
    card.queryByText('No federation rules or linked external identities.'),
  ).toBeNull();
  expect(card.queryByRole('button', { name: 'Unlink' })).toBeNull();

  const manageLink = card.getByRole('link', { name: /Manage in Federation/ });
  expect(manageLink.getAttribute('href')).toBe('/federation');
});

test('Federation section flags disabled rules and disabled issuers without showing Enabled', () => {
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: federationIssuersFixture },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        ruleFixture({
          id: 'rule-disabled',
          name: 'paused-rule',
          issuer_id: 'iss-active',
          target_principal_id: 'p-1',
          enabled: false,
        }),
        ruleFixture({
          id: 'rule-iss-disabled',
          name: 'legacy-issuer-rule',
          issuer_id: 'iss-disabled',
          target_principal_id: 'p-1',
          enabled: true,
        }),
      ],
    },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);

  renderPrincipalDetail(principalFixture({ id: 'p-1', name: 'app-worker' }));
  const card = cardNamed('Federation');

  expect(card.getByText('Disabled')).toBeDefined();
  expect(card.getByText('Issuer disabled')).toBeDefined();
  expect(card.queryByText('Enabled')).toBeNull();
});

test('Federation section renders both mapping rules and linked external identities when both exist', () => {
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: federationIssuersFixture },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        ruleFixture({
          id: 'rule-hybrid',
          name: 'hybrid-explicit-rule',
          issuer_id: 'iss-active',
          target_principal_id: 'p-1',
          match_claims: { sub_exact: 'user-1' },
        }),
      ],
    },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationIdentities).mockReturnValue({
    data: {
      identities: [
        {
          id: 'ext-1',
          authority: 'https://idp.example.test',
          subject: 'user-1',
          principal_id: 'p-1',
          issuer_id: 'iss-active',
          rule_id: 'rule-jit',
          email_snapshot: 'user-1@example.test',
          created_at_unix_secs: 1_700_000_000,
          last_seen_unix_secs: 1_700_000_100,
        },
      ],
    },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);

  renderPrincipalDetail(
    principalFixture({ id: 'p-1', name: 'hybrid-user', kind: 'human' }),
  );
  const card = cardNamed('Federation');

  expect(card.getByText('Targeting rules (1)')).toBeDefined();
  expect(card.getByText('Linked external identities')).toBeDefined();
  expect(card.getByText('hybrid-explicit-rule')).toBeDefined();
  expect(card.getByText('user-1@example.test')).toBeDefined();
  expect(card.getAllByRole('button', { name: 'Unlink' })).toHaveLength(1);
});

test('Federation section renders compact zero-count badge when neither rules nor linked identities exist', () => {
  renderPrincipalDetail(
    principalFixture({ id: 'p-1', name: 'plain-principal' }),
  );
  const card = cardNamed('Federation');

  expect(card.getByText('0 rules · 0 identities')).toBeDefined();
  expect(
    card.queryByText('No federation rules or linked external identities.'),
  ).toBeNull();
});

test('Federation section surfaces query errors with retry instead of showing an empty state', () => {
  const refetchRules = vi.fn().mockResolvedValue({});
  const refetchIdentities = vi.fn().mockResolvedValue({});
  const refetchIssuers = vi.fn().mockResolvedValue({});
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: undefined,
    isLoading: false,
    isPending: false,
    isError: true,
    error: new Error('rules failed'),
    refetch: refetchRules,
  } as never);
  vi.mocked(queries.useFederationIdentities).mockReturnValue({
    data: { identities: [] },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: refetchIdentities,
  } as never);
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [] },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: refetchIssuers,
  } as never);

  renderPrincipalDetail(principalFixture({ id: 'p-1', name: 'app-worker' }));
  const card = cardNamed('Federation');

  expect(card.getByText('Failed to load federation state')).toBeDefined();
  expect(
    card.queryByText('No federation rules or linked external identities.'),
  ).toBeNull();
  fireEvent.click(card.getByRole('button', { name: 'Retry' }));
  expect(refetchRules).toHaveBeenCalledTimes(1);
  expect(refetchIdentities).toHaveBeenCalledTimes(1);
  expect(refetchIssuers).toHaveBeenCalledTimes(1);
});

test('Delete principal confirmation warns when explicit_principal federation rules target it', () => {
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        ruleFixture({
          id: 'rule-1',
          name: 'r1',
          target_principal_id: 'p-1',
        }),
        ruleFixture({
          id: 'rule-2',
          name: 'r2',
          target_principal_id: 'p-1',
        }),
      ],
    },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);

  renderPrincipalDetail(principalFixture({ id: 'p-1', name: 'app-worker' }));
  fireEvent.click(screen.getByRole('button', { name: 'Delete' }));

  const dialog = screen.getByRole('alertdialog', { name: 'Delete principal?' });
  expect(
    within(dialog).getByText(
      '2 explicit federation rules targeting this principal will stop issuing tokens.',
    ),
  ).toBeDefined();
});

test('Delete principal confirmation shows loading skeleton and error warning when federation rules are unavailable', () => {
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: undefined,
    isLoading: true,
    isPending: true,
    isError: false,
    refetch: vi.fn(),
  } as never);

  const loadingView = renderPrincipalDetail(
    principalFixture({ id: 'p-1', name: 'app-worker' }),
  );
  fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
  let dialog = screen.getByRole('alertdialog', { name: 'Delete principal?' });
  expect(
    within(dialog).getByTestId('federation-rule-count-skeleton'),
  ).toBeDefined();
  loadingView.unmount();

  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: undefined,
    isLoading: false,
    isPending: false,
    isError: true,
    error: new Error('rules unavailable'),
    refetch: vi.fn(),
  } as never);

  renderPrincipalDetail(principalFixture({ id: 'p-1', name: 'app-worker' }));
  fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
  dialog = screen.getByRole('alertdialog', { name: 'Delete principal?' });
  expect(
    within(dialog).getByText(
      'Could not verify whether explicit federation rules target this principal.',
    ),
  ).toBeDefined();
});

test('a reader without principals:update gets no add-restriction affordance', () => {
  const selectedPrincipal = principalFixture({ allowed_models: ['*'] });
  Object.assign(Route, {
    useSearch: () => ({ selectedId: selectedPrincipal.id }),
  });
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: { principals: [selectedPrincipal] },
    isLoading: false,
    isPending: false,
  } as never);
  render(
    withProviders(
      <AuthSessionProvider
        session={{
          authority: 'issuer',
          subject: 'viewer',
          kind: 'human',
          provider_id: 'access',
          auth_mode: 'external',
          mode: 'enforce',
          permissions: ['principals:read'],
          email: null,
          display_name: null,
          expires_at_unix_secs: null,
          catalog_epoch: 1,
          actor_id: 'viewer-id',
          actor_etag: 1,
          settings_etag: 1,
        }}
        refreshSession={async () => {}}
      >
        <Component />
      </AuthSessionProvider>,
    ),
  );
  expect(cardNamed('Allowed models')).toBeDefined();
  for (const name of ['+ Allowed upstreams', '+ Default limits']) {
    expect(screen.queryByRole('button', { name })).toBeNull();
  }
});

test('ApiKeysCard shows disabled mode, blocks Issue key, styles keys as Blocked with hover state, and preserves revoke when proxy_keys_disabled is true', async () => {
  vi.mocked(queries.useStatus).mockReturnValue({
    data: {
      version: '0.11.0',
      git_sha: 'test',
      uptime_secs: 120,
      build: { rust_version: '1.99.1', profile: 'debug', target: 'test' },
      generation: 1,
      proxy_keys_disabled: true,
      upstreams: [],
    },
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(queries.usePrincipalKeys).mockReturnValue({
    data: {
      keys: [
        {
          key_id: 'key-active',
          label: 'dev-laptop',
          last_4: '1a2b',
          issued_at_unix_secs: 1_700_000_000,
          revoked_at_unix_secs: null,
          last_used_at_unix_secs: 1_700_000_500,
        },
        {
          key_id: 'key-revoked',
          label: 'old-ci',
          last_4: '9f00',
          issued_at_unix_secs: 1_699_000_000,
          revoked_at_unix_secs: 1_699_500_000,
          last_used_at_unix_secs: null,
        },
      ],
    },
    isLoading: false,
    isPending: false,
  } as never);
  const issueMutate = vi.fn();
  const revokeMutate = vi.fn();
  vi.mocked(queries.useIssueKey).mockReturnValue({
    mutate: issueMutate,
    isPending: false,
  } as never);
  vi.mocked(queries.useRevokeKey).mockReturnValue({
    mutate: revokeMutate,
    isPending: false,
  } as never);

  renderWithProviders(<ApiKeysCard principal={principal} />);

  // Header shows Disabled by config badge and Issue key button is disabled.
  expect(screen.getByText('Disabled by config')).toBeDefined();
  expect(screen.getByText('Proxy keys are disabled')).toBeDefined();
  const issueButton = screen.getByRole('button', {
    name: 'Issue key',
  }) as HTMLButtonElement;
  expect(issueButton.disabled).toBe(true);
  fireEvent.click(issueButton);
  expect(screen.queryByRole('dialog', { name: 'Issue proxy key' })).toBeNull();
  expect(issueMutate).not.toHaveBeenCalled();

  // Active key displays Blocked status (distinguished from Revoked) and shows status popover on row hover.
  const activeRow = screen.getByText('dev-laptop').closest('tr');
  expect(activeRow).not.toBeNull();
  expect(within(activeRow as HTMLElement).getByText('Blocked')).toBeDefined();

  const revokedRow = screen.getByText('old-ci').closest('tr');
  expect(revokedRow).not.toBeNull();
  expect(within(revokedRow as HTMLElement).getByText('Revoked')).toBeDefined();

  fireEvent.mouseEnter(activeRow as HTMLElement);
  await waitFor(() =>
    expect(
      screen.getByText(/Authentication with this key is blocked/),
    ).toBeDefined(),
  );

  // Manual revoke remains functional even while proxy keys are disabled.
  fireEvent.click(
    screen.getByRole('button', { name: 'Revoke key dev-laptop (key-active)' }),
  );
  const confirm = screen.getByRole('alertdialog', {
    name: 'Revoke proxy key?',
  });
  fireEvent.click(within(confirm).getByRole('button', { name: 'Revoke' }));
  expect(revokeMutate).toHaveBeenCalledWith(
    { id: 'p-1', key_id: 'key-active' },
    expect.any(Object),
  );
});

test('PrincipalFederationCard keeps Targeting rules collapsed by default when enabled, and expands by default when proxy_keys_disabled is true', () => {
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: federationIssuersFixture },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [
        ruleFixture({
          id: 'rule-app',
          name: 'app-worker-rule',
          issuer_id: 'iss-active',
          target_principal_id: 'p-1',
          enabled: true,
        }),
      ],
    },
    isLoading: false,
    isPending: false,
    isError: false,
    refetch: vi.fn(),
  } as never);

  const defaultView = renderPrincipalDetail(
    principalFixture({ id: 'p-1', name: 'app-worker' }),
  );
  const collapsedDetails = screen.getByTestId(
    'principal-federation-rules',
  ) as HTMLDetailsElement;
  expect(collapsedDetails.open).toBe(false);
  defaultView.unmount();

  vi.mocked(queries.useStatus).mockReturnValue({
    data: {
      version: '0.11.0',
      git_sha: 'test',
      uptime_secs: 120,
      build: { rust_version: '1.99.1', profile: 'debug', target: 'test' },
      generation: 1,
      proxy_keys_disabled: true,
      upstreams: [],
    },
    isLoading: false,
    isPending: false,
  } as never);

  renderPrincipalDetail(principalFixture({ id: 'p-1', name: 'app-worker' }));
  const expandedDetails = screen.getByTestId(
    'principal-federation-rules',
  ) as HTMLDetailsElement;
  expect(expandedDetails.open).toBe(true);
});
