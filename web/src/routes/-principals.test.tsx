import { QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router';
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { Toaster } from 'sonner';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { OpenSearchContext } from '../components/layout/RouteStates';
import type { AuthSession, UsageBucket } from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import { UpstreamStatesProvider } from '../lib/hooks/useUpstreamStates';
import { PreviewProvider } from '../lib/previewControls';
import type * as queries from '../lib/queries';
import { queryClient } from '../lib/queryClient';
import { createSdkUser } from '../lib/test-utils/ui-sdk';
import { Route as PrincipalsRoute } from './principals';

// The page runs whole: real router, queries and mutations against this small
// server, so every write is checked as it goes over the wire.

interface Call {
  method: string;
  path: string;
  body: unknown;
  /** The revision in `If-Match`, or null without one. */
  ifMatch: number | null;
}
type Reply = Response | Promise<Response>;

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
const failure = (status: number, code: string, message = code) =>
  json({ error: { code, message } }, status);

const DAY = 86_400;
const now = () => Math.floor(Date.now() / 1000);

function principalOf(
  overrides: Partial<queries.Principal> = {},
): queries.Principal {
  return {
    id: 'p-ada',
    name: 'ada',
    kind: 'human',
    enabled: true,
    revision: 7,
    allowed_models: [],
    allowed_upstreams: [],
    default_limits: [],
    cache_keepalive: null,
    ...overrides,
  };
}

function upstreamOf(
  overrides: Partial<queries.Upstream> = {},
): queries.Upstream {
  return {
    id: 'up-claude',
    name: 'claude-max',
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
    ...overrides,
  };
}

function bucketOf(overrides: Partial<UsageBucket> = {}): UsageBucket {
  return {
    bucket_start_unix_secs: 0,
    request_count: 1,
    input_tokens: 0,
    output_tokens: 0,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
    error_count: 0,
    virtual_cost_micros: 0,
    latency_ms_sum: 0,
    latency_count: 0,
    ...overrides,
  };
}

const keyOf = (id: string, label: string, last_4: string, extra = {}) => ({
  key_id: id,
  label,
  last_4,
  issued_at_unix_secs: now() - 30 * DAY,
  last_used_at_unix_secs: null as number | null,
  revoked_at_unix_secs: null as number | null,
  ...extra,
});

function ruleOf(
  overrides: Partial<queries.FederationRule> = {},
): queries.FederationRule {
  return {
    id: 'rule-1',
    issuer_id: 'iss-1',
    name: 'release workflow',
    match_claims: { sub_exact: 'repo:example/app' },
    mapping_mode: 'explicit_principal',
    target_principal_id: 'p-ada',
    jit_template: null,
    token_ttl_secs: 3600,
    enabled: true,
    seeded_by_config: false,
    revision: 0,
    created_at_unix_secs: 1,
    updated_at_unix_secs: 1,
    ...overrides,
  };
}

type Group = 'none' | 'provider' | 'model' | 'principal';

function createServer() {
  const calls: Call[] = [];
  const overrides = new Map<string, (call: Call, url: URL) => Reply>();
  const state = {
    principals: [principalOf()],
    upstreams: [upstreamOf()],
    keys: [] as ReturnType<typeof keyOf>[],
    identities: [] as queries.FederationExternalIdentity[],
    rules: [] as queries.FederationRule[],
    issuers: [
      {
        id: 'iss-1',
        name: 'GitHub',
        issuer_url: 'https://token.example.com',
        audiences: ['cc-lb'],
        enabled: true,
      },
    ],
    proxyKeysDisabled: false,
    usage: {} as Partial<Record<Group, Record<string, UsageBucket[]>>>,
  };

  function answer(call: Call, url: URL): Reply {
    const { method, path, body } = call;
    const at = (name: string) => path === `/admin/v1/${name}`;
    if (method === 'GET') {
      if (at('principals')) return json({ principals: state.principals });
      if (at('upstreams')) return json({ upstreams: state.upstreams });
      if (at('subscription-quotas/latest')) {
        return json({ now_unix_secs: now(), upstreams: [] });
      }
      if (at('federation/rules')) return json({ rules: state.rules });
      if (at('federation/issuers')) return json({ issuers: state.issuers });
      if (at('federation/identities')) {
        return json({ identities: state.identities });
      }
      if (at('status')) {
        return json({
          version: '1.0.0',
          upstreams: [],
          proxy_keys_disabled: state.proxyKeysDisabled,
        });
      }
      if (at('dashboard/usage')) {
        const group = url.searchParams.get('group_by') as Group;
        return json({
          range: url.searchParams.get('range'),
          step: url.searchParams.get('step'),
          group_by: group,
          window_start_unix_secs: now() - DAY,
          window_end_unix_secs: now(),
          observed: true,
          series: Object.entries(state.usage[group] ?? {}).map(
            ([key, buckets]) => ({ key, buckets }),
          ),
        });
      }
      if (path.endsWith('/keys')) return json({ keys: state.keys });
      if (path.endsWith('/router-terminal')) {
        return json({ strategy: 'first-pick', revision: 1 });
      }
      if (path.endsWith('/cache-keepalive')) {
        return json({
          summary: null,
          groups: null,
          rows: [],
          next_cursor: null,
        });
      }
      return json({ entries: [] });
    }
    const id = path.split('/')[4];
    const stored = state.principals.find((item) => item.id === id);
    const action = path.split('/')[5];
    if (at('principals')) {
      const created = principalOf({
        ...(body as Partial<queries.Principal>),
        id: 'p-new',
        revision: 0,
      });
      state.principals = [...state.principals, created];
      return json(created, 201);
    }
    if (!stored) return failure(404, 'not_found');
    if (call.ifMatch !== null && call.ifMatch !== stored.revision) {
      return failure(409, 'storage_conflict', 'revision changed');
    }
    if (action === 'keys') {
      return path.endsWith('/revoke')
        ? json({})
        : json({ key_id: 'key-new', plaintext_key: 'sk-cclb-shown-once' });
    }
    if (method === 'DELETE') {
      state.principals = state.principals.filter((item) => item.id !== id);
      return json({});
    }
    const change: Partial<queries.Principal> =
      action === 'enable' || action === 'disable'
        ? { enabled: action === 'enable' }
        : action === 'allowed_models'
          ? { allowed_models: (body as { models: string[] }).models }
          : (body as Partial<queries.Principal>);
    const saved = { ...stored, ...change, revision: stored.revision + 1 };
    state.principals = state.principals.map((item) =>
      item.id === id ? saved : item,
    );
    return json(saved);
  }

  return {
    state,
    /** Every request that changes something, in order. */
    writes: () => calls.filter(({ method }) => method !== 'GET'),
    reads: (path: string) =>
      calls.filter((call) => call.method === 'GET' && call.path === path),
    /** Answers `METHOD /path` in place of the default. */
    on(route: string, reply: (call: Call, url: URL) => Reply) {
      overrides.set(route, reply);
    },
    off: (route: string) => overrides.delete(route),
    fetch: async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(
        input instanceof Request ? input.url : String(input),
        'http://localhost',
      );
      const revision = new Headers(init?.headers)
        .get('If-Match')
        ?.match(/^W\/"(\d+)"$/)?.[1];
      const call: Call = {
        method: init?.method ?? 'GET',
        path: url.pathname,
        body: init?.body ? JSON.parse(String(init.body)) : undefined,
        ifMatch: revision === undefined ? null : Number(revision),
      };
      calls.push(call);
      const override = overrides.get(`${call.method} ${call.path}`);
      return override ? override(call, url) : answer(call, url);
    },
  };
}

/** A reply that waits for the test. */
function held() {
  let release: (response: Response) => void = () => {};
  const reply = new Promise<Response>((resolve) => {
    release = resolve;
  });
  return { reply, release: (response: Response) => release(response) };
}

let server: ReturnType<typeof createServer>;

