import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import type React from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { FederationIssuer, FederationRule } from '../lib/api';
import * as queries from '../lib/queries';
import { createSdkUser, focusSdk } from '../lib/test-utils/ui-sdk';
import { Route } from './connect';

const routeMocks = vi.hoisted(() => ({
  navigate: vi.fn(),
  search: {} as { auth?: 'federation' | 'static'; tool?: string },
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
      ...rest
    }: {
      children: React.ReactNode;
      to?: string;
      [key: string]: unknown;
    }) => (
      <a href={typeof to === 'string' ? to : '#'} {...rest}>
        {children}
      </a>
    ),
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

function renderConnect() {
  Object.assign(Route, { useSearch: () => routeMocks.search });
  return render(
    <QueryClientProvider client={queryClient}>
      <ConnectComponent />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  routeMocks.search = {};
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: {
      writeText: vi.fn().mockResolvedValue(undefined),
    },
  });
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: { principals: [{ id: 'p_1', name: 'default' }] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useStatus).mockReturnValue({
    data: { uptime_secs: 120 },
    isPending: false,
    isLoading: false,
  } as never);
});

afterEach(() => {
  cleanup();
});

test('defaults to Static when no enabled issuer+rule pair exists and warns on Federation tab', async () => {
  const user = createSdkUser();
  renderConnect();

  const fedTab = screen.getByRole('radio', { name: 'Federation' });
  const staticTab = screen.getByRole('radio', { name: 'Static proxy key' });
  expect(staticTab.getAttribute('aria-checked')).toBe('true');
  expect(fedTab.getAttribute('aria-checked')).toBe('false');
  expect(screen.getByText('Claude Code prompt')).toBeDefined();

  focusSdk(staticTab);
  await user.keyboard('{ArrowLeft}');
  expect(document.activeElement).toBe(fedTab);
  expect(screen.getByText('Federation is not configured yet')).toBeDefined();
  expect(
    screen
      .getByRole('link', { name: /Configure Federation/ })
      .getAttribute('href'),
  ).toBe('/federation');
});

test('defaults to Federation when a working enabled issuer and rule exist', () => {
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [ISSUER] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [RULE] },
    isPending: false,
    isLoading: false,
  } as never);

  renderConnect();

  const fedTab = screen.getByRole('radio', { name: 'Federation' });
  expect(fedTab.getAttribute('aria-checked')).toBe('true');
  expect(screen.queryByText('Federation is not configured yet')).toBeNull();
  expect(screen.getByText('Federation Issuer')).toBeDefined();
});

test('supports inline Proxy Origin editing: allows LAN HTTP in Static mode, enforces HTTPS/loopback in Federation mode, and resets cleanly', async () => {
  const { sdk } = createSdkUser();
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [ISSUER] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [RULE] },
    isPending: false,
    isLoading: false,
  } as never);

  renderConnect();

  const inline = screen.getByTestId('connect-proxy-origin-inline');
  fireEvent.click(within(inline).getByRole('button', { name: 'Change' }));
  const urlInput = within(inline).getByLabelText(
    'Proxy origin URL',
  ) as HTMLInputElement;
  fireEvent.change(urlInput, { target: { value: 'http://192.168.1.50:8080' } });
  fireEvent.click(within(inline).getByRole('button', { name: 'Done' }));

  // Federation rejects non-loopback plain HTTP.
  expect(screen.getByText('Fix invalid input before copying')).toBeDefined();
  expect(
    screen.getByText(/Federation \(cc-lb-auth\) requires https:\/\//),
  ).toBeDefined();

  // Static accepts LAN HTTP IP and reflects it in endpoints & prompt.
  fireEvent.click(screen.getByRole('radio', { name: 'Static proxy key' }));
  expect(screen.queryByText('Fix invalid input before copying')).toBeNull();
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

  // Reset restores browser default origin.
  fireEvent.click(within(inline).getByRole('button', { name: 'Reset' }));
  expect(screen.queryByText('http://192.168.1.50:8080/anthropic')).toBeNull();
});

