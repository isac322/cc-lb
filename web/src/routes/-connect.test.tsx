import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type React from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import {
  ApiError,
  type FederationIssuer,
  type FederationRule,
} from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import * as queries from '../lib/queries';
import { createSdkUser, focusSdk } from '../lib/test-utils/ui-sdk';
import { Route } from './connect';

const routeMocks = vi.hoisted(() => ({
  navigate: vi.fn(),
  search: {} as Record<string, string | undefined>,
}));

vi.mock('@tanstack/react-router', async () => {
  const actual = await vi.importActual<Record<string, unknown>>(
    '@tanstack/react-router',
  );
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
      search?: Record<string, string | undefined>;
      [key: string]: unknown;
    }) => {
      const params = new URLSearchParams(
        Object.entries(search ?? {}).filter(
          (entry): entry is [string, string] => entry[1] !== undefined,
        ),
      ).toString();
      return (
        <a href={`${to ?? '#'}${params ? `?${params}` : ''}`} {...rest}>
          {children}
        </a>
      );
    },
    useNavigate: () => routeMocks.navigate,
  };
});

vi.mock('../lib/queries', async () => {
  const actual = await vi.importActual<typeof queries>('../lib/queries');
  return {
    ...actual,
    useFederationIssuers: vi.fn(),
    useFederationRules: vi.fn(),
    usePrincipals: vi.fn(),
    useStatus: vi.fn(),
  };
});

const queryClient = new QueryClient({
  defaultOptions: { queries: { retry: false } },
});

const ConnectComponent = Route.options.component as React.ComponentType;

const ISSUER: FederationIssuer = {
  id: 'fdis_1',
  name: 'google-corp',
  issuer_url: 'https://accounts.google.com',
  jwks_uri: null,
  inline_jwks: null,
  audiences: ['client-123.apps.googleusercontent.com'],
  enabled: true,
  seeded_by_config: false,
  revision: 1,
  created_at_unix_secs: 1700000000,
  updated_at_unix_secs: 1700000000,
};

const RULE: FederationRule = {
  id: 'fdrl_1',
  issuer_id: 'fdis_1',
  name: 'eng-jit',
  match_claims: { email_domain: 'company.com' },
  mapping_mode: 'jit_human',
  target_principal_id: null,
  jit_template: {
    name_prefix: 'fed-',
    allowed_models: [],
    allowed_upstreams: [],
    default_limits: [],
  },
  token_ttl_secs: 900,
  enabled: true,
  seeded_by_config: false,
  revision: 1,
  created_at_unix_secs: 1700000000,
  updated_at_unix_secs: 1700000000,
};

const RETIRED_ISSUER: FederationIssuer = {
  ...ISSUER,
  id: 'fdis_retired',
  name: 'retired-okta',
  issuer_url: 'https://retired.okta.example',
  enabled: false,
};

const GITHUB_ISSUER: FederationIssuer = {
  ...ISSUER,
  id: 'fdis_github',
  name: 'github-ci',
  issuer_url: 'https://token.actions.githubusercontent.com',
};

const GITHUB_RULE: FederationRule = {
  ...RULE,
  id: 'fdrl_github',
  issuer_id: 'fdis_github',
  name: 'ci-deploy',
};

// Cloudflare Access without a proxy header: each client runs `cloudflared`.
const ACCESS_ISSUER: FederationIssuer = {
  ...ISSUER,
  id: 'fdis_access',
  name: 'cloudflare-warp',
  issuer_url: 'https://acme.cloudflareaccess.com',
};

const ACCESS_RULE: FederationRule = {
  ...RULE,
  id: 'fdrl_access',
  issuer_id: 'fdis_access',
};

const refetchIssuers = vi.fn();
const refetchRules = vi.fn();

function loaded(data: unknown) {
  return {
    data,
    isPending: false,
    isLoading: false,
    isError: false,
    error: null,
  };
}
const LOADING = {
  data: undefined,
  isPending: true,
  isLoading: true,
  isError: false,
  error: null,
};
function failed(error: Error) {
  return {
    data: undefined,
    isPending: false,
    isLoading: false,
    isError: true,
    error,
  };
}

