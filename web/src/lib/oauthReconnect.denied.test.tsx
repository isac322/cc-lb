import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, renderHook, waitFor } from '@testing-library/react';
import type { PropsWithChildren } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type * as ApiModule from './api';
import { ApiError, getJson } from './api';
import { useOAuthReconnectNudges } from './oauthReconnect';
import { qk, type Upstream, useUpstreams } from './queries';

vi.mock('./api', async (importOriginal) => {
  const actual = await importOriginal<typeof ApiModule>();
  return { ...actual, getJson: vi.fn() };
});

const upstream: Upstream = {
  id: 'oauth-1',
  name: 'oauth-1',
  kind: 'anthropic_oauth',
  enabled: true,
  spec_revision: 1,
  base_url: null,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
};

function renderNudges() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const wrapper = ({ children }: PropsWithChildren) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
  return {
    client,
    ...renderHook(
      () => {
        const inventory = useUpstreams();
        return useOAuthReconnectNudges(
          inventory.data?.upstreams,
          inventory.error,
        );
      },
      { wrapper },
    ),
  };
}

afterEach(() => {
  vi.useRealTimers();
  vi.mocked(getJson).mockReset();
});

describe('OAuth inventory the viewer may not read', () => {
  it('is not a failed check and is not polled again', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.mocked(getJson).mockRejectedValue(
      new ApiError(403, 'forbidden', null, 'Permission required'),
    );
    const { result, unmount, client } = renderNudges();

    await waitFor(() => expect(result.current.isPending).toBe(false));
    expect(result.current.isError).toBe(false);
    expect(result.current.nudges.size).toBe(0);

    await vi.advanceTimersByTimeAsync(65_000);
    expect(vi.mocked(getJson).mock.calls).toEqual([['/admin/v1/upstreams']]);
    unmount();
    client.clear();
  });

  it('still reports a status check that failed for another reason', async () => {
    vi.mocked(getJson).mockRejectedValue(
      new ApiError(500, 'internal', null, 'boom'),
    );
    const { result, unmount, client } = renderNudges();

    expect(result.current.isPending).toBe(true);
    await waitFor(() => expect(result.current.isError).toBe(true));
    expect(result.current.isPending).toBe(false);
    expect(result.current.nudges.size).toBe(0);
    unmount();
    client.clear();
  });

  it('distinguishes an omitted projection from missing credentials as the role changes', async () => {
    vi.mocked(getJson).mockResolvedValue({ upstreams: [upstream] });
    const { result, unmount, client } = renderNudges();
    await waitFor(() => expect(result.current.isPending).toBe(false));
    expect(result.current.isError).toBe(false);
    expect(result.current.nudges.size).toBe(0);

    const available = {
      ...upstream,
      oauth_reconnect: {
        status: 'missing',
        has_credentials: false,
        expires_at_unix_secs: null,
        refresh_token_present: false,
        refresh_token_expires_at_unix_secs: null,
        mode: null,
        can_refresh: false,
      },
    } satisfies Upstream;
    vi.mocked(getJson).mockResolvedValue({ upstreams: [available] });
    await act(() => client.invalidateQueries({ queryKey: qk.upstreams }));
    await waitFor(() =>
      expect(result.current.nudges.get(upstream.id)?.reason).toBe(
        'not_connected',
      ),
    );

    vi.mocked(getJson).mockResolvedValue({ upstreams: [upstream] });
    await act(() => client.invalidateQueries({ queryKey: qk.upstreams }));
    await waitFor(() => expect(result.current.nudges.size).toBe(0));
    expect(vi.mocked(getJson).mock.calls).toEqual(
      Array(3).fill(['/admin/v1/upstreams']),
    );
    unmount();
    client.clear();
  });
});
