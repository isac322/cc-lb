import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { observe } from '@ui-sdk/core/observe';
import {
  afterEach,
  beforeEach,
  expect,
  onTestFinished,
  test,
  vi,
} from 'vitest';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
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
  const sdk = createSdkTestAgent();
  const formatChanges: string[] = [];
  onTestFinished(
    observe(({ component, key, source }) => {
      if (component === 'radio' && key === 'value') formatChanges.push(source);
    }),
  );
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

  const outputFormat = { kind: 'radio', text: 'Setup output format' };
  expect(
    (await sdk.query(outputFormat)).filter(({ offPage }) => !offPage),
  ).toEqual([]);

  // Clearing invalid claim filter restores generated output.
  fireEvent.change(claimInput, { target: { value: '' } });
  expect(screen.getByRole('button', { name: 'Copy prompt' })).toBeDefined();

  const format = (await sdk.query(outputFormat)).find(
    ({ offPage }) => !offPage,
  );
  expect(format).toMatchObject({ value: 'prompt' });
  await sdk.act([{ ref: format!.ref, action: 'setValue', args: ['manual'] }]);
  expect(
    screen.getByText(
      '1. Register issuer and mapping rule via Admin API (curl)',
    ),
  ).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Copy prompt' })).toBeNull();
  expect(sdk.snapshot()).toContainEqual(
    expect.objectContaining({ ref: format!.ref, value: 'manual' }),
  );
  expect(formatChanges.at(-1)).toBe('agent');

  // Configuration handoff callback works.
  fireEvent.click(screen.getByRole('button', { name: /Open Configuration/ }));
  expect(onOpenConfiguration).toHaveBeenCalledTimes(1);
});

test('redacts claim JSON from SDK discovery without changing the copied prompt', async () => {
  const user = userEvent.setup();
  const sdk = createSdkTestAgent();
  const writeText = vi
    .spyOn(navigator.clipboard, 'writeText')
    .mockResolvedValue(undefined);
  render(<FederationSetupPanel />);

  await user.click(screen.getByText('Optional overrides'));
  const label = 'Claim match JSON (optional)';
  const subject = 'private-subject-fixture';
  fireEvent.change(screen.getByLabelText(label), {
    target: { value: JSON.stringify({ sub_exact: subject }) },
  });

  const [claim] = (await sdk.query({ kind: 'input', text: label })).filter(
    ({ offPage }) => !offPage,
  );
  expect(claim).toMatchObject({ value: '[redacted]' });
  expect(JSON.stringify(sdk.snapshot())).not.toContain(subject);

  fireEvent.click(screen.getByRole('button', { name: 'Copy prompt' }));
  await waitFor(() =>
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining(subject)),
  );
});

test('activates the unrestricted rule checkbox through its native label', async () => {
  const user = userEvent.setup();
  render(<FederationSetupPanel />);

  await user.click(screen.getByText('Optional overrides'));
  fireEvent.change(screen.getByLabelText('Claim match JSON (optional)'), {
    target: { value: '{}' },
  });
  expect(
    screen.getByText(/Claim filter has no active constraint/),
  ).toBeDefined();

  const label = /^Allow unrestricted rule/;
  const checkbox = screen.getByRole('checkbox', {
    name: label,
  }) as HTMLInputElement;
  await user.click(screen.getByText(label));
  expect(checkbox.checked).toBe(true);
  expect(screen.getByRole('button', { name: 'Copy prompt' })).toBeDefined();

  await user.click(screen.getByText(label));
  expect(checkbox.checked).toBe(false);
  expect(
    screen.getByText(/Claim filter has no active constraint/),
  ).toBeDefined();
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

test('includes optional proxy_header and fallback_subject_claim and enforces explicit_principal + sub_exact', async () => {
  const user = userEvent.setup();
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

  // Default jit_human rejects fallback_subject_claim before generating output.
  fireEvent.change(fallbackSubInput, { target: { value: 'common_name' } });
  expect(
    screen.getByText(
      /Fallback subject claim requires mapping mode "explicit_principal"/,
    ),
  ).toBeDefined();

  // Switch Mapping mode to explicit_principal with non-sub_exact claims -> requires sub_exact.
  await user.click(screen.getByLabelText('Mapping mode'));
  await user.click(
    await screen.findByRole('option', {
      name: 'explicit_principal (fixed binding)',
    }),
  );
  const claimInput = screen.getByLabelText('Claim match JSON (optional)');
  fireEvent.change(claimInput, {
    target: { value: '{"email_domain":"example.com"}' },
  });
  expect(
    screen.getByText(/Fallback subject claim requires a "sub_exact" filter/),
  ).toBeDefined();

  // Supplying sub_exact enables generation with allow_fallback_subject: true.
  fireEvent.change(claimInput, {
    target: { value: '{"sub_exact":"svc-123.access"}' },
  });
  expect(
    screen.getByText(/"fallback_subject_claim": "common_name"/),
  ).toBeDefined();
  expect(screen.getByText(/"allow_fallback_subject": true/)).toBeDefined();

  // Explicit allow_fallback_subject: true in Claim match JSON validates sub_exact even without fallback_subject_claim set.
  fireEvent.change(fallbackSubInput, { target: { value: '' } });
  fireEvent.change(claimInput, {
    target: {
      value: '{"email_domain":"example.com","allow_fallback_subject":true}',
    },
  });
  expect(
    screen.getByText(/Fallback subject claim requires a "sub_exact" filter/),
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
