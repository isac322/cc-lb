import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { FederationSetupPanel } from './FederationSetupPanel';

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

test('renders Automated setup prompt, updates Copy prompt/Copied state on Proxy URL edit, supports Manual commands, and validates claim filters', async () => {
  const writeText = vi
    .spyOn(navigator.clipboard, 'writeText')
    .mockResolvedValue(undefined);
  const onOpenConfiguration = vi.fn();
  render(
    <FederationSetupPanel
      issuerCount={2}
      ruleCount={3}
      onOpenConfiguration={onOpenConfiguration}
    />,
  );

  expect(screen.getByText('Automated setup')).toBeDefined();
  expect(screen.getByText('Admin federation setup prompt')).toBeDefined();
  expect(
    screen.getByText('Live state: 2 issuers · 3 rules currently registered.'),
  ).toBeDefined();

  // Copy button shows Copied for current prompt, then resets when Proxy URL changes.
  fireEvent.click(screen.getByRole('button', { name: 'Copy prompt' }));
  await waitFor(() => {
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('button', { name: 'Copied' })).toBeDefined();
  });

  const proxyInput = screen.getByLabelText('Proxy URL') as HTMLInputElement;
  fireEvent.change(proxyInput, {
    target: { value: 'https://proxy-split.example.com:8443' },
  });
  expect(screen.getByRole('button', { name: 'Copy prompt' })).toBeDefined();
  expect(
    screen.getByText(
      /https:\/\/proxy-split\.example\.com:8443\/v1\/oauth\/token/,
    ),
  ).toBeDefined();

  // Manual commands segment shows issuer + mapping rule API snippets.
  fireEvent.click(screen.getByRole('radio', { name: 'Manual commands' }));
  expect(
    screen.getByText(
      '1. Register issuer and mapping rule via Admin API (curl)',
    ),
  ).toBeDefined();

  // Invalid claim filter key hides generated output and displays an actionable error banner.
  fireEvent.click(screen.getByRole('radio', { name: 'Agent prompt' }));
  const claimInput = screen.getByLabelText('Claim match JSON (optional)');
  fireEvent.change(claimInput, {
    target: { value: '{"unknown_claim":"x"}' },
  });
  expect(
    screen.getByText(/Fix invalid setup inputs before copying/),
  ).toBeDefined();
  expect(screen.getByText(/Unknown claim filter key/)).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Copy prompt' })).toBeNull();
  expect(screen.queryByText(/"enabled": true/)).toBeNull();

  // Clearing invalid claim filter restores generated output.
  fireEvent.change(claimInput, { target: { value: '' } });
  expect(screen.getByRole('button', { name: 'Copy prompt' })).toBeDefined();

  // Configuration handoff callback works.
  fireEvent.click(screen.getByRole('button', { name: /Open Configuration/ }));
  expect(onOpenConfiguration).toHaveBeenCalledTimes(1);
});

test('distinguishes loading and error live-state status instead of asserting empty federation', () => {
  const { rerender } = render(
    <FederationSetupPanel
      issuerCount={0}
      ruleCount={0}
      issuersStatus="loading"
      rulesStatus="loading"
      onOpenConfiguration={() => {}}
    />,
  );
  expect(
    screen.getByText('Checking registered issuers and rules…'),
  ).toBeDefined();
  expect(screen.queryByText(/No issuers registered yet/)).toBeNull();

  rerender(
    <FederationSetupPanel
      issuerCount={0}
      ruleCount={0}
      issuersStatus="error"
      rulesStatus="error"
      onOpenConfiguration={() => {}}
    />,
  );
  expect(
    screen.getByText(
      'Could not load registered issuers. Open Configuration to inspect or retry.',
    ),
  ).toBeDefined();
  expect(screen.queryByText(/No issuers registered yet/)).toBeNull();

  rerender(
    <FederationSetupPanel
      issuerCount={2}
      ruleCount={0}
      issuersStatus="ready"
      rulesStatus="error"
      onOpenConfiguration={() => {}}
    />,
  );
  expect(
    screen.getByText('Live state: 2 issuers · rules unavailable.'),
  ).toBeDefined();
});

test('includes optional proxy_header in admin setup output and rejects invalid header names', () => {
  render(
    <FederationSetupPanel
      issuerCount={0}
      ruleCount={0}
      onOpenConfiguration={() => {}}
    />,
  );

  const headerInput = screen.getByLabelText('Proxy header (optional)');
  fireEvent.change(headerInput, {
    target: { value: 'invalid header!' },
  });
  expect(
    screen.getByText(/Proxy header must be an HTTP header name/),
  ).toBeDefined();

  fireEvent.change(headerInput, {
    target: { value: 'Authorization' },
  });
  expect(screen.getByText(/reserved auth or protocol header/)).toBeDefined();

  fireEvent.change(headerInput, {
    target: { value: '123' },
  });
  expect(screen.getByText(/at least one ASCII letter/)).toBeDefined();

  fireEvent.change(headerInput, {
    target: { value: 'cf-access-jwt-assertion' },
  });
  expect(
    screen.getByText(/"proxy_header": "cf-access-jwt-assertion"/),
  ).toBeDefined();

  const fallbackSubInput = screen.getByLabelText(
    'Fallback subject claim (optional)',
  );
  fireEvent.change(fallbackSubInput, { target: { value: 'sub' } });
  expect(
    screen.getByText(/reserved JWT or standard identity claim/),
  ).toBeDefined();

  fireEvent.change(fallbackSubInput, { target: { value: 'common_name' } });
  expect(
    screen.getByText(/"fallback_subject_claim": "common_name"/),
  ).toBeDefined();
});

test('uses serverDefaultProxyOrigin for Proxy URL while keeping Admin URL on window origin', () => {
  render(
    <FederationSetupPanel
      issuerCount={1}
      ruleCount={1}
      serverDefaultProxyOrigin="https://proxy.example.com"
      onOpenConfiguration={() => {}}
    />,
  );

  expect((screen.getByLabelText('Proxy URL') as HTMLInputElement).value).toBe(
    'https://proxy.example.com',
  );
  expect((screen.getByLabelText('Admin URL') as HTMLInputElement).value).toBe(
    window.location.origin,
  );
});