function mockIssuers(result: object) {
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    refetch: refetchIssuers,
    ...result,
  } as never);
}
function mockRules(result: object) {
  vi.mocked(queries.useFederationRules).mockReturnValue({
    refetch: refetchRules,
    ...result,
  } as never);
}
function mockFederation(issuers: FederationIssuer[], rules: FederationRule[]) {
  mockIssuers(loaded({ issuers }));
  mockRules(loaded({ rules }));
}
function mockStatus(status: object) {
  vi.mocked(queries.useStatus).mockReturnValue(
    loaded({ uptime_secs: 120, ...status }) as never,
  );
}
function mockPrincipals(principals: object[]) {
  vi.mocked(queries.usePrincipals).mockReturnValue(
    loaded({ principals }) as never,
  );
}

/** Without `permissions` the console runs without role checks. */
function page(permissions?: string[]) {
  const content = (
    <QueryClientProvider client={queryClient}>
      <ConnectComponent />
    </QueryClientProvider>
  );
  return permissions ? (
    <AuthSessionProvider
      session={{
        authority: 'issuer',
        subject: 'reader',
        kind: 'human',
        provider_id: 'access',
        auth_mode: 'external',
        mode: 'enforce',
        permissions,
        email: null,
        display_name: null,
        expires_at_unix_secs: null,
        catalog_epoch: 1,
        actor_id: 'reader-id',
        actor_etag: 1,
        settings_etag: 1,
      }}
      refreshSession={async () => {}}
    >
      {content}
    </AuthSessionProvider>
  ) : (
    content
  );
}

function renderConnect(permissions?: string[]) {
  Object.assign(Route, { useSearch: () => routeMocks.search });
  return render(page(permissions));
}

const writeText = vi.fn();

function installClipboard() {
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: { writeText },
  });
}

/** user-event puts its own clipboard in place, so ours goes back after it. */
function createUser() {
  const user = createSdkUser();
  installClipboard();
  return user;
}

function button(name: string | RegExp) {
  return screen.getByRole('button', { name });
}

/** Presses the button and returns what reached the clipboard. */
async function copied(name: string | RegExp): Promise<string> {
  writeText.mockClear();
  fireEvent.click(button(name));
  await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
  return writeText.mock.calls[0]![0] as string;
}

function openOption(name: string) {
  if (!screen.queryByRole('button', { name })) {
    fireEvent.click(button('Options and details'));
  }
  fireEvent.click(button(name));
}

async function choose(
  user: ReturnType<typeof createSdkUser>,
  select: string,
  option: string,
) {
  await user.click(screen.getByRole('combobox', { name: select }));
  await user.click(await screen.findByRole('option', { name: option }));
}

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  routeMocks.search = {};
  writeText.mockResolvedValue(undefined);
  installClipboard();
  mockFederation([], []);
  mockPrincipals([{ id: 'p_1', name: 'default', enabled: true }]);
  mockStatus({});
});

afterEach(() => {
  cleanup();
  localStorage.clear();
});

test('without federation it sets up a proxy key, and federated sign-in names the missing step', async () => {
  const user = createUser();
  renderConnect();

  const prompt = await copied('Copy setup for Claude Code');
  expect(prompt).toContain('.config/cc-lb/proxy-key');
  expect(prompt).not.toContain('cc-lb-auth');

  openOption('Sign-in and address');
  const federated = screen.getByRole('radio', { name: 'Federated sign-in' });
  const key = screen.getByRole('radio', { name: 'Proxy key' });
  expect(key.getAttribute('aria-checked')).toBe('true');
  focusSdk(key);
  await user.keyboard('{ArrowLeft}');
  expect(document.activeElement).toBe(federated);
  expect(screen.getByText('Federated sign-in is not set up yet')).toBeDefined();
  expect(
    screen
      .getByRole('link', { name: 'Set up federated sign-in' })
      .getAttribute('href'),
  ).toBe('/federation');
  expect(screen.queryByRole('button', { name: /^Copy setup/ })).toBeNull();
});