test('opens the Muse Code setup from the tool search param', () => {
  routeMocks.search = { tool: 'muse' };
  renderConnect();
  const panel = screen
    .getByText('Muse Code prompt')
    .closest('[role="tabpanel"]');
  expect(panel?.textContent).toContain('"auth": "command"');
  expect(panel?.textContent).toContain('/muse/v1');
});
test('switches client tool tabs and Agent prompt vs Manual snippets', async () => {
  const user = createSdkUser();
  const { sdk } = user;
  renderConnect();

  expect(screen.getByText('Claude Code prompt')).toBeDefined();
  focusSdk(screen.getByRole('tab', { name: 'Claude Code' }));
  await user.keyboard('{ArrowRight}');
  expect(document.activeElement).toBe(
    screen.getByRole('tab', { name: 'Codex CLI' }),
  );
  const promptTitle = screen.getByText('Codex CLI prompt');
  const promptPanel = promptTitle.closest('[role="tabpanel"]');
  expect(promptPanel?.textContent).toContain('/openai/backend-api/codex');
  expect(screen.queryByText('Claude Code prompt')).toBeNull();
  expect(routeMocks.navigate).toHaveBeenCalledWith(
    expect.objectContaining({ replace: true, resetScroll: false }),
  );

  const [format] = await sdk.query({
    kind: 'radio',
    text: 'Setup output format',
  });
  expect(format?.actions).toContain('setValue');
  await sdk.act([{ ref: format!.ref, action: 'setValue', args: ['manual'] }]);
  expect(screen.getByText(/Store proxy key safely/)).toBeDefined();
  expect(screen.getByText(/2\. ~\/\.codex\/config\.toml/)).toBeDefined();
  expect(screen.queryByText('Codex CLI prompt')).toBeNull();
});

test('selects an enabled issuer with an active rule while keeping auto-matched rule by default', () => {
  const disabledIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_disabled',
    name: 'retired-okta',
    issuer_url: 'https://retired.okta.example',
    enabled: false,
  };
  const activeIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_active',
    name: 'active-google',
    issuer_url: 'https://accounts.google.com',
    enabled: true,
  };
  const activeRule: FederationRule = {
    ...RULE,
    id: 'fdrl_active',
    issuer_id: 'fdis_active',
    name: 'eng-active',
    enabled: true,
  };

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [disabledIssuer, activeIssuer] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [activeRule] },
    isPending: false,
    isLoading: false,
  } as never);

  renderConnect();

  const promptPanel = screen
    .getByText('Claude Code prompt')
    .closest('[role="tabpanel"]');
  expect(promptPanel?.textContent).toContain('active-google');
  expect(promptPanel?.textContent).toContain(
    'single most specific matching rule',
  );
  expect(promptPanel?.textContent).not.toContain('federation_rule_id');
  expect(promptPanel?.textContent).not.toContain('retired-okta');
});

test('waits for rules to finish loading before choosing initial active issuer', () => {
  const disabledIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_disabled',
    name: 'retired-okta',
    issuer_url: 'https://retired.okta.example',
    enabled: false,
  };
  const noRuleIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_no_rule',
    name: 'unmapped-issuer',
    issuer_url: 'https://unmapped.example',
    enabled: true,
  };
  const activeIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_active',
    name: 'active-google',
    issuer_url: 'https://accounts.google.com',
    enabled: true,
  };
  const activeRule: FederationRule = {
    ...RULE,
    id: 'fdrl_active',
    issuer_id: 'fdis_active',
    name: 'eng-active',
    enabled: true,
  };

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [disabledIssuer, noRuleIssuer, activeIssuer] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: undefined,
    isPending: true,
    isLoading: true,
  } as never);

  const view = renderConnect();

  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [activeRule] },
    isPending: false,
    isLoading: false,
  } as never);

  view.rerender(
    <QueryClientProvider client={queryClient}>
      <ConnectComponent />
    </QueryClientProvider>,
  );

  expect(
    screen
      .getByRole('radio', { name: 'Federation' })
      .getAttribute('aria-checked'),
  ).toBe('true');
  const promptPanel = screen
    .getByText('Claude Code prompt')
    .closest('[role="tabpanel"]');
  expect(promptPanel?.textContent).toContain('active-google');
  expect(promptPanel?.textContent).toContain(
    'single most specific matching rule',
  );
  expect(promptPanel?.textContent).not.toContain('federation_rule_id');
  expect(promptPanel?.textContent).not.toContain('retired-okta');
  expect(promptPanel?.textContent).not.toContain('unmapped-issuer');
});

