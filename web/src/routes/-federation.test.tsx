import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Toaster, toast } from 'sonner';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import {
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
} from '../components/federation/setupGenerators';
import type {
  AuthSession,
  FederationConnect,
  FederationExternalIdentity,
  FederationIssuer,
  FederationRule,
  FederationSigningKey,
} from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import { ENROLLED_SESSION_POLICY } from '../lib/test-utils/sessionPolicy';
import { createSdkTestAgent } from '../lib/test-utils/ui-sdk';
import { Route } from './federation';

const ALICE = '00000000-0000-4000-8000-000000000001';
const UPSTREAM = '00000000-0000-4000-8000-000000000077';

function issuer(patch: Partial<FederationIssuer> = {}): FederationIssuer {
  return {
    id: 'fdis_1',
    name: 'Google',
    issuer_url: 'https://accounts.google.com',
    audiences: ['cc-lb'],
    enabled: true,
    seeded_by_config: false,
    revision: 1,
    created_at_unix_secs: 1_700_000_000,
    updated_at_unix_secs: 1_700_000_000,
    ...patch,
  };
}

function rule(patch: Partial<FederationRule> = {}): FederationRule {
  return {
    id: 'rule_1',
    issuer_id: 'fdis_1',
    name: 'Engineering',
    match_claims: {
      email_domain: 'example.com',
      allow_unverified_email: false,
    },
    mapping_mode: 'jit_human',
    jit_template: {
      name_prefix: 'eng',
      allowed_models: [],
      allowed_upstreams: [],
      default_limits: [],
    },
    token_ttl_secs: 900,
    enabled: true,
    seeded_by_config: false,
    revision: 1,
    created_at_unix_secs: 1_700_000_000,
    updated_at_unix_secs: 1_700_000_000,
    ...patch,
  };
}

function signingKey(
  patch: Partial<FederationSigningKey>,
): FederationSigningKey {
  return {
    kid: 'fed-active',
    algorithm: 'EdDSA',
    public_key_b64: 'abc',
    status: 'active',
    created_at_unix_secs: 1_700_000_000,
    ...patch,
  };
}

function identity(
  patch: Partial<FederationExternalIdentity> = {},
): FederationExternalIdentity {
  return {
    id: 'feid_1',
    authority: 'https://accounts.google.com',
    subject: 'sub-1',
    principal_id: ALICE,
    email_snapshot: 'alice@example.com',
    created_at_unix_secs: 1_700_000_000,
    last_seen_unix_secs: 1_700_000_000,
    ...patch,
  };
}

interface Write {
  method: string;
  path: string;
  body: Record<string, unknown> | null;
  ifMatch: string | null;
}

type Answer = { status: number; body?: unknown } | 'never';

/**
 * The admin API as this page sees it. It keeps records and revisions, so a
 * save on an old revision is refused the way the server refuses it.
 */
class FakeServer {
  issuers: FederationIssuer[] = [];
  connect: FederationConnect = {
    default_issuer_id: null,
    hidden_issuer_ids: [],
    revision: 0,
  };
  rules: FederationRule[] = [];
  identities: FederationExternalIdentity[] = [];
  keys: FederationSigningKey[] = [];
  principals: { id: string; name: string; kind: string }[] = [
    { id: ALICE, name: 'alice', kind: 'human' },
  ];
  upstreams = [
    { id: UPSTREAM, name: 'anthropic-main', kind: 'claude_api_key' },
  ];
  status: Record<string, unknown> = { uptime_secs: 120 };
  offer: Record<string, unknown> = {};
  writes: Write[] = [];
  /** Consulted first; undefined falls through to the records. */
  answer: (method: string, path: string) => Answer | undefined = () =>
    undefined;

  readonly fetch = async (
    input: RequestInfo | URL,
    init?: RequestInit,
  ): Promise<Response> => {
    const request = input instanceof Request ? input : null;
    const url = new URL(request?.url ?? String(input), window.location.origin);
    const method = init?.method ?? request?.method ?? 'GET';
    const headers = new Headers(init?.headers ?? request?.headers);
    const path = url.pathname.replace('/admin/v1/', '');
    const body = typeof init?.body === 'string' ? JSON.parse(init.body) : null;
    if (method !== 'GET') {
      this.writes.push({
        method,
        path,
        body,
        ifMatch: headers.get('if-match'),
      });
    }
    const answer =
      this.answer(method, path) ??
      this.records(method, path, body, headers.get('if-match'));
    if (answer === 'never') return new Promise(() => {});
    return new Response(
      answer.status === 204 ? null : JSON.stringify(answer.body ?? {}),
      {
        status: answer.status,
        headers: { 'content-type': 'application/json' },
      },
    );
  };

  private records(
    method: string,
    path: string,
    body: Record<string, unknown> | null,
    ifMatch: string | null,
  ): Answer {
    if (method === 'GET') {
      const lists: Record<string, unknown> = {
        'federation/issuers': { issuers: this.issuers },
        'federation/connect': this.connect,
        'federation/rules': { rules: this.rules },
        'federation/identities': { identities: this.identities },
        'federation/signing-keys': { signing_keys: this.keys },
        principals: { principals: this.principals },
        upstreams: { upstreams: this.upstreams },
        status: this.status,
        connect: this.offer,
        'plugins/registry': { entries: [] },
        'plugins/default-chains': { slot: 'router', entries: [], revision: 1 },
      };
      return path in lists
        ? { status: 200, body: lists[path] }
        : { status: 200, body: { entries: [], revision: 1 } };
    }
    if (path === 'federation/connect') {
      if (!ifMatch?.includes(`"${this.connect.revision}"`)) {
        return { status: 409, body: { error: 'stale_revision' } };
      }
      this.connect = {
        ...(body as unknown as FederationConnect),
        revision: this.connect.revision + 1,
      };
      return { status: 200, body: this.connect };
    }
    const [, collection, id] = path.split('/');
    if (collection === 'signing-keys' || collection === 'identities') {
      return {
        status: method === 'DELETE' ? 204 : 200,
        body: { signing_key: signingKey({ kid: 'fed-new' }) },
      };
    }
    const list: (FederationIssuer | FederationRule)[] =
      collection === 'issuers' ? this.issuers : this.rules;
    if (method === 'POST') {
      const base = collection === 'issuers' ? issuer() : rule();
      const created = {
        ...base,
        ...body,
        id: collection === 'issuers' ? 'fdis_new' : 'rule_new',
        revision: 0,
      };
      list.push(created);
      return { status: 201, body: created };
    }
    const index = list.findIndex((item) => item.id === id);
    const current = list[index];
    if (!current) return { status: 404, body: { error: 'not_found' } };
    if (!ifMatch?.includes(`"${current.revision}"`)) {
      return { status: 409, body: { error: 'stale_revision' } };
    }
    if (method === 'DELETE') {
      list.splice(index, 1);
      return { status: 204 };
    }
    const saved = { ...current, ...body, revision: current.revision + 1 };
    list[index] = saved;
    return { status: 200, body: saved };
  }

  /** Someone else saves the record while this page has it open. */
  changeIssuerElsewhere(patch: Partial<FederationIssuer>) {
    this.issuers = this.issuers.map((item) => ({
      ...item,
      ...patch,
      revision: item.revision + 1,
    }));
  }
}

let server: FakeServer;

