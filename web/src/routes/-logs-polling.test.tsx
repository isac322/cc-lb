import {
  keepPreviousData,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type React from 'react';
import { Suspense, startTransition } from 'react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type * as RequestEventsTableModule from '../components/ui/RequestEventsTable';
import type { EventsHistogramPayload, RecentEventsPayload } from '../lib/api';
import * as queries from '../lib/queries';
import { useEventsHistogram, useOldestRequest } from '../lib/queries';
import { createSdkUser } from '../lib/test-utils/ui-sdk';
import type { LiveEventMap } from '../lib/upsertReducer';
import { Route } from './logs';

interface HistogramResult {
  data: EventsHistogramPayload | undefined;
  isError: boolean;
  isFetching: boolean;
  isPending: boolean;
  isPlaceholderData?: boolean;
}

interface RecentResult {
  data: RecentEventsPayload | undefined;
  isPlaceholderData: boolean;
  isPending: boolean;
  refetch: () => unknown;
}

const routeState = vi.hoisted(() => ({
  cursorRecent: undefined as unknown as RecentResult,
  histogram: undefined as unknown as HistogramResult,
  live: {
    eventsMap: new Map() as LiveEventMap,
    forceReconnect: vi.fn(),
    permanentFailure: false,
    permanentFailureSince: null,
    reconnectAttempts: 0,
    status: 'idle' as const,
    version: 0,
  },
  navigate: vi.fn(),
  nextPage: undefined as unknown as
    | RecentEventsPayload
    | Promise<RecentEventsPayload>,
  recent: undefined as unknown as RecentResult,
  renderRealTable: false,
  recentCalls: [] as Array<{
    filters: Record<string, string | undefined>;
    pageParam: queries.RecentEventsPageParam;
  }>,
  histogramCalls: [] as Array<Record<string, string | undefined>>,
  liveCalls: [] as Array<Record<string, string | undefined>>,
  search: {} as Record<string, string | number | undefined>,
  suspendInitialForPrincipal: undefined as string | undefined,
  suspendedInitialPromise: new Promise<never>(() => {}),
}));

vi.mock('@tanstack/react-router', async () => {
  const actual = await vi.importActual<Record<string, unknown>>(
    '@tanstack/react-router',
  );
  return {
    ...actual,
    useNavigate: () => routeState.navigate,
  };
});

vi.mock('../lib/queries', async () => {
  const actual = await vi.importActual<typeof queries>('../lib/queries');
  return {
    ...actual,
    getRecentEventsCursor: (event: {
      event_id?: string;
      request_id: string;
      ts?: number | null;
      ts_ms?: number | null;
    }) => ({
      event_id: event.event_id ?? event.request_id,
      ts_ms: event.ts_ms ?? (event.ts ?? 0) * 1_000,
    }),
    recentEventsPageQueryOptions: vi.fn(
      (
        filters: Record<string, string | undefined>,
        pageParam: queries.RecentEventsPageParam,
      ) => ({
        queryKey: ['logs-page-test', filters, pageParam],
        queryFn: async () => routeState.nextPage,
      }),
    ),
    useEventsHistogram: vi.fn((filters: Record<string, string | undefined>) => {
      routeState.histogramCalls.push(filters);
      return routeState.histogram;
    }),
    useOldestRequest: vi.fn(() => ({
      data: { ts_ms: null },
      isPending: false,
    })),
    usePrincipalNameMap: () => new Map(),
    useRecentEventsPage: (
      filters: Record<string, string | undefined>,
      pageParam: queries.RecentEventsPageParam,
    ) => {
      routeState.recentCalls.push({ filters, pageParam });
      if (
        routeState.suspendInitialForPrincipal !== undefined &&
        pageParam.kind === 'initial' &&
        filters.principal_id === routeState.suspendInitialForPrincipal
      ) {
        routeState.suspendInitialForPrincipal = undefined;
        throw routeState.suspendedInitialPromise;
      }
      return pageParam.kind === 'cursor'
        ? routeState.cursorRecent
        : routeState.recent;
    },
    useUpstreams: () => ({ data: { upstreams: [] } }),
  };
});

vi.mock('../lib/useLiveEventStream', () => ({
  useLiveEventStream: (filters: Record<string, string | undefined>) => {
    routeState.liveCalls.push(filters);
    return routeState.live;
  },
}));

vi.mock('../components/ui/RequestEventsTable', async (importOriginal) => {
  const actual = await importOriginal<typeof RequestEventsTableModule>();
  return {
    ...actual,
    RequestEventsTable: (
      props: React.ComponentProps<typeof actual.RequestEventsTable>,
    ) => {
      if (routeState.renderRealTable) {
        return <actual.RequestEventsTable {...props} />;
      }
      const { events, liveFlashIds, loading } = props;
      return (
        <div data-loading={loading ? 'true' : 'false'} data-testid="logs-table">
          {events.map((event) => {
            const id = event.event_id ?? event.request_id;
            return (
              <span
                data-flash={liveFlashIds?.has(id) ? 'true' : 'false'}
                data-testid="logs-row"
                key={id}
              >
                {id}
              </span>
            );
          })}
        </div>
      );
    },
  };
});
const LogsPage = Route.options.component as React.ComponentType;

const actualQueries = await vi.importActual<typeof queries>('../lib/queries');

/** The real query hook, run against a stubbed fetch. */
function useRealEventsHistogram(
  ...args: Parameters<typeof actualQueries.useEventsHistogram>
) {
  routeState.histogramCalls.push(args[0]);
  return actualQueries.useEventsHistogram(...args);
}

function page(requestId?: string, principalId = 'principal-a') {
  const events = requestId
    ? [
        {
          ts: 1_700_000_000,
          request_id: requestId,
          principal_id: principalId,
          status: 200,
          duration_ms: 25,
          event_kind: 'messages' as const,
        },
      ]
    : [];
  return {
    events,
    observed: events.length > 0,
    count: events.length,
    limit: 50,
  };
}

function pageFromEvents(events: RecentEventsPayload['events']) {
  return {
    events,
    observed: events.length > 0,
    count: events.length,
    limit: 50,
  };
}

function fullPage(prefix: string, principalId = 'principal-a') {
  return pageFromEvents(
    Array.from({ length: 50 }, (_, index) => ({
      ts: 1_700_000_000 - index,
      request_id: `${prefix}-${index + 1}`,
      principal_id: principalId,
      status: 200,
      duration_ms: 25,
      event_kind: 'messages' as const,
    })),
  );
}

function renderLogs(
  queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  }),
) {
  const view = render(
    <QueryClientProvider client={queryClient}>
      <Suspense fallback={<div data-testid="logs-suspended" />}>
        <LogsPage />
      </Suspense>
    </QueryClientProvider>,
  );
  return {
    ...view,
    rerenderLogs: () =>
      view.rerender(
        <QueryClientProvider client={queryClient}>
          <Suspense fallback={<div data-testid="logs-suspended" />}>
            <LogsPage />
          </Suspense>
        </QueryClientProvider>,
      ),
  };
}