beforeEach(() => {
  server = createServer();
  vi.stubGlobal('fetch', vi.fn(server.fetch));
  vi.stubGlobal('matchMedia', (query: string) => ({
    matches: query.includes('min-width'),
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  window.localStorage.clear();
});

afterEach(() => {
  queryClient.clear();
  vi.unstubAllGlobals();
  openSearch.mockReset();
});

function sessionWith(permissions: string[]): AuthSession {
  return {
    authority: 'issuer',
    subject: 'viewer',
    kind: 'human',
    provider_id: 'access',
    auth_mode: 'external',
    mode: 'enforce',
    permissions,
    email: null,
    display_name: null,
    expires_at_unix_secs: null,
    catalog_epoch: 1,
    actor_id: 'viewer',
    actor_etag: 1,
    settings_etag: 1,
  };
}

const openSearch = vi.fn<(query?: string) => void>();

async function openPage(
  path = '/principals?selectedId=p-ada',
  { permissions }: { permissions?: string[] } = {},
) {
  const root = createRootRoute({
    validateSearch: (search: Record<string, unknown>) => search,
    component: () => (
      <PreviewProvider>
        <UpstreamStatesProvider>
          <OpenSearchContext value={openSearch}>
            <Outlet />
          </OpenSearchContext>
        </UpstreamStatesProvider>
      </PreviewProvider>
    ),
  });
  const page = PrincipalsRoute.update({
    id: '/principals',
    path: '/principals',
    getParentRoute: () => root,
  } as never);
  const elsewhere = createRoute({
    getParentRoute: () => root,
    path: '$',
    component: () => null,
  });
  const router = createRouter({
    routeTree: root.addChildren([page as never, elsewhere]),
    history: createMemoryHistory({ initialEntries: [path] }),
  });
  const app = <RouterProvider router={router as never} />;
  render(
    <QueryClientProvider client={queryClient}>
      {permissions ? (
        <AuthSessionProvider
          session={sessionWith(permissions)}
          refreshSession={async () => {}}
        >
          {app}
        </AuthSessionProvider>
      ) : (
        app
      )}
      <Toaster />
    </QueryClientProvider>,
  );
  await screen.findByRole('complementary', { name: 'Principals list' });
  return {
    user: createSdkUser(),
    search: () => router.state.location.search as Record<string, unknown>,
    path: () => router.state.location.pathname,
    back: () => act(() => router.history.back()),
    position: () => router.history.location.state.__TSR_index,
  };
}

const detail = () => screen.getByTestId('principal-detail-pane');
const shown = (name: string) =>
  within(detail()).findByRole('heading', { level: 2, name });
const tab = () => screen.getByRole('tab', { selected: true }).textContent;
const row = (name: string) =>
  within(
    screen.getByRole('complementary', { name: 'Principals list' }),
  ).getByRole('link', { name: new RegExp(`^${name}`) });
const rowNames = () =>
  [...document.querySelectorAll('[data-entity-id]')].map((item) =>
    item.getAttribute('data-entity-id'),
  );

describe('list and address', () => {
  const three = () => [
    principalOf({ id: 'p-ada', name: 'ada' }),
    principalOf({ id: 'p-ben', name: 'ben', kind: 'machine', enabled: false }),
    principalOf({ id: 'p-cy', name: 'cy', allowed_models: ['gpt-6'] }),
  ];

  test('a wide window opens the first principal; a deleted one opens nothing', async () => {
    server.state.principals = three();
    const page = await openPage('/principals');
    await shown('ada');
    expect(page.search().selectedId).toBe('p-ada');
  });

  test('a link to a deleted principal says so and leaves the others alone', async () => {
    server.state.principals = three();
    const { user, search } = await openPage('/principals?selectedId=p-gone');
    expect(
      await within(detail()).findByText('This principal no longer exists'),
    ).toBeDefined();
    expect(search().selectedId).toBe('p-gone');

    await user.click(
      screen.getByRole('button', { name: 'Open the first principal' }),
    );
    await shown('ada');
  });

  test('sorts by cost and by requests, and filters by name, state and policy', async () => {
    server.state.principals = three();
    server.state.usage.principal = {
      'p-ada': [bucketOf({ request_count: 90, virtual_cost_micros: 1e6 })],
      'p-ben': [bucketOf({ request_count: 10, virtual_cost_micros: 9e6 })],
      'p-cy': [bucketOf({ request_count: 50, virtual_cost_micros: 5e6 })],
    };
    await openPage('/principals?sort=cost');
    await waitFor(() => expect(rowNames()).toEqual(['p-ben', 'p-cy', 'p-ada']));
    expect(row('ben').textContent).toContain('$9.00');
    expect(row('ben').textContent).toContain('10 requests');
  });

  test.each([
    ['sort=active', ['p-ada', 'p-cy', 'p-ben']],
    ['q=be', ['p-ben']],
    ['status=disabled', ['p-ben']],
    ['kind=human', ['p-ada', 'p-cy']],
    ['policy=restricted', ['p-cy']],
    // Old links carried the state in `filter`.
    ['filter=disabled', ['p-ben']],
  ])('honours ?%s', async (query, expected) => {
    server.state.principals = three();
    server.state.usage.principal = {
      'p-ada': [bucketOf({ request_count: 90 })],
      'p-cy': [bucketOf({ request_count: 50 })],
    };
    await openPage(`/principals?${query}`);
    await waitFor(() => expect(rowNames()).toEqual(expected));
  });

  test('choosing another principal keeps the open tab', async () => {
    server.state.principals = three();
    const { user, search } = await openPage(
      '/principals?selectedId=p-ada&view=policy',
    );
    await shown('ada');
    await user.click(row('cy'));
    await shown('cy');
    expect(tab()).toBe('Policy');
    expect(search()).toMatchObject({ selectedId: 'p-cy', view: 'policy' });
  });

  test('Back returns to the tab before', async () => {
    server.state.principals = three();
    const { user, back } = await openPage('/principals?selectedId=p-ada');
    await shown('ada');
    await user.click(screen.getByRole('tab', { name: /^Policy/ }));
    await waitFor(() => expect(tab()).toBe('Policy'));
    back();
    await waitFor(() => expect(tab()).toBe('Cost and keepalive'));
  });

  test('Back closes an open drawer and stays with the principal', async () => {
    server.state.principals = three();
    const { user, back, search, position } = await openPage(
      '/principals?selectedId=p-ben&view=routing',
    );
    await user.click(
      await screen.findByRole('button', {
        name: 'Open how it picks an upstream',
      }),
    );
    await screen.findByRole('dialog', { name: 'Routing' });
    await waitFor(() => expect(position()).toBe(1));
    back();
    await waitFor(() =>
      expect(screen.queryByRole('dialog', { name: 'Routing' })).toBeNull(),
    );
    expect(search()).toMatchObject({ selectedId: 'p-ben', view: 'routing' });
  });

  test('Back answers the transcription question with no and keeps the drawer', async () => {
    server.state.upstreams = [upstreamOf({ kind: 'openai_oauth' })];
    server.on('GET /admin/v1/config/editor', () =>
      json({ effective_config: { openai_oauth_compat: {} } }),
    );
    const { user, back, position } = await openPage(
      '/principals?selectedId=p-ada&view=routing',
    );
    await user.click(
      await screen.findByRole('button', { name: 'Open OpenAI compatibility' }),
    );
    await user.click(
      await screen.findByRole('button', { name: /^Chat, compact and audio/ }),
    );
    await user.click(
      screen.getByRole('button', { name: 'Edit Audio transcription' }),
    );
    await user.click(screen.getByRole('radio', { name: 'On' }));
    await screen.findByRole('alertdialog', {
      name: 'Turn on audio transcription for ada?',
    });
    await waitFor(() => expect(position()).toBe(2));
    back();
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(
      screen.getByRole('dialog', { name: 'OpenAI compatibility' }),
    ).toBeDefined();
    expect(
      screen.getByRole('radio', { name: 'On' }).getAttribute('aria-checked'),
    ).toBe('false');
  });

  test('a failed read offers a retry that brings the list back', async () => {
    server.on('GET /admin/v1/principals', () => failure(500, 'storage_error'));
    const { user } = await openPage('/principals');
    const retry = await screen.findByRole(
      'button',
      { name: 'Retry' },
      { timeout: 4000 },
    );
    expect(screen.getByRole('button', { name: 'Add principal' })).toBeDefined();
    server.off('GET /admin/v1/principals');
    await user.click(retry);
    await shown('ada');
  });

  test('without read access nothing can be added or opened', async () => {
    await openPage('/principals', { permissions: [] });
    expect(await screen.findByText('Permission required')).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Add principal' })).toBeNull();
    expect(server.reads('/admin/v1/principals')).toHaveLength(0);
  });

  test.each([
    ['', 'Cost and keepalive'],
    ['&view=usage', 'Cost and keepalive'],
    ['&view=policy', 'Policy'],
    ['&view=routing', 'Routing'],
    ['&view=keys', 'Keys and sign-in'],
  ])('?selectedId=p-ada%s opens %s', async (query, label) => {
    await openPage(`/principals?selectedId=p-ada${query}`);
    await shown('ada');
    // A blank stands for a count of keys that is not there.
    expect(tab()?.trim()).toBe(label);
  });

  test('the link from a capped request opens the caps editor, every time', async () => {
    const { user, search } = await openPage(
      '/principals?selectedId=p-ada#principal-default-limits',
    );
    expect(
      await screen.findByRole('button', { name: 'Add cap' }),
    ).toBeDefined();
    expect(tab()).toBe('Policy');
    expect(search().view).toBe('policy');

    await user.click(screen.getByRole('tab', { name: 'Cost and keepalive' }));
    await user.click(await screen.findByRole('button', { name: 'Add a cap' }));
    expect(
      await screen.findByRole('button', { name: 'Add cap' }),
    ).toBeDefined();
  });

  test('Add a cap opens one empty cap with focus in its amount', async () => {
    const { user } = await openPage();
    await user.click(await screen.findByRole('button', { name: 'Add a cap' }));
    const amount = await screen.findByLabelText<HTMLInputElement>('At most');
    expect(amount.value).toBe('');
    await waitFor(() => expect(document.activeElement).toBe(amount));
    expect(screen.getAllByRole('group', { name: /^Cap \d/ })).toHaveLength(1);

    // Nothing was typed, so leaving asks nothing.
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.queryByLabelText('At most')).toBeNull();
  });

  test('the Issue key link leaves the choice of principal to search, once', async () => {
    server.state.principals = [
      principalOf(),
      principalOf({ id: 'p-ben', name: 'ben' }),
    ];
    const { search } = await openPage('/principals?action=issue-key');
    await waitFor(() =>
      expect(openSearch.mock.calls).toEqual([['Issue key for ']]),
    );
    await waitFor(() => expect(search().action).toBeUndefined());
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(openSearch).toHaveBeenCalledTimes(1);
  });

  test('the link from a routing failure opens the routing drawer', async () => {
    await openPage('/principals?selectedId=p-ada#principal-router');
    expect(
      await screen.findByRole('dialog', { name: 'Routing' }),
    ).toBeDefined();
  });
});

describe('cost', () => {
  const total = () => screen.findByTestId('principal-usage-total-cost');
  const everything = (...buckets: UsageBucket[]) => {
    server.state.usage.none = { all: buckets };
    server.state.usage.provider = { anthropic: buckets };
    server.state.usage.model = { 'claude-sonnet-5': buckets };
  };

  test.each([
    ['nothing classified', [{}], '-', 'Price unknown'],
    [
      'only unpriced requests',
      [{ unpriced_request_count: 1 }],
      '-',
      'List price unavailable',
    ],
    [
      'an unclassified request beside an unpriced one',
      [{ request_count: 2, unpriced_request_count: 1 }],
      '-',
      'Price unknown',
    ],
    [
      'an unclassified request beside an unmetered one',
      [{ request_count: 2, unmetered_request_count: 1 }],
      '-',
      'Price unknown',
    ],
    [
      'an unclassified request beside a free one',
      [{ request_count: 2, priced_request_count: 1 }],
      '$0.00',
      'Partly priced',
    ],
    [
      'a cost recorded before classification',
      [{ virtual_cost_micros: 2_500_000 }],
      '$2.50',
      'Partly priced',
    ],
    [
      'priced and unpriced requests',
      [
        { priced_request_count: 1, virtual_cost_micros: 2_500_000 },
        { unpriced_request_count: 1 },
      ],
      '$2.50',
      '1 unpriced',
    ],
  ])('qualifies %s', async (_name, buckets, figure, qualifier) => {
    everything(...buckets.map((bucket) => bucketOf(bucket)));
    await openPage();
    expect((await total()).textContent).toBe(figure);
    expect(screen.getAllByText(qualifier).length).toBeGreaterThan(0);
  });

  test('the list says when a cost is only a part', async () => {
    const id = server.state.principals[0].id;
    server.state.usage.principal = {
      [id]: [
        bucketOf({ priced_request_count: 1, virtual_cost_micros: 2_500_000 }),
        bucketOf({ unpriced_request_count: 1 }),
      ],
    };
    await openPage();
    expect((await screen.findAllByText(/, 1 unpriced$/)).length).toBe(1);
  });

  test('a known zero stays $0 without a qualifier', async () => {
    everything(bucketOf({ priced_request_count: 1 }));
    await openPage();
    expect((await total()).textContent).toBe('$0.00');
    expect(screen.queryByText(/unknown|unavailable|unpriced/)).toBeNull();
  });

  test('shows tokens, requests, errors and share per provider and model', async () => {
    const claude = bucketOf({
      request_count: 80,
      error_count: 8,
      priced_request_count: 80,
      input_tokens: 1_000,
      cache_creation_input_tokens: 2_000,
      cache_read_input_tokens: 7_000,
      output_tokens: 500,
      virtual_cost_micros: 7_500_000,
    });
    const codex = bucketOf({
      request_count: 15,
      priced_request_count: 15,
      input_tokens: 3_000,
      output_tokens: 40,
      virtual_cost_micros: 2_500_000,
    });
    const refused = bucketOf({
      request_count: 5,
      error_count: 5,
      unmetered_request_count: 5,
    });
    server.state.usage.none = { all: [claude, codex, refused] };
    server.state.usage.provider = { openai: [codex], anthropic: [claude] };
    server.state.usage.model = {
      'gpt-6': [codex],
      'claude-sonnet-5': [claude],
    };
    await openPage();
    expect((await total()).textContent).toBe('$10.00');

    const cells = (item: HTMLElement) =>
      within(item)
        .getAllByRole('cell')
        .map((cell) => cell.textContent);
    const rows = screen.getAllByTestId('cost-share-row');
    // Cached tokens are tokens in; the cache hit is their share.
    expect(cells(rows[0] as HTMLElement)).toEqual([
      'Anthropic',
      '75%',
      '$7.50',
      '10,000 in',
      '500 out',
      '70% cache hit',
      '80 requests',
      '8(10%) errors',
    ]);
    expect(rows.map((item) => cells(item)[0])).toEqual([
      'Anthropic',
      'OpenAI',
      'claude-sonnet-5',
      'gpt-6',
    ]);
    // Refused before an upstream was chosen: in the total, in no provider.
    expect(
      screen.getByRole('row', { name: /Not sent to an upstream/ }).textContent,
    ).toContain('5 requests');
    expect(
      within(rows[0] as HTMLElement)
        .getByRole('link', { name: /errors/ })
        .getAttribute('href'),
    ).toBe(
      '/logs?principal_id=p-ada&provider=anthropic&status=errors&range=7d',
    );
  });

  test('folds a long tail of models with its count and cost', async () => {
    server.state.usage.none = {
      all: [bucketOf({ priced_request_count: 1, virtual_cost_micros: 10e6 })],
    };
    server.state.usage.model = Object.fromEntries(
      [4e6, 2e6, 1e6, 1e6, 1e6, 5e5, 3e5, 2e5].map((cost, index) => [
        `model-${index}`,
        [bucketOf({ priced_request_count: 1, virtual_cost_micros: cost })],
      ]),
    );
    const { user } = await openPage();
    const more = await screen.findByRole('button', {
      name: '3 more models, $1.00, 10%',
    });
    expect(screen.queryByText('model-7')).toBeNull();
    await user.click(more);
    expect(screen.getByText('model-7')).toBeDefined();
  });

  test('the range applies to every figure and stays with this principal', async () => {
    everything(bucketOf({ priced_request_count: 1 }));
    const asked: string[] = [];
    server.on('GET /admin/v1/dashboard/usage', (_call, url) => {
      if (url.searchParams.has('principal_id')) {
        asked.push(
          [
            url.searchParams.get('group_by'),
            url.searchParams.get('range'),
            url.searchParams.get('principal_id'),
          ].join(' '),
        );
      }
      return json({
        range: '7d',
        step: 'hour',
        group_by: 'none',
        window_start_unix_secs: 0,
        window_end_unix_secs: DAY,
        observed: true,
        series: [{ key: 'all', buckets: [bucketOf()] }],
      });
    });
    const { user, search } = await openPage();
    await total();
    asked.length = 0;
    await user.click(screen.getByRole('radio', { name: '1h' }));
    await waitFor(() =>
      expect(new Set(asked)).toEqual(
        new Set(['none 1h p-ada', 'provider 1h p-ada', 'model 1h p-ada']),
      ),
    );
    expect(search().range).toBe('1h');
  });

  test('old figures keep their range while a new one loads', async () => {
    server.state.usage.principal = {
      'p-ada': [bucketOf({ priced_request_count: 1 })],
    };
    everything(bucketOf({ priced_request_count: 1, virtual_cost_micros: 5e6 }));
    const { user } = await openPage('/principals?selectedId=p-ada&range=7d');
    expect((await total()).textContent).toBe('$5.00');
    expect(
      await screen.findByText('Cost and requests, last 7 days'),
    ).toBeDefined();

    const answer = held();
    server.on('GET /admin/v1/dashboard/usage', () => answer.reply);
    await user.click(screen.getByRole('radio', { name: '1h' }));
    expect(await screen.findByText('Loading the new range')).toBeDefined();
    expect(screen.getByText('Cost and requests, last 7 days')).toBeDefined();
    expect(
      within(screen.getByTestId('principal-cost'))
        .getByRole('link', { name: 'Open in Logs' })
        .getAttribute('href'),
    ).toContain('range=7d');
  });

  test('says when the role may not read usage', async () => {
    server.on('GET /admin/v1/dashboard/usage', () => failure(403, 'forbidden'));
    await openPage();
    expect(await screen.findByText('Permission required')).toBeDefined();
    expect(screen.queryByText('Could not load cost')).toBeNull();
  });

  test('a failed read can be retried', async () => {
    everything(bucketOf({ priced_request_count: 1, virtual_cost_micros: 1e6 }));
    server.on('GET /admin/v1/dashboard/usage', () => failure(500, 'broken'));
    const { user } = await openPage();
    await screen.findByText('Could not load cost', {}, { timeout: 4000 });
    server.off('GET /admin/v1/dashboard/usage');
    await user.click(
      within(screen.getByTestId('principal-cost')).getByRole('button', {
        name: 'Retry',
      }),
    );
    expect((await total()).textContent).toBe('$1.00');
  });

  describe('use against caps', () => {
    const caps: queries.PrincipalDefaultLimit[] = [
      { kind: 'cost_usd', window_secs: DAY, cap_micros: 10e6 },
      { kind: 'concurrent', window_secs: 60, cap_micros: 16 },
    ];
    const region = () =>
      screen.findByRole('region', { name: 'Use against caps' });

    test('shows what the cap period used, and says what is not recorded', async () => {
      server.state.principals = [principalOf({ default_limits: caps })];
      server.state.usage.none = {
        all: [bucketOf({ priced_request_count: 1, virtual_cost_micros: 4e6 })],
      };
      await openPage();
      const use = await region();
      expect(await within(use).findByText('$4.00')).toBeDefined();
      expect(use.textContent).toContain('$10.00 per day');
      expect(use.textContent).toContain('(40%) in the last day');
      expect(use.textContent).toContain('16 requests at once');
      expect(use.textContent).toContain('How many run at once is not recorded');
    });

    test('names what is missing from a cost that is only partly priced', async () => {
      server.state.principals = [principalOf({ default_limits: caps })];
      server.state.usage.none = {
        all: [
          bucketOf({ priced_request_count: 1, virtual_cost_micros: 4e6 }),
          bucketOf({ request_count: 12, unpriced_request_count: 12 }),
        ],
      };
      const { user } = await openPage();
      const use = await region();
      expect(await within(use).findByText('$4.00')).toBeDefined();
      expect(use.textContent).toContain('(40%) in the last day, 12 unpriced');

      await user.click(screen.getByRole('tab', { name: 'Policy' }));
      await user.click(
        await screen.findByRole('button', { name: 'Edit caps' }),
      );
      const first = within(screen.getByRole('group', { name: 'Cap 1' }));
      expect(
        await first.findByText(/^\$4\.00 used in the last day, 12 unpriced/),
      ).toBeDefined();
    });

    test.each([
      ['one key', 1, 0, null],
      ['two keys', 2, 0, 'all keys together'],
      ['one key and a sign-in', 1, 1, 'all keys and sign-ins together'],
    ])('with %s says whose use it is', async (_name, keys, signIns, note) => {
      server.state.principals = [principalOf({ default_limits: caps })];
      server.state.keys = Array.from({ length: keys }, (_, index) =>
        keyOf(`key-${index}`, `key ${index}`, '1234'),
      );
      server.state.identities = Array.from({ length: signIns }, () =>
        identityOf(),
      );
      await openPage();
      const use = await region();
      await screen.findByRole('tab', {
        name: new RegExp(`^Keys and sign-in ?${keys}$`),
      });
      if (note) expect(await within(use).findByText(note)).toBeDefined();
      else await waitFor(() => expect(use.textContent).not.toMatch(/together/));
    });
  });
});

function identityOf(): queries.FederationExternalIdentity {
  return {
    id: 'ext-1',
    authority: 'https://sso.example.com',
    subject: 'user-1',
    principal_id: 'p-ada',
    issuer_id: 'iss-1',
    rule_id: null,
    email_snapshot: 'ada@example.com',
    created_at_unix_secs: 1,
    last_seen_unix_secs: now() - 60,
  };
}

describe('keepalive', () => {
  const block = () => screen.queryByTestId('cache-keepalive-card');

  test.each(['anthropic_oauth', 'openai_oauth', 'openai_api_key'] as const)(
    'is offered for %s',
    async (kind) => {
      server.state.upstreams = [upstreamOf({ kind })];
      await openPage();
      expect(await screen.findByTestId('cache-keepalive-card')).toBeDefined();
    },
  );

  test.each(['gemini_oauth', 'gemini_api_key'] as const)(
    'says why it is not there for %s',
    async (kind) => {
      server.state.upstreams = [upstreamOf({ kind })];
      await openPage();
      expect((await screen.findByTestId('keepalive-none')).textContent).toBe(
        'Cache keepalive does not apply: no upstream this principal may use supports it.',
      );
      expect(block()).toBeNull();
    },
  );

  test('follows the upstreams this principal may use, not all of them', async () => {
    server.state.upstreams = [
      upstreamOf(),
      upstreamOf({ id: 'up-gemini', kind: 'gemini_api_key' }),
    ];
    server.state.principals = [
      principalOf({ allowed_upstreams: ['up-gemini'] }),
    ];
    await openPage();
    expect(await screen.findByTestId('keepalive-none')).toBeDefined();
    expect(block()).toBeNull();
  });

  test('follows the chosen provider', async () => {
    server.state.upstreams = [
      upstreamOf(),
      upstreamOf({ id: 'up-gemini', kind: 'gemini_api_key' }),
    ];
    await openPage('/principals?selectedId=p-ada&provider=gemini');
    expect(await screen.findByTestId('keepalive-none')).toBeDefined();
    expect(block()).toBeNull();
  });
});

describe('router preference', () => {
  const SUBSCRIPTIONS = 'Use subscriptions first';
  const GEMINI_CACHE = 'Reuse Gemini cache first';

  /** The one preference the routing drawer offers, or null. */
  async function offered(query = '') {
    server.on('GET /admin/v1/plugins/registry', () =>
      json({
        entries: [
          {
            id: 'builtin-preference',
            name: 'subscription-preference',
            is_builtin: true,
            metadata: null,
            supported_slots: ['router'],
          },
        ],
      }),
    );
    await openPage(`/principals?selectedId=p-ada${query}#principal-router`);
    const drawer = within(
      await screen.findByRole('dialog', { name: 'Routing' }),
    );
    await drawer.findByRole(
      'button',
      { name: 'Add a filter' },
      { timeout: 4000 },
    );
    await waitFor(() => expect(queryClient.isFetching()).toBe(0));
    const names = drawer
      .queryAllByRole('button', { name: / first$/ })
      .map((button) => button.textContent);
    expect(names.length).toBeLessThan(2);
    return names[0] ?? null;
  }

  for (const provider of [
    'anthropic',
    'openai',
    'gemini',
    'xai',
    'muse',
  ] as const) {
    test.each(['', `&provider=${provider}`])(
      `${provider} OAuth offers subscriptions first with "%s"`,
      async (query) => {
        server.state.upstreams = [upstreamOf({ kind: `${provider}_oauth` })];
        expect(await offered(query)).toBe(SUBSCRIPTIONS);
      },
    );
  }

  test.each(['gemini_api_key', 'vertex_api_key', 'vertex_credential'] as const)(
    '%s alone offers Gemini cache reuse',
    async (kind) => {
      server.state.upstreams = [upstreamOf({ kind })];
      expect(await offered('&provider=gemini')).toBe(GEMINI_CACHE);
    },
  );

  for (const provider of ['anthropic', 'openai', 'xai', 'muse'] as const) {
    test.each(['', `&provider=${provider}`])(
      `${provider} API key offers nothing with "%s"`,
      async (query) => {
        server.state.upstreams = [upstreamOf({ kind: `${provider}_api_key` })];
        expect(await offered(query)).toBeNull();
      },
    );
  }

  test.each<{ scope?: string; allowed: string[]; label: string | null }>([
    { allowed: [], label: SUBSCRIPTIONS },
    { scope: 'openai', allowed: ['openai-oauth'], label: SUBSCRIPTIONS },
    // The chain is shared, so subscriptions elsewhere still name it.
    { scope: 'gemini', allowed: [], label: SUBSCRIPTIONS },
    { scope: 'gemini', allowed: ['gemini-key'], label: GEMINI_CACHE },
    { scope: 'gemini', allowed: ['anthropic-oauth'], label: null },
    { scope: 'openai', allowed: ['anthropic-oauth'], label: null },
    { scope: 'openai', allowed: ['gemini-key'], label: null },
    { allowed: ['gemini-key'], label: GEMINI_CACHE },
  ])(
    'follows the chosen provider and the allowed upstreams: %j',
    async ({ scope, allowed, label }) => {
      server.state.upstreams = [
        upstreamOf({ id: 'gemini-key', kind: 'gemini_api_key' }),
        upstreamOf({ id: 'anthropic-oauth' }),
        upstreamOf({ id: 'openai-oauth', kind: 'openai_oauth' }),
      ];
      server.state.principals = [principalOf({ allowed_upstreams: allowed })];
      expect(await offered(scope ? `&provider=${scope}` : '')).toBe(label);
    },
  );

  test('offers nothing without upstreams', async () => {
    server.state.upstreams = [];
    expect(await offered()).toBeNull();
  });
});

describe('policy', () => {
  const open = (overrides: Partial<queries.Principal> = {}, extra = '') => {
    server.state.principals = [
      principalOf(overrides),
      principalOf({ id: 'p-ben', name: 'ben' }),
    ];
    return openPage(`/principals?selectedId=p-ada&view=policy${extra}`);
  };
  const edit = (name: string) => screen.findByRole('button', { name });
  const MODELS = 'Edit the models it can use';
  const UPSTREAMS = 'Edit the upstreams it runs on';
  const save = () => screen.getByRole('button', { name: 'Save' });

  test('adds a typed model and saves it against the revision shown', async () => {
    const { user } = await open();
    await user.click(await edit(MODELS));
    await user.click(screen.getByRole('radio', { name: /^Only selected/ }));
    await user.type(
      screen.getByRole('textbox', { name: 'Search or add a model' }),
      'claude-*{Enter}',
    );
    await user.click(save());
    expect(await screen.findByText('claude-*')).toBeDefined();
    expect(server.writes()).toMatchObject([
      {
        method: 'PUT',
        path: '/admin/v1/principals/p-ada/allowed_models',
        body: { models: ['claude-*'], expected_revision: 7 },
      },
    ]);
  });

  test.each([
    [
      MODELS,
      { allowed_models: ['gpt-6'] },
      /gpt-6/,
      'Select at least one model, or choose Any model.',
    ],
    [
      UPSTREAMS,
      { allowed_upstreams: ['up-claude'] },
      /claude-max/,
      'Select at least one upstream, or choose All upstreams.',
    ],
  ])(
    'an emptied list never becomes "any": %s',
    async (name, restriction, item, problem) => {
      const { user } = await open(restriction);
      await user.click(await edit(name));
      await user.click(await screen.findByRole('checkbox', { name: item }));
      await user.click(save());
      expect(await screen.findByText(problem)).toBeDefined();
      expect(server.writes()).toEqual([]);
    },
  );

  test.each([
    [
      MODELS,
      { allowed_models: ['gpt-6'] },
      'Any model',
      'Let ada use any model?',
      'Allow any model',
    ],
    [
      UPSTREAMS,
      { allowed_upstreams: ['up-claude'] },
      'All upstreams',
      'Let ada run on all upstreams?',
      'Allow all upstreams',
    ],
  ])(
    'widening access asks first: %s',
    async (name, restriction, choice, title, confirm) => {
      const { user } = await open(restriction);
      await user.click(await edit(name));
      await user.click(
        screen.getByRole('radio', { name: new RegExp(`^${choice}`) }),
      );
      await user.click(save());
      const dialog = await screen.findByRole('alertdialog', { name: title });
      await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
      expect(server.writes()).toEqual([]);

      await user.click(save());
      await user.click(await screen.findByRole('button', { name: confirm }));
      await waitFor(() => expect(server.writes()).toHaveLength(1));
      const body = JSON.stringify(server.writes()[0]?.body);
      expect(body).toMatch(/"(models|allowed_upstreams)":\[\]/);
    },
  );

  test('removing the last cap asks first', async () => {
    const { user } = await open({
      default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 120 }],
    });
    await user.click(await edit('Edit caps'));
    await user.click(
      screen.getByRole('button', { name: 'Remove the requests cap' }),
    );
    await user.click(save());
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Remove all caps from ada?',
    });
    expect(dialog.textContent).toContain('120 requests per minute');
    expect(server.writes()).toEqual([]);
    await user.click(
      within(dialog).getByRole('button', { name: 'Remove all caps' }),
    );
    await waitFor(() =>
      expect(server.writes()).toMatchObject([
        { method: 'PATCH', body: { default_limits: [] }, ifMatch: 7 },
      ]),
    );
  });

  test('a cap needs an amount, and 0 is asked about', async () => {
    const { user } = await open();
    await user.click(await edit('Edit caps'));
    const amount = screen.getByLabelText<HTMLInputElement>('At most');
    expect(document.activeElement).toBe(amount);
    expect((save() as HTMLButtonElement).disabled).toBe(true);
    const period = screen.getByRole('spinbutton', { name: /^Every/ });
    await user.type(period, '0');
    await user.click(save());
    expect(await screen.findByText('Enter a number')).toBeDefined();
    await waitFor(() => expect(document.activeElement).toBe(amount));
    expect(server.writes()).toEqual([]);
    await user.type(period, '{Backspace}');

    await user.type(amount, '0');
    await user.click(save());
    const question = await screen.findByRole('alertdialog', {
      name: 'Refuse every request from ada?',
    });
    expect(question.textContent).toContain('0 requests per minute');
    expect(server.writes()).toEqual([]);
    await user.click(within(question).getByRole('button', { name: 'Cancel' }));
    expect(server.writes()).toEqual([]);

    await user.click(save());
    await user.click(
      await screen.findByRole('button', { name: 'Save with a cap of 0' }),
    );
    await waitFor(() =>
      expect(server.writes()).toMatchObject([
        {
          body: {
            default_limits: [
              { kind: 'requests', window_secs: 60, cap_micros: 0 },
            ],
          },
        },
      ]),
    );
  });

  test('a cap without its period is not saved', async () => {
    const { user } = await open({
      default_limits: [
        { kind: 'cost_usd', window_secs: DAY, cap_micros: 100e6 },
      ],
    });
    await user.click(await edit('Edit caps'));
    const period = screen.getByRole('spinbutton', { name: /^Every/ });
    await user.clear(period);
    await user.keyboard('{Enter}');
    expect(await screen.findAllByText('Enter a number')).not.toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(period));
    expect(server.writes()).toEqual([]);
  });

  test('two caps of one kind and period are refused', async () => {
    const { user } = await open({
      default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 10 }],
    });
    await user.click(await edit('Edit caps'));
    await user.click(screen.getByRole('button', { name: 'Add cap' }));
    await user.keyboard('20');
    expect(await screen.findByText('Same as cap 1')).toBeDefined();
    await user.click(save());
    expect(server.writes()).toEqual([]);
    const [remove] = screen.getAllByRole('button', {
      name: 'Remove the requests cap',
    });
    await user.click(remove as HTMLElement);
    expect(document.activeElement).toBe(screen.getByLabelText('At most'));
    await user.click(save());
    await waitFor(() =>
      expect(server.writes()).toMatchObject([
        { body: { default_limits: [{ cap_micros: 20 }] } },
      ]),
    );
  });

  describe('model list', () => {
    const openModels = async () => {
      server.state.usage.model = {
        'claude-opus-5': [bucketOf({ request_count: 30 })],
        'claude-haiku-5': [bucketOf({ request_count: 20 })],
        'gpt-6': [bucketOf({ request_count: 10 })],
      };
      const { user } = await open();
      await user.click(await edit(MODELS));
      await user.click(screen.getByRole('radio', { name: /^Only selected/ }));
      await screen.findByRole('checkbox', { name: /^gpt-6/ });
      return user;
    };
    const boxes = () =>
      screen
        .getAllByRole<HTMLInputElement>('checkbox')
        .map((box) => box.closest('label')?.textContent?.split(/\d+ req/)[0]);
    const ticked = () =>
      screen
        .getAllByRole<HTMLInputElement>('checkbox')
        .filter((box) => box.checked).length;

    test('ticking a model moves no row', async () => {
      const user = await openModels();
      const before = boxes();
      await user.click(screen.getByRole('checkbox', { name: /^gpt-6/ }));
      expect(boxes()).toEqual(before);
    });

    test('Enter ticks the one match and never adds a search word', async () => {
      const user = await openModels();
      const input = screen.getByRole<HTMLInputElement>('textbox', {
        name: 'Search or add a model',
      });
      await user.type(input, 'claude{Enter}');
      expect(ticked()).toBe(0);
      expect(input.value).toBe('claude');
      await user.clear(input);
      await user.type(input, 'opus{Enter}');
      expect(
        screen.getByRole('checkbox', { name: /^claude-opus-5/, checked: true }),
      ).toBeDefined();
      expect(boxes()).toHaveLength(3);
    });
  });

  test('Cancel drops the edits without asking', async () => {
    const { user } = await open();
    await user.click(await edit('Edit caps'));
    await user.type(screen.getByLabelText('At most'), '5');
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.queryByLabelText('At most')).toBeNull();
  });

  test('a long list of upstreams can be searched', async () => {
    server.state.upstreams = Array.from({ length: 8 }, (_, index) =>
      upstreamOf({ id: `up-${index}`, name: `pool-${index}` }),
    );
    const { user } = await open();
    await user.click(await edit(UPSTREAMS));
    await user.click(screen.getByRole('radio', { name: /^Only selected/ }));
    await user.type(
      await screen.findByRole('searchbox', { name: 'Search upstreams' }),
      'pool-7',
    );
    expect(screen.getAllByRole('checkbox')).toHaveLength(1);
  });

  test('a cap being edited shows what is already used, and when it is used up', async () => {
    server.state.usage.none = {
      all: [
        bucketOf({
          request_count: 500,
          priced_request_count: 500,
          virtual_cost_micros: 25e6,
        }),
      ],
    };
    const { user } = await open({
      default_limits: [
        { kind: 'cost_usd', window_secs: DAY, cap_micros: 100e6 },
        { kind: 'concurrent', window_secs: 60, cap_micros: 16 },
      ],
    });
    await user.click(await edit('Edit caps'));
    const first = within(screen.getByRole('group', { name: 'Cap 1' }));
    expect(
      await first.findByText(/^\$25\.00 used in the last day/),
    ).toBeDefined();
    expect(first.queryByRole('img', { name: 'Already used up' })).toBeNull();

    const amount = first.getByLabelText('At most (USD)');
    await user.clear(amount);
    await user.type(amount, '25');
    expect(first.getByRole('img', { name: 'Already used up' })).toBeDefined();
    expect(
      screen.getByRole('group', { name: 'Cap 2' }).textContent,
    ).not.toContain('used');
  });

  test('Escape closes an editor, but asks when something was changed', async () => {
    const { user } = await open({
      default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 120 }],
    });
    await user.click(await edit('Edit caps'));
    await user.keyboard('{Escape}');
    expect(screen.queryByLabelText('At most')).toBeNull();
    expect(document.activeElement).toBe(await edit('Edit caps'));

    await user.click(await edit('Edit caps'));
    await user.type(screen.getByLabelText('At most'), '5');
    await user.keyboard('{Escape}');
    const question = await screen.findByRole('alertdialog', {
      name: 'Discard changes to ada?',
    });
    await user.click(
      within(question).getByRole('button', { name: 'Keep editing' }),
    );
    expect(screen.getByLabelText<HTMLInputElement>('At most').value).toContain(
      '205',
    );
  });

  test('removing every cap after a failed save does not show the old error', async () => {
    const { user } = await open({
      default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 120 }],
    });
    server.on('PATCH /admin/v1/principals/p-ada', () =>
      failure(500, 'storage_error', 'The disk is full'),
    );
    await user.click(await edit('Edit caps'));
    await user.type(screen.getByLabelText('At most'), '5');
    await user.click(save());
    expect(await screen.findByText('The disk is full')).toBeDefined();
    await user.click(
      screen.getByRole('button', { name: 'Remove the requests cap' }),
    );
    await user.click(save());
    const question = await screen.findByRole('alertdialog');
    expect(question.textContent).not.toContain('The disk is full');
  });

  test('leaving only upstreams that cannot serve asks first', async () => {
    server.state.upstreams = [
      upstreamOf(),
      upstreamOf({ id: 'up-off', name: 'spare', enabled: false }),
    ];
    const { user } = await open({ allowed_upstreams: ['up-claude', 'up-off'] });
    await user.click(await edit(UPSTREAMS));
    await user.click(
      await screen.findByRole('checkbox', { name: /claude-max/ }),
    );
    expect(screen.getByText('None of these can serve now')).toBeDefined();
    await user.click(save());
    expect(
      await screen.findByRole('alertdialog', {
        name: 'Leave ada without a serving upstream?',
      }),
    ).toBeDefined();
    expect(server.writes()).toEqual([]);
  });

  test('warns when models in use would be refused', async () => {
    server.state.usage.model = {
      'claude-sonnet-5': [bucketOf({ request_count: 12 })],
    };
    const { user } = await open();
    await user.click(await edit(MODELS));
    await user.click(screen.getByRole('radio', { name: /^Only selected/ }));
    await user.type(
      screen.getByRole('textbox', { name: 'Search or add a model' }),
      'gpt-6{Enter}',
    );
    const notice = await screen.findByText('Models in use would be refused');
    expect(notice.parentElement?.textContent).toContain(
      'claude-sonnet-5 (12 requests)',
    );
  });

  test('a change of the same setting elsewhere is never overwritten silently', async () => {
    const { user } = await open({ allowed_models: ['old'] });
    await user.click(await edit(MODELS));
    await user.type(
      screen.getByRole('textbox', { name: 'Search or add a model' }),
      'mine{Enter}',
    );
    server.state.principals = [
      principalOf({ allowed_models: ['theirs'], revision: 8 }),
    ];
    await queryClient.invalidateQueries();

    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain(
      'The model list was changed somewhere else',
    );
    expect(screen.getByText(/It is now: theirs/)).toBeDefined();
    expect((save() as HTMLButtonElement).disabled).toBe(true);

    await user.click(
      screen.getByRole('button', { name: 'Load latest and keep my changes' }),
    );
    await user.click(save());
    await waitFor(() =>
      expect(server.writes()).toMatchObject([
        { body: { models: ['old', 'mine'], expected_revision: 8 } },
      ]),
    );
  });

  test('a rejected revision keeps the draft and loads the latest record', async () => {
    const { user } = await open({ allowed_models: ['old'] });
    await user.click(await edit(MODELS));
    await user.type(
      screen.getByRole('textbox', { name: 'Search or add a model' }),
      'mine{Enter}',
    );
    server.on('PUT /admin/v1/principals/p-ada/allowed_models', () => {
      // Something else of this principal changed meanwhile.
      server.state.principals = [
        principalOf({ allowed_models: ['old'], enabled: false, revision: 9 }),
      ];
      return failure(409, 'stale_revision');
    });
    await user.click(save());
    expect(
      await screen.findByText(/changed while you were editing/),
    ).toBeDefined();
    await waitFor(() =>
      expect(server.reads('/admin/v1/principals').length).toBeGreaterThan(1),
    );

    server.off('PUT /admin/v1/principals/p-ada/allowed_models');
    await user.click(save());
    await waitFor(() =>
      expect(server.writes().at(-1)?.body).toEqual({
        models: ['old', 'mine'],
        expected_revision: 9,
      }),
    );
  });

  test('a save in flight locks its form and every other write to the principal', async () => {
    const answer = held();
    server.on(
      'PUT /admin/v1/principals/p-ada/allowed_models',
      () => answer.reply,
    );
    const { user } = await open({ allowed_models: ['old'] });
    await user.click(await edit(MODELS));
    const input = screen.getByRole('textbox', {
      name: 'Search or add a model',
    }) as HTMLInputElement;
    await user.type(input, 'mine{Enter}');
    await user.click(save());

    const saving = (await screen.findByRole('button', {
      name: 'Saving...',
    })) as HTMLButtonElement;
    expect(saving.getAttribute('aria-busy')).toBe('true');
    expect(input.disabled).toBe(true);
    const cancel = screen.getByRole('button', { name: 'Cancel' });
    expect((cancel as HTMLButtonElement).disabled).toBe(true);
    const power = screen.getByRole('switch', { name: 'Requests from ada' });
    expect(power.getAttribute('aria-disabled')).toBe('true');
    await user.click(saving);

    answer.release(json(principalOf({ allowed_models: ['old', 'mine'] })));
    await waitFor(() => expect(screen.queryByText('Saving...')).toBeNull());
    expect(server.writes()).toHaveLength(1);
  });

  test('an unsaved draft is not lost by choosing another principal', async () => {
    const { user, search } = await open({ allowed_models: ['old'] });
    await user.click(await edit(MODELS));
    await user.type(
      screen.getByRole('textbox', { name: 'Search or add a model' }),
      'mine{Enter}',
    );
    await user.click(row('ben'));
    const question = await screen.findByRole('alertdialog', {
      name: 'Discard changes to ada?',
    });
    await user.click(
      within(question).getByRole('button', { name: 'Keep editing' }),
    );
    expect(search().selectedId).toBe('p-ada');
    expect(screen.getByRole('checkbox', { name: /^mine/ })).toBeDefined();

    await user.click(row('ben'));
    await user.click(
      await screen.findByRole('button', { name: 'Discard changes' }),
    );
    await shown('ben');
    // The draft of one principal never reaches the next one.
    expect(screen.queryByRole('checkbox', { name: /^mine/ })).toBeNull();
    expect(server.writes()).toEqual([]);
  });

  test('a reader sees the policy and can change nothing', async () => {
    server.state.principals = [principalOf({ allowed_models: ['gpt-6'] })];
    await openPage('/principals?selectedId=p-ada&view=policy', {
      permissions: ['principals:read', 'upstreams:read'],
    });
    expect(await screen.findByText('gpt-6')).toBeDefined();
    for (const name of [MODELS, UPSTREAMS, 'Edit caps']) {
      const button = screen.queryByRole('button', { name });
      expect(button === null || button.hasAttribute('disabled')).toBe(true);
    }
    const power = screen.getByRole('switch', { name: 'Requests from ada' });
    expect((power as HTMLInputElement).disabled).toBe(true);
    expect(screen.queryByRole('button', { name: 'Add principal' })).toBeNull();
  });
});