const rootRoute = createRootRoute({
  component: () => (
    <>
      <h1 id="page-title" tabIndex={-1}>
        Federation
      </h1>
      <Outlet />
      <Toaster />
    </>
  ),
});
const elsewhere = ['/connect', '/principals', '/plugins', '/audit'].map(
  (path) => createRoute({ getParentRoute: () => rootRoute, path }),
);
const federationRoute = Route.update({
  id: '/federation',
  path: '/federation',
  getParentRoute: () => rootRoute,
} as never);

async function open(url: string, permissions?: string[]) {
  const router = createRouter({
    routeTree: rootRoute.addChildren([federationRoute as never, ...elsewhere]),
    history: createMemoryHistory({ initialEntries: [url] }),
  });
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const page = <RouterProvider router={router as never} />;
  render(
    <QueryClientProvider client={client}>
      {permissions ? (
        <AuthSessionProvider
          session={
            {
              ...ENROLLED_SESSION_POLICY,
              mode: 'enforce',
              permissions,
            } as unknown as AuthSession
          }
          refreshSession={async () => {}}
        >
          {page}
        </AuthSessionProvider>
      ) : (
        page
      )}
    </QueryClientProvider>,
  );
  return { router, user: userEvent.setup() };
}

const button = (name: string | RegExp) => screen.findByRole('button', { name });
const PROVIDER = '/federation?selectedId=fdis_1';

/** The open editor or question. */
async function openDialog(): Promise<HTMLElement> {
  return waitFor(() => {
    const found =
      screen.queryByRole('alertdialog') ?? screen.queryByRole('dialog');
    if (!found) throw new Error('No dialog is open');
    return found;
  });
}

async function fill(
  user: ReturnType<typeof userEvent.setup>,
  field: HTMLElement,
  value: string,
) {
  await user.clear(field);
  if (value) await user.click(field).then(() => user.paste(value));
}

async function editProvider(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await button(/^More actions for Google/));
  await user.click(
    await screen.findByRole('menuitem', { name: /Edit settings/ }),
  );
  return within(await openDialog());
}

beforeEach(() => {
  server = new FakeServer();
  vi.stubGlobal('fetch', server.fetch);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('getting started', () => {
  test('offers both ways in when there is no provider', async () => {
    const { router, user } = await open('/federation?selectedId=none');
    const [setup] = await screen.findAllByRole('button', {
      name: 'Add provider',
    });
    await user.click(setup as HTMLElement);
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ tab: 'setup' }),
    );
    expect(await button('Copy setup prompt')).toBeDefined();
  });

  test('does not claim an empty setup while providers load', async () => {
    server.answer = (_, path) =>
      path === 'federation/issuers' ? 'never' : undefined;
    await open('/federation');
    await screen.findAllByTestId('federation-row-skeleton');
    expect(await button('Add provider')).toBeDefined();
    expect(await button('Add by hand')).toBeDefined();
    expect(screen.queryByText('No identity provider yet')).toBeNull();
  });

  test('a failed provider list can be loaded again', async () => {
    let down = true;
    server.issuers = [issuer()];
    server.answer = (_, path) =>
      down && path === 'federation/issuers'
        ? { status: 503, body: { message: 'database is down' } }
        : undefined;
    const { user } = await open('/federation?selectedId=fdis_1');
    expect(
      await screen.findByText('Could not load identity providers'),
    ).toBeDefined();
    expect(screen.queryByText('No identity provider yet')).toBeNull();
    down = false;
    await user.click(await button('Retry'));
    expect(await button(/^More actions for Google/)).toBeDefined();
  });

  test('a link to a deleted provider says so and shows no other one', async () => {
    server.issuers = [issuer()];
    await open('/federation?selectedId=gone');
    expect(
      await screen.findByText('This identity provider no longer exists'),
    ).toBeDefined();
    expect(
      screen.queryByRole('button', { name: /^More actions for/ }),
    ).toBeNull();
  });
});