// jsdom has no scrolling.
Element.prototype.scrollIntoView ??= () => {};

/** The router is mocked: applies the search of the last navigation. */
function followNavigation(view: { rerenderLogs: () => void }) {
  const [{ search }] = routeState.navigate.mock.lastCall as [
    { search: (previous: object) => typeof routeState.search },
  ];
  routeState.search = search(routeState.search);
  view.rerenderLogs();
}

describe('logs polling surfaces', () => {
  beforeEach(() => {
    vi.useFakeTimers({
      toFake: ['Date'],
      now: new Date('2026-09-07T12:00:00.000Z'),
    });
    vi.clearAllMocks();
    routeState.live = {
      eventsMap: new Map(),
      forceReconnect: vi.fn(),
      permanentFailure: false,
      permanentFailureSince: null,
      reconnectAttempts: 0,
      status: 'idle',
      version: 0,
    };
    routeState.recentCalls = [];
    routeState.histogramCalls = [];
    vi.mocked(useEventsHistogram).mockReset();
    routeState.liveCalls = [];
    routeState.search = {};
    routeState.suspendInitialForPrincipal = undefined;
    routeState.renderRealTable = false;
    routeState.suspendedInitialPromise = new Promise<never>(() => {});
    vi.spyOn(Route, 'useSearch').mockImplementation(
      () => routeState.search as never,
    );
    routeState.recent = {
      data: page(),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.cursorRecent = {
      data: page(),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.nextPage = page();
    routeState.histogram = {
      data: undefined,
      isError: false,
      isFetching: true,
      isPending: true,
    };
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  /** The strip counts its bars from zero. */
  const barsShown = () =>
    String(
      Number(
        screen
          .getByRole('slider', { name: /^Requests over time/ })
          .getAttribute('aria-valuemax'),
      ) + 1,
    );
  const requestRow = (id: string) =>
    document.querySelector(`[data-request-id="${id}"]`);
  const requestRows = () => [...document.querySelectorAll('[data-request-id]')];

  test('blocks only the first histogram load and keeps refresh states undimmed', () => {
    const view = renderLogs();

    expect(screen.getByTestId('time-range-strip-loading')).toBeDefined();
    expect(screen.queryByTestId('time-range-strip-error')).toBeNull();

    routeState.histogram = {
      data: { buckets: [], bucket_count: 0, bucket_ms: 60_000 },
      isError: false,
      isFetching: false,
      isPending: false,
    };
    view.rerenderLogs();

    expect(screen.queryByTestId('time-range-strip-loading')).toBeNull();
    expect(screen.queryByTestId('time-range-strip-error')).toBeNull();

    const successfulData = {
      buckets: [
        {
          bucket_start_unix_secs: 1_700_000_000,
          total_count: 4,
          error_count: 1,
          client_error_count: 0,
          server_error_count: 1,
          failed_count: 1,
        },
      ],
      bucket_count: 1,
      bucket_ms: 60_000,
    };
    routeState.histogram = {
      data: successfulData,
      isError: false,
      isFetching: true,
      isPending: false,
    };
    view.rerenderLogs();

    expect(screen.queryByTestId('time-range-strip-loading')).toBeNull();
    expect(barsShown()).toBe('1');

    routeState.histogram = {
      data: successfulData,
      isError: true,
      isFetching: false,
      isPending: false,
    };
    view.rerenderLogs();

    // The old bars stay, marked as old.
    expect(screen.getByText('Could not be refreshed')).toBeDefined();
    expect(screen.queryByTestId('time-range-strip-error')).toBeNull();
    expect(screen.queryByTestId('time-range-strip-loading')).toBeNull();
    expect(barsShown()).toBe('1');

    routeState.histogram = {
      data: undefined,
      isError: true,
      isFetching: false,
      isPending: false,
    };
    view.rerenderLogs();

    expect(screen.getByText('Could not load the request chart.')).toBeDefined();
    expect(screen.queryByText('Could not be refreshed')).toBeNull();
    expect(screen.queryByTestId('time-range-strip-loading')).toBeNull();
  });

  test('never draws the bars of another range on the new axis', () => {
    const nowSecs = Math.floor(Date.now() / 1000);
    // Six-hour bars of a long range, while a day needs narrower ones.
    const start = Math.floor(nowSecs / 21_600) * 21_600;
    routeState.search = { range: '24h' };
    routeState.histogram = {
      data: {
        buckets: Array.from({ length: 40 }, (_, index) => ({
          bucket_start_unix_secs: start - (39 - index) * 21_600,
          total_count: 534,
          error_count: 0,
          client_error_count: 0,
          server_error_count: 0,
          failed_count: 0,
        })),
        bucket_count: 40,
        bucket_ms: 21_600_000,
      },
      isError: false,
      isFetching: true,
      isPending: false,
      isPlaceholderData: true,
    };
    renderLogs();
    expect(screen.getByTestId('time-range-strip-loading')).toBeDefined();
    expect(
      screen
        .getByRole('slider', { name: /^Requests over time/ })
        .getAttribute('aria-valuetext'),
    ).not.toContain('534');
  });

  test.each(['principal_id', 'upstream_id'] as const)(
    'does not show placeholder rows or an empty state across a %s change',
    async (filterKey) => {
      const scope = filterKey === 'principal_id' ? 'principal' : 'upstream';
      const firstEvent = {
        ts: 1_700_000_000,
        request_id: `${scope}-a-request`,
        principal_id: 'principal-a',
        upstream_id: 'upstream-a',
        status: 200,
        duration_ms: 25,
        event_kind: 'messages' as const,
      };
      const secondEvent = {
        ...firstEvent,
        request_id: `${scope}-b-request`,
        principal_id: 'principal-b',
        upstream_id: 'upstream-b',
      };
      const requests: Array<{
        url: URL;
        resolve: (response: Response) => void;
      }> = [];
      vi.stubGlobal(
        'fetch',
        vi.fn(
          (input: RequestInfo | URL) =>
            new Promise<Response>((resolve) => {
              const url = new URL(String(input), 'http://localhost');
              if (url.pathname === '/admin/v1/events/recent') {
                requests.push({ url, resolve });
              }
            }),
        ),
      );
      vi.spyOn(queries, 'useRecentEventsPage').mockImplementation(
        actualQueries.useRecentEventsPage,
      );
      routeState.renderRealTable = true;
      routeState.search = { [filterKey]: `${scope}-a` };
      routeState.histogram = {
        data: { buckets: [], bucket_count: 0, bucket_ms: 60_000 },
        isError: false,
        isFetching: false,
        isPending: false,
      };
      const queryClient = new QueryClient({
        defaultOptions: {
          queries: { retry: false, placeholderData: keepPreviousData },
        },
      });
      const view = renderLogs(queryClient);
      const pagination = () =>
        screen.getByRole('navigation', { name: 'Log pagination' });
      const emptyHeading = () =>
        within(screen.getByRole('table')).queryByRole('heading', { level: 2 });
      const resolvePage = async (
        request: (typeof requests)[number],
        events: RecentEventsPayload['events'],
      ) => {
        await act(async () => {
          request.resolve(
            new Response(JSON.stringify(pageFromEvents(events)), {
              headers: { 'Content-Type': 'application/json' },
            }),
          );
        });
      };

      await waitFor(() => expect(requests).toHaveLength(1));
      expect(pagination().getAttribute('aria-busy')).toBe('true');
      expect(emptyHeading()).toBeNull();
      await resolvePage(requests[0], [firstEvent]);
      await waitFor(() =>
        expect(requestRow(`${firstEvent.request_id}`)).not.toBeNull(),
      );

      // The stream may still expose its old map until its scope-reset effect runs.
      routeState.live.eventsMap.set(firstEvent.request_id, {
        phase: 'final',
        event: firstEvent,
      });
      routeState.live.version = 1;
      routeState.search = { [filterKey]: `${scope}-b` };
      view.rerenderLogs();

      await waitFor(() => expect(requests).toHaveLength(2));
      expect(requests[1].url.searchParams.get(filterKey)).toBe(`${scope}-b`);
      expect(requestRows()).toEqual([]);
      expect(pagination().getAttribute('aria-busy')).toBe('true');
      expect(emptyHeading()).toBeNull();

      await resolvePage(requests[1], [secondEvent]);
      await waitFor(() =>
        expect(requestRow(`${secondEvent.request_id}`)).not.toBeNull(),
      );
      expect(requestRow(`${firstEvent.request_id}`)).toBeNull();
      expect(pagination().getAttribute('aria-busy')).toBe('false');

      routeState.search = { [filterKey]: `${scope}-empty` };
      view.rerenderLogs();
      await waitFor(() => expect(requests).toHaveLength(3));
      expect(requestRows()).toEqual([]);
      expect(pagination().getAttribute('aria-busy')).toBe('true');
      expect(emptyHeading()).toBeNull();

      await resolvePage(requests[2], []);
      await waitFor(() => expect(emptyHeading()).not.toBeNull());
      expect(requestRows()).toEqual([]);
      expect(screen.queryByRole('navigation')).toBeNull();
      view.unmount();
      queryClient.clear();
    },
  );

  test('uses the initial cursor and starts at the top for a changed filter identity', async () => {
    const firstPage = fullPage('principal-a-request');
    const secondPage = page('principal-a-next');
    routeState.recent = {
      data: firstPage,
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.cursorRecent = {
      data: secondPage,
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.nextPage = secondPage;
    routeState.histogram = {
      data: { buckets: [], bucket_count: 0, bucket_ms: 60_000 },
      isError: false,
      isFetching: false,
      isPending: false,
    };
    const view = renderLogs();

    fireEvent.click(screen.getByRole('button', { name: 'Next page' }));
    followNavigation(view);
    await waitFor(() =>
      expect(screen.getByText('principal-a-next')).toBeDefined(),
    );

    const scrollContainer = screen.getByTestId('logs-table').parentElement;
    if (scrollContainer == null) {
      throw new Error('Expected the logs table scroll container');
    }
    scrollContainer.scrollTop = 120;
    view.rerenderLogs();
    expect(scrollContainer.scrollTop).toBe(120);
    expect(screen.getByText('principal-a-next')).toBeDefined();

    routeState.recentCalls = [];
    routeState.search = { principal_id: 'principal-b' };
    routeState.recent = {
      data: page('principal-b-request', 'principal-b'),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    view.rerenderLogs();

    await waitFor(() =>
      expect(screen.getByText('principal-b-request')).toBeDefined(),
    );
    // Other rows are read from their beginning.
    expect(scrollContainer.scrollTop).toBe(0);
    const changedFilterCalls = routeState.recentCalls.filter(
      ({ filters }) => filters.principal_id === 'principal-b',
    );
    expect(
      changedFilterCalls.filter(({ pageParam }) => pageParam.kind === 'cursor'),
    ).toHaveLength(0);
    expect(
      changedFilterCalls.some(({ pageParam }) => pageParam.kind === 'initial'),
    ).toBe(true);
  });

  test('retries the initial page after a filter render is discarded', async () => {
    const firstPage = fullPage('principal-a-request');
    const secondPage = fullPage('principal-a-next');
    routeState.recent = {
      data: firstPage,
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.cursorRecent = {
      data: secondPage,
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.nextPage = secondPage;
    routeState.histogram = {
      data: { buckets: [], bucket_count: 0, bucket_ms: 60_000 },
      isError: false,
      isFetching: false,
      isPending: false,
    };
    const view = renderLogs();

    fireEvent.click(screen.getByRole('button', { name: 'Next page' }));
    followNavigation(view);
    await waitFor(() =>
      expect(screen.getByText('principal-a-next-1')).toBeDefined(),
    );
    routeState.nextPage = new Promise<RecentEventsPayload>(() => {});
    fireEvent.click(screen.getByRole('button', { name: 'Next page' }));
    followNavigation(view);
    expect(
      screen.getByRole('button', { name: 'Loading next page' }),
    ).toBeDefined();

    routeState.recentCalls = [];
    routeState.search = { principal_id: 'principal-b' };
    routeState.recent = {
      data: page('principal-b-request', 'principal-b'),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.suspendInitialForPrincipal = 'principal-b';

    startTransition(() => view.rerenderLogs());
    await waitFor(() =>
      expect(
        routeState.recentCalls.some(
          ({ filters, pageParam }) =>
            filters.principal_id === 'principal-b' &&
            pageParam.kind === 'initial',
        ),
      ).toBe(true),
    );

    routeState.live = {
      ...routeState.live,
      version: routeState.live.version + 1,
    };
    view.rerenderLogs();

    await waitFor(() =>
      expect(screen.getByText('principal-b-request')).toBeDefined(),
    );
    const changedFilterCalls = routeState.recentCalls.filter(
      ({ filters }) => filters.principal_id === 'principal-b',
    );
    expect(
      changedFilterCalls.filter(({ pageParam }) => pageParam.kind === 'cursor'),
    ).toHaveLength(0);
    expect(
      changedFilterCalls.filter(({ pageParam }) => pageParam.kind === 'initial')
        .length,
    ).toBeGreaterThanOrEqual(2);
    expect(
      screen.queryByRole('button', { name: 'Loading next page' }),
    ).toBeNull();
  });

  test('keeps visible page, count, and export in the same merged order', async () => {
    // Kind-less fixtures: lift the default messages filter.
    routeState.search = { event_kind: 'all', since_unix_secs: 0 };
    routeState.recent = {
      data: pageFromEvents([
        {
          ts: 1_700_000_300,
          request_id: 'historical-new',
          thread_id: 'session-new',
          status: 200,
          duration_ms: 25,
        },
        {
          ts: 1_700_000_200,
          request_id: 'duplicate',
          thread_id: 'session-duplicate',
          status: 200,
          duration_ms: 25,
        },
        {
          ts: 1_700_000_100,
          request_id: 'historical-old',
          thread_id: 'session-old',
          status: 200,
          duration_ms: 25,
        },
      ]),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.live = {
      ...routeState.live,
      eventsMap: new Map([
        [
          'duplicate',
          {
            phase: 'final',
            event: {
              ts: 1_700_000_250,
              request_id: 'duplicate',
              thread_id: 'session-duplicate',
              status: 201,
              duration_ms: 20,
            },
          },
        ],
        [
          'live-new',
          {
            phase: 'final',
            event: {
              ts: 1_700_000_400,
              request_id: 'live-new',
              thread_id: 'session-live',
              status: 200,
              duration_ms: 10,
            },
          },
        ],
      ]),
      version: 2,
    };
    routeState.histogram = {
      data: { buckets: [], bucket_count: 0, bucket_ms: 60_000 },
      isError: false,
      isFetching: false,
      isPending: false,
    };
    let exportedJson = '';
    vi.stubGlobal(
      'Blob',
      class {
        constructor(parts: BlobPart[]) {
          exportedJson = String(parts[0]);
        }
      },
    );
    const createObjectUrlDescriptor = Object.getOwnPropertyDescriptor(
      URL,
      'createObjectURL',
    );
    const revokeObjectUrlDescriptor = Object.getOwnPropertyDescriptor(
      URL,
      'revokeObjectURL',
    );
    Object.defineProperty(URL, 'createObjectURL', {
      configurable: true,
      value: vi.fn(() => 'blob:logs-export'),
    });
    Object.defineProperty(URL, 'revokeObjectURL', {
      configurable: true,
      value: vi.fn(),
    });
    const anchorClick = vi
      .spyOn(HTMLAnchorElement.prototype, 'click')
      .mockImplementation(() => undefined);

    try {
      renderLogs();
      expect(
        screen.getAllByTestId('logs-row').map((row) => row.textContent),
      ).toEqual(['live-new', 'historical-new', 'duplicate', 'historical-old']);
      expect(
        screen
          .getByRole('button', { name: 'Live updates' })
          .getAttribute('aria-pressed'),
      ).toBe('true');

      fireEvent.click(
        screen.getByRole('button', { name: 'More actions for logs' }),
      );
      fireEvent.click(
        await screen.findByRole('menuitem', { name: /^Export 4 loaded rows/ }),
      );
      expect(anchorClick).toHaveBeenCalledOnce();
      const exported = JSON.parse(exportedJson) as Array<{
        request_id: string;
        status: number;
      }>;
      expect(exported.map((row) => row.request_id)).toEqual([
        'live-new',
        'historical-new',
        'duplicate',
        'historical-old',
      ]);
      expect(
        exported.find((row) => row.request_id === 'duplicate')?.status,
      ).toBe(201);
    } finally {
      if (createObjectUrlDescriptor) {
        Object.defineProperty(
          URL,
          'createObjectURL',
          createObjectUrlDescriptor,
        );
      } else {
        Reflect.deleteProperty(URL, 'createObjectURL');
      }
      if (revokeObjectUrlDescriptor) {
        Object.defineProperty(
          URL,
          'revokeObjectURL',
          revokeObjectUrlDescriptor,
        );
      } else {
        Reflect.deleteProperty(URL, 'revokeObjectURL');
      }
    }
  });

  test('sends event_kind to recent, histogram, and live queries and partitions rows', async () => {
    const user = createSdkUser();
    routeState.search = { event_kind: 'renewal' };
    const historyEvents: RecentEventsPayload['events'] = [
      {
        ts: 1_700_000_000,
        request_id: 'renewal-request',
        status: 200,
        duration_ms: 25,
        source_kind: 'renewal',
      },
      {
        ts: 1_700_000_001,
        request_id: 'messages-request',
        status: 200,
        duration_ms: 25,
        event_kind: 'messages',
      },
    ];
    routeState.recent = {
      data: pageFromEvents(historyEvents),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.histogram = {
      data: { buckets: [], bucket_count: 0, bucket_ms: 60_000 },
      isError: false,
      isFetching: false,
      isPending: false,
    };

    const view = renderLogs();

    await waitFor(() =>
      expect(screen.getByText('renewal-request')).toBeDefined(),
    );
    expect(screen.queryByText('messages-request')).toBeNull();

    for (const call of routeState.recentCalls) {
      expect(call.filters.event_kind).toBe('renewal');
    }
    expect(routeState.recentCalls.length).toBeGreaterThan(0);
    for (const filters of routeState.histogramCalls) {
      expect(filters.event_kind).toBe('renewal');
    }
    expect(routeState.histogramCalls.length).toBeGreaterThan(0);
    for (const filters of routeState.liveCalls) {
      expect(filters.event_kind).toBe('renewal');
    }
    expect(routeState.liveCalls.length).toBeGreaterThan(0);

    const applyFilter = ({
      search,
    }: {
      search: (previous: typeof routeState.search) => typeof routeState.search;
    }) => {
      routeState.search = search(routeState.search);
      // Each query key gets a fresh response; keep both kinds to test row filtering.
      routeState.recent = {
        ...routeState.recent,
        data: pageFromEvents(historyEvents),
      };
      view.rerenderLogs();
    };
    routeState.navigate
      .mockImplementationOnce(applyFilter)
      .mockImplementationOnce(applyFilter)
      .mockImplementationOnce(applyFilter);
    await user.click(
      screen.getByRole('button', { name: /^Change filter Kind/ }),
    );
    await user.click(await screen.findByRole('option', { name: /^Messages/ }));

    expect(routeState.search.event_kind).toBe('messages');
    expect(routeState.navigate).toHaveBeenCalledWith(
      expect.objectContaining({ resetScroll: false }),
    );
    expect(await screen.findByText('messages-request')).toBeDefined();
    expect(screen.queryByText('renewal-request')).toBeNull();
    expect(routeState.recentCalls.at(-1)?.filters.event_kind).toBe('messages');
    expect(routeState.histogramCalls.at(-1)?.event_kind).toBe('messages');
    expect(routeState.liveCalls.at(-1)?.event_kind).toBe('messages');

    const errors = screen.getByRole('button', { name: 'Errors only' });
    expect(errors.getAttribute('aria-pressed')).toBe('false');
    await user.click(errors);
    expect(
      screen
        .getByRole('button', { name: 'Errors only' })
        .getAttribute('aria-pressed'),
    ).toBe('true');
    expect(screen.queryByText('messages-request')).toBeNull();
    expect(routeState.recentCalls.at(-1)?.filters).toMatchObject({
      event_kind: 'messages',
      status_class: 'errors',
    });
    expect(routeState.histogramCalls.at(-1)).toMatchObject({
      event_kind: 'messages',
      status_class: 'errors',
    });
    expect(routeState.liveCalls.at(-1)).not.toHaveProperty('status_class');

    await user.click(errors);
    expect(await screen.findByText('messages-request')).toBeDefined();
    expect(routeState.recentCalls.at(-1)?.filters.status_class).toBeUndefined();
  });

  test('keeps history and live renewals in All kinds and removes them on Messages', async () => {
    routeState.renderRealTable = true;
    routeState.search = {
      event_kind: 'all',
      status: 'errors',
      since_unix_secs: 0,
    };
    const historyEvents: RecentEventsPayload['events'] = [
      {
        ts: 1_700_000_000,
        request_id: 'history-renewal',
        source_kind: 'renewal',
        status: 503,
        duration_ms: 25,
      },
      {
        ts: 1_700_000_001,
        request_id: 'history-message',
        event_kind: 'messages',
        status: 429,
        duration_ms: 25,
      },
    ];
    routeState.recent = {
      data: pageFromEvents(historyEvents),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    routeState.histogram = {
      data: { buckets: [], bucket_count: 0, bucket_ms: 60_000 },
      isError: false,
      isFetching: false,
      isPending: false,
    };
    const view = renderLogs();
    await waitFor(() => expect(requestRow('history-renewal')).not.toBeNull());
    expect(requestRow('history-message')).not.toBeNull();

    routeState.live = {
      ...routeState.live,
      eventsMap: new Map([
        [
          'live-renewal',
          {
            phase: 'final',
            event: {
              ts: 1_700_000_002,
              request_id: 'live-renewal',
              source_kind: 'renewal',
              status: 500,
              duration_ms: 25,
            },
          },
        ],
      ]),
      version: 1,
    };
    view.rerenderLogs();
    await waitFor(() => expect(requestRow('live-renewal')).not.toBeNull());

    for (const calls of [
      routeState.recentCalls.map(({ filters }) => filters),
      routeState.histogramCalls,
      routeState.liveCalls,
    ]) {
      expect(calls.length).toBeGreaterThan(0);
      for (const filters of calls) {
        expect(filters.source_kind).toBe('all');
        expect(filters.event_kind).toBeUndefined();
      }
    }
    expect(routeState.recentCalls.at(-1)?.filters.status_class).toBe('errors');
    expect(routeState.histogramCalls.at(-1)?.status_class).toBe('errors');
    expect(routeState.liveCalls.at(-1)).not.toHaveProperty('status_class');

    routeState.search = {
      event_kind: 'all',
      status: 'errors',
      since_unix_secs: 1_699_999_999,
      until_unix_secs: 1_700_000_010,
    };
    // A new query identity receives its own settled history response.
    routeState.recent = {
      ...routeState.recent,
      data: pageFromEvents([...historyEvents]),
    };
    view.rerenderLogs();
    expect(routeState.recentCalls.at(-1)?.filters).toMatchObject({
      source_kind: 'all',
      status_class: 'errors',
      since_unix_secs: '1699999999',
      until_unix_secs: '1700000010',
    });
    expect(
      screen
        .getByRole('button', { name: 'Live updates' })
        .getAttribute('aria-pressed'),
    ).toBe('false');
    expect(requestRow('history-renewal')).not.toBeNull();

    routeState.search = {
      event_kind: 'messages',
      status: 'errors',
      since_unix_secs: 0,
    };
    routeState.recent = {
      ...routeState.recent,
      data: pageFromEvents([...historyEvents]),
    };
    view.rerenderLogs();
    await waitFor(() => expect(requestRow('history-renewal')).toBeNull());
    expect(requestRow('live-renewal')).toBeNull();
    expect(requestRow('history-message')).not.toBeNull();
    expect(routeState.recentCalls.at(-1)?.filters).toEqual({
      event_kind: 'messages',
      status_class: 'errors',
    });
    expect(routeState.liveCalls.at(-1)).toEqual({ event_kind: 'messages' });
    expect(
      screen
        .getByRole('button', { name: 'Live updates' })
        .getAttribute('aria-pressed'),
    ).toBe('true');
  });

  test('keeps harness and session filters in history, histogram, and live queries', async () => {
    const expected = {
      principal_id: 'p1',
      harness: 'codex',
      thread_id: 'thread-raw',
    };
    routeState.search = {
      principal_id: 'p1',
      harness: 'codex',
      session: 'thread-raw',
      event_kind: 'all',
    };
    routeState.recent = {
      data: pageFromEvents([]),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };

    renderLogs();

    await waitFor(() => {
      expect(routeState.recentCalls.at(-1)?.filters).toMatchObject(expected);
      expect(routeState.histogramCalls.at(-1)).toMatchObject(expected);
      expect(routeState.liveCalls.at(-1)).toMatchObject(expected);
    });
  });

  test('lists generation requests when the URL names no kind', async () => {
    routeState.search = {};
    routeState.recent = {
      data: pageFromEvents([
        {
          ts: 1_700_000_001,
          request_id: 'messages-request',
          status: 200,
          duration_ms: 25,
          event_kind: 'messages',
        },
      ]),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };

    renderLogs();

    await waitFor(() =>
      expect(screen.getByText('messages-request')).toBeDefined(),
    );
    expect(routeState.recentCalls.length).toBeGreaterThan(0);
    for (const call of routeState.recentCalls) {
      expect(call.filters.event_kind).toBe(
        'messages,openai_responses,gemini_generate_content,chat_completions,completions,audio,images,gemini_predict',
      );
    }
    expect(routeState.liveCalls.length).toBeGreaterThan(0);
    for (const filters of routeState.liveCalls) {
      expect(filters.event_kind).toBe(
        'messages,openai_responses,gemini_generate_content,chat_completions,completions,audio,images,gemini_predict',
      );
    }
    // The default kind is not an applied filter: no chip.
    expect(
      screen.queryByRole('button', { name: 'Remove kind filter' }),
    ).toBeNull();
  });

  test('sends the typed model needle unchanged to recent, histogram, and live queries', async () => {
    routeState.search = { model: 'sonnet' };
    routeState.recent = {
      data: pageFromEvents([
        {
          ts: 1_700_000_001,
          request_id: 'sonnet-request',
          model: 'claude-3-5-sonnet-20241022',
          status: 200,
          duration_ms: 25,
          event_kind: 'messages',
        },
        {
          ts: 1_700_000_000,
          request_id: 'opus-request',
          model: 'claude-opus-4-5-20251101',
          status: 200,
          duration_ms: 25,
          event_kind: 'messages',
        },
      ]),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };

    renderLogs();

    await waitFor(() =>
      expect(screen.getByText('sonnet-request')).toBeDefined(),
    );
    // A stale retained row outside the fuzzy match stays hidden.
    expect(screen.queryByText('opus-request')).toBeNull();
    // The server owns normalization; the client never prepends `claude-`.
    for (const calls of [
      routeState.recentCalls.map(({ filters }) => filters),
      routeState.histogramCalls,
      routeState.liveCalls,
    ]) {
      expect(calls.length).toBeGreaterThan(0);
      for (const filters of calls) expect(filters.model).toBe('sonnet');
    }
  });

  const checkedRange = () =>
    within(screen.getByRole('radiogroup', { name: 'Time range' }))
      .getAllByRole('radio')
      .find((radio) => radio.getAttribute('aria-checked') === 'true')
      ?.textContent;

  test('opens on 7d whatever range is stored, and All drops the bound', () => {
    localStorage.setItem('cclb.timeRange', '24h');
    try {
      const view = renderLogs();
      const weekAgo = String(Math.floor(Date.now() / 1000) - 7 * 86_400);
      expect(checkedRange()).toBe('7d');
      expect(routeState.recentCalls.length).toBeGreaterThan(0);
      for (const { filters } of routeState.recentCalls) {
        expect(filters.since_unix_secs).toBe(weekAgo);
        expect(filters.until_unix_secs).toBeUndefined();
      }

      routeState.recentCalls = [];
      fireEvent.click(screen.getByRole('radio', { name: 'All' }));
      followNavigation(view);
      expect(checkedRange()).toBe('All');
      expect(routeState.recentCalls.at(-1)?.filters).not.toHaveProperty(
        'since_unix_secs',
      );

      // Back to the default an hour later: nothing of All is left in the link,
      // and the week ends now, not when the page was opened.
      vi.setSystemTime(Date.now() + 3_600_000);
      fireEvent.click(screen.getByRole('radio', { name: '7d' }));
      followNavigation(view);
      expect(checkedRange()).toBe('7d');
      expect(routeState.search.since_unix_secs).toBeUndefined();
      expect(routeState.recentCalls.at(-1)?.filters.since_unix_secs).toBe(
        String(Number(weekAgo) + 3600),
      );
    } finally {
      localStorage.removeItem('cclb.timeRange');
    }
  });

  test('removes a live error row promptly when its partial corrects to 200', async () => {
    routeState.search = {
      status: 'errors',
      event_kind: 'all',
      since_unix_secs: 0,
    };
    const partialAt = (status: number) => ({
      eventsMap: new Map([
        [
          'live-retry',
          {
            phase: 'partial' as const,
            event: {
              event_id: 'live-retry',
              request_id: 'live-retry',
              ts: 1_700_000_002,
              ts_ms: 1_700_000_002_000,
              upstream_response_status: status,
            },
          },
        ],
      ]),
    });
    const { rerenderLogs } = renderLogs();
    await waitFor(() => expect(screen.getByTestId('logs-table')).toBeDefined());

    routeState.live = { ...routeState.live, ...partialAt(401), version: 1 };
    rerenderLogs();
    await waitFor(() => expect(screen.getByText('live-retry')).toBeDefined());

    routeState.live = { ...routeState.live, ...partialAt(200), version: 2 };
    rerenderLogs();
    await waitFor(() => expect(screen.queryByText('live-retry')).toBeNull());
  });

  test('keeps the histogram bars when a strip selection is committed', async () => {
    routeState.search = { since_unix_secs: 0 };
    const nowSecs = Math.floor(Date.now() / 1000);
    vi.mocked(useEventsHistogram).mockImplementation(useRealEventsHistogram);
    vi.mocked(useOldestRequest).mockImplementation(
      actualQueries.useOldestRequest,
    );
    routeState.recent = {
      data: pageFromEvents([
        {
          ts: nowSecs - 1_800,
          request_id: 'recent-request',
          status: 200,
          duration_ms: 25,
          event_kind: 'messages',
        },
      ]),
      isPlaceholderData: false,
      isPending: false,
      refetch: vi.fn(),
    };
    const histogramUrls: URL[] = [];
    let answers = true;
    vi.stubGlobal(
      'fetch',
      vi.fn((input: RequestInfo | URL) => {
        const url = new URL(String(input), 'http://localhost');
        if (url.pathname === '/admin/v1/events/oldest') {
          return Promise.resolve(
            Response.json({ ts_ms: Date.UTC(2026, 8, 5, 13) }),
          );
        }
        if (url.pathname !== '/admin/v1/events/histogram') {
          return new Promise<Response>(() => {});
        }
        histogramUrls.push(url);
        // Later requests stay in flight, as a refetch does while the user
        // looks at the strip.
        if (!answers) return new Promise<Response>(() => {});
        const since = Number(url.searchParams.get('since_unix_secs'));
        const bucketMs = Number(url.searchParams.get('bucket_ms'));
        const count = Math.ceil(
          ((Number(url.searchParams.get('until_unix_secs')) - since) * 1000) /
            bucketMs,
        );
        return Promise.resolve(
          Response.json({
            buckets: Array.from({ length: count }, (_, index) => ({
              bucket_start_unix_secs: since + (index * bucketMs) / 1000,
              total_count: index < count - 3 ? 0 : 9,
              error_count: index < count - 3 ? 0 : 3,
              client_error_count: index < count - 3 ? 0 : 3,
              server_error_count: index < count - 3 ? 0 : 2,
              failed_count: index < count - 3 ? 0 : 6,
            })),
            bucket_count: count,
            bucket_ms: bucketMs,
          }),
        );
      }),
    );
    const view = renderLogs();
    // The strip starts on the first day, and one request fills it: wide
    // histories make every further count expensive.
    await waitFor(() =>
      expect(screen.queryByTestId('time-range-strip-loading')).toBeNull(),
    );
    expect(histogramUrls).toHaveLength(1);
    expect(Number(histogramUrls[0].searchParams.get('since_unix_secs'))).toBe(
      Date.UTC(2026, 8, 5) / 1000,
    );
    expect(histogramUrls[0].searchParams.has('status_class')).toBe(false);
    expect(document.body.textContent).toContain('4xx responses 9');
    expect(document.body.textContent).toContain('5xx responses 6');

    answers = false;
    const loaded = histogramUrls.length;
    const shown = barsShown();
    routeState.navigate.mockImplementation(
      ({
        search,
      }: {
        search: (
          previous: typeof routeState.search,
        ) => typeof routeState.search;
      }) => {
        routeState.search = search(routeState.search);
        view.rerenderLogs();
      },
    );
    const strip = screen.getByRole('slider', { name: /^Requests over time/ });
    fireEvent.keyDown(strip, { key: 'ArrowLeft', shiftKey: true });
    fireEvent.keyDown(strip, { key: 'Enter' });
    expect(routeState.search.since_unix_secs).toBeGreaterThan(0);
    expect(screen.getByRole('button', { name: 'Clear range' })).toBeDefined();

    // The strip still covers the same view, so the bars it already has stay
    // on screen instead of blanking behind the new selection.
    expect(screen.queryByTestId('time-range-strip-loading')).toBeNull();
    expect(barsShown()).toBe(shown);
    expect(histogramUrls).toHaveLength(loaded);
  });
});
