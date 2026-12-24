import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, renderHook } from '@testing-library/react';
import type { PropsWithChildren } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type * as ApiModule from './api';
import { getJson, type Upstream } from './api';
import {
  type OAuthReconnectNudgesResult,
  useOAuthReconnectNudges,
} from './oauthReconnect';
import { useUpstreams } from './queries';

vi.mock('./api', async (importOriginal) => ({
  ...(await importOriginal<typeof ApiModule>()),
  getJson: vi.fn(),
}));

function row(kind: Upstream['kind'], lastApplyError: string | null = null) {
  return {
    id: kind,
    name: kind,
    kind,
    enabled: false,
    spec_revision: 1,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: lastApplyError,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  } satisfies Upstream;
}

const now = 1_800_000_000;
const healthy = {
  has_credentials: true,
  status: 'active' as const,
  expires_at_unix_secs: null as number | null,
  refresh_token_present: true,
  refresh_token_expires_at_unix_secs: null as number | null,
  mode: 'refreshing' as const,
  can_refresh: true,
};

function renderNudges(useNudges: () => OAuthReconnectNudgesResult) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const wrapper = ({ children }: PropsWithChildren) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
  const hook = renderHook(useNudges, { wrapper });
  return {
    ...hook,
    dispose: () => {
      hook.unmount();
      client.clear();
    },
  };
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.mocked(getJson).mockReset();
});

describe('inventory OAuth nudges', () => {
  it('includes disabled accounts, uses just inventory over 13 ticks, and refreshes once on visibility return', async () => {
    vi.useFakeTimers();
    const visibility = vi.spyOn(document, 'visibilityState', 'get');
    let inventory = [
      { ...row('openai_oauth', 'status_401'), oauth_reconnect: healthy },
      { ...row('gemini_oauth', 'status_401'), oauth_reconnect: healthy },
      { ...row('openai_api_key'), oauth_reconnect: healthy },
      row('xai_oauth', 'status_401'), // projection omitted by policy
    ];
    vi.mocked(getJson).mockImplementation(async (path) => {
      if (path !== '/admin/v1/upstreams')
        throw new Error(`unexpected read: ${path}`);
      return { upstreams: inventory };
    });
    const { result, dispose } = renderNudges(() => {
      const upstreams = useUpstreams();
      return useOAuthReconnectNudges(upstreams.data?.upstreams);
    });
    const advance = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
    await advance(5);
    expect([...result.current.nudges.keys()]).toEqual([
      'openai_oauth',
      'gemini_oauth',
    ]);
    for (const nudge of result.current.nudges.values())
      expect(nudge.reason).toBe('renewal_rejected');
    for (let i = 0; i < 13; i++) await advance(30_000);
    expect(vi.mocked(getJson).mock.calls.map(([path]) => path)).toEqual(
      Array(14).fill('/admin/v1/upstreams'),
    );

    act(() => {
      visibility.mockReturnValue('hidden');
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await advance(60_000);
    expect(getJson).toHaveBeenCalledTimes(14);
    inventory = [{ ...row('openai_oauth'), oauth_reconnect: healthy }];
    act(() => {
      visibility.mockReturnValue('visible');
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await advance(5);
    expect(getJson).toHaveBeenCalledTimes(15);
    expect(result.current.nudges.size).toBe(0);
    dispose();
  });

  it('crosses 14-day, 3-day, and exact expiry boundaries without a fetch', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(now * 1000);
    const longExpiry = now + 14 * 86400 + 1;
    const refreshExpiry = now + 3 * 86400 + 2;
    const distantExpiry = now + 60 * 86400;
    const upstreams = [
      {
        ...row('anthropic_oauth'),
        oauth_reconnect: {
          ...healthy,
          mode: 'long_lived_365d' as const,
          can_refresh: false,
          expires_at_unix_secs: longExpiry,
        },
      },
      {
        ...row('openai_oauth'),
        oauth_reconnect: {
          ...healthy,
          refresh_token_expires_at_unix_secs: refreshExpiry,
        },
      },
      {
        ...row('gemini_oauth'),
        oauth_reconnect: {
          ...healthy,
          can_refresh: false,
          expires_at_unix_secs: now + 3,
        },
      },
      { ...row('xai_oauth'), oauth_reconnect: healthy },
      {
        ...row('anthropic_oauth'),
        id: 'another-anthropic-account',
        oauth_reconnect: {
          ...healthy,
          mode: 'long_lived_365d' as const,
          can_refresh: false,
          expires_at_unix_secs: distantExpiry,
        },
      },
    ];
    const { result, dispose } = renderNudges(() =>
      useOAuthReconnectNudges(upstreams),
    );
    const advance = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
    await advance(999);
    expect(result.current.nudges.size).toBe(0);
    await advance(1);
    expect(result.current.nudges.get('anthropic_oauth')).toMatchObject({
      reason: 'long_lived_expiring',
      expiresAt: longExpiry,
    });
    expect(result.current.nudges.has('openai_oauth')).toBe(false);
    await advance(1_000);
    expect(result.current.nudges.get('openai_oauth')).toMatchObject({
      reason: 'refresh_token_expiring',
      expiresAt: refreshExpiry,
    });
    expect(result.current.nudges.has('gemini_oauth')).toBe(false);
    await advance(1_000);
    expect(result.current.nudges.get('gemini_oauth')).toMatchObject({
      reason: 'access_token_expired',
      expiresAt: null,
    });
    await advance(3 * 86400 * 1000 - 1_000);
    expect(result.current.nudges.get('openai_oauth')).toMatchObject({
      reason: 'refresh_token_expired',
      expiresAt: null,
    });
    await advance((11 * 86400 - 1) * 1000);
    expect(result.current.nudges.get('anthropic_oauth')).toMatchObject({
      reason: 'long_lived_expired',
      expiresAt: longExpiry,
    });
    expect(result.current.nudges.has('xai_oauth')).toBe(false);
    expect(result.current.nudges.has('another-anthropic-account')).toBe(false);
    await advance((32 * 86400 - 1) * 1000);
    expect(
      result.current.nudges.get('another-anthropic-account'),
    ).toMatchObject({
      reason: 'long_lived_expiring',
      expiresAt: distantExpiry,
    });
    expect(getJson).not.toHaveBeenCalled();
    dispose();
  });
});
