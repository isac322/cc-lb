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
  window.localStorage.removeItem('cclb.proxyOriginOverride.v1');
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
});

afterEach(() => {
  cleanup();
  window.localStorage.removeItem('cclb.proxyOriginOverride.v1');
});

test('defaults to Static when no enabled issuer+rule pair exists and warns on Federation tab', () => {
  renderConnect();

  const fedTab = screen.getByRole('radio', { name: 'Federation' });
  const staticTab = screen.getByRole('radio', { name: 'Static proxy key' });
  expect(staticTab.getAttribute('aria-checked')).toBe('true');
  expect(fedTab.getAttribute('aria-checked')).toBe('false');
  expect(screen.getByText('Claude Code prompt')).toBeDefined();

  fireEvent.click(fedTab);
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

test('supports inline Proxy Origin editing: allows LAN HTTP in Static mode, enforces HTTPS/loopback in Federation mode, and resets cleanly', () => {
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

  // Reset restores browser default origin.
  fireEvent.click(within(inline).getByRole('button', { name: 'Reset' }));
  expect(screen.queryByText('http://192.168.1.50:8080/anthropic')).toBeNull();
});

test('switches client tool tabs and Agent prompt vs Manual snippets', () => {
  renderConnect();

  fireEvent.click(screen.getByRole('tab', { name: 'Codex CLI' }));
  const promptTitle = screen.getByText('Codex CLI prompt');
  const promptPanel = promptTitle.closest('[role="tabpanel"]');
  expect(promptPanel?.textContent).toContain('/openai/backend-api/codex');

  fireEvent.click(screen.getByRole('radio', { name: 'Manual snippets' }));
  expect(screen.getByText(/Store proxy key safely/)).toBeDefined();
  expect(screen.getByText(/2\. ~\/\.codex\/config\.toml/)).toBeDefined();
});

test('selects the enabled issuer+rule pair even when a disabled issuer appears first', () => {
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
  expect(promptPanel?.textContent).toContain('fdrl_active');
  expect(promptPanel?.textContent).not.toContain('retired-okta');
});

test('waits for rules to finish loading before locking initial issuer selection', () => {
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
  expect(promptPanel?.textContent).toContain('fdrl_active');
  expect(promptPanel?.textContent).not.toContain('retired-okta');
  expect(promptPanel?.textContent).not.toContain('unmapped-issuer');
});
