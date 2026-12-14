import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { renderHook, waitFor } from '@testing-library/react';
import type { PropsWithChildren } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type * as ApiModule from './api';
import { ApiError, getJson } from './api';
import { useOAuthReconnectNudges } from './oauthReconnect';
import type { Upstream } from './queries';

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
    ...renderHook(() => useOAuthReconnectNudges([upstream]), { wrapper }),
  };
}

afterEach(() => {
  vi.useRealTimers();
  vi.mocked(getJson).mockReset();
});

describe('OAuth status the viewer may not read', () => {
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
    expect(vi.mocked(getJson)).toHaveBeenCalledTimes(1);
    unmount();
    client.clear();
  });

  it('still reports a status check that failed for another reason', async () => {
    vi.mocked(getJson).mockRejectedValue(
      new ApiError(500, 'internal', null, 'boom'),
    );
    const { result, unmount, client } = renderNudges();

    await waitFor(() => expect(result.current.isError).toBe(true));
    unmount();
    client.clear();
  });
});