test('filters disabled issuers/rules out of selects, omits Any enabled issuer, and resets disabled selections', async () => {
  const user = createSdkUser();
  const { sdk } = user;
  const disabledIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_disabled',
    name: 'retired-okta',
    issuer_url: 'https://retired.okta.example',
    enabled: false,
  };
  const primaryIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_primary',
    name: 'primary-google',
    issuer_url: 'https://accounts.google.com',
    enabled: true,
  };
  const secondaryIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_secondary',
    name: 'secondary-github',
    issuer_url: 'https://token.actions.githubusercontent.com',
    enabled: true,
  };
  const disabledRule: FederationRule = {
    ...RULE,
    id: 'fdrl_disabled',
    issuer_id: 'fdis_primary',
    name: 'eng-disabled',
    enabled: false,
  };
  const primaryRule: FederationRule = {
    ...RULE,
    id: 'fdrl_primary',
    issuer_id: 'fdis_primary',
    name: 'eng-primary',
    enabled: true,
  };
  const secondaryRule: FederationRule = {
    ...RULE,
    id: 'fdrl_secondary',
    issuer_id: 'fdis_secondary',
    name: 'ci-secondary',
    enabled: true,
  };

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [disabledIssuer, primaryIssuer, secondaryIssuer] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [disabledRule, primaryRule, secondaryRule] },
    isPending: false,
    isLoading: false,
  } as never);

  const view = renderConnect();

  // A disabled rule must be omitted even for its current, enabled issuer.
  await user.click(screen.getByRole('button', { name: 'Advanced options' }));
  const [mapping] = await sdk.query({ kind: 'select', text: 'Mapping rule' });
  expect(mapping?.actions).toContain('setOpen');
  await sdk.act([{ ref: mapping!.ref, action: 'setOpen', args: [true] }]);
  await screen.findByRole('option', { name: 'eng-primary (jit_human)' });
  expect(screen.queryByRole('option', { name: /eng-disabled/ })).toBeNull();
  await sdk.act([{ ref: mapping!.ref, action: 'setOpen', args: [false] }]);

  // Issuer dropdown contains only enabled issuers and omits "Any enabled issuer".
  await user.click(screen.getByRole('combobox', { name: 'Federation issuer' }));
  await screen.findByRole('option', { name: 'primary-google' });
  expect(
    screen.queryByRole('option', { name: 'Any enabled issuer' }),
  ).toBeNull();
  expect(screen.queryByRole('option', { name: 'retired-okta' })).toBeNull();
  await user.click(
    await screen.findByRole('option', { name: 'secondary-github' }),
  );

  expect(
    screen.getByRole('combobox', { name: 'Federation issuer' }).textContent,
  ).toContain('secondary-github');

  // Verify the secondary issuer's options, then select its rule through the SDK.
  const [secondaryMapping] = await sdk.query({
    kind: 'select',
    text: 'Mapping rule',
  });
  expect(secondaryMapping).toMatchObject({
    open: false,
    value: '',
    items: expect.arrayContaining([
      { value: '', label: 'Auto-match on exchange' },
      { value: 'fdrl_secondary', label: 'ci-secondary (jit_human)' },
    ]),
  });
  await sdk.act([
    { ref: secondaryMapping!.ref, action: 'setOpen', args: [true] },
  ]);
  await screen.findByRole('option', {
    name: 'Auto-match on exchange',
    selected: true,
  });
  expect(screen.queryByRole('option', { name: /eng-disabled/ })).toBeNull();
  await screen.findByRole('option', { name: 'ci-secondary (jit_human)' });
  expect(secondaryMapping?.actions).toContain('setValue');
  await sdk.act([
    {
      ref: secondaryMapping!.ref,
      action: 'setValue',
      args: ['fdrl_secondary'],
    },
    { ref: secondaryMapping!.ref, action: 'setOpen', args: [false] },
  ]);

  const panelBefore = screen
    .getByText('Claude Code prompt')
    .closest('[role="tabpanel"]');
  expect(panelBefore?.textContent).toContain('secondary-github');
  expect(panelBefore?.textContent).toContain('fdrl_secondary');

  // Disabling secondaryIssuer and secondaryRule resets selection back to primaryIssuer + Auto-match.
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: {
      issuers: [
        disabledIssuer,
        primaryIssuer,
        { ...secondaryIssuer, enabled: false },
      ],
    },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: {
      rules: [disabledRule, primaryRule, { ...secondaryRule, enabled: false }],
    },
    isPending: false,
    isLoading: false,
  } as never);

  view.rerender(
    <QueryClientProvider client={queryClient}>
      <ConnectComponent />
    </QueryClientProvider>,
  );

  const panelAfter = screen
    .getByText('Claude Code prompt')
    .closest('[role="tabpanel"]');
  expect(panelAfter?.textContent).toContain('primary-google');
  expect(panelAfter?.textContent).toContain(
    'single most specific matching rule',
  );
  expect(panelAfter?.textContent).not.toContain('secondary-github');
  expect(panelAfter?.textContent).not.toContain('fdrl_secondary');
});

