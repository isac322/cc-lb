import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, renderHook, waitFor } from '@testing-library/react';
import { createElement, type ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { Upstream } from '../../api';
import { useOAuthReconnectNudges } from '../../oauthReconnect';
import {
  qk,
  useOAuthComplete,
  useOAuthStart,
  useTriggerSubscriptionMetadataRefresh,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
  useUpstreams,
} from '../../queries';

const UPSTREAM_ID = '00000000-0000-0000-0000-000000000001';

function makeWrapper(client: QueryClient) {
  return function Wrapper({ children }: { children: ReactNode }) {
    return createElement(QueryClientProvider, { client }, children);
  };
}

function jsonResponse(body: unknown, init?: ResponseInit) {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { 'Content-Type': 'application/json' },
    ...init,
  });
}

beforeEach(() => {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const url =
        typeof input === 'string'
          ? input
          : input instanceof URL
            ? input.toString()
            : input.url;
      if (url.endsWith('/oauth/start')) {
        return jsonResponse({
          authorize_url: 'https://example.test/auth',
          state_token: 'state',
          revision: 1,
        });
      }
      if (url.endsWith('/oauth/complete')) {
        return jsonResponse({
          upstream_id: UPSTREAM_ID,
          expires_at_unix_secs: 9_999_999_999,
          access_token_fingerprint: 'abcd1234',
        });
      }
      return new Response('not found', { status: 404 });
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('OAuth invalidation contract', () => {
  test('useOAuthComplete success invalidates oauth status, runtime status, subscription metadata, and upstreams', async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const invalidateSpy = vi.spyOn(client, 'invalidateQueries');
    const { result } = renderHook(() => useOAuthComplete(), {
      wrapper: makeWrapper(client),
    });

    await result.current.mutateAsync({
      id: UPSTREAM_ID,
      state_token: 'state',
      code: 'code',
    });
    const invalidatedKeys = invalidateSpy.mock.calls.map(
      ([arg]) => arg?.queryKey,
    );
    expect(invalidatedKeys).toEqual(
      expect.arrayContaining([
        qk.upstreams,
        qk.status,
        qk.upstreamOauthStatus(UPSTREAM_ID),
        qk.upstreamSubscriptionMetadata(UPSTREAM_ID),
      ]),
    );
  });

  test('successful reconnect refreshes both inventory nudges and selected account detail without waiting for polling', async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    let connected = false;
    const requests: string[] = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string) => {
        requests.push(url);
        if (url.endsWith('/oauth/complete')) {
          connected = true;
          return jsonResponse({ upstream_id: UPSTREAM_ID });
        }
        const oauth = {
          status: connected ? 'active' : 'missing',
          has_credentials: connected,
          expires_at_unix_secs: null,
          refresh_token_present: connected,
          refresh_token_expires_at_unix_secs: null,
          mode: connected ? 'refreshing' : null,
          can_refresh: connected,
        } satisfies NonNullable<Upstream['oauth_reconnect']>;
        if (url.endsWith('/oauth/status')) {
          return jsonResponse({
            ...oauth,
            upstream_id: UPSTREAM_ID,
            kind: 'anthropic_oauth',
            scopes: [],
            account_email: connected ? 'connected@example.test' : null,
          });
        }
        return jsonResponse({
          upstreams: [
            {
              id: UPSTREAM_ID,
              kind: 'anthropic_oauth',
              status: { last_apply_error: null },
              oauth_reconnect: oauth,
            },
          ],
        });
      }),
    );
    const { result, unmount } = renderHook(
      () => {
        const inventory = useUpstreams();
        const detail = useUpstreamOAuthStatus(UPSTREAM_ID);
        const complete = useOAuthComplete();
        const { nudges } = useOAuthReconnectNudges(inventory.data?.upstreams);
        return { detail, complete, nudges };
      },
      { wrapper: makeWrapper(client) },
    );
    await waitFor(() => {
      expect(result.current.nudges.get(UPSTREAM_ID)?.reason).toBe(
        'not_connected',
      );
      expect(result.current.detail.data?.account_email).toBeNull();
    });
    expect(
      requests.filter((url) => url.endsWith('/oauth/status')),
    ).toHaveLength(1);

    await act(() =>
      result.current.complete.mutateAsync({
        id: UPSTREAM_ID,
        state_token: 'state',
        code: 'code',
      }),
    );
    await waitFor(() => {
      expect(result.current.nudges.size).toBe(0);
      expect(result.current.detail.data?.account_email).toBe(
        'connected@example.test',
      );
    });
    expect(
      requests.filter((url) => url.endsWith('/admin/v1/upstreams')),
    ).toHaveLength(2);
    expect(
      requests.filter((url) => url.endsWith('/oauth/status')),
    ).toHaveLength(2);
    unmount();
    client.clear();
  });

  test('manual metadata refresh updates the inventory plan and keeps selected account detail separate', async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const inventoryUrl = '/admin/v1/upstreams';
    const metadataUrl = `${inventoryUrl}/${UPSTREAM_ID}/subscription-metadata`;
    let refreshed = false;
    const fetchMock = vi.fn(async (url: string) => {
      if (url === inventoryUrl) {
        return jsonResponse({
          upstreams: [
            {
              id: UPSTREAM_ID,
              kind: 'anthropic_oauth',
              subscription_plan: {
                organization_metadata: {
                  organization_type: refreshed ? 'claude_max' : 'claude_pro',
                  rate_limit_tier: null,
                },
              },
            },
          ],
        });
      }
      if (url === `${metadataUrl}/refresh`) refreshed = true;
      if (url === metadataUrl || url === `${metadataUrl}/refresh`) {
        return jsonResponse({
          upstream_id: UPSTREAM_ID,
          subscription_metadata: null,
          organization_metadata: null,
          account_email: refreshed
            ? 'after@example.test'
            : 'before@example.test',
        });
      }
      return new Response('not found', { status: 404 });
    });
    vi.stubGlobal('fetch', fetchMock);

    const { result, unmount } = renderHook(
      () => ({
        inventory: useUpstreams(),
        selected: useUpstreamSubscriptionMetadata(UPSTREAM_ID),
        refresh: useTriggerSubscriptionMetadataRefresh(),
      }),
      { wrapper: makeWrapper(client) },
    );
    try {
      await waitFor(() => {
        expect(
          result.current.inventory.data?.upstreams[0]?.subscription_plan,
        ).toMatchObject({
          organization_metadata: { organization_type: 'claude_pro' },
        });
        expect(result.current.selected.data?.account_email).toBe(
          'before@example.test',
        );
      });
      await act(() => result.current.refresh.mutateAsync(UPSTREAM_ID));
      await waitFor(() => {
        expect(
          result.current.inventory.data?.upstreams[0]?.subscription_plan,
        ).toMatchObject({
          organization_metadata: { organization_type: 'claude_max' },
        });
        expect(result.current.selected.data?.account_email).toBe(
          'after@example.test',
        );
      });
      expect(fetchMock.mock.calls.map(([url]) => url).sort()).toEqual([
        inventoryUrl,
        inventoryUrl,
        metadataUrl,
        metadataUrl,
        `${metadataUrl}/refresh`,
      ]);
    } finally {
      unmount();
      client.clear();
    }
  });

  test('useOAuthStart success invalidates nothing - reconnect alone must not flip OAuth Status', async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const invalidateSpy = vi.spyOn(client, 'invalidateQueries');
    const { result } = renderHook(() => useOAuthStart(), {
      wrapper: makeWrapper(client),
    });

    await result.current.mutateAsync({ id: UPSTREAM_ID });

    expect(invalidateSpy).not.toHaveBeenCalled();
  });
});