describe('turn off and delete', () => {
  const power = () => screen.getByRole('switch', { name: 'Requests from ada' });
  const choose = async (
    user: ReturnType<typeof createSdkUser>,
    item: string,
  ) => {
    await user.click(
      screen.getByRole('button', { name: 'More actions for ada' }),
    );
    await user.click(await screen.findByRole('menuitem', { name: item }));
  };

  test('turning off asks first, then can be undone', async () => {
    server.state.keys = [
      keyOf('key-1', 'laptop', '1a2b', { last_used_at_unix_secs: now() - 60 }),
    ];
    const { user } = await openPage();
    await shown('ada');
    await user.click(power());
    let dialog = await screen.findByRole('alertdialog', {
      name: 'Turn off ada?',
    });
    expect(
      await within(dialog).findByText(/^1 proxy key stops working, last used/),
    ).toBeDefined();
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(server.writes()).toEqual([]);

    await user.click(power());
    dialog = await screen.findByRole('alertdialog', { name: 'Turn off ada?' });
    await user.click(
      within(dialog).getByRole('button', { name: 'Turn off ada' }),
    );
    await user.click(
      await screen.findByRole('button', { name: 'Undo: ada is off' }),
    );
    await waitFor(() =>
      expect(
        server.writes().map(({ path, ifMatch }) => [path, ifMatch]),
      ).toEqual([
        ['/admin/v1/principals/p-ada/disable', 7],
        // Undo writes on top of its own change, not on what the page had.
        ['/admin/v1/principals/p-ada/enable', 8],
      ]),
    );
  });

  test('turning on needs no question', async () => {
    server.state.principals = [principalOf({ enabled: false })];
    const { user } = await openPage();
    await shown('ada');
    await user.click(power());
    await waitFor(() =>
      expect(server.writes()).toMatchObject([
        { path: '/admin/v1/principals/p-ada/enable', ifMatch: 7 },
      ]),
    );
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  test('a principal that only signs in still shows that it is at work', async () => {
    server.state.usage.principal = {
      'p-ada': [bucketOf({ request_count: 42 })],
    };
    server.state.identities = [identityOf()];
    const { user } = await openPage();
    await shown('ada');
    await user.click(power());
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Turn off ada?',
    });
    expect(
      await within(dialog).findByText(
        'It sent 42 requests in the last 7 days.',
      ),
    ).toBeDefined();
    expect(
      within(dialog).getByText('1 linked identity can no longer use it.'),
    ).toBeDefined();
  });

  test('delete names what stops, keeps its dialog while running and closes the detail', async () => {
    server.state.principals = [
      principalOf(),
      principalOf({ id: 'p-ben', name: 'ben' }),
    ];
    server.state.rules = [
      ruleOf(),
      ruleOf({ id: 'rule-2', name: 'other', target_principal_id: 'p-ben' }),
      ruleOf({
        id: 'rule-3',
        name: 'people',
        mapping_mode: 'jit_human',
        target_principal_id: null,
      }),
    ];
    const answer = held();
    server.on('DELETE /admin/v1/principals/p-ada', () => answer.reply);
    const { user } = await openPage();
    await shown('ada');
    await choose(user, 'Delete');
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Delete ada?',
    });
    expect(
      await within(dialog).findByText(
        '1 federation rule (release workflow) stops issuing tokens for it.',
      ),
    ).toBeDefined();
    expect(server.writes()).toEqual([]);

    const confirm = within(dialog).getByRole('button', { name: 'Delete ada' });
    // Two clicks before React has shown the first one.
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(confirm.getAttribute('aria-disabled')).toBe('true'),
    );
    await user.click(confirm);
    await user.keyboard('{Escape}');
    expect(screen.getByRole('alertdialog', { name: 'Delete ada?' })).toBe(
      dialog,
    );

    server.state.principals = server.state.principals.slice(1);
    answer.release(json({}));
    const next = await shown('ben');
    expect(server.writes()).toMatchObject([
      { method: 'DELETE', path: '/admin/v1/principals/p-ada', ifMatch: 7 },
    ]);
    await waitFor(() => expect(document.activeElement).toBe(next));
  });

  describe('Undo later', () => {
    const elsewhere = (change: Partial<queries.Principal>) => {
      server.state.principals = server.state.principals.map((item) =>
        item.id === 'p-ada'
          ? { ...item, ...change, revision: item.revision + 1 }
          : item,
      );
    };
    const turnOff = async (user: ReturnType<typeof createSdkUser>) => {
      await user.click(power());
      await user.click(
        await screen.findByRole('button', { name: 'Turn off ada' }),
      );
      return screen.findByRole('button', { name: 'Undo: ada is off' });
    };

    test('works after someone else edited it and another one is open', async () => {
      server.state.principals = [
        principalOf(),
        principalOf({ id: 'p-ben', name: 'ben' }),
      ];
      const { user } = await openPage();
      await shown('ada');
      const undo = await turnOff(user);
      await user.click(row('ben'));
      await shown('ben');
      elsewhere({ allowed_models: ['claude-opus-4-5'] });
      await user.click(undo);
      expect((await screen.findAllByText('ada is on')).length).toBeGreaterThan(
        0,
      );
      expect(server.state.principals[0]).toMatchObject({
        enabled: true,
        allowed_models: ['claude-opus-4-5'],
      });
    });

    test('says so when it fails after another one was opened', async () => {
      server.state.principals = [
        principalOf(),
        principalOf({ id: 'p-ben', name: 'ben' }),
      ];
      const { user } = await openPage();
      await shown('ada');
      const undo = await turnOff(user);
      await user.click(row('ben'));
      await shown('ben');
      server.on('POST /admin/v1/principals/p-ada/enable', () =>
        failure(500, 'storage_error', 'Undo was refused'),
      );
      await user.click(undo);
      expect(
        (await screen.findAllByText(/ada was not turned on/)).length,
      ).toBeGreaterThan(0);
    });

    test('of keepalive keeps settings saved since, from another tab', async () => {
      const { user } = await openPage();
      await user.click(
        await screen.findByRole('switch', { name: 'Cache keepalive' }),
      );
      const undo = await screen.findByRole('button', {
        name: 'Undo: Cache keepalive for ada is on',
      });
      await user.click(screen.getByRole('tab', { name: 'Policy' }));
      const config = server.state.principals[0]!.cache_keepalive!;
      elsewhere({
        cache_keepalive: { ...config, max_refreshes_per_session: 9 },
      });
      await user.click(undo);
      expect(
        (await screen.findAllByText('Cache keepalive for ada is off')).length,
      ).toBeGreaterThan(0);
      expect(server.state.principals[0]!.cache_keepalive).toEqual({
        ...config,
        enabled: false,
        max_refreshes_per_session: 9,
      });
    });
  });

  test('the switch keeps focus while it is saved and ignores presses', async () => {
    server.state.principals = [principalOf({ enabled: false })];
    const answer = held();
    server.on('POST /admin/v1/principals/p-ada/enable', () => answer.reply);
    const { user } = await openPage();
    await shown('ada');
    act(() => power().focus());
    await user.keyboard(' ');
    await waitFor(() =>
      expect(power().getAttribute('aria-disabled')).toBe('true'),
    );
    await user.keyboard(' ');
    expect(document.activeElement).toBe(power());
    expect(server.writes()).toHaveLength(1);
    server.state.principals = [principalOf({ revision: 8 })];
    answer.release(json(principalOf({ revision: 8 })));
    await screen.findByRole('button', { name: 'Undo: ada is on' });
    expect(document.activeElement).toBe(power());
  });

  test('the opposite change replaces the older Undo', async () => {
    const { user } = await openPage();
    await shown('ada');
    await user.click(power());
    await user.click(
      await screen.findByRole('button', { name: 'Turn off ada' }),
    );
    await screen.findByRole('button', { name: 'Undo: ada is off' });
    await waitFor(() =>
      expect(power().getAttribute('aria-disabled')).not.toBe('true'),
    );
    await user.click(power());
    await screen.findByRole('button', { name: 'Undo: ada is on' });
    await waitFor(() =>
      expect(
        screen.queryByRole('button', { name: 'Undo: ada is off' }),
      ).toBeNull(),
    );
  });

  test('delete says when the federation rules could not be checked', async () => {
    server.on('GET /admin/v1/federation/rules', () => failure(500, 'broken'));
    const { user } = await openPage();
    await shown('ada');
    await choose(user, 'Delete');
    expect(
      await screen.findByText(
        'Could not check whether federation rules issue tokens for it.',
        {},
        { timeout: 4000 },
      ),
    ).toBeDefined();
  });

  test('a failed delete stays in the dialog with its reason', async () => {
    server.on('DELETE /admin/v1/principals/p-ada', () =>
      failure(500, 'storage_error', 'Storage is not available'),
    );
    const { user } = await openPage();
    await shown('ada');
    await choose(user, 'Delete');
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Delete ada?',
    });
    await user.click(
      within(dialog).getByRole('button', { name: 'Delete ada' }),
    );
    expect(
      await within(dialog).findByText('Not deleted. Storage is not available'),
    ).toBeDefined();
    // Said once, where it happened.
    expect(screen.getAllByText(/Storage is not available/)).toHaveLength(1);
  });
});

