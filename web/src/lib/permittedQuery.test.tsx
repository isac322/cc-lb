// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, renderHook, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { type AuthSession, isPermissionDenied } from './api';
import { AuthSessionProvider } from './authSession';
import {
  usePermittedInfiniteQuery,
  usePermittedPolledData,
  usePermittedQuery,
} from './permittedQuery';

function makeSession(overrides: Partial<AuthSession> = {}): AuthSession {
  return {
    authority: 'https://example.cloudflareaccess.com',
    auth_mode: 'external',
    kind: 'human',
    provider_id: 'cf',
    subject: 'sub-1',
    email: 'dev@example.com',
    display_name: 'Dev',
    actor_id: 'actor-1',
    actor_etag: 1,
    mode: 'enforce',
    permissions: [],
    catalog_epoch: 1,
    settings_etag: 1,
    expires_at_unix_secs: 2_000_000_000,
    view_as: null,
    ...overrides,
  };
}

function makeWrapper(session: AuthSession) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return function Wrapper({ children }: { children: ReactNode }) {
    return (
      <QueryClientProvider client={client}>
        <AuthSessionProvider session={session} refreshSession={async () => {}}>
          {children}
        </AuthSessionProvider>
      </QueryClientProvider>
    );
  };
}

describe('permittedQuery pre-flight gating', () => {
  it('returns denied synchronously with zero fetches and isPending=false when permission is missing', async () => {
    const queryFn = vi.fn().mockResolvedValue({ ok: true });
    const { result } = renderHook(
      () =>
        usePermittedQuery('audit_logs:read', {
          queryKey: ['test', 'audit'],
          queryFn,
        }),
      { wrapper: makeWrapper(makeSession({ permissions: ['usage:read'] })) },
    );

    expect(result.current.isPending).toBe(false);
    expect(result.current.isLoading).toBe(false);
    expect(result.current.isFetching).toBe(false);
    expect(result.current.isError).toBe(true);
    expect(isPermissionDenied(result.current.error)).toBe(true);
    expect(queryFn).not.toHaveBeenCalled();

    await act(async () => {
      await result.current.refetch();
    });
    expect(queryFn).not.toHaveBeenCalled();
  });

  it('does not fabricate a permission error when the caller disabled the query', () => {
    const queryFn = vi.fn().mockResolvedValue({ ok: true });
    const { result } = renderHook(
      () =>
        usePermittedQuery('principal_keys:list', {
          queryKey: ['test', 'keys'],
          enabled: false,
          queryFn,
        }),
      { wrapper: makeWrapper(makeSession({ permissions: [] })) },
    );

    expect(result.current.isError).toBe(false);
    expect(result.current.error).toBeNull();
    expect(queryFn).not.toHaveBeenCalled();
  });

  it('masks cached data when permission is revoked while caller polling is paused', async () => {
    const queryFn = vi.fn().mockResolvedValue({ active: 5 });
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    let currentSession = makeSession({ permissions: ['cache_keepalive:read'] });
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>
        <AuthSessionProvider
          session={currentSession}
          refreshSession={async () => {}}
        >
          {children}
        </AuthSessionProvider>
      </QueryClientProvider>
    );

    const { result, rerender } = renderHook(
      ({ enabled }: { enabled: boolean }) =>
        usePermittedPolledData(
          'cache_keepalive:read',
          {
            queryKey: ['test', 'keepalive-paused'],
            enabled,
            queryFn,
          },
          5_000,
        ),
      { initialProps: { enabled: true }, wrapper },
    );

    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data).toEqual({ active: 5 });

    currentSession = makeSession({ permissions: [] });
    rerender({ enabled: false });

    expect(result.current.data).toBeUndefined();
    expect(result.current.isError).toBe(false);
    expect(result.current.error).toBeNull();
    expect(queryFn).toHaveBeenCalledTimes(1);
  });

  it('fetches normally when permission is granted or mode is off without view_as', async () => {
    const queryFn = vi.fn().mockResolvedValue({ ok: true });
    const { result } = renderHook(
      () =>
        usePermittedQuery('audit_logs:read', {
          queryKey: ['test', 'audit-off'],
          queryFn,
        }),
      { wrapper: makeWrapper(makeSession({ mode: 'off', permissions: [] })) },
    );

    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data).toEqual({ ok: true });
    expect(queryFn).toHaveBeenCalledTimes(1);
  });

  it('enforces pre-flight gating in off mode when view_as is active', () => {
    const queryFn = vi.fn().mockResolvedValue({ ok: true });
    const { result } = renderHook(
      () =>
        usePermittedQuery('config:read', {
          queryKey: ['test', 'config-view-as'],
          queryFn,
        }),
      {
        wrapper: makeWrapper(
          makeSession({
            mode: 'off',
            permissions: ['usage:read'],
            view_as: {
              role_id: 'builtin:viewer',
              role_name: 'Viewer',
              role_kind: 'builtin',
            },
          }),
        ),
      },
    );

    expect(result.current.isPending).toBe(false);
    expect(isPermissionDenied(result.current.error)).toBe(true);
    expect(queryFn).not.toHaveBeenCalled();
  });

  it('masks cached data when role switches to denied and resumes when re-allowed', async () => {
    const queryFn = vi.fn().mockResolvedValue({ count: 3 });
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    let currentSession = makeSession({ permissions: ['config:read'] });
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>
        <AuthSessionProvider
          session={currentSession}
          refreshSession={async () => {}}
        >
          {children}
        </AuthSessionProvider>
      </QueryClientProvider>
    );

    const { result, rerender } = renderHook(
      () =>
        usePermittedQuery('config:read', {
          queryKey: ['test', 'config-switch'],
          queryFn,
        }),
      { wrapper },
    );

    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data).toEqual({ count: 3 });

    currentSession = makeSession({ permissions: [] });
    rerender();

    expect(result.current.data).toBeUndefined();
    expect(result.current.isPending).toBe(false);
    expect(isPermissionDenied(result.current.error)).toBe(true);
    expect(queryFn).toHaveBeenCalledTimes(1);

    currentSession = makeSession({ permissions: ['config:read'] });
    rerender();

    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data).toEqual({ count: 3 });
  });

  it('gates polled and infinite queries without firing requests or pagination', async () => {
    const polledFn = vi.fn().mockResolvedValue({ upstreams: [] });
    const infiniteFn = vi.fn().mockResolvedValue({ items: [], next: null });

    const polled = renderHook(
      () =>
        usePermittedPolledData(
          'upstreams:read',
          {
            queryKey: ['test', 'polled'],
            queryFn: polledFn,
          },
          5_000,
        ),
      { wrapper: makeWrapper(makeSession({ permissions: [] })) },
    );

    expect(polled.result.current.isPending).toBe(false);
    expect(isPermissionDenied(polled.result.current.error)).toBe(true);
    expect(polledFn).not.toHaveBeenCalled();

    const infinite = renderHook(
      () =>
        usePermittedInfiniteQuery('audit_logs:read', {
          queryKey: ['test', 'infinite'],
          initialPageParam: null as string | null,
          queryFn: infiniteFn,
          getNextPageParam: () => undefined,
        }),
      { wrapper: makeWrapper(makeSession({ permissions: [] })) },
    );

    expect(infinite.result.current.isPending).toBe(false);
    expect(isPermissionDenied(infinite.result.current.error)).toBe(true);
    expect(infinite.result.current.hasNextPage).toBe(false);
    expect(infiniteFn).not.toHaveBeenCalled();

    await act(async () => {
      await infinite.result.current.fetchNextPage();
    });
    expect(infiniteFn).not.toHaveBeenCalled();
  });
});