describe('automated setup', () => {
  async function prompt(user: ReturnType<typeof userEvent.setup>) {
    const copy = await screen.findByRole('button', {
      name: /^(Copy setup prompt|Copied)$/,
    });
    await user.click(copy);
    return navigator.clipboard.readText();
  }

  test('without a configured proxy address, asks for it and never names its own', async () => {
    const { user } = await open('/federation?tab=setup');
    const field =
      await screen.findByLabelText<HTMLInputElement>('Public proxy URL');
    expect(field.value).toBe('');
    const text = await prompt(user);
    expect(text).toContain('https://<your-cc-lb-host>');
    expect(text).not.toContain(
      `Proxy base URL (for exchange verification and client handoff): \`${window.location.origin}`,
    );
  });

  test('a proxy address that cannot be read is said, and Retry brings it', async () => {
    let down = true;
    server.offer = { public_proxy_url: 'https://proxy.example.com' };
    server.answer = (_method, path) =>
      down && path === 'connect'
        ? { status: 400, body: { error: 'nope' } }
        : undefined;
    const { user } = await open('/federation?tab=setup');
    await screen.findByText('Could not load the proxy address.');
    expect(screen.getByLabelText('Public proxy URL')).toBeDefined();
    down = false;
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    await waitFor(async () =>
      expect(await prompt(user)).toContain('https://proxy.example.com'),
    );
  });

  test('copies a prompt with the server addresses and the answers', async () => {
    server.offer = { public_proxy_url: 'https://proxy.example.com' };
    const { user } = await open('/federation?tab=setup');
    await fill(
      user,
      await screen.findByLabelText('Company email domain'),
      'acme.com',
    );
    await waitFor(async () =>
      expect(await prompt(user)).toContain('https://proxy.example.com'),
    );
    const text = await prompt(user);
    expect(text).toContain(`Admin API base URL: \`${window.location.origin}\``);
    expect(text).toContain('"email_domain": "acme.com"');
    expect(text).toContain('CC_LB_ADMIN_TOKEN');
    expect(server.writes).toEqual([]);
  });

  test('leaves unanswered questions open instead of blocking', async () => {
    const { user } = await open('/federation?tab=setup');
    await user.click(
      await screen.findByRole('radio', { name: 'Microsoft Entra ID' }),
    );
    // Entra ID never proves an email, so the rule starts with the tenant.
    expect(await prompt(user)).toContain('"tid": "<tenant-id>"');
    await user.click(screen.getByRole('radio', { name: 'GitHub Actions' }));
    expect(await prompt(user)).toContain('"repository": "<owner>/<repo>"');
  });

  test.each([
    ['Google Workspace', 'google_workspace'],
    ['Okta', 'okta'],
    ['Microsoft Entra ID', 'entra_id'],
    ['Cloudflare Access', 'cloudflare_access'],
    ['GitHub Actions', 'github_actions'],
    ['Another provider', 'custom_oidc'],
  ] as const)(
    '%s: untouched, the page adds nothing to the preset',
    async (name, idpPreset) => {
      server.offer = { public_proxy_url: 'https://proxy.example.com' };
      const { user } = await open('/federation?tab=setup');
      await user.click(await screen.findByRole('radio', { name }));
      const input = {
        adminUrl: window.location.origin,
        proxyUrl: 'https://proxy.example.com',
        idpPreset,
        mappingMode: 'jit_human',
      } as const;
      await waitFor(async () =>
        expect(await prompt(user)).toBe(buildAdminSetupPrompt(input)),
      );
      const shown = [...document.querySelectorAll('pre')].map(
        ({ textContent }) => textContent,
      );
      for (const { code } of buildAdminManualSnippets(input)) {
        expect(shown).toContain(code);
      }
    },
  );

  describe('from an address on plain http', () => {
    const { jsdom } = globalThis as unknown as {
      jsdom: { reconfigure: (settings: { url: string }) => void };
    };
    const before = window.location.href;
    beforeEach(() =>
      jsdom.reconfigure({ url: 'http://console.example.test:8840/' }),
    );
    afterEach(() => jsdom.reconfigure({ url: before }));

    test.each([
      'Google Workspace',
      'Okta',
      'Microsoft Entra ID',
      'Cloudflare Access',
      'GitHub Actions',
      'Another provider',
    ])('%s: shows a prompt that asks for the admin URL', async (name) => {
      const { user } = await open('/federation?tab=setup');
      await user.click(await screen.findByRole('radio', { name }));
      const text = await prompt(user);
      expect(
        screen.getByRole('region', { name: 'Setup prompt' }).textContent,
      ).toBe(text);
      expect(text).not.toContain('console.example.test');
      expect(text).toContain(
        '`https://<your-cc-lb-admin>`: ask me for this value',
      );
      const field = screen.getByLabelText('Admin URL');
      expect(field.closest('details')).toBeNull();
      expect(screen.getByText(/^Admin URL must use https/)).toBeDefined();
    });

    test('takes the admin URL typed instead, without moving the field', async () => {
      const { user } = await open('/federation?tab=setup');
      await fill(
        user,
        await screen.findByLabelText('Admin URL'),
        'https://admin.example.com',
      );
      const text = await prompt(user);
      expect(text).toContain('`https://admin.example.com`');
      expect(text).not.toContain('<your-cc-lb-admin>');
      expect(screen.getByLabelText('Admin URL').closest('details')).toBeNull();
    });
  });

  test('a wrong option is left out, asked for, and named on the closed line', async () => {
    const { user } = await open('/federation?tab=setup');
    await user.click(await screen.findByText('More options'));
    await fill(
      user,
      screen.getByRole('textbox', { name: 'Token lifetime' }),
      '99999',
    );
    await user.click(screen.getByText('More options'));
    expect(
      within(
        screen.getByText('More options').closest('summary') as HTMLElement,
      ).getByText('Enter a time between 1 second and 1 hour'),
    ).toBeDefined();
    const text = await prompt(user);
    expect(text).toContain('Token lifetime: ask me for this value');
    expect(text).toContain('"token_ttl_secs": 900');
  });

  test('a wrong answer stays out of the prompt, which asks for it', async () => {
    const { user } = await open('/federation?tab=setup');
    await user.click(
      await screen.findByRole('radio', { name: 'GitHub Actions' }),
    );
    const repository = await screen.findByLabelText('Repository');
    await fill(user, repository, 'acme');
    // Said at the field while the value is typed, not only after leaving it.
    expect(screen.getByText('Enter owner/repository')).toBeDefined();
    const asking = await prompt(user);
    expect(asking).toContain('"repository": "<owner>/<repo>"');
    expect(asking).toContain('`<owner>/<repo>`: ask me for this value');
    await fill(user, repository, 'https://github.com/acme/app.git');
    expect(await prompt(user)).toContain('"repository": "acme/app"');
  });

  test('hides who may sign in from page agents, not from the prompt', async () => {
    const sdk = createSdkTestAgent();
    const { user } = await open('/federation?tab=setup');
    await user.click(
      await screen.findByRole('radio', { name: 'Another provider' }),
    );
    await user.click(screen.getByRole('radio', { name: 'Workloads' }));
    await fill(
      user,
      screen.getByLabelText('Workload subject'),
      'private-subject-fixture',
    );
    expect(await prompt(user)).toContain('private-subject-fixture');
    await user.click(screen.getByText('More options'));
    expect(
      sdk
        .snapshot()
        .filter((node) =>
          JSON.stringify(node).includes('private-subject-fixture'),
        ),
    ).toEqual([]);
  });

  test('accepting unverified email is not carried to another provider', async () => {
    const { user } = await open('/federation?tab=setup');
    await user.click(
      await screen.findByRole('radio', { name: 'Microsoft Entra ID' }),
    );
    await user.click(screen.getByText('More options'));
    await user.click(screen.getByRole('combobox', { name: 'Condition' }));
    await user.click(
      await screen.findByRole('option', { name: 'Email domain' }),
    );
    await fill(user, screen.getByPlaceholderText('example.com'), 'acme.com');
    await user.click(screen.getByText('Commands instead of an agent'));
    expect(
      screen.getByText('As it is, this rule refuses everyone'),
    ).toBeDefined();
    const [accept] = screen.getAllByRole('switch', {
      name: /Accept unverified email/,
    });
    await user.click(accept as HTMLElement);
    expect(
      screen.queryByText('As it is, this rule refuses everyone'),
    ).toBeNull();
    expect(await prompt(user)).toContain('"allow_unverified_email": true');

    await user.click(screen.getByRole('radio', { name: 'Google Workspace' }));
    expect(await prompt(user)).not.toContain('"allow_unverified_email": true');
  });

  test('a tenant ID answers who may sign in to Entra ID, also by hand', async () => {
    const tenant = '11111111-2222-4333-8444-555555555555';
    const { user } = await open('/federation?tab=setup');
    await user.click(
      await screen.findByRole('radio', { name: 'Microsoft Entra ID' }),
    );
    await fill(user, screen.getByLabelText('Tenant domain or ID'), tenant);
    expect(await prompt(user)).toContain(`"tid": "${tenant}"`);
    await user.click(screen.getByRole('tab', { name: 'By hand' }));
    await user.click(await button(/^Microsoft Entra ID/));
    expect(
      (await screen.findByLabelText<HTMLInputElement>('Claim name')).value,
    ).toBe('tid');
    expect(screen.getByLabelText<HTMLInputElement>('Claim value').value).toBe(
      tenant,
    );
  });

  test('asks about what was typed after the prompt was copied', async () => {
    server.issuers = [issuer()];
    const { router, user } = await open('/federation?tab=setup');
    await fill(
      user,
      await screen.findByLabelText('Company email domain'),
      'acme.com',
    );
    await prompt(user);
    await fill(
      user,
      screen.getByLabelText('Company email domain'),
      'other.com',
    );
    await user.click(await button('All identity providers'));
    await user.click(await button('Keep editing'));
    expect(router.state.location.search).toMatchObject({ tab: 'setup' });
    await prompt(user);
    await user.click(await button('All identity providers'));
    await waitFor(() =>
      expect(router.state.location.search).not.toHaveProperty('tab', 'setup'),
    );
  });

  test('the address says which way is open', async () => {
    const { router, user } = await open('/federation?tab=setup');
    await user.click(await screen.findByRole('tab', { name: 'By hand' }));
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ tab: 'manual' }),
    );
  });
});