describe('proxy keys', () => {
  const KEYS = '/principals?selectedId=p-ada&view=keys';
  const issue = async (
    user: ReturnType<typeof createSdkUser>,
    label = 'ci',
  ) => {
    await user.click(await screen.findByRole('button', { name: 'Issue key' }));
    const dialog = await screen.findByRole('dialog', {
      name: 'Issue a key for ada',
    });
    await user.type(within(dialog).getByRole('textbox'), label);
    return dialog;
  };

  test('a link can open the issue dialog; it does so once', async () => {
    const { search } = await openPage(
      '/principals?selectedId=p-ada&dialog=issue-key',
    );
    expect(
      await screen.findByRole('dialog', { name: 'Issue a key for ada' }),
    ).toBeDefined();
    await waitFor(() => expect(search()).not.toHaveProperty('dialog'));
    expect(search().view).toBe('keys');
  });

  test('issues one key however often it is clicked, and cannot be left meanwhile', async () => {
    const answer = held();
    server.on('POST /admin/v1/principals/p-ada/keys', () => answer.reply);
    const { user } = await openPage(KEYS);
    const dialog = await issue(user);
    const submit = within(dialog).getByRole('button', { name: 'Issue key' });
    // Two clicks before React has shown the first one.
    fireEvent.click(submit);
    fireEvent.click(submit);
    expect(await within(dialog).findByText('Issuing...')).toBeDefined();
    await user.keyboard('{Escape}');
    expect(screen.getByRole('dialog', { name: 'Issue a key for ada' })).toBe(
      dialog,
    );
    expect(server.writes()).toMatchObject([
      { path: '/admin/v1/principals/p-ada/keys', body: { label: 'ci' } },
    ]);
    answer.release(json({ key_id: 'key-new', plaintext_key: 'sk-once' }));
    await screen.findByRole('dialog', { name: 'New key for ada' });
  });

  test('a new key stays on screen until Done, and leaving asks', async () => {
    server.state.principals = [
      principalOf(),
      principalOf({ id: 'p-ben', name: 'ben' }),
    ];
    const { user } = await openPage(KEYS);
    const form = await issue(user);
    await user.click(within(form).getByRole('button', { name: 'Issue key' }));
    const dialog = await screen.findByRole('dialog', {
      name: 'New key for ada',
    });
    expect(within(dialog).getByText('sk-cclb-shown-once')).toBeDefined();
    await user.keyboard('{Escape}');
    const question = await screen.findByRole('alertdialog', {
      name: 'Leave without the key?',
    });
    await user.click(within(question).getByRole('button', { name: 'Stay' }));
    expect(screen.getByText('sk-cclb-shown-once')).toBeDefined();

    // The text for someone else never carries the key.
    await user.click(within(dialog).getByRole('radio', { name: 'Hand over' }));
    expect(within(dialog).getAllByText(/sk-cclb-shown-once/)).toHaveLength(1);

    await user.click(within(dialog).getByRole('button', { name: 'Done' }));
    await waitFor(() =>
      expect(screen.queryByText('sk-cclb-shown-once')).toBeNull(),
    );
  });

  test('a key that was not issued says why', async () => {
    server.on('POST /admin/v1/principals/p-ada/keys', () =>
      failure(500, 'storage_error', 'Storage is not available'),
    );
    const { user } = await openPage(KEYS);
    const dialog = await issue(user);
    await user.click(within(dialog).getByRole('button', { name: 'Issue key' }));
    expect(
      await within(dialog).findByText('Storage is not available'),
    ).toBeDefined();
  });

  const KEY_ROWS = () => [
    keyOf('key-1', 'CI', '1a2b'),
    keyOf('key-2', 'Laptop', '9f00'),
    keyOf('key-3', 'Old', 'c3d4', { revoked_at_unix_secs: now() - DAY }),
  ];

  test('revokes one key after asking', async () => {
    server.state.keys = KEY_ROWS();
    const { user } = await openPage(KEYS);
    await user.click(
      await screen.findByRole('button', {
        name: 'More actions for CI (ends 1a2b)',
      }),
    );
    await user.click(await screen.findByRole('menuitem', { name: 'Revoke' }));
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Revoke CI (ends 1a2b)?',
    });
    expect(server.writes()).toEqual([]);
    await user.click(
      within(dialog).getByRole('button', { name: 'Revoke key' }),
    );
    expect(await screen.findByText('1 key revoked')).toBeDefined();
    expect(server.writes().map(({ path }) => path)).toEqual([
      '/admin/v1/principals/p-ada/keys/key-1/revoke',
    ]);
  });

  const reviewSelected = async (user: ReturnType<typeof createSdkUser>) => {
    await user.click(await screen.findByRole('button', { name: 'Select' }));
    // A revoked key cannot be selected.
    expect(screen.queryByRole('checkbox', { name: /Old/ })).toBeNull();
    await user.click(
      screen.getByRole('checkbox', { name: 'Select all active keys' }),
    );
    await user.click(screen.getByRole('button', { name: 'Revoke 2 keys' }));
    return screen.findByRole('alertdialog', { name: 'Revoke 2 keys?' });
  };

  test('revokes the selected keys, and none on Cancel', async () => {
    server.state.keys = KEY_ROWS();
    const { user } = await openPage(KEYS);
    const dialog = await reviewSelected(user);
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(server.writes()).toEqual([]);

    await user.click(screen.getByRole('button', { name: 'Revoke 2 keys' }));
    const again = await screen.findByRole('alertdialog', {
      name: 'Revoke 2 keys?',
    });
    await user.click(
      within(again).getByRole('button', { name: 'Revoke 2 keys' }),
    );
    expect(await screen.findByText('2 keys revoked')).toBeDefined();
    expect(server.writes().map(({ path }) => path)).toEqual([
      '/admin/v1/principals/p-ada/keys/key-1/revoke',
      '/admin/v1/principals/p-ada/keys/key-2/revoke',
    ]);
  });

  test('while selecting, a row ticks and Escape leaves', async () => {
    server.state.keys = KEY_ROWS();
    const { user } = await openPage(KEYS);
    await user.click(await screen.findByRole('button', { name: 'Select' }));
    expect(document.activeElement).toBe(
      screen.getByRole('checkbox', { name: 'Select all active keys' }),
    );
    const box = screen.getByRole<HTMLInputElement>('checkbox', {
      name: /^Select CI/,
    });
    await user.click(screen.getByText('CI'));
    expect(box.checked).toBe(true);
    await user.click(box);
    expect(box.checked).toBe(false);
    // Right after a click on the row, not only from a focused box.
    await user.click(screen.getByText('CI'));
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('checkbox')).toBeNull();
    expect(document.activeElement).toBe(
      screen.getByRole('button', { name: 'Select' }),
    );
  });

  test('a typed label is not lost by Escape', async () => {
    const { user } = await openPage(KEYS);
    await issue(user);
    await user.keyboard('{Escape}');
    const question = await screen.findByRole('alertdialog', {
      name: 'Discard unsaved changes?',
    });
    await user.click(
      within(question).getByRole('button', { name: 'Keep editing' }),
    );
    expect(screen.getByDisplayValue('ci')).toBeDefined();
  });

  test('keeps the keys that could not be revoked, for another try', async () => {
    server.state.keys = KEY_ROWS();
    const failing = 'POST /admin/v1/principals/p-ada/keys/key-2/revoke';
    server.on(failing, () => failure(500, 'broken'));
    const { user } = await openPage(KEYS);
    const dialog = await reviewSelected(user);
    await user.click(
      within(dialog).getByRole('button', { name: 'Revoke 2 keys' }),
    );
    const left = await screen.findByRole('alertdialog', {
      name: 'Revoke Laptop (ends 9f00)?',
    });
    expect(left.textContent).toContain('This key was not revoked');

    server.off(failing);
    await user.click(within(left).getByRole('button', { name: 'Revoke key' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    // The key that was revoked is not sent again.
    expect(server.writes().map(({ path }) => path.split('/')[6])).toEqual([
      'key-1',
      'key-2',
      'key-2',
    ]);
  });

  test('with proxy keys turned off none can be issued, but any can be revoked', async () => {
    server.state.proxyKeysDisabled = true;
    server.state.keys = KEY_ROWS();
    const { user } = await openPage(`${KEYS}&dialog=issue-key`);
    expect(
      await screen.findByText('Proxy keys are turned off on this server'),
    ).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Issue key' })).toBeNull();
    expect(screen.queryByRole('dialog')).toBeNull();
    const table = screen.getByRole('table', { name: 'Proxy keys of ada' });
    expect(within(table).getAllByText('Blocked by a setting')).toHaveLength(2);
    expect(within(table).getByText('Revoked')).toBeDefined();
    await user.click(
      screen.getByRole('button', { name: 'More actions for CI (ends 1a2b)' }),
    );
    await user.click(await screen.findByRole('menuitem', { name: 'Revoke' }));
    expect(
      await screen.findByRole('alertdialog', {
        name: 'Revoke CI (ends 1a2b)?',
      }),
    ).toBeDefined();
  });
});

describe('federated sign-in', () => {
  const open = () => openPage('/principals?selectedId=p-ada&view=keys');
  const region = () =>
    screen.findByRole('region', { name: 'Federated sign-in' });

  test('lists the rules that lead here, with what is turned off, and no others', async () => {
    server.state.issuers = [
      ...server.state.issuers,
      {
        ...server.state.issuers[0]!,
        id: 'iss-2',
        name: 'Old CI',
        enabled: false,
      },
    ];
    server.state.rules = [
      ruleOf(),
      ruleOf({ id: 'rule-2', name: 'paused', enabled: false }),
      ruleOf({ id: 'rule-3', name: 'legacy', issuer_id: 'iss-2' }),
      ruleOf({ id: 'rule-4', name: 'foreign', target_principal_id: 'p-ben' }),
    ];
    await open();
    const rules = await screen.findByTestId('principal-federation-rules');
    const items = within(rules)
      .getAllByRole('listitem')
      .map((item) => item.textContent ?? '');
    expect(items).toHaveLength(3);
    expect(items[0]).toContain('Subject repo:example/app');
    expect(items[0]).toContain('GitHub');
    expect(items[0]).not.toMatch(/off/i);
    expect(items[1]).toMatch(/pausedOff/);
    expect(items[2]).toContain('Old CI is off');
  });

  test('unlinks an identity after asking', async () => {
    server.state.identities = [identityOf()];
    server.on('DELETE /admin/v1/federation/identities/ext-1', () => {
      server.state.identities = [];
      return json({});
    });
    const { user } = await open();
    await user.click(
      await screen.findByRole('button', { name: 'Unlink ada@example.com' }),
    );
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Unlink ada@example.com?',
    });
    expect(server.writes()).toEqual([]);
    await user.click(
      within(dialog).getByRole('button', { name: 'Unlink identity' }),
    );
    expect(await within(await region()).findByText('None')).toBeDefined();
    expect(server.writes()).toHaveLength(1);
  });

  test('a failed read is not shown as "None" and can be retried', async () => {
    server.on('GET /admin/v1/federation/rules', () => failure(500, 'broken'));
    const { user } = await open();
    const section = within(await region());
    await section.findByText(
      'Could not load sign-in details',
      {},
      { timeout: 4000 },
    );
    expect(section.queryByText('None')).toBeNull();
    server.off('GET /admin/v1/federation/rules');
    server.state.rules = [ruleOf()];
    await user.click(section.getByRole('button', { name: 'Retry' }));
    expect(await section.findByText('release workflow')).toBeDefined();
  });
});

