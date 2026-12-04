import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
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

test('renders agent prompt, preserves explicit Any enabled issuer, resets Copied on text change, and exposes Proxy URL in Admin setup', async () => {
  const user = userEvent.setup();
  const writeText = vi
    .spyOn(navigator.clipboard, 'writeText')
    .mockResolvedValue(undefined);
  const { rerender } = render(
    <FederationSetupPanel issuers={issuers} rules={rules} />,
  );

  expect(screen.getByText('Client & agent setup')).toBeDefined();
  expect(screen.getByText('Workstation onboarding prompt')).toBeDefined();
  expect(screen.getByText(/https:\/\/accounts\.google\.com/)).toBeDefined();

  // Copy button shows Copied for current prompt, then resets when prompt changes.
  fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
  await waitFor(() => {
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('button', { name: 'Copied' })).toBeDefined();
  });

  // Switch to Admin setup and confirm Copied state does not carry over and Proxy URL is editable.
  fireEvent.click(screen.getByRole('radio', { name: 'Admin setup' }));
  expect(screen.getByText('Admin federation setup prompt')).toBeDefined();
  expect(screen.getByRole('button', { name: 'Copy' })).toBeDefined();

  const proxyInput = screen.getByLabelText('Proxy URL') as HTMLInputElement;
  fireEvent.change(proxyInput, {
    target: { value: 'https://proxy-split.example.com:8443' },
  });
  expect(
    screen.getByText(
      /https:\/\/proxy-split\.example\.com:8443\/v1\/oauth\/token/,
    ),
  ).toBeDefined();

  // Switch to Manual commands tab under User onboarding and verify manual snippets.
  fireEvent.click(screen.getByRole('radio', { name: 'User onboarding' }));
  fireEvent.click(screen.getByRole('tab', { name: 'Manual commands' }));
  expect(
    screen.getByText('1a. Install cc-lb-auth (macOS / Linux)'),
  ).toBeDefined();
  expect(
    screen.getByText('2b. Configure cc-lb-auth (Windows PowerShell)'),
  ).toBeDefined();
  expect(
    screen.getByText('3a. Claude Code (~/.claude/settings.json)'),
  ).toBeDefined();

  // Switching back to Agent prompt and selecting "Any enabled issuer" persists across rerenders.
  fireEvent.click(screen.getByRole('tab', { name: 'Agent prompt' }));
  await user.click(screen.getByLabelText('Setup issuer'));
  await user.click(
    await screen.findByRole('option', { name: 'Any enabled issuer' }),
  );
  rerender(<FederationSetupPanel issuers={[...issuers]} rules={rules} />);
  expect(
    screen.getByText(/Issuer: configured cc-lb federation issuer/),
  ).toBeDefined();

  // Invalid claim filter key hides generated output and displays an actionable error banner.
  fireEvent.click(screen.getByRole('radio', { name: 'Admin setup' }));
  const claimInput = screen.getByLabelText('Claim match JSON (optional)');
  fireEvent.change(claimInput, {
    target: { value: '{"unknown_claim":"x"}' },
  });
  expect(
    screen.getByText(/Fix invalid setup inputs before copying/),
  ).toBeDefined();
  expect(screen.getByText(/Unknown claim filter key/)).toBeDefined();
  expect(
    screen.getByText(/Generated output hidden until inputs are valid/),
  ).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Copy' })).toBeNull();
  expect(screen.queryByText(/"enabled": true/)).toBeNull();

  // Fix claim filter, then verify invalid Profile name under User onboarding also hides output.
  fireEvent.change(claimInput, { target: { value: '' } });
  expect(screen.getByRole('button', { name: 'Copy' })).toBeDefined();
  fireEvent.click(screen.getByRole('radio', { name: 'User onboarding' }));
  const profileInput = screen.getByLabelText('Profile name');
  fireEvent.change(profileInput, { target: { value: 'bad profile!' } });
  expect(
    screen.getByText(/Profile name may contain only ASCII letters/),
  ).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Copy' })).toBeNull();
});