test('stacked panes show a failed list, with Retry', async () => {
  vi.stubGlobal('matchMedia', (query: string) => ({
    matches: false,
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
  server.issuers = [issuer()];
  let broken = true;
  server.answer = (_method, path) =>
    broken && path === 'federation/issuers'
      ? { status: 500, body: { error: 'storage_error' } }
      : undefined;
  const { user } = await open('/federation');
  expect(
    await screen.findByText('Could not load identity providers'),
  ).toBeDefined();
  broken = false;
  await user.click(await button('Retry'));
  expect(await screen.findByRole('link', { name: /^Google/ })).toBeDefined();
  expect(screen.queryByText('Could not load identity providers')).toBeNull();
});

describe('the list', () => {
  beforeEach(() => {
    // Wide enough for the list and the detail side by side.
    vi.stubGlobal('matchMedia', (query: string) => ({
      matches: query === '(min-width: 72rem)',
      media: query,
      addEventListener: () => {},
      removeEventListener: () => {},
    }));
    server.issuers = [issuer()];
  });

  test('the address names the provider that opens first', async () => {
    const { router } = await open('/federation');
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'fdis_1',
      }),
    );
  });

  test('a search without a match keeps the detail, and stays in the address', async () => {
    const { router, user } = await open('/federation');
    await user.type(
      await screen.findByRole('searchbox', {
        name: 'Find an identity provider',
      }),
      'zzz',
    );
    expect(
      await screen.findByText(/^No identity providers match/),
    ).toBeDefined();
    expect(router.state.location.search).toMatchObject({ q: 'zzz' });
    expect(screen.queryByText('Sign in without proxy keys')).toBeNull();
    expect(screen.queryByRole('link', { name: /^Signing keys/ })).toBeNull();
    expect(await button(/^More actions for Google/)).toBeDefined();
  });

  test('Back between two providers puts focus on the title', async () => {
    server.issuers.push(issuer({ id: 'fdis_okta', name: 'Okta' }));
    const { router, user } = await open(PROVIDER);
    await user.click(await screen.findByRole('link', { name: /^Okta/ }));
    const okta = await screen.findByRole('heading', { name: 'Okta' });
    await waitFor(() => expect(document.activeElement).toBe(okta));
    for (const [step, name] of [
      ['back', 'Google'],
      ['forward', 'Okta'],
    ] as const) {
      await act(async () => router.history[step]());
      const title = await screen.findByRole('heading', { name });
      await waitFor(() => expect(document.activeElement).toBe(title));
    }
  });

  test('a failed list is told once, in the list, and the keys still open', async () => {
    server.answer = (_, path) =>
      path === 'federation/issuers' ? { status: 503 } : undefined;
    const { user } = await open(PROVIDER);
    const list = await screen.findByRole('complementary', {
      name: 'Federation list',
    });
    await within(list).findByText('Could not load identity providers');
    expect(
      screen.getAllByText('Could not load identity providers'),
    ).toHaveLength(1);
    await user.click(within(list).getByRole('link', { name: /^Signing keys/ }));
    expect(
      await screen.findByRole('heading', { name: 'Signing keys' }),
    ).toBeDefined();
  });

  test('opening the signing keys moves focus to their title', async () => {
    const { user } = await open(PROVIDER);
    await user.click(
      await screen.findByRole('link', { name: /^Signing keys/ }),
    );
    const title = await screen.findByRole('heading', { name: 'Signing keys' });
    await waitFor(() => expect(document.activeElement).toBe(title));
  });
});

test('swapping between the list and adding moves focus to the new title', async () => {
  server.issuers = [issuer()];
  const { user } = await open(PROVIDER);
  for (const name of ['Add provider', 'Add by hand']) {
    await user.click(await button(name));
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('Add identity provider'),
    );
    await user.click(await button('All identity providers'));
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('Federation'),
    );
  }
});

describe('adding by hand', () => {
  async function fillDetails(user: ReturnType<typeof userEvent.setup>) {
    await user.click(await button(/^Another provider/));
    await fill(
      user,
      await screen.findByRole('textbox', { name: /^Name\W*$/ }),
      'Acme',
    );
    await fill(
      user,
      screen.getByLabelText(/^Issuer URL/),
      'https://idp.acme.com',
    );
    await fill(
      user,
      screen.getByLabelText(/^Accepted audiences/),
      'cc-lb, mcp',
    );
    await fill(user, screen.getByPlaceholderText('example.com'), 'acme.com');
  }

  test('saves the provider, then its rule, and opens it', async () => {
    const { router, user } = await open('/federation?tab=manual');
    await fillDetails(user);
    await user.click(await button('Continue'));
    await user.click(await button('Add Acme'));
    await waitFor(() => expect(server.writes).toHaveLength(2));
    expect(server.writes[0]).toMatchObject({
      path: 'federation/issuers',
      body: {
        name: 'Acme',
        issuer_url: 'https://idp.acme.com',
        audiences: ['cc-lb', 'mcp'],
        jwks_uri: null,
        proxy_header: null,
        fallback_subject_claim: null,
        inline_jwks: null,
        enabled: true,
      },
    });
    expect(server.writes[1]).toMatchObject({
      path: 'federation/rules',
      body: {
        issuer_id: 'fdis_new',
        match_claims: {
          email_domain: 'acme.com',
          allow_unverified_email: false,
        },
        mapping_mode: 'jit_human',
        target_principal_id: null,
        enabled: true,
      },
    });
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'fdis_new',
      }),
    );
  });

  test('Back goes one step back, and never into a finished wizard', async () => {
    server.issuers = [issuer()];
    const { router, user } = await open(PROVIDER);
    const back = () => act(async () => router.history.back());
    await user.click(await button('Add by hand'));
    await fillDetails(user);
    await user.click(await button('Continue'));
    await button('Add Acme');
    await back();
    expect(
      (await screen.findByLabelText<HTMLInputElement>(/^Issuer URL/)).value,
    ).toBe('https://idp.acme.com');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    await user.click(await button('Continue'));
    await user.click(await button('Add Acme'));
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'fdis_new',
      }),
    );
    await back();
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'fdis_1',
      }),
    );
  });

  test('a double click adds the provider and its rule once', async () => {
    const { user } = await open('/federation?tab=manual');
    await fillDetails(user);
    await user.click(await button('Continue'));
    const add = await button('Add Acme');
    act(() => {
      add.click();
      add.click();
    });
    await waitFor(() => expect(server.writes.length).toBeGreaterThan(1));
    await waitFor(() =>
      expect(screen.queryByRole('button', { name: 'Add Acme' })).toBeNull(),
    );
    expect(server.writes.map(({ path }) => path)).toEqual([
      'federation/issuers',
      'federation/rules',
    ]);
  });

  test('the summary names what is risky about the rule', async () => {
    const { user } = await open('/federation?tab=manual');
    await fillDetails(user);
    await user.click(
      screen.getByRole('switch', { name: /Accept unverified email/ }),
    );
    await user.click(await button('Continue'));
    await button('Add Acme');
    expect(screen.getByText('Accepts unverified email')).toBeDefined();
  });

  test('after a failed rule, trying again does not add the provider twice', async () => {
    let refuse = true;
    server.answer = (method, path) =>
      refuse && method === 'POST' && path === 'federation/rules'
        ? { status: 400, body: { message: 'token_ttl_secs is out of range' } }
        : undefined;
    const { user } = await open('/federation?tab=manual');
    await fillDetails(user);
    await user.click(await button('Continue'));
    await user.click(await button('Add Acme'));
    expect(
      await screen.findByText(
        /Acme was added, but its rule was not.*out of range/,
      ),
    ).toBeDefined();
    refuse = false;
    await user.click(await button('Try adding the rule again'));
    await waitFor(() => expect(server.rules).toHaveLength(1));
    expect(server.issuers).toHaveLength(1);
  });

  test('can add a provider that is off and has no rule', async () => {
    const { user } = await open('/federation?tab=manual');
    await fillDetails(user);
    await user.click(await button('Continue'));
    await user.click(await button('Add the rule later'));
    await user.click(screen.getByRole('switch', { name: /Turn on now/ }));
    await user.click(await button('Add Acme'));
    await waitFor(() => expect(server.issuers).toHaveLength(1));
    expect(server.issuers[0]?.enabled).toBe(false);
    expect(server.rules).toEqual([]);
  });
});