describe('add principal', () => {
  test('opens from a link without losing the selection, and only once', async () => {
    const { search } = await openPage(
      '/principals?selectedId=p-ada&action=new',
    );
    expect(
      await screen.findByRole('dialog', { name: 'Add principal' }),
    ).toBeDefined();
    await waitFor(() => expect(search()).not.toHaveProperty('action'));
    expect(search().selectedId).toBe('p-ada');
  });

  test('needs a name, is sent once and leads to the first key', async () => {
    const answer = held();
    const { user, search } = await openPage('/principals?action=new');
    const dialog = await screen.findByRole('dialog', { name: 'Add principal' });
    const submit = within(dialog).getByRole('button', {
      name: 'Add principal',
    });
    await user.click(submit);
    expect(await within(dialog).findByText('Enter a name.')).toBeDefined();
    expect(server.writes()).toEqual([]);

    const name = within(dialog).getByRole('textbox', {
      name: /^Name/,
    }) as HTMLInputElement;
    await user.type(name, '  bot ');
    await user.click(within(dialog).getByRole('radio', { name: 'Service' }));
    server.on('POST /admin/v1/principals', () => answer.reply);
    // Two clicks before React has shown the first one.
    fireEvent.click(submit);
    fireEvent.click(submit);
    expect(await within(dialog).findByText('Adding...')).toBeDefined();
    expect(name.disabled).toBe(true);
    await user.keyboard('{Escape}');
    expect(screen.getByRole('dialog', { name: 'Add principal' })).toBe(dialog);
    expect(server.writes()).toMatchObject([
      { body: { name: 'bot', kind: 'machine', default_limits: [] } },
    ]);

    const created = principalOf({ id: 'p-bot', name: 'bot', kind: 'machine' });
    server.state.principals = [...server.state.principals, created];
    answer.release(json(created, 201));
    await shown('bot');
    expect(search()).toMatchObject({ selectedId: 'p-bot', view: 'keys' });
  });

  test('a refused name keeps the form', async () => {
    server.on('POST /admin/v1/principals', () =>
      failure(409, 'name_taken', 'This name is taken'),
    );
    const { user } = await openPage('/principals?action=new');
    const dialog = await screen.findByRole('dialog', { name: 'Add principal' });
    const name = within(dialog).getByRole('textbox', { name: /^Name/ });
    await user.type(name, 'ada');
    await user.click(
      within(dialog).getByRole('button', { name: 'Add principal' }),
    );
    expect(await within(dialog).findByText('This name is taken')).toBeDefined();
    expect((name as HTMLInputElement).value).toBe('ada');
    expect(name.getAttribute('aria-invalid')).toBe('true');
    await waitFor(() => expect(document.activeElement).toBe(name));
    await user.type(name, '2');
    expect(within(dialog).queryByText('This name is taken')).toBeNull();
  });

  test('a new principal is listed even when a filter would hide it', async () => {
    const { user, search } = await openPage(
      '/principals?kind=human&action=new',
    );
    const dialog = await screen.findByRole('dialog', { name: 'Add principal' });
    await user.type(
      within(dialog).getByRole('textbox', { name: /^Name/ }),
      'bot',
    );
    await user.click(within(dialog).getByRole('radio', { name: 'Service' }));
    await user.click(
      within(dialog).getByRole('button', { name: 'Add principal' }),
    );
    await shown('bot');
    expect(search().kind ?? 'all').toBe('all');
    expect(row('bot').getAttribute('aria-current')).toBe('true');
  });

  test('typed values are not thrown away by Escape', async () => {
    const { user } = await openPage('/principals?action=new');
    const dialog = await screen.findByRole('dialog', { name: 'Add principal' });
    await user.type(
      within(dialog).getByRole('textbox', { name: /^Name/ }),
      'bot',
    );
    await user.keyboard('{Escape}');
    const question = await screen.findByRole('alertdialog', {
      name: 'Discard unsaved changes?',
    });
    await user.click(
      within(question).getByRole('button', { name: 'Keep editing' }),
    );
    expect(screen.getByDisplayValue('bot')).toBeDefined();
  });
});

