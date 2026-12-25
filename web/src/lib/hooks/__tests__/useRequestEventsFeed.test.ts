// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, renderHook, waitFor } from '@testing-library/react';
import { createElement, type ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type {
  RecentEventsPayload,
  RequestEvent,
  RequestEventUpdate,
} from '../../api';
import {
  buildRequestEventsHistoryFilters,
  buildRequestEventsLiveFilters,
  useRequestEventsFeed,
} from '../../useRequestEventsFeed';

const mocks = vi.hoisted(() => {
  const live = {
    eventsMap: new Map(),
    version: 0,
    status: 'live' as const,
    lastActivityAt: null,
    lastCursor: null,
    error: null,
    malformedFrameCount: 0,
    permanentFailure: false,
    permanentFailureSince: null,
    reconnectAttempts: 0,
    forceReconnect: vi.fn(),
  };
  const recent = {
    data: undefined as RecentEventsPayload | undefined,
    isPending: true,
    isPlaceholderData: false,
    isFetching: true,
    isError: false,
    error: null as Error | null,
    refetch: vi.fn(),
  };
  return {
    live,
    recent,
    useLiveEventStream: vi.fn(() => live),
    useRecentEventsPage: vi.fn(() => recent),
    recentEventsPageQueryOptions: vi.fn((filters, pageParam) => ({
      queryKey: ['events', filters, pageParam],
      queryFn: async (_context: { signal: AbortSignal }) => ({
        events: [],
        observed: true,
        count: 0,
        limit: 500,
      }),
    })),
  };
});

vi.mock('../../useLiveEventStream', () => ({
  useLiveEventStream: mocks.useLiveEventStream,
}));

vi.mock('../../queries', () => ({
  getRecentEventsCursor: (event: RequestEvent) => ({
    ts_ms: event.ts_ms ?? 0,
    event_id: event.event_id ?? event.request_id,
  }),
  recentEventsPageQueryOptions: mocks.recentEventsPageQueryOptions,
  useRecentEventsPage: mocks.useRecentEventsPage,
}));

function makeEvent(index: number): RequestEvent {
  return {
    event_id: `event-${index}`,
    request_id: `request-${index}`,
    ts: index / 1000,
    ts_ms: index,
    principal_id: 'principal-a',
    status: 200,
    duration_ms: 10,
  };
}

function makePartial(index: number): RequestEventUpdate {
  return {
    phase: 'partial',
    payload: {
      event_id: `event-${index}`,
      request_id: `request-${index}`,
      ts: index / 1000,
      ts_ms: index,
      principal_id: 'principal-a',
    },
  };
}

function makeFinal(index: number): RequestEventUpdate {
  return {
    phase: 'final',
    payload: {
      event: makeEvent(index),
      cursor: index,
    },
  };
}

function makeWrapper(client: QueryClient) {
  return function Wrapper({ children }: { readonly children: ReactNode }) {
    return createElement(QueryClientProvider, { client }, children);
  };
}

describe('request event feed query filters', () => {
  it.each([
    ['messages', { event_kind: 'messages' }],
    ['renewal', { event_kind: 'renewal' }],
    ['all', { source_kind: 'all' }],
  ] as const)(
    'serializes %s without losing its backend meaning',
    (kind, expected) => {
      expect(buildRequestEventsHistoryFilters({ event_kind: kind })).toEqual(
        expected,
      );
      expect(buildRequestEventsLiveFilters({ event_kind: kind })).toEqual(
        expected,
      );
    },
  );

  it('serializes a provider event-kind set as one backend filter', () => {
    const filters = {
      event_kind_set: ['gemini_generate_content', 'gemini_predict'] as const,
    };
    expect(buildRequestEventsHistoryFilters(filters)).toEqual({
      event_kind: 'gemini_generate_content,gemini_predict',
    });
    expect(buildRequestEventsLiveFilters(filters)).toEqual({
      event_kind: 'gemini_generate_content,gemini_predict',
    });
  });
  it('keeps All kinds in bounded errors history without restricting live corrections', () => {
    const filters = {
      event_kind: 'all' as const,
      status: 'errors' as const,
      since_unix_secs: 100,
      until_unix_secs: 200,
    };
    expect(buildRequestEventsHistoryFilters(filters)).toEqual({
      source_kind: 'all',
      status_class: 'errors',
      since_unix_secs: '100',
      until_unix_secs: '200',
    });
    expect(buildRequestEventsLiveFilters(filters)).toEqual({
      source_kind: 'all',
    });
  });
});

describe('useRequestEventsFeed', () => {
  beforeEach(() => {
    mocks.live.eventsMap.clear();
    mocks.live.version = 0;
    mocks.recent.data = {
      events: Array.from({ length: 500 }, (_, offset) =>
        makeEvent(500 - offset),
      ),
      observed: true,
      count: 500,
      limit: 500,
    };
    mocks.recent.isPending = false;
    mocks.recent.isPlaceholderData = false;
    mocks.recent.isFetching = false;
    mocks.recent.error = null;
    mocks.recent.refetch.mockReset();
    mocks.recentEventsPageQueryOptions.mockClear();
    mocks.useRecentEventsPage.mockClear();
    mocks.useLiveEventStream.mockClear();
  });

  afterEach(() => {
    vi.clearAllMocks();
  });

  it('waits for the current history watermark instead of seeding a new scope from placeholder data', () => {
    mocks.recent.data = {
      events: [makeEvent(500)],
      observed: true,
      count: 1,
      limit: 50,
      cursor: 900,
    };
    const client = new QueryClient();
    const { rerender } = renderHook(
      ({ principal }) =>
        useRequestEventsFeed({
          filters: { principal_id: principal },
          initialHistoryLimit: 50,
          mode: 'infinite',
        }),
      {
        initialProps: { principal: 'principal-a' },
        wrapper: makeWrapper(client),
      },
    );
    expect(mocks.useLiveEventStream).toHaveBeenLastCalledWith(
      { principal_id: 'principal-a' },
      { enabled: true, seedCursor: '900' },
    );

    mocks.recent.isPlaceholderData = true;
    rerender({ principal: 'principal-b' });
    expect(mocks.useLiveEventStream).toHaveBeenLastCalledWith(
      { principal_id: 'principal-b' },
      { enabled: false },
    );

    mocks.recent.isPlaceholderData = false;
    mocks.recent.data = {
      events: [],
      observed: true,
      count: 0,
      limit: 50,
      cursor: 901,
    };
    rerender({ principal: 'principal-b' });
    expect(mocks.useLiveEventStream).toHaveBeenLastCalledWith(
      { principal_id: 'principal-b' },
      { enabled: true, seedCursor: '901' },
    );
  });

  it('fills the next 50-row window even when live events arrived since the first page', async () => {
    mocks.recent.data = {
      events: Array.from({ length: 50 }, (_, offset) =>
        makeEvent(500 - offset),
      ),
      observed: true,
      count: 50,
      limit: 50,
      cursor: 600,
    };
    const client = new QueryClient();
    const older = Promise.withResolvers<RecentEventsPayload>();
    client.fetchQuery = vi.fn(() => older.promise) as typeof client.fetchQuery;

    const { result, rerender } = renderHook(
      () => useRequestEventsFeed({ initialHistoryLimit: 50, mode: 'infinite' }),
      { wrapper: makeWrapper(client) },
    );
    expect(result.current.pageRows).toHaveLength(50);
    mocks.live.eventsMap.set('event-501', {
      phase: 'final',
      event: makeEvent(501),
    });
    mocks.live.version += 1;
    rerender();

    let loading: Promise<void> | undefined;
    act(() => {
      loading = result.current.loadMore();
    });
    expect(client.fetchQuery).toHaveBeenCalledOnce();
    expect(mocks.recentEventsPageQueryOptions).toHaveBeenLastCalledWith(
      {},
      { kind: 'cursor', limit: 50, ts_ms: 451, event_id: 'event-451' },
    );
    await act(async () => {
      // This final also appears in the history response. Use the same identity.
      mocks.live.eventsMap.set('event-449', {
        phase: 'final',
        event: makeEvent(449),
      });
      mocks.live.version += 1;
      rerender();
      older.resolve({
        events: Array.from({ length: 50 }, (_, offset) =>
          makeEvent(450 - offset),
        ),
        observed: true,
        count: 50,
        limit: 50,
        cursor: 700,
      });
      await loading;
    });
    expect(result.current.pageRows.map((row) => row.event_id)).toEqual(
      Array.from({ length: 100 }, (_, offset) => `event-${501 - offset}`),
    );
    expect(mocks.useLiveEventStream).toHaveBeenLastCalledWith(
      {},
      { enabled: true, seedCursor: '600' },
    );
  });

  describe('a search that ran out of time', () => {
    const page = (
      ids: readonly number[],
      searchedTo: number | null,
    ): RecentEventsPayload => ({
      events: ids.map(makeEvent),
      observed: ids.length > 0,
      count: ids.length,
      limit: 50,
      cursor: 600,
      searched_to_ts_ms: searchedTo,
    });
    const range = (newest: number, length: number) =>
      Array.from({ length }, (_, offset) => newest - offset);
    const setup = (
      initial: RecentEventsPayload,
      responses: readonly (RecentEventsPayload | Error)[],
      mode: 'paged' | 'infinite' = 'paged',
    ) => {
      mocks.recent.data = initial;
      const client = new QueryClient();
      const pending = [...responses];
      client.fetchQuery = vi.fn(async () => {
        const next = pending.shift();
        if (next instanceof Error) throw next;
        return next;
      }) as typeof client.fetchQuery;
      return renderHook(
        () => useRequestEventsFeed({ initialHistoryLimit: 50, mode }),
        { wrapper: makeWrapper(client) },
      );
    };
    const ids = (rows: readonly { event_id?: string }[]) =>
      rows.map((row) => row.event_id);
    const names = (numbers: readonly number[]) =>
      numbers.map((number) => `event-${number}`);

    it('resumes below the searched time until the range is exhausted', async () => {
      const { result } = setup(page([], 900), [page([], 500), page([7], null)]);
      expect(result.current.searchedToMs).toBe(900);
      expect(result.current.hasMore).toBe(false);

      await act(() => result.current.searchOlder());
      expect(mocks.recentEventsPageQueryOptions).toHaveBeenLastCalledWith(
        {},
        { kind: 'cursor', limit: 50, ts_ms: 900 },
      );
      expect(result.current.searchedToMs).toBe(500);

      await act(() => result.current.searchOlder());
      expect(ids(result.current.pageRows)).toEqual(names([7]));
      expect(result.current.searchedToMs).toBeNull();
      expect(result.current.hasMore).toBe(false);
    });

    it('retries a failed search from the time it reached', async () => {
      const { result } = setup(page([], 900), [
        page([], 500),
        new Error('Server is away'),
        page([7], null),
      ]);
      await act(() => result.current.searchOlder());
      await act(() => result.current.searchOlder());
      expect(result.current.error?.message).toBe('Server is away');
      expect(result.current.searchedToMs).toBe(500);

      await act(async () => result.current.retry());
      expect(mocks.recentEventsPageQueryOptions).toHaveBeenLastCalledWith(
        {},
        { kind: 'cursor', limit: 50, ts_ms: 500 },
      );
      expect(mocks.recent.refetch).not.toHaveBeenCalled();
      expect(result.current.error).toBeNull();
      expect(ids(result.current.pageRows)).toEqual(names([7]));
    });

    it.each(['paged', 'infinite'] as const)(
      'retries a failed next page of a %s feed from its last row',
      async (mode) => {
        const { result } = setup(
          page(range(500, 50), null),
          [new Error('Server is away'), page([7], null)],
          mode,
        );
        await act(() => result.current.loadMore());
        expect(result.current.error?.message).toBe('Server is away');

        await act(async () => result.current.retry());
        expect(mocks.recentEventsPageQueryOptions).toHaveBeenLastCalledWith(
          {},
          { kind: 'cursor', limit: 50, ts_ms: 451, event_id: 'event-451' },
        );
        expect(mocks.recent.refetch).not.toHaveBeenCalled();
        expect(result.current.error).toBeNull();
        expect(ids(result.current.pageRows)).toContain('event-7');
      },
    );

    it('fills the open page first and leaves the rest to Next', async () => {
      const { result } = setup(page(range(500, 30), 460), [
        page(range(450, 50), null),
      ]);
      await act(() => result.current.searchOlder());
      expect(ids(result.current.pageRows)).toEqual(
        names([...range(500, 30), ...range(450, 20)]),
      );
      expect(result.current.searchedToMs).toBeNull();
      expect(result.current.hasMore).toBe(true);
    });

    it('extends a later page without losing or repeating rows', async () => {
      const { result } = setup(page(range(500, 50), null), [
        page(range(450, 10), 400),
        page(range(399, 50), 300),
      ]);
      await act(() => result.current.nextPage());
      expect(result.current.page).toBe(1);
      expect(result.current.searchedToMs).toBe(400);

      await act(() => result.current.searchOlder());
      expect(ids(result.current.pageRows)).toEqual(
        names([...range(450, 10), ...range(399, 40)]),
      );
      // Ten found rows still wait behind Next, so no search is offered yet.
      expect(result.current.searchedToMs).toBeNull();
      expect(result.current.hasMore).toBe(true);

      await act(() => result.current.nextPage());
      expect(ids(result.current.pageRows)).toEqual(names(range(359, 10)));
      expect(result.current.searchedToMs).toBe(300);
    });

    it('restarts from the newest rows on refresh so none are skipped', async () => {
      const { result } = setup(page([], 900), [page(range(950, 10), null)]);
      mocks.recent.refetch.mockResolvedValueOnce({
        data: page(range(1_000, 50), null),
      });
      await act(async () => result.current.refresh());
      expect(result.current.searchedToMs).toBeNull();
      expect(result.current.hasMore).toBe(true);

      await act(() => result.current.nextPage());
      expect(mocks.recentEventsPageQueryOptions).toHaveBeenLastCalledWith(
        {},
        { kind: 'cursor', limit: 50, ts_ms: 951, event_id: 'event-951' },
      );
      expect(ids(result.current.pageRows)).toEqual(names(range(950, 10)));
    });

    it.each(['filter change', 'refresh', 'unmount'] as const)(
      'aborts an older search on %s',
      async (cause) => {
        mocks.recent.data = page([], 900);
        const signals: AbortSignal[] = [];
        mocks.recentEventsPageQueryOptions.mockImplementationOnce(
          (filters, pageParam) => ({
            queryKey: ['events', filters, pageParam],
            queryFn: ({ signal }: { signal: AbortSignal }) => {
              signals.push(signal);
              return new Promise<never>(() => {});
            },
          }),
        );
        const { result, rerender, unmount } = renderHook(
          ({ model }) => useRequestEventsFeed({ filters: { model } }),
          {
            initialProps: { model: 'a' },
            wrapper: makeWrapper(new QueryClient()),
          },
        );
        act(() => {
          void result.current.searchOlder();
        });
        expect(result.current.searchingOlder).toBe(true);
        expect(signals[0].aborted).toBe(false);
        mocks.recent.refetch.mockResolvedValueOnce({ data: undefined });
        await act(async () => {
          if (cause === 'filter change') rerender({ model: 'b' });
          else if (cause === 'refresh') result.current.refresh();
          else unmount();
        });
        expect(signals[0].aborted).toBe(true);
        if (cause === 'unmount') return;
        expect(result.current.searchingOlder).toBe(false);
        expect(result.current.error).toBeNull();
      },
    );

    it('does not search by itself while an infinite feed scrolls', async () => {
      const { result } = setup(
        page(range(500, 3), 400),
        [page([9], null)],
        'infinite',
      );
      expect(result.current.hasMore).toBe(false);
      await act(() => result.current.loadMore());
      expect(result.current.searchedToMs).toBe(400);
      expect(result.current.capped).toBe(false);
      await act(() => result.current.searchOlder());
      expect(ids(result.current.pageRows)).toEqual(
        names([...range(500, 3), 9]),
      );
    });
  });

  it('keeps the new scope at its first page when an older request resolves late', async () => {
    mocks.recent.data = {
      events: Array.from({ length: 50 }, (_, offset) =>
        makeEvent(500 - offset),
      ),
      observed: true,
      count: 50,
      limit: 50,
      cursor: 600,
    };
    const client = new QueryClient();
    const older = Promise.withResolvers<RecentEventsPayload>();
    client.fetchQuery = vi.fn(() => older.promise) as typeof client.fetchQuery;
    const { result, rerender } = renderHook(
      ({ principal }) =>
        useRequestEventsFeed({
          filters: { principal_id: principal },
          initialHistoryLimit: 50,
          mode: 'infinite',
        }),
      {
        initialProps: { principal: 'principal-a' },
        wrapper: makeWrapper(client),
      },
    );
    let loading: Promise<void> | undefined;
    act(() => {
      loading = result.current.loadMore();
    });
    expect(result.current.loadingNext).toBe(true);

    mocks.recent.data = {
      events: [{ ...makeEvent(100), principal_id: 'principal-b' }],
      observed: true,
      count: 1,
      limit: 50,
      cursor: 700,
    };
    rerender({ principal: 'principal-b' });
    await act(async () => {
      older.resolve({
        events: [makeEvent(450)],
        observed: true,
        count: 1,
        limit: 50,
      });
      await loading;
    });
    expect(result.current.rows.map((row) => row.event_id)).toEqual([
      'event-100',
    ]);
    expect(result.current.visibleCount).toBe(50);
    expect(result.current.hasMore).toBe(false);
    expect(result.current.loadingNext).toBe(false);
    expect(mocks.useLiveEventStream).toHaveBeenLastCalledWith(
      { principal_id: 'principal-b' },
      { enabled: true, seedCursor: '700' },
    );
  });

  it('retains 500 history rows in 50-row pages and anchors the next cursor to history', async () => {
    const nextBatch: RecentEventsPayload = {
      events: [makeEvent(0)],
      observed: true,
      count: 1,
      limit: 500,
    };
    const client = new QueryClient();
    client.fetchQuery = vi.fn(
      async () => nextBatch,
    ) as typeof client.fetchQuery;
    const { result, rerender } = renderHook(
      () =>
        useRequestEventsFeed({
          filters: { principal_id: 'principal-a' },
          initialHistoryLimit: 500,
          pageSize: 50,
        }),
      { wrapper: makeWrapper(client) },
    );

    await waitFor(() => expect(result.current.rows).toHaveLength(500));
    expect(result.current.pageRows).toHaveLength(50);
    expect(result.current.pageRows[49]?.request_id).toBe('request-451');

    for (let page = 1; page < 10; page += 1) {
      await act(async () => {
        await result.current.nextPage();
      });
    }
    expect(result.current.page).toBe(9);
    expect(result.current.pageRows[0]?.request_id).toBe('request-50');
    expect(result.current.pageRows[49]?.request_id).toBe('request-1');

    mocks.live.eventsMap.set('event-1001', {
      phase: 'final',
      event: makeEvent(1001),
    });
    mocks.live.version += 1;
    act(() => rerender());
    expect(result.current.pageRows[0]?.request_id).toBe('request-50');
    expect(result.current.pageRows[49]?.request_id).toBe('request-1');
    expect(result.current.filteredRows[0]?.request_id).toBe('request-1001');

    await act(async () => {
      await result.current.nextPage();
    });
    expect(result.current.page).toBe(10);
    expect(result.current.pageRows[0]?.request_id).toBe('request-0');
    const cursor = mocks.recentEventsPageQueryOptions.mock.calls.at(-1)?.[1];
    expect(cursor).toMatchObject({ kind: 'cursor', event_id: 'event-1' });

    for (let page = 0; page < 10; page += 1) {
      await act(async () => {
        await result.current.previousPage();
      });
    }
    await act(async () => {
      await result.current.nextPage();
    });
    expect(result.current.page).toBe(1);
    expect(result.current.pageRows[0]?.request_id).toBe('request-451');
  });
  it('pages a late final whose timestamp falls below the initial 50 rows', async () => {
    const client = new QueryClient();
    const { result, rerender } = renderHook(
      () =>
        useRequestEventsFeed({
          filters: { principal_id: 'principal-a' },
          initialHistoryLimit: 500,
          pageSize: 50,
        }),
      { wrapper: makeWrapper(client) },
    );

    await waitFor(() => expect(result.current.rows).toHaveLength(500));
    mocks.live.eventsMap.set('late-event', {
      phase: 'final',
      event: {
        ...makeEvent(100),
        event_id: 'late-event',
        request_id: 'late-request',
      },
    });
    mocks.live.version += 1;
    act(() => rerender());

    const pagedRows = [];
    for (let page = 0; page < 8; page += 1) {
      await act(async () => {
        await result.current.nextPage();
      });
      pagedRows.push(...result.current.pageRows);
    }
    expect(pagedRows.some((row) => row.request_id === 'late-request')).toBe(
      true,
    );
  });

  it('flashes actual scoped arrivals once and does not flash initial history, page changes, or finalization', async () => {
    const client = new QueryClient();
    const { result, rerender } = renderHook(
      () =>
        useRequestEventsFeed({
          filters: { principal_id: 'principal-a' },
          initialHistoryLimit: 500,
          pageSize: 50,
        }),
      { wrapper: makeWrapper(client) },
    );

    await waitFor(() => expect(result.current.rows).toHaveLength(500));
    expect(result.current.liveFlashIds).toEqual(new Set());
    expect(mocks.useLiveEventStream).toHaveBeenCalledWith(
      { principal_id: 'principal-a' },
      { enabled: true },
    );

    await act(async () => {
      await result.current.nextPage();
    });
    expect(result.current.liveFlashIds).toEqual(new Set());

    mocks.live.eventsMap.set('event-1001', {
      phase: 'partial',
      event: makePartial(1001).payload,
    });
    mocks.live.version += 1;
    act(() => rerender());
    expect(result.current.liveFlashIds).toEqual(new Set(['event-1001']));
    expect(
      result.current.rows.find((row) => row.request_id === 'request-1001')
        ?._phase,
    ).toBe('partial');

    mocks.live.eventsMap.set('event-1001', {
      phase: 'final',
      event: makeFinal(1001).payload.event,
    });
    mocks.live.version += 1;
    act(() => rerender());
    expect(result.current.liveFlashIds).toEqual(new Set());
    expect(
      result.current.rows.find((row) => row.request_id === 'request-1001')
        ?._phase,
    ).toBe('final');
  });

  it('sends a provider event-kind set on history and live-tail requests', async () => {
    const client = new QueryClient();
    const { result } = renderHook(
      () =>
        useRequestEventsFeed({
          // A fresh array each render must not change the request identity.
          filters: {
            event_kind_set: ['gemini_generate_content', 'gemini_predict'],
          },
          initialHistoryLimit: 500,
          pageSize: 50,
        }),
      { wrapper: makeWrapper(client) },
    );

    await waitFor(() => expect(result.current.rows).toHaveLength(500));
    expect(mocks.useRecentEventsPage).toHaveBeenLastCalledWith(
      expect.objectContaining({
        event_kind: 'gemini_generate_content,gemini_predict',
      }),
      expect.anything(),
    );
    expect(mocks.useLiveEventStream).toHaveBeenLastCalledWith(
      expect.objectContaining({
        event_kind: 'gemini_generate_content,gemini_predict',
      }),
      { enabled: true },
    );
  });
});