describe('what Connect offers', () => {
  // Toasts outlive the page that raised them.
  afterEach(() => void toast.dismiss());
  const control = () =>
    screen.findByRole('combobox', { name: 'Google in Connect' });
  async function pick(user: ReturnType<typeof userEvent.setup>, name: string) {
    await user.click(await control());
    await user.click(await screen.findByRole('option', { name }));
  }
  beforeEach(() => {
    server.issuers = [
      issuer(),
      issuer({
        id: 'fdis_okta',
        name: 'Okta',
        issuer_url: 'https://acme.okta.com',
      }),
    ];
    server.connect = {
      default_issuer_id: 'fdis_okta',
      hidden_issuer_ids: ['fdis_1'],
      revision: 4,
    };
  });

  test('making one the default replaces it, and Undo puts both back', async () => {
    const { user } = await open(PROVIDER);
    await waitFor(async () =>
      expect((await control()).textContent).toContain('Hidden'),
    );
    await pick(user, 'Default');
    await waitFor(() =>
      expect(server.connect).toEqual({
        default_issuer_id: 'fdis_1',
        hidden_issuer_ids: [],
        revision: 5,
      }),
    );
    expect(server.issuers.map(({ revision }) => revision)).toEqual([1, 1]);

    await user.click(await button('Undo: Connect now starts with Google'));
    await waitFor(() =>
      expect(server.connect).toEqual({
        default_issuer_id: 'fdis_okta',
        hidden_issuer_ids: ['fdis_1'],
        revision: 6,
      }),
    );
  });

  test('a failed change says what was not changed, not the bare code', async () => {
    server.answer = (method, path) =>
      method === 'PUT' && path === 'federation/connect'
        ? { status: 500, body: { error: 'storage_error' } }
        : undefined;
    const { user } = await open(PROVIDER);
    await pick(user, 'Offered');
    expect(await screen.findByText('In Connect was not changed')).toBeDefined();
    expect(screen.queryByText(/storage_error/)).toBeNull();
  });

  test('Undo leaves any later change alone', async () => {
    const { user } = await open(PROVIDER);
    await pick(user, 'Offered');
    const undo = await button('Undo: Connect now offers Google');
    const later = {
      default_issuer_id: null,
      hidden_issuer_ids: ['fdis_okta'],
      revision: 6,
    };
    server.connect = later;
    await user.click(undo);
    expect(await screen.findByText(/^Not undone:/)).toBeDefined();
    expect(server.connect).toEqual(later);
  });

  test('a choice on an old revision is refused and the latest is shown', async () => {
    const { user } = await open(PROVIDER);
    await control();
    const later = {
      default_issuer_id: 'fdis_1',
      hidden_issuer_ids: [],
      revision: 5,
    };
    server.connect = later;
    await pick(user, 'Offered');
    await waitFor(async () =>
      expect((await control()).textContent).toContain('Default'),
    );
    expect(server.connect).toEqual(later);
  });

  test('a provider that is off is not offered, and has no way to Connect', async () => {
    server.issuers = [issuer({ enabled: false })];
    await open(PROVIDER);
    expect(await screen.findByText('Not offered while off')).toBeDefined();
    expect(
      screen.queryByRole('link', { name: 'Set up a tool in Connect' }),
    ).toBeNull();
  });

  test('the way to Connect opens this provider', async () => {
    await open('/federation?selectedId=fdis_okta');
    const link = await screen.findByRole('link', {
      name: 'Set up a tool in Connect',
    });
    expect(link.getAttribute('href')).toBe(
      '/connect?auth=federation&issuer=fdis_okta',
    );
  });

  test('a new choice takes the Undo of the one before', async () => {
    const { user } = await open(PROVIDER);
    await pick(user, 'Offered');
    await button('Undo: Connect now offers Google');
    await pick(user, 'Default');
    await button('Undo: Connect now starts with Google');
    await waitFor(() =>
      expect(
        screen.queryByRole('button', {
          name: 'Undo: Connect now offers Google',
        }),
      ).toBeNull(),
    );
  });

  test('is read-only without the permission to change providers', async () => {
    await open(PROVIDER, ['federation_issuers:read']);
    expect((await control()).hasAttribute('disabled')).toBe(true);
  });

  test('says when it cannot be read, and can try again', async () => {
    let down = true;
    server.answer = (_, path) =>
      down && path === 'federation/connect'
        ? { status: 400, body: { message: 'nope' } }
        : undefined;
    const { user } = await open(PROVIDER);
    await screen.findByText('Could not load what Connect offers');
    down = false;
    await user.click(await button('Retry'));
    expect((await control()).textContent).toContain('Hidden');
  });
});

describe('editing a provider', () => {
  beforeEach(() => {
    server.issuers = [
      issuer({
        proxy_header: 'cf-access-jwt-assertion',
        fallback_subject_claim: 'common_name',
      }),
    ];
  });

  test('a cleared field is saved as cleared, on the loaded revision', async () => {
    const { user } = await open(PROVIDER);
    const form = await editProvider(user);
    await fill(user, form.getByLabelText(/^Fallback subject claim/), '');
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(server.issuers[0]?.revision).toBe(2));
    expect(server.writes[0]?.ifMatch).toContain('"1"');
    expect(server.issuers[0]).toMatchObject({
      fallback_subject_claim: null,
      proxy_header: 'cf-access-jwt-assertion',
      audiences: ['cc-lb'],
    });
  });

  test('keeps typed changes on top of a version saved elsewhere', async () => {
    const { user } = await open(PROVIDER);
    const form = await editProvider(user);
    await fill(user, form.getByLabelText(/^Name/), 'Mine');
    server.changeIssuerElsewhere({ audiences: ['cc-lb', 'theirs'] });
    await user.click(form.getByRole('button', { name: 'Save changes' }));

    await user.click(
      await form.findByRole('button', {
        name: 'Load latest and keep my changes',
      }),
    );
    expect(server.issuers[0]?.name).toBe('Google');
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    await waitFor(() => expect(server.issuers[0]?.name).toBe('Mine'));
    expect(server.issuers[0]?.audiences).toEqual(['cc-lb', 'theirs']);
  });

  test('names a field that both sides changed, and can drop mine', async () => {
    const { user } = await open(PROVIDER);
    const form = await editProvider(user);
    await fill(user, form.getByLabelText(/^Name/), 'Mine');
    server.changeIssuerElsewhere({ name: 'Theirs' });
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    expect(await form.findByText(/Both sides changed: Name/)).toBeDefined();
    await user.click(form.getByRole('button', { name: 'Discard mine' }));
    expect((form.getByLabelText(/^Name/) as HTMLInputElement).value).toBe(
      'Theirs',
    );
  });

  test('keeps the form when the latest version cannot be loaded', async () => {
    const { user } = await open(PROVIDER);
    const form = await editProvider(user);
    await fill(user, form.getByLabelText(/^Name/), 'Mine');
    server.changeIssuerElsewhere({ audiences: ['theirs'] });
    server.answer = (method, path) =>
      method === 'GET' && path === 'federation/issuers'
        ? { status: 503 }
        : undefined;
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    expect(
      await form.findByText(/latest version could not be loaded/),
    ).toBeDefined();
    expect((form.getByLabelText(/^Name/) as HTMLInputElement).value).toBe(
      'Mine',
    );

    server.answer = () => undefined;
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    expect(
      await form.findByRole('button', {
        name: 'Load latest and keep my changes',
      }),
    ).toBeDefined();
  });

  test('a refusal that is no conflict shows the reason of the server', async () => {
    server.answer = (method) =>
      method === 'PATCH'
        ? { status: 409, body: { message: 'name is already taken' } }
        : undefined;
    const { user } = await open(PROVIDER);
    const form = await editProvider(user);
    await fill(user, form.getByLabelText(/^Name/), 'Okta');
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    expect(await form.findByText('name is already taken')).toBeDefined();
    expect(form.queryByText(/changed while you edited it/)).toBeNull();
  });

  test('asks before unsaved changes are lost', async () => {
    const { user } = await open(PROVIDER);
    const form = await editProvider(user);
    await fill(user, form.getByLabelText(/^Name/), 'Mine');
    await user.keyboard('{Escape}');
    await user.click(await button('Keep editing'));
    expect((form.getByLabelText(/^Name/) as HTMLInputElement).value).toBe(
      'Mine',
    );
    await user.click(form.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(server.writes).toEqual([]);
  });

  test('has nothing to save before something changed', async () => {
    const { user } = await open(PROVIDER);
    const form = await editProvider(user);
    const save = form.getByRole('button', { name: 'Save changes' });
    expect(save.matches(':disabled, [aria-disabled=true]')).toBe(true);
  });

  test('asks before another issuer URL cuts off who is linked', async () => {
    server.identities = [identity()];
    const { user } = await open(PROVIDER);
    await screen.findByText('alice@example.com');
    const form = await editProvider(user);
    await fill(
      user,
      form.getByLabelText(/^Issuer URL/),
      'https://login.example.com',
    );
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    const question = within(
      await screen.findByRole('alertdialog', {
        name: 'Change the issuer URL of Google?',
      }),
    );
    expect(question.getByText(/^1 linked identity signed in/)).toBeDefined();
    await user.click(question.getByRole('button', { name: 'Cancel' }));
    expect(server.writes).toEqual([]);

    await user.click(form.getByRole('button', { name: 'Save changes' }));
    await user.click(await button('Change issuer URL'));
    await waitFor(() =>
      expect(server.issuers[0]?.issuer_url).toBe('https://login.example.com'),
    );
  });

  test('says at the field that a name is taken, without database words', async () => {
    server.answer = (method) =>
      method === 'PATCH'
        ? {
            status: 409,
            body: {
              message: 'UNIQUE constraint failed: federation_issuers_v1.name',
            },
          }
        : undefined;
    const { user } = await open(PROVIDER);
    const form = await editProvider(user);
    const name = form.getByLabelText(/^Name/);
    await fill(user, name, 'Okta');
    await user.click(form.getByRole('button', { name: 'Save changes' }));
    expect(await form.findByText('This name is taken')).toBeDefined();
    await waitFor(() => expect(document.activeElement).toBe(name));
    expect(form.queryByText(/UNIQUE/)).toBeNull();
    await fill(user, name, 'Okta EU');
    expect(form.queryByText('This name is taken')).toBeNull();
  });
});

