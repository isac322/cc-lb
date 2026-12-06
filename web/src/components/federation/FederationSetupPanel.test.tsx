import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import type React from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { FederationSetupPanel } from './FederationSetupPanel';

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
  };
});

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

test('renders Admin setup prompt, updates Copy/Copied state on Proxy URL edit, supports Manual commands, and validates claim filters', async () => {
  const writeText = vi
    .spyOn(navigator.clipboard, 'writeText')
    .mockResolvedValue(undefined);
  render(<FederationSetupPanel />);

  expect(screen.getByText('Admin setup')).toBeDefined();
  expect(screen.getByText('Admin federation setup prompt')).toBeDefined();
  expect(
    screen
      .getByRole('link', { name: /User onboarding in Connect/ })
      .getAttribute('href'),
  ).toBe('/connect');

  // Copy button shows Copied for current prompt, then resets when Proxy URL changes.
  fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
  await waitFor(() => {
    expect(writeText).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('button', { name: 'Copied' })).toBeDefined();
  });

  const proxyInput = screen.getByLabelText('Proxy URL') as HTMLInputElement;
  fireEvent.change(proxyInput, {
    target: { value: 'https://proxy-split.example.com:8443' },
  });
  expect(screen.getByRole('button', { name: 'Copy' })).toBeDefined();
  expect(
    screen.getByText(
      /https:\/\/proxy-split\.example\.com:8443\/v1\/oauth\/token/,
    ),
  ).toBeDefined();

  // Manual commands tab shows issuer + mapping rule API snippets.
  fireEvent.click(screen.getByRole('tab', { name: 'Manual commands' }));
  expect(
    screen.getByText(
      '1. Register issuer and mapping rule via Admin API (curl)',
    ),
  ).toBeDefined();

  // Invalid claim filter key hides generated output and displays an actionable error banner.
  fireEvent.click(screen.getByRole('tab', { name: 'Agent prompt' }));
  const claimInput = screen.getByLabelText('Claim match JSON (optional)');
  fireEvent.change(claimInput, {
    target: { value: '{"unknown_claim":"x"}' },
  });
  expect(
    screen.getByText(/Fix invalid setup inputs before copying/),
  ).toBeDefined();
  expect(screen.getByText(/Unknown claim filter key/)).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Copy' })).toBeNull();
  expect(screen.queryByText(/"enabled": true/)).toBeNull();

  // Clearing invalid claim filter restores generated output.
  fireEvent.change(claimInput, { target: { value: '' } });
  expect(screen.getByRole('button', { name: 'Copy' })).toBeDefined();
});
