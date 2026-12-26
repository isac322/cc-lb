import {
  keepPreviousData,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRouteWithContext,
  createRouter,
  defaultStringifySearch,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {
  type ComponentProps,
  type ComponentType,
  createContext,
  type ReactNode,
  useContext,
  useSyncExternalStore,
} from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RecentEventsPayload, RequestEvent } from '../lib/api';
import { filterLogRows } from '../lib/logRows';
import type * as queries from '../lib/queries';
import type { RequestEventWithPhase } from '../lib/RequestEventTypes';
import type { LiveEventMap } from '../lib/upsertReducer';
import { Route } from '../routes/logs';
import type * as RequestEventsTableModule from './ui/RequestEventsTable';

const queryMocks = vi.hoisted(() => ({
  fetchRecentEventsPage: vi.fn(),
}));

type LiveStore = {
  readonly eventsMap: LiveEventMap;
  readonly listeners: Set<() => void>;
  version: number;
  readonly subscribe: (listener: () => void) => () => void;
  readonly getSnapshot: () => number;
};

// Each renderLogs call owns one LiveStore and provides it to its own React
// tree. The mocked hook reads the store from context at call time only, so a
// late publisher from an earlier render can only mutate the store it owns.
const LiveStoreContext = createContext<LiveStore | null>(null);

const liveStores: LiveStore[] = [];

const queryClients: QueryClient[] = [];

function createLiveStore(): LiveStore {
  const store: LiveStore = {
    eventsMap: new Map() as LiveEventMap,
    listeners: new Set<() => void>(),
    version: 0,
    subscribe: (listener) => {
      store.listeners.add(listener);
      return () => {
        store.listeners.delete(listener);
      };
    },
    getSnapshot: () => store.version,
  };
  liveStores.push(store);
  return store;
}

function createLivePublisher(store: LiveStore) {
  return (event: RequestEvent) => {
    act(() => {
      store.eventsMap.set(event.event_id ?? event.request_id, {
        phase: 'final',
        event,
      });
      store.version += 1;
      for (const listener of store.listeners) listener();
    });
  };
}

const mockEvents = Array.from({ length: 120 }, (_, i) => ({
  request_id: `req-${i}`,
  thread_id: i % 2 === 0 ? 'session-a' : 'session-b',
  ts: (1_000 - i) / 1_000,
  ts_ms: 1_000 - i,
  model: 'claude-3',
  event_kind: 'messages' as const,
  status: 200,
  duration_ms: 10,
  input_tokens: 100,
  cost_usd_micros: 10_000,
}));

function applyRecentFilters(
  events: readonly RequestEvent[],
  filters: Record<string, string | undefined>,
): RequestEvent[] {
  // Mirrors the backend model contract (`model_filter_matches`): lowercase the
  // needle minus a leading `claude-`; a row matches when its model starts with
  // the core or is a `claude-*` id containing it. An absent core means no
  // filter; a present one never matches a model-less row.
  const core = filters.model
    ?.trim()
    .toLowerCase()
    .replace(/^claude-/, '');
  return events.filter((event) => {
    if (filters.thread_id && event.thread_id !== filters.thread_id) {
      return false;
    }
    if (core) {
      const model = event.model?.toLowerCase() ?? '';
      const matches =
        model.startsWith(core) ||
        (model.startsWith('claude-') && model.slice(7).includes(core));
      if (!matches) return false;
    }
    if (
      filters.status_class &&
      filters.status_class !== `${Math.floor(event.status / 100)}xx`
    ) {
      return false;
    }
    return true;
  });
}

function makeRecentPage(
  filters: Record<string, string | undefined>,
  pageParam: queries.RecentEventsPageParam,
  sourceEvents: readonly RequestEvent[] = mockEvents,
): RecentEventsPayload {
  const filtered = applyRecentFilters(sourceEvents, filters);
  const start =
    pageParam.kind === 'initial'
      ? 0
      : filtered.findIndex((event) => {
          const eventTsMs = event.ts_ms ?? (event.ts ?? 0) * 1000;
          return (
            eventTsMs < pageParam.ts_ms ||
            (eventTsMs === pageParam.ts_ms &&
              event.request_id < (pageParam.event_id ?? ''))
          );
        });
  const pageStart = start < 0 ? filtered.length : start;
  const pageEvents = filtered.slice(pageStart, pageStart + pageParam.limit);
  return {
    events: pageEvents,
    observed: pageEvents.length > 0,
    count: pageEvents.length,
    limit: pageParam.limit,
  };
}

vi.mock('../lib/queries', async () => {
  const actual = await vi.importActual<typeof queries>('../lib/queries');
  return {
    ...actual,
    useUpstreams: () => ({ data: { upstreams: [] } }),
    usePrincipalNameMap: () => new Map(),
    useEventsHistogram: () => ({
      data: { buckets: [], bucket_ms: 60_000, bucket_count: 0 },
      isFetching: false,
      isError: false,
    }),
  };
});

vi.mock('../lib/hooks/useUpstreamStates', async () => {
  const { upstreamStatesOf } = await import(
    '../lib/test-utils/upstream-states'
  );
  return { useUpstreamStates: () => upstreamStatesOf() };
});