describe('rules', () => {
  async function editRule(
    user: ReturnType<typeof userEvent.setup>,
    name: string,
  ) {
    await user.click(await button(`Edit rule ${name}`));
    return within(await openDialog());
  }

  test('saving without touching a list leaves that list to the server', async () => {
    server.issuers = [issuer()];
    server.rules = [
      rule({
        match_claims: {
          email_domain: 'example.com',
          groups_any: ['eng'],
          exact_claims: { hd: 'example.com' },
          allow_unverified_email: false,
        },
        jit_template: {
          name_prefix: 'eng',
          allowed_models: ['claude-sonnet-4-5'],
          allowed_upstreams: ['00000000-0000-4000-8000-000000000099'],
          default_limits: [
            { kind: 'requests', window_secs: 60, cap_micros: 120 },
          ],
        },
      }),
    ];
    const { user } = await open(PROVIDER);
    const form = await editRule(user, 'Engineering');
    await fill(user, form.getByLabelText(/^Rule name/), 'Renamed');
    await user.click(form.getByRole('button', { name: 'Save rule' }));
    await waitFor(() => expect(server.writes).toHaveLength(1));
    const body = server.writes[0]?.body as unknown as FederationRule;
    expect(body.name).toBe('Renamed');
    expect(body.match_claims.email_domain).toBe('example.com');
    expect(body.match_claims.groups_any).toBeUndefined();
    expect(body.match_claims.exact_claims).toBeUndefined();
    expect(body.jit_template?.allowed_models).toEqual(['claude-sonnet-4-5']);
    expect(body.jit_template?.allowed_upstreams).toBeUndefined();
    expect(body.jit_template?.default_limits).toBeUndefined();
  });

  test('a failed save shows beside the buttons, not above the form', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    server.answer = (method) =>
      method === 'PATCH'
        ? { status: 500, body: { message: 'the disk is full' } }
        : undefined;
    const { user } = await open(PROVIDER);
    const form = await editRule(user, 'Engineering');
    const name = form.getByLabelText(/^Rule name/);
    await fill(user, name, 'Renamed');
    await user.click(form.getByRole('button', { name: 'Save rule' }));
    const notice = (await form.findByText('the disk is full')).closest(
      '[data-toast-clear]',
    );
    expect(notice).not.toBeNull();
    expect(
      notice?.contains(form.getByRole('button', { name: 'Save rule' })),
    ).toBe(true);
  });

  test('focus follows the conditions that come and go', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    const { user } = await open(PROVIDER);
    const form = await editRule(user, 'Engineering');
    await user.click(form.getByRole('button', { name: 'Add condition' }));
    const added = form.getByRole('textbox', { name: 'Email address' });
    expect(document.activeElement).toBe(added);
    for (const name of ['Email address', 'Email domain']) {
      await user.click(
        form.getByRole('button', { name: `Remove condition: ${name}` }),
      );
    }
    expect(document.activeElement).toBe(
      form.getByRole('button', { name: 'Add condition' }),
    );
  });

  test('a group name with commas stays one group', async () => {
    const first = 'CN=Engineering,OU=Groups,DC=example,DC=com';
    const second = 'CN=Platform,OU=Teams,DC=example,DC=com';
    server.issuers = [issuer()];
    server.rules = [
      rule({
        match_claims: { groups_any: [first], allow_unverified_email: false },
      }),
    ];
    const { user } = await open(PROVIDER);
    const form = await editRule(user, 'Engineering');
    await fill(user, form.getByPlaceholderText('Add another'), second);
    await user.click(form.getByRole('button', { name: 'Add group' }));
    await user.click(form.getByRole('button', { name: 'Save rule' }));
    await waitFor(() => expect(server.writes).toHaveLength(1));
    expect(server.writes[0]?.body).toMatchObject({
      match_claims: { groups_any: [first, second] },
    });
  });

  test('changes who matches, upstreams and caps of an existing rule', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    const { user } = await open(PROVIDER);
    const form = await editRule(user, 'Engineering');
    await fill(user, form.getByPlaceholderText('example.com'), 'acme.com');
    await user.click(form.getByText('With'));
    await user.click(form.getByRole('checkbox', { name: 'anthropic-main' }));
    await user.click(form.getByRole('button', { name: 'Add cap' }));
    await user.click(form.getByRole('button', { name: 'Save rule' }));
    expect(await form.findByText('Enter a number')).toBeDefined();
    expect(server.writes).toEqual([]);
    await user.type(form.getByLabelText('At most'), '0');
    await user.click(form.getByRole('button', { name: 'Save rule' }));
    await user.click(await button('Save with a cap of 0'));
    await waitFor(() => expect(server.writes).toHaveLength(1));
    const body = server.writes[0]?.body as unknown as FederationRule;
    expect(body.match_claims.email_domain).toBe('acme.com');
    expect(body.jit_template?.allowed_upstreams).toEqual([UPSTREAM]);
    expect(body.jit_template?.default_limits).toHaveLength(1);
  });

  test('a new rule can name principals by the part before the @', async () => {
    server.issuers = [issuer()];
    const { user } = await open(
      '/federation?selectedId=fdis_1&dialog=add-rule',
    );
    const form = within(await openDialog());
    await fill(user, form.getByPlaceholderText('example.com'), 'acme.com');
    await user.click(form.getByLabelText('Name them by'));
    await user.click(
      await screen.findByRole('option', { name: 'Email name, before the @' }),
    );
    await user.click(form.getByRole('button', { name: 'Add rule' }));
    await waitFor(() => expect(server.rules).toHaveLength(1));
    expect(server.rules[0]).toMatchObject({
      issuer_id: 'fdis_1',
      name: 'acme.com',
      jit_template: { name_source: 'email_local' },
    });
  });

  test('the link to the rule form opens it once', async () => {
    server.issuers = [issuer()];
    const { router } = await open(
      '/federation?selectedId=fdis_1&dialog=add-rule',
    );
    await openDialog();
    await waitFor(() =>
      expect(router.state.location.search).not.toHaveProperty(
        'dialog',
        'add-rule',
      ),
    );
    expect(router.state.location.search).toMatchObject({
      selectedId: 'fdis_1',
    });
  });

  test('the fallback subject needs a shared principal and an exact subject', async () => {
    server.issuers = [issuer({ fallback_subject_claim: 'common_name' })];
    server.rules = [
      rule({
        name: 'service',
        match_claims: { sub_exact: 'svc-123.access' },
      }),
    ];
    const { user } = await open(PROVIDER);
    const form = await editRule(user, 'service');
    const fallback = form.getByRole('switch', {
      name: /Accept the fallback subject/,
    }) as HTMLInputElement;
    expect(fallback.disabled).toBe(true);
    await user.click(form.getByRole('radio', { name: 'One shared principal' }));
    await user.click(fallback);
    await user.click(form.getByRole('button', { name: 'Save rule' }));
    await waitFor(() =>
      expect(
        form
          .getByRole('combobox', { name: /^Principal/ })
          .getAttribute('aria-invalid'),
      ).toBe('true'),
    );
    expect(server.writes).toEqual([]);

    await user.click(form.getByRole('combobox', { name: /^Principal/ }));
    await user.click(await screen.findByRole('option', { name: /alice/ }));
    const subject = form.getByDisplayValue('svc-123.access');
    await user.clear(subject);
    await user.click(form.getByRole('button', { name: 'Save rule' }));
    expect(server.writes).toEqual([]);

    await fill(user, subject, 'svc-456.access');
    await user.click(form.getByRole('button', { name: 'Save rule' }));
    await waitFor(() => expect(server.writes).toHaveLength(1));
    expect(server.writes[0]?.body).toMatchObject({
      mapping_mode: 'explicit_principal',
      target_principal_id: ALICE,
      match_claims: {
        sub_exact: 'svc-456.access',
        allow_fallback_subject: true,
      },
    });
  });

  test('warns when a rule lets everyone in or repeats another one', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    const { user } = await open(
      '/federation?selectedId=fdis_1&dialog=add-rule',
    );
    const form = within(await openDialog());
    await fill(user, form.getByPlaceholderText('example.com'), 'example.com');
    expect(
      await form.findByText('“Engineering” has the same conditions'),
    ).toBeDefined();
    await user.click(form.getByRole('button', { name: /^Remove condition/ }));
    expect(await form.findByText('Everyone is let in')).toBeDefined();
  });

  test('tells failed upstreams from no upstreams in the rule form', async () => {
    let down = true;
    server.issuers = [issuer()];
    server.rules = [rule()];
    server.answer = (_, path) =>
      down && path === 'upstreams' ? { status: 503 } : undefined;
    const { user } = await open(PROVIDER);
    const form = await editRule(user, 'Engineering');
    await user.click(form.getByText('With'));
    expect(await form.findByText(/Could not load upstreams/)).toBeDefined();
    expect(form.queryByText(/No upstreams yet/)).toBeNull();
    down = false;
    await user.click(form.getByRole('button', { name: 'Retry' }));
    expect(
      await form.findByRole('checkbox', { name: 'anthropic-main' }),
    ).toBeDefined();
  });

  test('links the shared principal, but not one that was deleted', async () => {
    const shared = {
      mapping_mode: 'explicit_principal',
      jit_template: null,
    } as const;
    server.issuers = [issuer()];
    server.rules = [
      rule({ ...shared, target_principal_id: ALICE }),
      rule({
        ...shared,
        id: 'rule_2',
        name: 'orphan',
        target_principal_id: 'deleted-principal',
      }),
    ];
    await open(PROVIDER);
    const link = await screen.findByRole('link', { name: 'alice' });
    expect(link.getAttribute('href')).toBe(`/principals?selectedId=${ALICE}`);
    expect(await screen.findByText(/\(deleted principal\)/)).toBeDefined();
    expect(
      screen.queryByRole('link', { name: /deleted-principal/ }),
    ).toBeNull();
  });
});