describe('setup address in the key dialog', () => {
  const offer = (public_proxy_url?: string) =>
    server.on('GET /admin/v1/connect', () =>
      json({
        public_proxy_url,
        proxy_keys_disabled: false,
        has_principals: true,
        federation_enabled: true,
        default_issuer_id: null,
        issuers: [],
        rules: [],
      }),
    );
  const issued = async (permissions?: string[]) => {
    const { user } = await openPage(
      '/principals?selectedId=p-ada&view=keys',
      permissions ? { permissions } : {},
    );
    await user.click(await screen.findByRole('button', { name: 'Issue key' }));
    const form = await screen.findByRole('dialog', {
      name: 'Issue a key for ada',
    });
    await user.click(within(form).getByRole('button', { name: 'Issue key' }));
    const dialog = await screen.findByRole('dialog', {
      name: 'New key for ada',
    });
    return { user, dialog };
  };
  test('unset: asks in the step that needs it', async () => {
    offer();
    const { user, dialog } = await issued();
    const field = await within(dialog).findByLabelText('Proxy origin');
    expect(within(dialog).getByText('sk-cclb-shown-once')).toBeDefined();
    expect(field.closest('li')?.textContent).toContain(
      '2. Paste this into Claude Code',
    );
    expect(dialog.textContent).not.toContain('/anthropic');
    await user.type(field, 'http://127.0.0.1:8080');
    expect(dialog.textContent).toContain('http://127.0.0.1:8080/anthropic');
    await user.click(within(dialog).getByRole('radio', { name: 'Hand over' }));
    expect(dialog.textContent).toContain('http://127.0.0.1:8080/anthropic');
  });
  test('set: a role that cannot read the status gets the configured address', async () => {
    offer('https://llm.example.com');
    const { dialog } = await issued([
      'principals:read',
      'principal_keys:read',
      'principal_keys:issue',
    ]);
    await waitFor(() =>
      expect(dialog.textContent).toContain('https://llm.example.com/anthropic'),
    );
    expect(within(dialog).queryByLabelText('Proxy origin')).toBeNull();
  });
  test('failed read: says so, keeps the key, and recovers on Retry', async () => {
    // A refused read is not repeated, so the failure shows at once.
    server.on('GET /admin/v1/connect', () => failure(403, 'forbidden'));
    const { user, dialog } = await issued();
    expect(
      await within(dialog).findByText('Could not load the proxy address.'),
    ).toBeDefined();
    expect(within(dialog).getByText('sk-cclb-shown-once')).toBeDefined();
    const field = within(dialog).getByLabelText('Proxy origin');
    const { reply, release } = held();
    server.on('GET /admin/v1/connect', () => reply);
    await user.click(within(dialog).getByRole('button', { name: 'Retry' }));
    // What is being typed stays while the read runs again.
    expect(within(dialog).getByLabelText('Proxy origin')).toBe(field);
    release(json({ public_proxy_url: 'https://llm.example.com' }));
    await waitFor(() =>
      expect(dialog.textContent).toContain('https://llm.example.com/anthropic'),
    );
  });
});