test('sets up federated sign-in when an enabled provider has an enabled rule', async () => {
  const unmapped = {
    ...ISSUER,
    id: 'fdis_no_rule',
    name: 'unmapped-issuer',
    issuer_url: 'https://unmapped.example',
  };
  mockFederation([RETIRED_ISSUER, unmapped, ISSUER], [RULE]);
  renderConnect();

  const prompt = await copied('Copy setup for Claude Code');
  expect(prompt).toContain('google-corp');
  expect(prompt).toContain('single most specific matching rule');
  expect(prompt).not.toContain('federation_rule_id');
  expect(prompt).not.toContain('retired-okta');
  expect(prompt).not.toContain('unmapped-issuer');
});

test('offers nothing to copy until the rules are read, then picks the provider that has one', async () => {
  const unmapped = {
    ...ISSUER,
    id: 'fdis_no_rule',
    name: 'unmapped-issuer',
    issuer_url: 'https://unmapped.example',
  };
  mockIssuers(loaded({ issuers: [unmapped, ISSUER] }));
  mockRules(LOADING);
  const view = renderConnect();
  expect(screen.queryByRole('button', { name: /^Copy setup/ })).toBeNull();

  mockRules(loaded({ rules: [RULE] }));
  view.rerender(page());
  const prompt = await copied('Copy setup for Claude Code');
  expect(prompt).toContain('google-corp');
  expect(prompt).not.toContain('unmapped-issuer');
});

test('warns before copying that existing keys are removed', () => {
  renderConnect();
  const describedBy = button('Copy setup for Claude Code').getAttribute(
    'aria-describedby',
  );
  expect(document.getElementById(describedBy!)?.textContent).toBe(
    'Removes ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN.',
  );
});