describe('risky actions', () => {
  test('turns a provider off after a question, and Undo turns it on', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    const { user } = await open(PROVIDER);
    await user.click(
      await screen.findByRole('switch', { name: 'Sign-in through Google' }),
    );
    const question = within(await openDialog());
    expect(
      question.getByText(
        'Tokens already handed out keep working until they expire, within 15 minutes.',
      ),
    ).toBeDefined();
    expect(server.writes).toEqual([]);
    await user.click(question.getByRole('button', { name: 'Turn off Google' }));
    await waitFor(() => expect(server.issuers[0]?.enabled).toBe(false));
    await user.click(await button(/^Undo/));
    await waitFor(() => expect(server.issuers[0]?.enabled).toBe(true));
  });

  test('turns a provider or a rule on at once, with Undo', async () => {
    server.issuers = [issuer({ enabled: false })];
    server.rules = [rule({ enabled: false })];
    const { user } = await open(PROVIDER);
    for (const [name, records] of [
      ['Sign-in through Google', () => server.issuers],
      ['Rule Engineering', () => server.rules],
    ] as const) {
      const undo = name.startsWith('Sign')
        ? /Google is on/
        : /Engineering is on/;
      await user.click(await screen.findByRole('switch', { name }));
      await waitFor(() => expect(records()[0]?.enabled).toBe(true));
      expect(screen.queryByRole('alertdialog')).toBeNull();
      await user.click(await button(undo));
      await waitFor(() => expect(records()[0]?.enabled).toBe(false));
    }
  });

  test('after a provider is deleted, focus is on the page and Back skips it', async () => {
    server.issuers = [issuer(), issuer({ id: 'fdis_okta', name: 'Okta' })];
    const { router, user } = await open(PROVIDER);
    await user.click(await screen.findByRole('link', { name: /^Okta/ }));
    await user.click(await button(/^More actions for Okta/));
    await user.click(await screen.findByRole('menuitem', { name: /Delete/ }));
    await user.click(await button('Delete Okta'));
    await waitFor(() => expect(server.issuers).toHaveLength(1));
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('Federation'),
    );
    await act(async () => router.history.back());
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'fdis_1',
      }),
    );
  });

  test('after the last rule is deleted, focus is on adding one', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    const { user } = await open(PROVIDER);
    await user.click(await button('More actions for rule Engineering'));
    await user.click(
      await screen.findByRole('menuitem', { name: /Delete rule/ }),
    );
    await user.click(await button('Delete rule Engineering'));
    await screen.findByText('No rules yet');
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole('button', { name: 'Add rule' }),
      ),
    );
  });

  test('Back leaves only the question, and focus returns to its menu', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    const { router, user } = await open(PROVIDER);
    const menu = await button('More actions for rule Engineering');
    for (const leave of [
      () => user.keyboard('{Escape}'),
      () => act(async () => router.history.back()),
    ]) {
      await user.click(menu);
      await user.click(
        await screen.findByRole('menuitem', { name: /Delete rule/ }),
      );
      await openDialog();
      // The question adds its own entry just after it opens.
      await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
      await leave();
      await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(menu));
      expect(router.state.location.search).toMatchObject({
        selectedId: 'fdis_1',
      });
    }
    expect(server.writes).toEqual([]);
  });

  test('a provider with rules cannot be deleted, and says why', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    const { user } = await open(PROVIDER);
    await user.click(await button(/^More actions for Google/));
    const remove = await screen.findByRole('menuitem', { name: /Delete/ });
    expect(remove.textContent).toContain('Delete its 1 rule first');
    await user.click(remove);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(server.writes).toEqual([]);
  });

  test('a provider changed elsewhere is deleted only after asking again', async () => {
    server.issuers = [issuer()];
    const { router, user } = await open(PROVIDER);
    await user.click(await button(/^More actions for Google/));
    await user.click(await screen.findByRole('menuitem', { name: /Delete/ }));
    const question = within(await openDialog());
    server.changeIssuerElsewhere({ audiences: ['new'] });
    await user.click(question.getByRole('button', { name: 'Delete Google' }));
    expect(
      await question.findByText(/changed elsewhere while this was open/),
    ).toBeDefined();
    expect(server.issuers).toHaveLength(1);
    await user.click(question.getByRole('button', { name: 'Delete Google' }));
    await waitFor(() => expect(server.issuers).toEqual([]));
    await waitFor(() =>
      expect(router.state.location.search).not.toMatchObject({
        selectedId: 'fdis_1',
      }),
    );
  });

  test('deleting a rule offers to turn it off instead', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    const { user } = await open(PROVIDER);
    await user.click(await button('More actions for rule Engineering'));
    await user.click(
      await screen.findByRole('menuitem', { name: /Delete rule/ }),
    );
    await user.click(await button('Turn off instead'));
    await user.click(await button('Turn off Engineering'));
    await waitFor(() => expect(server.rules[0]?.enabled).toBe(false));
    expect(server.rules).toHaveLength(1);
  });

  test('unlinks an identity whose provider is gone', async () => {
    server.issuers = [issuer()];
    server.identities = [
      identity(),
      identity({
        id: 'feid_orphan',
        authority: 'https://deleted-idp.example.com',
        subject: 'sub-orphan',
        email_snapshot: 'old@example.com',
      }),
    ];
    const { user } = await open('/federation?selectedId=unmatched');
    await screen.findByText(/old@example\.com/);
    expect(screen.queryByText('alice@example.com')).toBeNull();
    await user.click(await button(/^More actions for/));
    await user.click(await screen.findByRole('menuitem', { name: /Unlink/ }));
    await user.click(await button('Unlink old@example.com'));
    await waitFor(() =>
      expect(server.writes).toMatchObject([
        { method: 'DELETE', path: 'federation/identities/feid_orphan' },
      ]),
    );
  });
});