vi.mock('../lib/useLiveEventStream', () => ({
  useLiveEventStream: () => {
    const store = useContext(LiveStoreContext);
    if (store === null) {
      throw new Error(
        'useLiveEventStream mock rendered outside a renderLogs LiveStoreContext',
      );
    }
    return {
      eventsMap: store.eventsMap,
      version: useSyncExternalStore(
        store.subscribe,
        store.getSnapshot,
        store.getSnapshot,
      ),
      status: 'idle',
      permanentFailure: false,
    };
  },
}));

// Every test renders the real table unless it opts into the row-only table.
// The context is read only while the mocked table renders, after module init.
vi.mock('./ui/RequestEventsTable', async (importOriginal) => {
  const actual = await importOriginal<typeof RequestEventsTableModule>();
  return {
    ...actual,
    RequestEventsTable: (
      props: ComponentProps<typeof actual.RequestEventsTable>,
    ) => {
      if (!useContext(RowOnlyRequestEventsTableContext)) {
        return <actual.RequestEventsTable {...props} />;
      }
      return (
        <table>
          <tbody>
            {props.events.map((event) => {
              const eventKey = event.event_id ?? event.request_id;
              return (
                <tr data-request-id={eventKey} key={eventKey}>
                  <td>{eventKey}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      );
    },
  };
});

const RowOnlyRequestEventsTableContext = createContext(false);

/**
 * Swaps only the table leaf for bare rows. The feed, its paging and live merge
 * stay real, so a test that walks hundreds of rows asserts which rows show
 * without paying for each row's full presentation.
 */
function RowOnlyRequestEventsTable({ children }: { children: ReactNode }) {
  return (
    <RowOnlyRequestEventsTableContext.Provider value={true}>
      {children}
    </RowOnlyRequestEventsTableContext.Provider>
  );
}

global.URL.createObjectURL = vi.fn(() => 'blob:test');
global.URL.revokeObjectURL = vi.fn();

global.IntersectionObserver = class IntersectionObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
} as unknown as typeof global.IntersectionObserver;

async function renderLogs(
  search: Record<string, string> = {},
  options: { wrapper?: ComponentType<{ children: ReactNode }> } = {},
) {
  const queryClient = new QueryClient({
    defaultOptions: {
      queries: {
        retry: false,
        placeholderData: keepPreviousData,
      },
    },
  });
  queryClients.push(queryClient);
  const rootRoute = createRootRouteWithContext<{
    queryClient: QueryClient;
  }>()({ component: Outlet });
  // File routes receive this metadata from routeTree.gen.ts in the app.
  Object.assign(Route.options, {
    id: '/logs',
    path: '/logs',
    getParentRoute: () => rootRoute,
  });
  const searchStr = defaultStringifySearch(search);
  const router = createRouter({
    routeTree: rootRoute.addChildren([Route]),
    context: { queryClient },
    history: createMemoryHistory({
      initialEntries: [`/logs${searchStr}`],
    }),
  });
  await router.load();
  const liveStore = createLiveStore();
  const view = render(
    <LiveStoreContext.Provider value={liveStore}>
      <QueryClientProvider client={queryClient}>
        <RouterProvider router={router} />
      </QueryClientProvider>
    </LiveStoreContext.Provider>,
    { wrapper: options.wrapper },
  );
  await screen.findByRole('combobox', { name: 'Filter requests' });
  return { ...view, router, publishLiveEvent: createLivePublisher(liveStore) };
}

function rowIds(table: HTMLElement) {
  return Array.from(
    table.querySelectorAll<HTMLTableRowElement>('tbody tr[data-request-id]'),
    (row) => row.dataset.requestId,
  );
}

function expectedRows(events: readonly RequestEvent[]) {
  return events.map((event) => event.request_id);
}

// jsdom has no scrolling.
Element.prototype.scrollIntoView ??= () => {};

describe('LogsPage', () => {
  beforeEach(() => {
    queryMocks.fetchRecentEventsPage.mockImplementation(makeRecentPage);
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        const url = new URL(String(input), 'http://localhost');
        if (url.pathname === '/admin/v1/events/detail') {
          return Response.json({
            ...mockEvents[0],
            request_id: url.searchParams.get('id'),
            model: 'gpt-5',
            status: 500,
          });
        }
        if (url.pathname !== '/admin/v1/events/recent') {
          throw new Error(`Unexpected request: ${url.pathname}`);
        }
        const { limit, until_ts_ms, until_event_id, ...filters } =
          Object.fromEntries(url.searchParams);
        const pageParam: queries.RecentEventsPageParam =
          until_ts_ms === undefined
            ? { kind: 'initial', limit: Number(limit) }
            : {
                kind: 'cursor',
                limit: Number(limit),
                ts_ms: Number(until_ts_ms),
                event_id: until_event_id,
              };
        return new Response(
          JSON.stringify(
            await queryMocks.fetchRecentEventsPage(filters, pageParam),
          ),
          { headers: { 'Content-Type': 'application/json' } },
        );
      }),
    );
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    queryMocks.fetchRecentEventsPage.mockReset();
    for (const queryClient of queryClients) queryClient.clear();
    queryClients.length = 0;
    for (const store of liveStores) {
      store.eventsMap.clear();
      store.listeners.clear();
    }
    liveStores.length = 0;
    vi.useRealTimers();
  });

  it('applies every row filter individually and in combination', () => {
    const target = {
      ts: null,
      request_id: 'target',
      principal_id: 'principal-target',
      upstream_id: 'upstream-target',
      thread_id: 'thread-target',
      model: 'model-target',
      status: 429,
      duration_ms: 0,
      source_kind: 'renewal',
      event_kind: 'renewal',
      _phase: 'final',
    } as RequestEventWithPhase;
    const rows = [
      target,
      {
        ...target,
        request_id: 'wrong-principal',
        principal_id: 'principal-other',
      },
      {
        ...target,
        request_id: 'wrong-upstream',
        upstream_id: 'upstream-other',
      },
      { ...target, request_id: 'wrong-session', thread_id: 'thread-other' },
      { ...target, request_id: 'wrong-model', model: 'other-model-target' },
      { ...target, request_id: 'wrong-status', status: 200 },
      {
        ...target,
        request_id: 'wrong-kind',
        source_kind: 'proxy',
        event_kind: 'messages',
      },
    ] as RequestEventWithPhase[];

    for (const [filters, excludedRequestId] of [
      [
        { principal_id: 'principal-target', event_kind: 'renewal' },
        'wrong-principal',
      ],
      [
        { upstream_id: 'upstream-target', event_kind: 'renewal' },
        'wrong-upstream',
      ],
      [{ session: 'thread-target', event_kind: 'renewal' }, 'wrong-session'],
      [{ model: 'model-target', event_kind: 'renewal' }, 'wrong-model'],
      [{ model: 'MODEL-tar', event_kind: 'renewal' }, 'wrong-model'],
      [{ status: '4xx', event_kind: 'renewal' }, 'wrong-status'],
      [{ event_kind: 'renewal' }, 'wrong-kind'],
    ] as const) {
      const requestIds = filterLogRows(rows, filters).map(
        (row) => row.request_id,
      );
      expect(requestIds).toContain('target');
      expect(requestIds).not.toContain(excludedRequestId);
    }

    expect(
      filterLogRows(rows, {
        principal_id: 'principal-target',
        upstream_id: 'upstream-target',
        session: 'thread-target',
        model: 'model-target',
        status: '4xx',
        event_kind: 'renewal',
      }).map((row) => row.request_id),
    ).toEqual(['target']);
  });

  it.each([
    ['sonnet', ['sonnet-modern', 'sonnet-legacy', 'sonnet-bare']],
    ['SONNET', ['sonnet-modern', 'sonnet-legacy', 'sonnet-bare']],
    [' sonnet-4-5 ', ['sonnet-modern', 'sonnet-bare']],
    ['3-5-sonnet', ['sonnet-legacy']],
    ['claude-sonnet', ['sonnet-modern', 'sonnet-legacy', 'sonnet-bare']],
    ['claude-3-5-sonnet-20241022', ['sonnet-legacy']],
    ['sonnet-modern', []],
  ] as const)(
    'filters models without requiring the vendor prefix: %s',
    (model, expected) => {
      const rows = [
        { request_id: 'sonnet-modern', model: 'claude-sonnet-4-5-20250929' },
        { request_id: 'sonnet-legacy', model: 'claude-3-5-sonnet-20241022' },
        { request_id: 'sonnet-bare', model: 'Sonnet-4-5' },
        { request_id: 'other', model: 'claude-opus-4-5-20251101' },
        { request_id: 'model-less', model: null },
      ] as RequestEventWithPhase[];

      expect(
        filterLogRows(rows, { model }).map((row) => row.request_id),
      ).toEqual(expected);
      // A whitespace needle and a bare vendor prefix are both absent filters.
      for (const absent of ['', '  ', 'claude-', 'CLAUDE- ']) {
        expect(filterLogRows(rows, { model: absent })).toHaveLength(
          rows.length,
        );
      }
    },
  );

  it('filters arriving live rows with the same fuzzy model predicate', async () => {
    const events = [
      {
        ts: 5,
        ts_ms: 5_000,
        request_id: 'historical-sonnet',
        model: 'claude-3-5-sonnet-20241022',
        status: 200,
        duration_ms: 10,
        event_kind: 'messages' as const,
      },
    ];
    queryMocks.fetchRecentEventsPage.mockImplementation((filters, pageParam) =>
      makeRecentPage(filters, pageParam, events),
    );
    const { publishLiveEvent } = await renderLogs({
      model: 'sonnet',
      since_unix_secs: '0',
    });

    const table = screen.getByRole('table');
    await waitFor(() => expect(rowIds(table)).toEqual(['historical-sonnet']));

    publishLiveEvent({
      ...mockEvents[0],
      request_id: 'live-sonnet',
      model: 'claude-sonnet-4-5-20250929',
      ts: 6,
      ts_ms: 6_000,
    });
    publishLiveEvent({
      ...mockEvents[0],
      request_id: 'live-other',
      model: 'other-vendor-model',
      ts: 7,
      ts_ms: 7_000,
    });

    await waitFor(() =>
      expect(rowIds(table)).toEqual(['live-sonnet', 'historical-sonnet']),
    );
  });

  it('searches older requests when the search ran out of time, also slowest first', async () => {
    const until: unknown[] = [];
    queryMocks.fetchRecentEventsPage.mockImplementation(
      (_filters, pageParam) => {
        const cursor = pageParam.kind === 'cursor' ? pageParam.ts_ms : null;
        until.push(cursor);
        const events =
          cursor === 9_000
            ? [{ ...mockEvents[0], request_id: 'older', ts_ms: 8_500 }]
            : [];
        return {
          events,
          observed: true,
          count: events.length,
          limit: pageParam.limit,
          searched_to_ts_ms:
            cursor === null ? 9_000 : cursor === 9_000 ? 8_000 : null,
        };
      },
    );
    await renderLogs({ event_kind: 'all' });
    const user = userEvent.setup();
    await screen.findByText(/^No matches since/);
    expect(until).toEqual([null]);
    await user.click(screen.getByRole('button', { name: 'Search older' }));
    await screen.findByText(/^Searched back to/);
    expect(rowIds(screen.getByRole('table'))).toEqual(['older']);
    expect(
      screen.getByRole('navigation', { name: 'Log pagination' }).textContent,
    ).toContain('of 1+');

    await user.click(
      screen.getByRole('button', { name: 'More actions for logs' }),
    );
    await user.click(
      await screen.findByRole('menuitem', { name: /Slowest first/ }),
    );
    expect(screen.queryByText('All loaded')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Search older' }));
    await screen.findByText('All loaded');
    expect(until).toEqual([null, 9_000, 8_000]);
    expect(screen.queryByRole('button', { name: 'Search older' })).toBeNull();
  });

  it('ranks loaded rows by cost, with unknown costs last', async () => {
    const costs: Record<string, number | null> = {
      free: 0,
      unknown: null,
      dear: 90_000,
      cheap: 10_000,
    };
    const events = Object.entries(costs).map(([request_id, cost], i) => ({
      ...mockEvents[i],
      request_id,
      cost_usd_micros: cost,
    })) as RequestEvent[];
    queryMocks.fetchRecentEventsPage.mockImplementation((filters, pageParam) =>
      makeRecentPage(filters, pageParam, events),
    );
    await renderLogs();
    const user = userEvent.setup();
    await waitFor(() =>
      expect(rowIds(screen.getByRole('table'))).toEqual(Object.keys(costs)),
    );
    await user.click(
      screen.getByRole('button', { name: 'More actions for logs' }),
    );
    await user.click(
      await screen.findByRole('menuitem', { name: /Costliest first/ }),
    );
    expect(screen.getByText('Costliest of 4 loaded requests')).toBeDefined();
    expect(rowIds(screen.getByRole('table'))).toEqual([
      'dear',
      'cheap',
      'free',
      'unknown',
    ]);
  });

  describe('Back', () => {
    beforeEach(() => {
      // Wide enough to be laid out, too narrow to dock beside the list.
      vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
        new DOMRect(0, 0, 400, 800),
      );
      vi.spyOn(window, 'scrollTo').mockImplementation(() => {});
    });
    const openRow = (id: string) =>
      fireEvent.click(
        document.querySelector(`tr[data-request-id="${id}"]`) as HTMLElement,
      );
    const next = () =>
      fireEvent.click(
        screen.getByRole('button', { name: 'Next request (Down)' }),
      );
    const closed = () =>
      waitFor(() =>
        expect(
          screen.queryByRole('button', { name: 'Next request (Down)' }),
        ).toBeNull(),
      );
    /** Logs reached from another place, which Back should lead to in the end. */
    async function visitLogs() {
      const view = await renderLogs({ harness: 'codex' });
      await act(() =>
        view.router.navigate({ to: '/logs', search: {} as never }),
      );
      await waitFor(() =>
        expect(rowIds(screen.getByRole('table'))).toContain('req-1'),
      );
      const search = () => view.router.state.location.search;
      return { ...view, search };
    }

    it('closes the open request, whatever was stepped through', async () => {
      const { router, search } = await visitLogs();
      openRow('req-1');
      await waitFor(() => expect(search()).toEqual({ request: 'req-1' }));
      next();
      await waitFor(() => expect(search()).toEqual({ request: 'req-2' }));
      act(() => router.history.back());
      await closed();
      expect(search()).toEqual({});
    });

    it('leaves the list at once after the request was closed', async () => {
      const { router, search } = await visitLogs();
      openRow('req-1');
      await waitFor(() => expect(search()).toEqual({ request: 'req-1' }));
      fireEvent.click(screen.getByRole('button', { name: /^Close/ }));
      await closed();
      expect(search()).toEqual({});
      act(() => router.history.back());
      await waitFor(() => expect(search()).toEqual({ harness: 'codex' }));
    });

    it('stays in Logs when a linked request is closed', async () => {
      const { router } = await renderLogs({ request: 'req-1' });
      fireEvent.click(await screen.findByRole('button', { name: /^Close/ }));
      await closed();
      expect(router.state.location.search).toEqual({});
      expect(router.history.canGoBack()).toBe(false);
    });
  });

  const filterInput = () =>
    screen.getByRole('combobox', { name: 'Filter requests' });
  const tableRows = () =>
    rowIds(screen.getByRole('table', { name: 'Requests' }));

  describe('a request outside the loaded rows', () => {
    beforeEach(() => {
      vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
        new DOMRect(0, 0, 400, 800),
      );
    });
    const closed = () =>
      waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

    it('closes', async () => {
      await renderLogs({ request: 'long-ago' });
      fireEvent.click(await screen.findByRole('button', { name: /^Close/ }));
      await closed();
    });

    it('makes way for the list it becomes a filter of', async () => {
      const { router } = await renderLogs({ request: 'long-ago' });
      const detail = within(await screen.findByRole('dialog'));
      fireEvent.click(
        await detail.findByRole('button', { name: 'Filter by gpt-5' }),
      );
      await closed();
      expect(router.state.location.search).toEqual({ model: 'gpt-5' });
    });

    it('drops only the filters that hide it when its minutes are shown', async () => {
      const { router } = await renderLogs({
        request: 'long-ago',
        model: 'claude',
        status: 'errors',
        session: 'session-a',
      });
      const detail = within(await screen.findByRole('dialog'));
      fireEvent.click(
        await detail.findByRole('button', { name: /^Show 5 min before/ }),
      );
      await closed();
      const search = router.state.location.search as Record<string, unknown>;
      expect(search.model).toBeUndefined();
      expect(search).toMatchObject({ status: 'errors', session: 'session-a' });
    });
  });

  it('steps on from a row that new requests push off the page while it is read', async () => {
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(0, 0, 400, 800),
    );
    const { router, publishLiveEvent } = await renderLogs();
    await waitFor(() => expect(tableRows()).toHaveLength(50));
    const last = document.querySelector(
      'tr[data-request-id="req-49"]',
    ) as HTMLElement;
    fireEvent.pointerMove(last);
    fireEvent.click(last);
    await screen.findByRole('dialog');
    publishLiveEvent({
      ...mockEvents[0],
      request_id: 'newer',
      ts: 2,
      ts_ms: 2_000,
    });
    expect(last.isConnected).toBe(true);
    fireEvent.click(
      screen.getByRole('button', { name: 'Previous request (Up)' }),
    );
    await waitFor(() =>
      expect(router.state.location.search).toEqual({ request: 'req-48' }),
    );
  });

  describe('while new requests arrive', () => {
    /** Reads the last row of the first page while three requests arrive. */
    const readTheEnd = async () => {
      vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
        new DOMRect(0, 0, 400, 800),
      );
      const page = await renderLogs();
      await waitFor(() => expect(tableRows()).toHaveLength(50));
      const last = document.querySelector(
        'tr[data-request-id="req-49"]',
      ) as HTMLElement;
      fireEvent.pointerMove(last);
      const arrive = (from: number) => {
        for (let index = from; index < from + 3; index += 1) {
          page.publishLiveEvent({
            ...mockEvents[0],
            request_id: `newer-${index}`,
            ts: 2 + index,
            ts_ms: 2_000 + index * 1000,
          });
        }
      };
      arrive(0);
      return { ...page, last, arrive };
    };

    it('goes on to the next page without repeating a row', async () => {
      await readTheEnd();
      fireEvent.click(screen.getByRole('button', { name: 'Next page' }));
      await waitFor(() =>
        expect(tableRows()).toEqual(expectedRows(mockEvents.slice(50, 100))),
      );
    });

    it('steps from the last row to the next older request, and back', async () => {
      const { router, last, arrive } = await readTheEnd();
      fireEvent.click(last);
      await screen.findByRole('dialog');
      const step = async (name: RegExp, request: string, page?: number) => {
        fireEvent.click(screen.getByRole('button', { name }));
        await waitFor(() =>
          expect(router.state.location.search).toEqual({
            request,
            ...(page && { page }),
          }),
        );
      };
      await step(/^Next request/, 'req-50', 2);
      arrive(3);
      await step(/^Previous request/, 'req-49');
      await step(/^Previous request/, 'req-48');
      await step(/^Next request/, 'req-49');
      await step(/^Next request/, 'req-50', 2);
      await step(/^Next request/, 'req-51', 2);
    });
  });

  it('opens a pasted request ID instead of filtering by it', async () => {
    const events = mockEvents.map((event) => ({
      ...event,
      request_id: `request-id-${event.request_id}`,
    }));
    queryMocks.fetchRecentEventsPage.mockImplementation((filters, pageParam) =>
      makeRecentPage(filters, pageParam, events),
    );
    const { router } = await renderLogs();
    await waitFor(() => expect(tableRows()).toHaveLength(50));
    fireEvent.change(filterInput(), {
      target: { value: 'request-id-req-7' },
    });
    fireEvent.keyDown(filterInput(), { key: 'Enter' });
    await waitFor(() =>
      expect(router.state.location.search).toEqual({
        request: 'request-id-req-7',
      }),
    );
  });

  it('reads a status code as its class', async () => {
    const { router } = await renderLogs();
    fireEvent.change(filterInput(), { target: { value: '429' } });
    fireEvent.keyDown(filterInput(), { key: 'Enter' });
    await waitFor(() =>
      expect(router.state.location.search).toEqual({ status: '4xx' }),
    );
  });

  it('closes the open request when it becomes a filter', async () => {
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(0, 0, 400, 800),
    );
    const { router } = await renderLogs({ request: 'req-1' });
    fireEvent.click(
      await screen.findByRole('button', { name: 'Filter by claude-3' }),
    );
    await waitFor(() =>
      expect(router.state.location.search).toEqual({ model: 'claude-3' }),
    );
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('opens at the page of the link, and steps on past its end', async () => {
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(0, 0, 400, 800),
    );
    const { router } = await renderLogs({ page: '2', request: 'req-99' });
    await waitFor(() =>
      expect(tableRows()).toEqual(expectedRows(mockEvents.slice(50, 100))),
    );
    fireEvent.click(
      await screen.findByRole('button', { name: 'Next request (Down)' }),
    );
    await waitFor(() =>
      expect(router.state.location.search).toEqual({
        page: 3,
        request: 'req-100',
      }),
    );
  });

  it('keeps the ranked order still while requests come in', async () => {
    const { publishLiveEvent } = await renderLogs({ order: 'slowest' });
    await waitFor(() => expect(tableRows()).toHaveLength(50));
    const before = tableRows();
    publishLiveEvent({
      ...mockEvents[0],
      request_id: 'slowest-of-all',
      ts: 2,
      ts_ms: 2_000,
      duration_ms: 99_999,
    });
    expect(tableRows()).toEqual(before);
  });

  it('says when a read fails while slowest first, and retries that read', async () => {
    const until: unknown[] = [];
    let failing = true;
    queryMocks.fetchRecentEventsPage.mockImplementation(
      (_filters, pageParam) => {
        const cursor = pageParam.kind === 'cursor' ? pageParam.ts_ms : null;
        until.push(cursor);
        if (failing) throw new Error('Server is away');
        return {
          events: [],
          observed: true,
          count: 0,
          limit: pageParam.limit,
          searched_to_ts_ms: cursor === null ? 9_000 : null,
        };
      },
    );
    await renderLogs({ event_kind: 'all' });
    const user = userEvent.setup();
    await screen.findByRole('button', { name: 'Retry' });
    await user.click(
      screen.getByRole('button', { name: 'More actions for logs' }),
    );
    await user.click(
      await screen.findByRole('menuitem', { name: /Slowest first/ }),
    );
    expect(screen.getByText(/Server is away/)).toBeDefined();
    expect(screen.queryByRole('table')).toBeNull();
    expect(screen.queryByText('All loaded')).toBeNull();

    failing = false;
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    await screen.findByText(/^No matches since/);
    expect(screen.queryByText(/Server is away/)).toBeNull();

    failing = true;
    await user.click(screen.getByRole('button', { name: 'Search older' }));
    await screen.findByText(/Server is away/);
    expect(screen.getByText(/^No matches since/)).toBeDefined();

    failing = false;
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    await screen.findByText('All loaded');
    expect(until).toEqual([null, null, 9_000, 9_000]);
  });

  it.each([
    { oldest: 1_700_000_000_000, title: 'No requests in this time range' },
    { oldest: null, title: 'No requests yet' },
  ])(
    'says "$title" on opening when the oldest request is $oldest',
    async ({ oldest, title }) => {
      queryMocks.fetchRecentEventsPage.mockImplementation(
        (filters, pageParam) => makeRecentPage(filters, pageParam, []),
      );
      const listFetch = globalThis.fetch;
      vi.stubGlobal(
        'fetch',
        vi.fn(async (input: RequestInfo | URL, init?: RequestInit) =>
          String(input).includes('/events/oldest')
            ? Response.json({ ts_ms: oldest })
            : listFetch(input, init),
        ),
      );
      const { router } = await renderLogs();
      await screen.findByText(title);
      const searchAll = screen.queryByRole('button', {
        name: 'Search all time',
      });
      expect(searchAll === null).toBe(oldest === null);
      if (searchAll) {
        fireEvent.click(searchAll);
        await waitFor(() =>
          expect(router.state.location.search.since_unix_secs).toBe(0),
        );
      }
    },
  );

  it('uses the visible Session and Harness filters for live and historical requests opened from older links', async () => {
    const event = {
      ...mockEvents[0],
      request_id: 'history',
      principal_id: 'p1',
      thread_id: 'raw-thread',
      request_kind: 'review',
      harness_identity: {
        detection: 'identified',
        harness: 'omp',
        session_id: 'logical-session',
        kind: 'subagent',
      },
    };
    queryMocks.fetchRecentEventsPage.mockImplementation((filters, pageParam) =>
      makeRecentPage(filters, pageParam, [event]),
    );
    const { publishLiveEvent, router } = await renderLogs({
      principal_id: 'p1',
      since_unix_secs: '0',
      harness: 'omp',
      harness_session_id: 'logical-session',
      thread_id: 'raw-thread',
      request_kind: 'subagent',
    });

    publishLiveEvent({ ...event, request_id: 'live', ts_ms: 2_000 });
    publishLiveEvent({
      ...event,
      request_id: 'wrong-principal',
      principal_id: 'p2',
    });
    publishLiveEvent({
      ...event,
      request_id: 'wrong-harness',
      harness_identity: { ...event.harness_identity, harness: 'codex' },
    });
    publishLiveEvent({
      ...event,
      request_id: 'wrong-raw-id',
      thread_id: 'logical-session',
    });
    publishLiveEvent({
      ...event,
      request_id: 'different-logical-id',
      ts_ms: 4_000,
      harness_identity: { ...event.harness_identity, session_id: 'raw-thread' },
    });
    publishLiveEvent({
      ...event,
      request_id: 'policy-only-kind',
      ts_ms: 3_000,
      request_kind: 'subagent',
      harness_identity: { ...event.harness_identity, kind: 'review' },
    });

    await waitFor(() =>
      expect(rowIds(screen.getByRole('table')).sort()).toEqual([
        'different-logical-id',
        'history',
        'live',
        'policy-only-kind',
      ]),
    );
    const filters = queryMocks.fetchRecentEventsPage.mock.calls.at(-1)?.[0];
    expect(filters).toMatchObject({
      principal_id: 'p1',
      harness: 'omp',
      thread_id: 'raw-thread',
    });
    expect(filters).not.toHaveProperty('harness_session_id');
    expect(filters).not.toHaveProperty('request_kind');
    fireEvent.click(
      screen.getByRole('button', { name: /^Remove filter Thread/ }),
    );
    await waitFor(() =>
      expect(router.state.location.search.session).toBeUndefined(),
    );
    expect(router.state.location.search.thread_id).toBeUndefined();
  });

  it('counts ambiguous harnesses and legacy rows as missing without hiding known raw or API sessions', () => {
    const legacy: RequestEventWithPhase = {
      ...mockEvents[0],
      request_id: 'legacy',
      _phase: 'final',
    };
    const ambiguous: RequestEventWithPhase = {
      ...legacy,
      request_id: 'ambiguous',
      thread_id: null,
      request_kind: 'main',
      harness_identity: { detection: 'ambiguous', api_session_id: 'api' },
    };
    const unknownKind: RequestEventWithPhase = {
      ...legacy,
      request_id: 'unknown-kind',
      thread_id: null,
      harness_identity: {
        detection: 'identified',
        harness: 'codex',
        kind: 'unknown',
      },
    };
    const rows = [legacy, ambiguous, unknownKind];

    expect(filterLogRows(rows, { missing_identity: 'harness' })).toEqual([
      legacy,
      ambiguous,
    ]);
    expect(filterLogRows(rows, { missing_identity: 'session' })).toEqual([
      unknownKind,
    ]);
    expect(filterLogRows(rows, { missing_identity: 'kind' })).toEqual([
      legacy,
      unknownKind,
    ]);
    expect(filterLogRows(rows, { request_kind: 'main' })).toEqual([ambiguous]);
  });

  it('removes one applied filter and keeps the others', async () => {
    const { router } = await renderLogs({ session: '123', status: '4xx' });

    fireEvent.click(
      screen.getByRole('button', { name: 'Remove filter Thread: 123' }),
    );
    await waitFor(() => {
      expect(router.state.location.search.session).toBeUndefined();
      expect(
        screen.queryByRole('button', { name: /^Remove filter Thread/ }),
      ).toBeNull();
    });
    expect(router.state.location.search.status).toBe('4xx');
    expect(
      screen.getByRole('button', { name: 'Remove filter Status: 4xx' }),
    ).toBeDefined();
  });

  it('changes the status filter and requests matching rows', async () => {
    const events = [
      { ...mockEvents[0], request_id: 'success' },
      { ...mockEvents[1], request_id: 'rejected', status: 404 },
    ];
    queryMocks.fetchRecentEventsPage.mockImplementation((filters, pageParam) =>
      makeRecentPage(filters, pageParam, events),
    );
    const { router } = await renderLogs({ status: '4xx' });
    const table = screen.getByRole('table');
    await waitFor(() => expect(rowIds(table)).toEqual(['rejected']));

    fireEvent.click(
      screen.getByRole('button', { name: 'Change filter Status: 4xx' }),
    );
    fireEvent.click(await screen.findByRole('option', { name: /^2xx/ }));

    await waitFor(() => {
      expect(router.state.location.search.status).toBe('2xx');
      expect(
        queryMocks.fetchRecentEventsPage.mock.calls.at(-1)?.[0],
      ).toMatchObject({ status_class: '2xx' });
      expect(rowIds(table)).toEqual(['success']);
    });
  });

  it('requests a typed model only once it is applied', async () => {
    const { router } = await renderLogs({ status: '4xx' });
    const input = screen.getByRole('combobox', { name: 'Filter requests' });
    fireEvent.click(input);
    fireEvent.click(await screen.findByRole('option', { name: /^Model/ }));

    for (const value of ['c', 'cl', 'claude']) {
      fireEvent.change(input, { target: { value } });
    }
    expect(router.state.location.search.model).toBeUndefined();

    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        status: '4xx',
        model: 'claude',
      }),
    );
    await waitFor(() =>
      expect(
        queryMocks.fetchRecentEventsPage.mock.calls
          .map(([filters]) => filters.model)
          .filter((model) => model !== undefined),
      ).toEqual(['claude']),
    );
  });

  it('paginates row identities and resets the page on a filter change', async () => {
    const { router } = await renderLogs();
    const table = screen.getByRole('table');
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(0, 50))),
    );
    const prevBtn = screen.getByRole('button', {
      name: 'Previous page',
    }) as HTMLButtonElement;
    const nextBtn = screen.getByRole('button', {
      name: 'Next page',
    }) as HTMLButtonElement;
    expect(prevBtn.getAttribute('aria-disabled')).toBe('true');
    // Focus stays on the button, and the page is in the address.
    nextBtn.focus();
    fireEvent.click(nextBtn);
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(50, 100))),
    );
    expect(document.activeElement).toBe(nextBtn);
    expect(router.state.location.search).toEqual({ page: 2 });

    fireEvent.click(nextBtn);
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(100))),
    );
    expect(nextBtn.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(prevBtn);
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(50, 100))),
    );
    expect(nextBtn.getAttribute('aria-disabled')).toBeNull();

    fireEvent.click(nextBtn);
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(100))),
    );
    await act(async () => {
      await router.navigate({
        to: '/logs',
        search: { session: 'session-a' },
        resetScroll: false,
      });
    });
    const sessionRows = mockEvents.filter(
      (event) => event.thread_id === 'session-a',
    );
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(sessionRows.slice(0, 50))),
    );
    expect(prevBtn.getAttribute('aria-disabled')).toBe('true');
    expect(nextBtn.getAttribute('aria-disabled')).toBeNull();

    fireEvent.click(nextBtn);
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(sessionRows.slice(50))),
    );
    expect(nextBtn.getAttribute('aria-disabled')).toBe('true');
    fireEvent.click(prevBtn);
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(sessionRows.slice(0, 50))),
    );
  }, 30_000);

  it('keeps historical pages stable while live rows continue arriving', async () => {
    const { publishLiveEvent } = await renderLogs(
      {},
      { wrapper: RowOnlyRequestEventsTable },
    );
    const table = screen.getByRole('table');
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(0, 50))),
    );
    fireEvent.click(screen.getByRole('button', { name: 'Next page' }));
    const historicalPage = expectedRows(mockEvents.slice(50, 100));
    await waitFor(() => expect(rowIds(table)).toEqual(historicalPage));

    publishLiveEvent({
      ...mockEvents[0],
      request_id: 'live-new',
      ts: 2,
      ts_ms: 2_000,
    });
    expect(rowIds(table)).toEqual(historicalPage);
  });

  it('moves an arriving live row onto the first page and the displaced historical tail onto the next page', async () => {
    const { publishLiveEvent } = await renderLogs(
      { since_unix_secs: '0' },
      { wrapper: RowOnlyRequestEventsTable },
    );
    const table = screen.getByRole('table');
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(0, 50))),
    );
    publishLiveEvent({
      ...mockEvents[0],
      request_id: 'live-new',
      ts: 2,
      ts_ms: 2_000,
    });
    expect(rowIds(table)).toEqual([
      'live-new',
      ...expectedRows(mockEvents.slice(0, 49)),
    ]);
    fireEvent.click(screen.getByRole('button', { name: 'Next page' }));
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(49, 99))),
    );
    expect(queryMocks.fetchRecentEventsPage).toHaveBeenLastCalledWith(
      {
        event_kind:
          'messages,openai_responses,gemini_generate_content,chat_completions,completions,audio,images,gemini_predict',
      },
      {
        kind: 'cursor',
        limit: 50,
        ts_ms: mockEvents[48].ts_ms,
        event_id: mockEvents[48].request_id,
      },
    );
  });

  it('exports all retained rows, not just the current page', async () => {
    await renderLogs({}, { wrapper: RowOnlyRequestEventsTable });
    const table = screen.getByRole('table');
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(0, 50))),
    );
    const nextButton = screen.getByRole('button', { name: 'Next page' });
    fireEvent.click(nextButton);
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(50, 100))),
    );
    fireEvent.click(nextButton);
    await waitFor(() =>
      expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(100))),
    );
    let capturedBlob: Blob | undefined;
    vi.spyOn(URL, 'createObjectURL').mockImplementation((object) => {
      if (!(object instanceof Blob)) throw new Error('Expected Blob export');
      capturedBlob = object;
      return 'blob:test';
    });
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    fireEvent.click(
      screen.getByRole('button', { name: 'More actions for logs' }),
    );
    fireEvent.click(
      await screen.findByRole('menuitem', { name: /^Export 120 loaded rows/ }),
    );
    if (capturedBlob === undefined) throw new Error('Expected exported Blob');
    const exportedRows: RequestEvent[] = JSON.parse(await capturedBlob.text());
    expect(exportedRows.map((row) => row.request_id)).toEqual(
      mockEvents.map((row) => row.request_id),
    );
    expect(rowIds(table)).toEqual(expectedRows(mockEvents.slice(100)));
  });
});