test('auto-selects proxy_header Zero-CLI mode when enabled issuer configures proxy_header', async () => {
  const proxyIssuer: FederationIssuer = {
    ...ISSUER,
    id: 'fdis_cf',
    name: 'cloudflare-warp',
    issuer_url: 'https://runbear.cloudflareaccess.com',
    proxy_header: 'cf-access-jwt-assertion',
  };
  const proxyRule: FederationRule = {
    ...RULE,
    issuer_id: 'fdis_cf',
  };
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [proxyIssuer] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [proxyRule] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: { principals: [] },
    isPending: false,
    isLoading: false,
  } as never);

  const user = createSdkUser();
  renderConnect();

  const panel = screen
    .getByText('Claude Code prompt')
    .closest('[role="tabpanel"]');
  expect(panel?.textContent).toContain('cf-access-jwt-assertion');
  expect(panel?.textContent).not.toContain('cc-lb-auth token');

  await user.click(screen.getByRole('button', { name: 'Advanced options' }));
  expect(
    (screen.getByDisplayValue('cf-access-jwt-assertion') as HTMLInputElement)
      .readOnly,
  ).toBe(true);
  expect(screen.queryByRole('combobox', { name: 'Mapping rule' })).toBeNull();
  expect(screen.queryByText('Profile name')).toBeNull();
  expect(screen.queryByText('Assertion token file path')).toBeNull();

  // Zero-CLI option is hidden when the selected issuer has no enabled mapping rule.
  cleanup();
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [proxyIssuer, ISSUER] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [RULE] },
    isPending: false,
    isLoading: false,
  } as never);
  renderConnect();
  await user.click(screen.getByRole('combobox', { name: 'Federation issuer' }));
  await user.click(
    await screen.findByRole('option', { name: 'cloudflare-warp' }),
  );
  expect(
    screen.getByText('Selected issuer has no enabled mapping rule'),
  ).toBeDefined();
  expect(screen.queryByText('Claude Code prompt')).toBeNull();
  await user.click(
    screen.getByRole('combobox', { name: 'Federation auth mode' }),
  );
  expect(
    screen.queryByRole('option', { name: 'Proxy header (Zero-CLI)' }),
  ).toBeNull();

  // Switching to an exchange-only issuer removes Proxy header (Zero-CLI) option and clears mode.
  cleanup();
  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: { issuers: [ISSUER] },
    isPending: false,
    isLoading: false,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [RULE] },
    isPending: false,
    isLoading: false,
  } as never);
  renderConnect();
  await user.click(
    screen.getByRole('combobox', { name: 'Federation auth mode' }),
  );
  expect(
    screen.queryByRole('option', { name: 'Proxy header (Zero-CLI)' }),
  ).toBeNull();
});

test('uses server public_proxy_url as default Proxy origin and cfAppUrl without browser localStorage override', () => {
  vi.mocked(queries.useStatus).mockReturnValue({
    data: {
      uptime_secs: 120,
      public_proxy_url: 'https://proxy.example.com/',
    },
    isPending: false,
    isLoading: false,
  } as never);

  renderConnect();
  const originWell = screen.getByTestId('connect-proxy-origin-inline');
  expect(originWell.textContent).toContain('https://proxy.example.com');
  const promptPanel = screen
    .getByText('Claude Code prompt')
    .closest('[role="tabpanel"]');
  expect(promptPanel?.textContent).toContain(
    'https://proxy.example.com/anthropic',
  );
});

test('defaults to Federation and blocks Static proxy key setup when proxy_keys_disabled is true', () => {
  vi.mocked(queries.useStatus).mockReturnValue({
    data: {
      uptime_secs: 120,
      proxy_keys_disabled: true,
    },
    isPending: false,
    isLoading: false,
  } as never);

  renderConnect();

  const fedTab = screen.getByRole('radio', { name: 'Federation' });
  const staticTab = screen.getByRole('radio', { name: 'Static proxy key' });
  expect(fedTab.getAttribute('aria-checked')).toBe('true');
  expect(staticTab.getAttribute('aria-checked')).toBe('false');

  fireEvent.click(staticTab);
  expect(screen.getByText('Static proxy keys are disabled')).toBeDefined();
  expect(screen.queryByText('Claude Code prompt')).toBeNull();
});

test('does not flash Federation unconfigured while loading and surfaces query failures with Retry', () => {
  routeMocks.search = { auth: 'federation' };
  const refetchIssuers = vi.fn();
  const refetchRules = vi.fn();

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: undefined,
    isPending: true,
    isLoading: true,
    isError: false,
    refetch: refetchIssuers,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: undefined,
    isPending: true,
    isLoading: true,
    isError: false,
    refetch: refetchRules,
  } as never);

  const { unmount } = renderConnect();
  expect(screen.queryByText('Federation is not configured yet')).toBeNull();
  unmount();

  vi.mocked(queries.useFederationIssuers).mockReturnValue({
    data: undefined,
    isPending: false,
    isLoading: false,
    isError: true,
    refetch: refetchIssuers,
  } as never);
  vi.mocked(queries.useFederationRules).mockReturnValue({
    data: { rules: [] },
    isPending: false,
    isLoading: false,
    isError: false,
    refetch: refetchRules,
  } as never);

  renderConnect();
  expect(screen.queryByText('Federation is not configured yet')).toBeNull();
  expect(screen.getByText('Failed to load federation status')).toBeDefined();
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
  expect(refetchIssuers).toHaveBeenCalledTimes(1);
  expect(refetchRules).toHaveBeenCalledTimes(1);
});