test('the public proxy URL takes LAN http for a proxy key, needs https for federated sign-in, and resets', async () => {
  const { sdk } = createUser();
  mockFederation([ISSUER], [RULE]);
  mockStatus({ public_proxy_url: 'https://proxy.example.com' });
  renderConnect();

  openOption('Sign-in and address');
  const url = screen.getByLabelText('Public proxy URL');
  fireEvent.change(url, { target: { value: 'http://192.168.1.50:8080' } });
  fireEvent.blur(url);

  expect(screen.getByText('Fix invalid input before copying')).toBeDefined();
  expect(
    screen.getAllByText(/Federated sign-in needs https:\/\//).length,
  ).toBeGreaterThan(0);
  expect(screen.queryByRole('button', { name: /^Copy setup/ })).toBeNull();
  fireEvent.click(button('Go to the field'));
  expect(document.activeElement).toBe(url);

  fireEvent.click(screen.getByRole('radio', { name: 'Proxy key' }));
  expect(screen.queryByText('Fix invalid input before copying')).toBeNull();
  expect(await copied('Copy setup for Claude Code')).toContain(
    'http://192.168.1.50:8080/anthropic',
  );
  openOption('Addresses for other tools');
  expect(screen.getByText('http://192.168.1.50:8080/anthropic')).toBeDefined();

  const [auth] = await sdk.query({
    kind: 'radio',
    text: 'Authentication method',
  });
  expect(auth).toMatchObject({
    value: 'static',
    actions: expect.arrayContaining(['setValue']),
  });
  await sdk.act([{ ref: auth!.ref, action: 'setValue', args: ['federation'] }]);
  expect(screen.getByText('Fix invalid input before copying')).toBeDefined();

  fireEvent.click(button('Reset to https://proxy.example.com'));
  expect(await copied('Copy setup for Claude Code')).toContain(
    'https://proxy.example.com/anthropic',
  );
  expect(screen.queryByText('http://192.168.1.50:8080/anthropic')).toBeNull();
});

test('leaving the public proxy URL empty returns to the server address, and Escape undoes typing', () => {
  mockStatus({ public_proxy_url: 'https://proxy.example.com' });
  renderConnect();
  openOption('Sign-in and address');
  const url = screen.getByLabelText<HTMLInputElement>('Public proxy URL');

  fireEvent.focus(url);
  fireEvent.change(url, { target: { value: 'https://typo' } });
  fireEvent.keyDown(url, { key: 'Escape' });
  expect(url.value).toBe('https://proxy.example.com');

  fireEvent.change(url, { target: { value: '' } });
  fireEvent.keyDown(url, { key: 'Enter' });
  expect(url.value).toBe('https://proxy.example.com');
});

test('a changed address stays visible while the options are closed', () => {
  renderConnect();
  openOption('Sign-in and address');
  const url = screen.getByLabelText('Public proxy URL');
  fireEvent.change(url, { target: { value: 'https://other.example.com' } });
  fireEvent.blur(url);
  fireEvent.click(button('Options and details'));
  expect(screen.getByText(/^Changed:/).textContent).toContain(
    'https://other.example.com',
  );
});

test('arrow keys choose the tool, which goes into the link, the copied text and the steps by hand', async () => {
  const user = createUser();
  renderConnect();

  focusSdk(screen.getByRole('radio', { name: 'Claude Code' }));
  await user.keyboard('{ArrowRight}');
  expect(document.activeElement).toBe(
    screen.getByRole('radio', { name: 'Codex CLI' }),
  );
  const [target] = routeMocks.navigate.mock.lastCall!;
  expect(target).toMatchObject({ replace: true, resetScroll: false });
  expect(target.search({ auth: 'static' })).toEqual({
    auth: 'static',
    tool: 'codex',
  });
  expect(screen.queryByRole('button', { name: /Claude Code/ })).toBeNull();
  expect(await copied('Copy setup for Codex CLI')).toContain(
    '/openai/backend-api/codex',
  );

  openOption('Set it up by hand');
  expect(await copied(/^Copy step 1/)).toContain('Paste cc-lb proxy key');
  expect(await copied(/^Copy step 2/)).toContain('model_provider = "cclb"');
});

test('opens on the tool used last, unless the link names one', () => {
  const first = renderConnect();
  fireEvent.click(screen.getByRole('radio', { name: 'OpenCode' }));
  first.unmount();

  const second = renderConnect();
  expect(button('Copy setup for OpenCode')).toBeDefined();
  second.unmount();

  routeMocks.search = { tool: 'gemini' };
  const linked = renderConnect();
  expect(button('Copy setup for Gemini CLI')).toBeDefined();
  linked.unmount();

  routeMocks.search = {};
  renderConnect();
  expect(button('Copy setup for OpenCode')).toBeDefined();
});

test('SDK or curl copies the chosen language', async () => {
  routeMocks.search = { tool: 'sdk' };
  renderConnect();
  expect(await copied('Copy example code')).toContain('import');
  fireEvent.click(screen.getByRole('radio', { name: 'curl' }));
  expect(await copied(/^(Copy example code|Copied)$/)).toMatch(/\bcurl /);
});

test('the text for someone else has no link to this console', async () => {
  renderConnect();
  expect(await copied('Copy setup for Claude Code')).toContain(
    window.location.origin,
  );
  openOption('Sign-in and address');
  const url = screen.getByLabelText('Public proxy URL');
  fireEvent.change(url, { target: { value: 'https://proxy.example.com' } });
  fireEvent.blur(url);
  openOption('For someone else');
  fireEvent.click(
    screen.getByRole('switch', { name: 'Write it for someone else' }),
  );
  const text = await copied(/^(Copy setup for Claude Code|Copied)$/);
  expect(text).toContain('https://proxy.example.com/anthropic');
  expect(text).not.toContain(window.location.origin);
  expect(
    screen.getByText('Send them this text, and the key separately.'),
  ).toBeDefined();
});

test('warns when the text for someone else points at this machine', () => {
  mockStatus({ public_proxy_url: 'http://127.0.0.1:8080' });
  renderConnect();
  expect(screen.queryByText(/only works on this machine/)).toBeNull();
  openOption('For someone else');
  fireEvent.click(
    screen.getByRole('switch', { name: 'Write it for someone else' }),
  );
  expect(
    screen.getByText('http://127.0.0.1:8080 only works on this machine.'),
  ).toBeDefined();
});

test('shows the full text when the clipboard is blocked', async () => {
  writeText.mockRejectedValue(new Error('blocked'));
  renderConnect();
  fireEvent.click(button('Copy setup for Claude Code'));
  expect(await screen.findByText('Claude Code prompt')).toBeDefined();
  expect(button('Copy setup for Claude Code')).toBeDefined();
});

test('lists only enabled providers and rules, and drops a choice that gets turned off', async () => {
  const user = createUser();
  const { sdk } = user;
  const second = {
    ...ISSUER,
    id: 'fdis_second',
    name: 'second-idp',
    issuer_url: 'https://second.example',
  };
  const secondRule = {
    ...RULE,
    id: 'fdrl_second',
    issuer_id: 'fdis_second',
    name: 'second-rule',
  };
  const offRule = { ...RULE, id: 'fdrl_off', name: 'eng-off', enabled: false };
  mockFederation([RETIRED_ISSUER, ISSUER, second], [offRule, RULE, secondRule]);
  const view = renderConnect();

  openOption('Sign-in and address');
  await user.click(button('Advanced options'));
  const [mapping] = await sdk.query({ kind: 'select', text: 'Mapping rule' });
  expect(mapping?.actions).toContain('setOpen');
  await sdk.act([{ ref: mapping!.ref, action: 'setOpen', args: [true] }]);
  await screen.findByRole('option', { name: 'eng-jit' });
  expect(screen.queryByRole('option', { name: /eng-off/ })).toBeNull();
  await sdk.act([{ ref: mapping!.ref, action: 'setOpen', args: [false] }]);

  await user.click(screen.getByRole('combobox', { name: 'Federation issuer' }));
  await screen.findByRole('option', { name: 'google-corp' });
  expect(screen.queryByRole('option', { name: 'retired-okta' })).toBeNull();
  await user.click(await screen.findByRole('option', { name: 'second-idp' }));

  const [secondMapping] = await sdk.query({
    kind: 'select',
    text: 'Mapping rule',
  });
  expect(secondMapping).toMatchObject({
    open: false,
    value: '',
    items: [
      { value: '', label: 'Picked by the server' },
      { value: 'fdrl_second', label: 'second-rule' },
    ],
  });
  await sdk.act([
    { ref: secondMapping!.ref, action: 'setValue', args: ['fdrl_second'] },
  ]);
  const before = await copied('Copy setup for Claude Code');
  expect(before).toContain('second-idp');
  expect(before).toContain('fdrl_second');

  mockFederation(
    [RETIRED_ISSUER, ISSUER, { ...second, enabled: false }],
    [offRule, RULE, { ...secondRule, enabled: false }],
  );
  view.rerender(page());
  const after = await copied('Copy setup for Claude Code');
  expect(after).toContain('google-corp');
  expect(after).toContain('single most specific matching rule');
  expect(after).not.toContain('second-idp');
  expect(after).not.toContain('fdrl_second');
});

test('an access proxy that signs people in needs no helper, rule or principal', async () => {
  const user = createUser();
  const proxied = {
    ...ACCESS_ISSUER,
    proxy_header: 'cf-access-jwt-assertion',
  };
  mockFederation([proxied], [ACCESS_RULE]);
  mockPrincipals([]);
  renderConnect();

  const prompt = await copied('Copy setup for Claude Code');
  expect(prompt).toContain('cf-access-jwt-assertion');
  expect(prompt).not.toContain('cc-lb-auth token');

  openOption('Sign-in and address');
  await user.click(button('Advanced options'));
  expect(
    screen.getByDisplayValue<HTMLInputElement>('cf-access-jwt-assertion')
      .readOnly,
  ).toBe(true);
  expect(screen.queryByRole('combobox', { name: 'Mapping rule' })).toBeNull();
  expect(screen.queryByLabelText('Profile name')).toBeNull();
});

test('a provider without a rule blocks copying, offers to add one, and has no access-proxy sign-in', async () => {
  const user = createUser();
  const proxied = {
    ...ACCESS_ISSUER,
    proxy_header: 'cf-access-jwt-assertion',
  };
  mockFederation([proxied, ISSUER], [RULE]);
  renderConnect();
  openOption('Sign-in and address');
  await choose(user, 'Federation issuer', 'cloudflare-warp');

  expect(
    screen.getByText('cloudflare-warp has no rule turned on'),
  ).toBeDefined();
  expect(
    screen
      .getByRole('link', { name: 'Add a rule for cloudflare-warp' })
      .getAttribute('href'),
  ).toBe('/federation?selectedId=fdis_access&dialog=add-rule');
  expect(screen.queryByRole('button', { name: /^Copy setup/ })).toBeNull();
  await user.click(
    screen.getByRole('combobox', { name: 'Federation auth mode' }),
  );
  await screen.findByRole('option', { name: 'In the browser (OIDC)' });
  expect(
    screen.queryByRole('option', { name: /Through an access proxy/ }),
  ).toBeNull();
});

test('a provider for workloads is never chosen for a person, only by hand', async () => {
  const user = createUser();
  mockFederation([GITHUB_ISSUER, ISSUER], [GITHUB_RULE, RULE]);
  const both = renderConnect();
  expect(await copied('Copy setup for Claude Code')).toContain('google-corp');
  both.unmount();

  mockFederation([GITHUB_ISSUER], [GITHUB_RULE]);
  const only = renderConnect();
  expect(await copied('Copy setup for Claude Code')).toContain(
    '.config/cc-lb/proxy-key',
  );
  only.unmount();

  routeMocks.search = { auth: 'federation' };
  renderConnect();
  expect(button('Continue with a proxy key')).toBeDefined();
  expect(screen.queryByRole('button', { name: /^Copy setup/ })).toBeNull();
  openOption('Sign-in and address');
  await choose(user, 'Federation issuer', 'github-ci');
  const prompt = await copied('Copy setup for Claude Code');
  expect(prompt).toContain('github-ci');
  expect(prompt).toContain('/var/run/secrets/oidc/token');
});

test('asks for the Cloudflare Access application before copying, and remembers it', async () => {
  mockFederation([ACCESS_ISSUER], [ACCESS_RULE]);
  mockStatus({ public_proxy_url: 'https://proxy.example.com' });
  const first = renderConnect();
  const field = screen.getByLabelText<HTMLInputElement>(
    'Address of your Access application',
  );

  fireEvent.click(button('Copy setup for Claude Code'));
  expect(writeText).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(field);

  for (const [bad, reason] of [
    ['https://acme.cloudflareaccess.com', /address of your Cloudflare team/],
    ['http://login.example.com', /must start with https/],
  ] as const) {
    fireEvent.change(field, { target: { value: bad } });
    fireEvent.blur(field);
    expect(screen.getByText(reason)).toBeDefined();
    fireEvent.click(button('Copy setup for Claude Code'));
    expect(writeText).not.toHaveBeenCalled();
  }

  fireEvent.change(field, { target: { value: 'https://login.example.com' } });
  fireEvent.blur(field);
  expect(await copied('Copy setup for Claude Code')).toContain(
    '-app=https://login.example.com',
  );
  first.unmount();

  renderConnect();
  expect(await copied('Copy setup for Claude Code')).toContain(
    '-app=https://login.example.com',
  );
});

test('a link can name the provider and its Access application', async () => {
  const validate = Route.options.validateSearch as (
    search: Record<string, unknown>,
  ) => Record<string, string | undefined>;
  expect(
    validate({
      auth: 'nonsense',
      tool: 'emacs',
      accessApp: 'http://login.example.com',
    }),
  ).toEqual({
    auth: undefined,
    tool: undefined,
    issuer: undefined,
    accessApp: undefined,
  });

  mockFederation([ISSUER, ACCESS_ISSUER], [RULE, ACCESS_RULE]);
  routeMocks.search = validate({
    auth: 'federation',
    issuer: 'fdis_access',
    accessApp: 'https://login.example.com',
  });
  renderConnect();
  const prompt = await copied('Copy setup for Claude Code');
  expect(prompt).toContain('cloudflare-warp');
  expect(prompt).toContain('-app=https://login.example.com');
});

test('uses the public proxy URL of the server', async () => {
  mockStatus({ public_proxy_url: 'https://proxy.example.com/' });
  renderConnect();
  expect(await copied('Copy setup for Claude Code')).toContain(
    'https://proxy.example.com/anthropic',
  );
});

test('says to check the address when the server value cannot be read', () => {
  vi.mocked(queries.useStatus).mockReturnValue(
    failed(new Error('forbidden')) as never,
  );
  renderConnect();
  expect(
    screen.getByText(`Check ${window.location.origin} with your cc-lb admin.`),
  ).toBeDefined();
});

test('defaults to federated sign-in and refuses a proxy key when keys are turned off', () => {
  mockStatus({ proxy_keys_disabled: true });
  const view = renderConnect();
  expect(screen.getByText('Federated sign-in is not set up yet')).toBeDefined();
  expect(
    screen.queryByRole('button', { name: 'Use a proxy key instead' }),
  ).toBeNull();
  view.unmount();

  mockFederation([ISSUER], [RULE]);
  renderConnect();
  openOption('Sign-in and address');
  fireEvent.click(screen.getByRole('radio', { name: 'Proxy key' }));
  expect(screen.getByText('Proxy keys are turned off')).toBeDefined();
  expect(screen.queryByRole('button', { name: /^Copy setup/ })).toBeNull();
  fireEvent.click(button('Use federated sign-in'));
  expect(button('Copy setup for Claude Code')).toBeDefined();
});

test('a proxy key needs a principal that is turned on', () => {
  mockPrincipals([]);
  const none = renderConnect();
  expect(
    screen.getByRole('link', { name: 'Add a principal' }).getAttribute('href'),
  ).toBe('/principals?action=new');
  expect(screen.queryByRole('button', { name: /^Copy setup/ })).toBeNull();
  none.unmount();

  mockPrincipals([{ id: 'p_1', name: 'default', enabled: false }]);
  renderConnect();
  expect(screen.getByText('Every principal is turned off')).toBeDefined();
  expect(
    screen.getByRole('link', { name: 'Open principals' }).getAttribute('href'),
  ).toBe('/principals');
});

test('issuing a key needs the permission', () => {
  const reader = renderConnect(['principals:read']);
  openOption('Proxy key');
  fireEvent.click(screen.getByRole('radio', { name: 'Issue a key' }));
  expect(button('Copy the request')).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Issue key' })).toBeNull();
  reader.unmount();

  renderConnect(['principals:read', 'principal_keys:issue']);
  openOption('Proxy key');
  fireEvent.click(screen.getByRole('radio', { name: 'Issue a key' }));
  expect(button('Issue key')).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Copy the request' })).toBeNull();
});

test('a reader who may not set up federation gets a request to send instead', async () => {
  routeMocks.search = { auth: 'federation' };
  renderConnect(['federation_issuers:read', 'federation_rules:read']);
  expect(
    screen.queryByRole('link', { name: 'Set up federated sign-in' }),
  ).toBeNull();
  expect(await copied('Copy the request')).toContain(
    'set up federated sign-in on cc-lb',
  );
});

test('a reader who may not see the providers is told to ask, not that none exist', async () => {
  const denied = new ApiError(403, 'forbidden', null, 'forbidden');
  mockIssuers(failed(denied));
  mockRules(failed(denied));
  renderConnect();
  expect(screen.queryByText('Federated sign-in is not set up yet')).toBeNull();
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  expect(await copied('Copy the request')).toContain('Claude Code');
});

test('loading is not shown as unconfigured; a failed read offers Retry and a proxy key', () => {
  routeMocks.search = { auth: 'federation' };
  mockIssuers(LOADING);
  mockRules(LOADING);
  const { unmount } = renderConnect();
  expect(screen.getByText('Loading sign-in settings')).toBeDefined();
  expect(screen.queryByText('Federated sign-in is not set up yet')).toBeNull();
  unmount();

  mockIssuers(failed(new Error('boom')));
  mockRules(loaded({ rules: [] }));
  renderConnect();
  expect(screen.queryByText('Federated sign-in is not set up yet')).toBeNull();
  const notice = screen
    .getByText('Sign-in settings could not be loaded')
    .closest<HTMLElement>('[role="alert"], [role="status"]')!;
  fireEvent.click(within(notice).getByRole('button', { name: 'Retry' }));
  expect(refetchIssuers).toHaveBeenCalledTimes(1);
  expect(refetchRules).toHaveBeenCalledTimes(1);

  fireEvent.click(
    within(notice).getByRole('button', { name: 'Use a proxy key instead' }),
  );
  expect(document.activeElement).toBe(button('Copy setup for Claude Code'));
});