describe('signing keys', () => {
  test('rotates, and retires only a key that no longer signs', async () => {
    const now = Math.floor(Date.now() / 1000);
    server.keys = [
      signingKey({}),
      signingKey({
        kid: 'fed-old',
        status: 'verify_only',
        rotated_at_unix_secs: now - 60,
      }),
    ];
    const { user } = await open('/federation?selectedId=signing-keys');
    const retire = await button('Retire key fed-old');
    expect(
      screen.queryByRole('button', { name: 'Retire key fed-active' }),
    ).toBeNull();
    await user.click(retire);
    const question = within(await openDialog());
    expect(
      question.getByText('Tokens it signed stop working at once.'),
    ).toBeDefined();
    await user.click(question.getByRole('button', { name: 'Retire key' }));
    await waitFor(() =>
      expect(server.writes[0]?.path).toBe(
        'federation/signing-keys/fed-old/retire',
      ),
    );
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    await user.click(await button('Rotate signing key'));
    const rotate = within(await openDialog());
    await user.click(
      rotate.getByRole('button', { name: 'Rotate signing key' }),
    );
    await waitFor(() =>
      expect(server.writes[1]?.path).toBe('federation/signing-keys/rotate'),
    );
  });

  test('says when retiring a key affects nobody any more', async () => {
    server.keys = [
      signingKey({
        kid: 'fed-old',
        status: 'verify_only',
        rotated_at_unix_secs: 1_700_000_000,
      }),
    ];
    const { user } = await open('/federation?selectedId=signing-keys');
    await user.click(await button('Retire key fed-old'));
    expect(
      await screen.findByText(/has already expired, so no client notices/),
    ).toBeDefined();
  });

  test('a failed key list offers a retry, not a new key', async () => {
    server.answer = (_, path) =>
      path === 'federation/signing-keys' ? { status: 503 } : undefined;
    await open('/federation?selectedId=signing-keys');
    expect(
      await screen.findByText('Could not load the signing keys'),
    ).toBeDefined();
    expect(await button('Retry')).toBeDefined();
    expect(screen.queryByRole('button', { name: /signing key$/ })).toBeNull();
  });
});

describe('permissions', () => {
  const READ = [
    'federation_issuers:read',
    'federation_rules:read',
    'federation_identities:read',
    'federation_signing_keys:read',
    'principals:read',
    'upstreams:read',
    'status:read',
  ];

  test('a role without any federation access sees only that', async () => {
    await open('/federation', ['status:read']);
    expect(await screen.findByText('Permission required')).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Add provider' })).toBeNull();
  });

  test('a read-only role sees everything and can change nothing', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    server.keys = [signingKey({})];
    const { user } = await open(PROVIDER, READ);
    const edit = (await button('Edit rule Engineering')) as HTMLButtonElement;
    expect(edit.disabled).toBe(true);
    for (const name of ['Sign-in through Google', 'Rule Engineering']) {
      const control = screen.getByRole('switch', { name }) as HTMLInputElement;
      expect(control.disabled).toBe(true);
    }
    await user.click(await button(/^More actions for Google/));
    for (const name of [/Edit settings/, /Delete/]) {
      const item = await screen.findByRole('menuitem', { name });
      expect(item.getAttribute('aria-disabled')).toBe('true');
      expect(item.textContent).toContain(
        'Your role cannot change identity providers',
      );
    }
  });

  test('a read-only role cannot open the rule form through a link', async () => {
    server.issuers = [issuer()];
    server.rules = [rule()];
    await open('/federation?selectedId=fdis_1&dialog=add-rule', READ);
    await button('Edit rule Engineering');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  test('a read-only role can still copy the setup, but not add here', async () => {
    const { user } = await open('/federation?tab=setup', READ);
    expect(await button('Copy setup prompt')).toBeDefined();
    await user.click(screen.getByRole('tab', { name: 'By hand' }));
    await user.click(await button(/^Google Workspace/));
    await user.click(await button('Continue'));
    await user.click(await screen.findByRole('tab', { name: 'Add it here' }));
    expect(
      await screen.findByText('Your role cannot add identity providers'),
    ).toBeDefined();
    expect(
      ((await button('Add Google Workspace')) as HTMLButtonElement).disabled,
    ).toBe(true);
  });
});
