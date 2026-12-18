import { cleanup, render, screen } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../lib/api';
import type { Upstream } from '../../lib/queries';
import { useUpstreams } from '../../lib/queries';
import { OAuthReconnectSummary } from './OAuthReconnectNotice';

vi.mock('@tanstack/react-router', () => ({
  useNavigate: () => vi.fn(),
}));

vi.mock('../../lib/queries', () => ({
  useUpstreams: vi.fn(),
}));

vi.mock('../ui/primitives', () => ({
  Button: ({ children }: { children?: ReactNode }) => (
    <button type="button">{children}</button>
  ),
  Notice: ({
    action,
    children,
    title,
  }: {
    action?: ReactNode;
    children?: ReactNode;
    title?: ReactNode;
  }) => (
    <section>
      <h2>{title}</h2>
      <div>{children}</div>
      {action}
    </section>
  ),
}));

vi.mock('../ui/RelativeTime', () => ({
  RelativeTime: () => null,
}));

afterEach(() => {
  cleanup();
});

const disabledOAuth = {
  id: 'oauth-disabled',
  name: 'Disabled OAuth',
  kind: 'anthropic_oauth',
  enabled: false,
  spec_revision: 1,
  base_url: null,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
  oauth_reconnect: {
    status: 'active',
    has_credentials: true,
    expires_at_unix_secs: null,
    refresh_token_present: true,
    refresh_token_expires_at_unix_secs: 1,
    mode: 'refreshing',
    can_refresh: true,
  },
} satisfies Upstream;

describe('OAuthReconnectSummary', () => {
  beforeEach(() => {
    vi.mocked(useUpstreams).mockReturnValue({
      data: { upstreams: [disabledOAuth] },
      isPending: false,
      isError: false,
    } as never);
  });

  it('surfaces a disabled expired OAuth upstream in the overview', () => {
    render(<OAuthReconnectSummary />);

    expect(
      screen.getByText('1 OAuth connection needs attention'),
    ).toBeDefined();
    expect(
      screen.getByText('Refresh token expired: Disabled OAuth'),
    ).toBeDefined();
  });
  it('scopes attention banners to the requested provider', () => {
    const geminiOAuth = {
      ...disabledOAuth,
      id: 'gemini-oauth',
      name: 'Gemini OAuth',
      kind: 'gemini_oauth',
    } satisfies Upstream;
    vi.mocked(useUpstreams).mockReturnValue({
      data: { upstreams: [disabledOAuth, geminiOAuth] },
      isPending: false,
      isError: false,
    } as never);

    render(<OAuthReconnectSummary provider="anthropic" />);

    expect(
      screen.getByText('1 OAuth connection needs attention'),
    ).toBeDefined();
    expect(
      screen.getByText('Refresh token expired: Disabled OAuth'),
    ).toBeDefined();
    expect(screen.queryByText(/Gemini OAuth/)).toBeNull();
  });
  it('puts terminal rejected credentials before ordinary danger in the overview', () => {
    const unreadable = {
      ...disabledOAuth,
      id: 'oauth-unreadable',
      name: 'Unreadable OAuth',
      enabled: true,
      oauth_reconnect: {
        ...disabledOAuth.oauth_reconnect,
        status: 'corrupted',
      },
    };
    vi.mocked(useUpstreams).mockReturnValue({
      data: { upstreams: [unreadable, disabledOAuth] },
      isPending: false,
      isError: false,
    } as never);

    render(<OAuthReconnectSummary />);

    expect(screen.getByText('Disabled OAuth, Unreadable OAuth')).toBeDefined();
  });

  it('stays quiet when the viewer may not read upstreams', () => {
    vi.mocked(useUpstreams).mockReturnValue({
      data: undefined,
      isPending: false,
      isError: true,
      error: new ApiError(403, 'forbidden', null, 'Permission required'),
    } as never);

    render(<OAuthReconnectSummary />);

    expect(screen.queryByText('OAuth status check failed')).toBeNull();
  });

  it('still reports an upstream list that failed for another reason', () => {
    vi.mocked(useUpstreams).mockReturnValue({
      data: undefined,
      isPending: false,
      isError: true,
      error: new ApiError(500, 'internal', null, 'boom'),
    } as never);

    render(<OAuthReconnectSummary />);

    expect(screen.getByText('OAuth status check failed')).toBeDefined();
  });

  it('stays quiet while status is loading and clears after reconnect', () => {
    vi.mocked(useUpstreams).mockReturnValue({
      data: undefined,
      isPending: true,
      isError: false,
    } as never);
    const { rerender } = render(<OAuthReconnectSummary />);
    expect(screen.queryByText('OAuth status check failed')).toBeNull();

    vi.mocked(useUpstreams).mockReturnValue({
      data: { upstreams: [disabledOAuth] },
      isPending: false,
      isError: false,
    } as never);
    rerender(<OAuthReconnectSummary />);
    expect(
      screen.getByText('Refresh token expired: Disabled OAuth'),
    ).toBeDefined();

    vi.mocked(useUpstreams).mockReturnValue({
      data: {
        upstreams: [
          {
            ...disabledOAuth,
            oauth_reconnect: {
              ...disabledOAuth.oauth_reconnect,
              refresh_token_expires_at_unix_secs: null,
            },
          },
        ],
      },
      isPending: false,
      isError: false,
    } as never);
    rerender(<OAuthReconnectSummary />);
    expect(
      screen.queryByText('Refresh token expired: Disabled OAuth'),
    ).toBeNull();
  });
});
