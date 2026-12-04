import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { FederationIssuer, FederationRule } from '../../lib/api';
import { FederationSetupPanel } from './FederationSetupPanel';

const issuers: FederationIssuer[] = [
  {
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
  },
];

const rules: FederationRule[] = [
  {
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
  },
];

beforeEach(() => {
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: {
      writeText: vi.fn().mockResolvedValue(undefined),
    },
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

test('renders agent prompt by default and switches between manual commands and admin setup', async () => {
  render(<FederationSetupPanel issuers={issuers} rules={rules} />);

  expect(screen.getByText('Client & agent setup')).toBeDefined();
  expect(screen.getByText('Workstation onboarding prompt')).toBeDefined();
  expect(screen.getByText(/https:\/\/accounts\.google\.com/)).toBeDefined();

  // Copy prompt works via navigator.clipboard.
  fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
  await waitFor(() => {
    expect(navigator.clipboard.writeText).toHaveBeenCalledTimes(1);
  });

  // Switch to Manual commands tab.
  fireEvent.click(screen.getByRole('tab', { name: 'Manual commands' }));
  expect(
    screen.getByText('1. Install cc-lb-auth (macOS / Linux)'),
  ).toBeDefined();
  expect(
    screen.getByText('3a. Claude Code (~/.claude/settings.json)'),
  ).toBeDefined();

  // Switch audience to Admin setup and switch back to Agent prompt.
  fireEvent.click(screen.getByRole('radio', { name: 'Admin setup' }));
  fireEvent.click(screen.getByRole('tab', { name: 'Agent prompt' }));
  expect(screen.getByText('Admin federation setup prompt')).toBeDefined();
  expect(screen.getByText(/\/admin\/v1\/federation\/issuers/)).toBeDefined();
});
