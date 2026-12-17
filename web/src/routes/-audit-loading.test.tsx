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
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type React from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { AuditCategory } from '../lib/api';
import * as queries from '../lib/queries';
import { Route as AuditRoute } from './audit';

const routerMocks = vi.hoisted(() => ({
  navigate: vi.fn(),
}));

vi.mock('@tanstack/react-router', async () => {
  const actual = await vi.importActual<Record<string, unknown>>(
    '@tanstack/react-router',
  );
  return {
    ...actual,
    useNavigate: () => routerMocks.navigate,
  };
});

vi.mock('../lib/queries', async () => {
  const actual =
    await vi.importActual<Record<string, unknown>>('../lib/queries');
  return {
    ...actual,
    useAudit: vi.fn(),
    usePrincipalNameMap: vi.fn(),
    usePrincipals: vi.fn(),
    useUpstreamNameMap: vi.fn(),
  };
});

const AuditComponent = AuditRoute.options.component as React.ComponentType;

function renderAudit(
  search: {
    principal_id?: string;
    since?: number;
    until?: number;
    type?: string;
  } = {},
) {
  Object.assign(AuditRoute, { useSearch: () => search });
  return render(<AuditComponent />);
}

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ['Date'],
    now: new Date('2001-06-18T00:00:01.000Z'),
  });
  vi.clearAllMocks();
  vi.mocked(queries.useAudit).mockReturnValue({
    data: undefined,
    isFetching: true,
    isLoading: true,
    isPending: true,
    restart: vi.fn(),
  } as never);
  vi.mocked(queries.usePrincipals).mockReturnValue({
    data: { principals: [] },
    isFetching: false,
    isLoading: false,
    isPending: false,
  } as never);
  vi.mocked(queries.usePrincipalNameMap).mockReturnValue(new Map());
  vi.mocked(queries.useUpstreamNameMap).mockReturnValue(new Map());
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function mockEntries(
  entries: Array<{ category?: AuditCategory } & Record<string, unknown>>,
) {
  vi.mocked(queries.useAudit).mockReturnValue({
    data: {
      pages: [
        {
          entries: entries.map((entry) => ({ category: 'write', ...entry })),
          next_cursor: null,
        },
      ],
      pageParams: [null],
    },
    isFetching: false,
    isPending: false,
    restart: vi.fn(),
  } as never);
}

function tableRows(): HTMLTableRowElement[] {
  const table = screen.getByRole('table') as HTMLTableElement;
  return Array.from(table.tBodies[0]?.rows ?? []).filter(
    (row) => row.cells.length > 1,
  );
}

function applyLastSearch(prev: Record<string, unknown>) {
  const call = routerMocks.navigate.mock.lastCall?.[0] as {
    search: (p: Record<string, unknown>) => Record<string, unknown>;
  };
  return call.search(prev);
}

test('audit loads admin entries with supported filters and no native select', () => {
  renderAudit();

  expect(queries.useAudit).toHaveBeenLastCalledWith({
    category: 'write',
    principal_id: undefined,
    since: undefined,
    until: undefined,
  });
  expect(
    screen.getByTestId('audit-summary').querySelectorAll('.skeleton'),
  ).toHaveLength(1);
  expect(screen.getByLabelText('Range start')).toBeDefined();
  expect(screen.getByLabelText('Range end')).toBeDefined();
  expect(screen.getByRole('button', { name: 'Apply' })).toBeDefined();
  expect(document.querySelector('select')).toBeNull();
  expect(
    within(screen.getByRole('radiogroup', { name: 'Action type' }))
      .getByRole('radio', { name: 'Writes' })
      .getAttribute('aria-checked'),
  ).toBe('true');
});

test('audit sends principal and time filters and reset clears them together', () => {
  renderAudit({
    principal_id: 'example-principal',
    since: 100,
    until: 200,
  });

  expect(queries.useAudit).toHaveBeenLastCalledWith({
    category: 'write',
    principal_id: 'example-principal',
    since: '100',
    until: '200',
  });
  expect(screen.getByRole('button', { name: 'Filters (2)' })).toBeDefined();

  fireEvent.click(screen.getByRole('button', { name: 'Reset filters' }));
  expect(routerMocks.navigate).toHaveBeenCalledWith({ search: {} });
});

test('audit offers the shared presets in order with All time last, and 6h sets since', () => {
  renderAudit();

  const group = screen.getByRole('radiogroup', { name: 'Time range' });
  expect(
    within(group)
      .getAllByRole('radio')
      .map((radio) => radio.textContent),
  ).toEqual(['1h', '6h', '24h', '7d', 'All time']);

  fireEvent.click(within(group).getByRole('radio', { name: '6h' }));
  const nowSecs = Math.floor(Date.now() / 1000);
  expect(applyLastSearch({})).toEqual({
    since: nowSecs - 6 * 3600,
    until: undefined,
    range: '6h',
  });
  // A preset re-scopes the trail in place: the reader keeps their place.
  expect(routerMocks.navigate).toHaveBeenLastCalledWith(
    expect.objectContaining({ resetScroll: false }),
  );
});

test('All uses the server category in the table, phone card, and drawer', () => {
  mockEntries([
    {
      request_id: 'server-auth-category',
      ts: 961_286_402,
      status: 200,
      admin_action: 'plugin_chain_update',
      category: 'auth',
    },
  ]);
  renderAudit({ type: 'all' });
  const [row] = tableRows();
  expect(row?.cells[1]?.textContent).toContain('Plugin chain updatedAuth');
  expect(
    screen.getByRole('button', { name: /Plugin chain updated.*Auth/ }),
  ).toBeDefined();

  fireEvent.click(row as HTMLElement);
  const drawer = screen.getByRole('dialog');
  expect(within(drawer).getByText('Auth').closest('dd')).not.toBeNull();

  fireEvent.click(within(drawer).getByRole('button', { name: 'Close' }));
  fireEvent.click(screen.getByRole('radio', { name: 'Writes' }));
  expect(applyLastSearch({ type: 'all' })).toEqual({ type: undefined });
});

test('audit rows open their entry from the keyboard and name entities', async () => {
  const upstreamId = '22222222-2222-4222-8222-222222222222';
  vi.mocked(queries.useUpstreamNameMap).mockReturnValue(
    new Map([
      [upstreamId, 'example-upstream'],
      ['example-upstream', 'example-upstream'],
    ]),
  );
  mockEntries([
    {
      request_id: 'example-request-update',
      ts: 961_286_400,
      status: 200,
      principal_id: '',
      route: `/admin/v1/upstreams/${upstreamId}`,
      upstream: 'example-upstream',
      actor: 'static-token/example',
      admin_action: `upstream_update(id=${upstreamId}, fields=weight,enabled)`,
    },
  ]);
  const user = userEvent.setup();

  renderAudit();
  const [row] = tableRows();
  const time = row?.cells[0]?.querySelector('[title]');
  expect(time?.textContent).toBe('1y ago');
  expect(time?.getAttribute('title')).toContain('2000');
  expect(row?.cells[1]?.textContent).toBe(
    'Upstream updatedupstream_update· fields: weight, enabled',
  );
  expect(row?.cells[2]?.textContent).toBe('upstream example-upstream');
  expect(
    within(row?.cells[2] as HTMLElement)
      .getByRole('link', { name: 'example-upstream' })
      .getAttribute('href'),
  ).toBe(`/upstreams?selectedId=${upstreamId}`);
  expect(row?.cells[3]?.textContent).toBe('2 fields: weight, enabled');
  expect(row?.cells[5]?.textContent).toBe('200/upstreams/example-upstream');

  const targetRow = row as HTMLElement;
  targetRow.focus();
  await user.keyboard('{Enter}');

  const dialog = screen.getByRole('dialog', { name: 'Upstream updated' });
  expect(dialog.textContent).toContain('upstream_update');
  fireEvent.click(
    within(dialog).getByRole('button', { name: 'Recorded details scope' }),
  );
  expect(
    await screen.findByText(
      'This entry records which fields changed, not their previous or new values.',
    ),
  ).toBeDefined();
  expect(dialog.textContent).toContain(
    `example-upstream (${upstreamId.slice(0, 8)})`,
  );
});

test('audit details leave out the target and unbounded query limits', () => {
  const principalId = '11111111-1111-4111-8111-111111111111';
  vi.mocked(queries.usePrincipalNameMap).mockReturnValue(
    new Map([[principalId, 'example-principal']]),
  );
  mockEntries([
    {
      request_id: 'example-request-list',
      ts: 961_286_400,
      status: 200,
      principal_id: principalId,
      route: `/admin/v1/principals/${principalId}/keys`,
      upstream: 'admin',
      actor: 'static-token/example',
      admin_action: 'principal_keys_list',
      category: 'read',
      payload: {
        principal_id: principalId,
        status: 'active',
        since: 0,
        // u64::MAX as the JSON parser delivers it.
        until: 2 ** 64,
        actor_subject: null,
      },
    },
  ]);

  renderAudit({ type: 'all' });
  const [row] = tableRows();
  expect(row?.cells[2]?.textContent).toBe('principal example-principal');
  expect(row?.cells[3]?.textContent).toBe('status: active · since: 0');
});

test('audit preserves duplicate request-id events across filter result transitions', () => {
  const duplicateRequestIds = [
    'example-request-0',
    'example-request-1',
    'example-request-2',
    'example-request-3',
  ] as const;
  const principalSpecs = [
    [duplicateRequestIds[0], 'principal.rename'],
    [duplicateRequestIds[0], 'principal.disable'],
    [duplicateRequestIds[1], 'principal.set_scopes'],
    [duplicateRequestIds[1], 'principal.set_scopes'],
    [duplicateRequestIds[2], 'credential.create'],
    [duplicateRequestIds[2], 'credential.delete'],
    [duplicateRequestIds[3], 'principal.set_limit'],
    [duplicateRequestIds[3], 'principal.set_limit'],
    ['example-request-4', 'principal.create'],
    ['example-request-5', 'principal.archive'],
    ['example-request-6', 'principal.restore'],
    ['example-request-7', 'principal.rotate_key'],
    ['example-request-8', 'principal.delete'],
  ] as const;
  const principalRows = principalSpecs.map(
    ([request_id, admin_action], index) => ({
      request_id,
      ts_ms: 961_286_400_900 - Math.floor(index / 2),
      principal_id: 'example-principal-1',
      route: '/v1/principals',
      upstream: null,
      status: 200,
      actor: 'admin',
      admin_action,
      payload:
        request_id === duplicateRequestIds[1]
          ? { revision: index - 1 }
          : undefined,
    }),
  );
  const otherRows = Array.from({ length: 4 }, (_, index) => ({
    request_id: `example-request-principal-2-${index}`,
    ts_ms: 961_286_401_000 - index,
    principal_id: 'example-principal-2',
    route: '/v1/principals',
    upstream: null,
    status: 200,
    actor: 'admin',
    admin_action: `other.action.${index}`,
  }));
  const unfilteredRows = [...otherRows, ...principalRows];
  const timeRows = principalRows.slice(0, 2);

  vi.mocked(queries.useAudit).mockImplementation(
    ({ principal_id, since, until }) => {
      let entries = unfilteredRows;
      if (principal_id != null) entries = principalRows;
      if (since != null || until != null) entries = timeRows;
      return {
        data: {
          pages: [{ entries, next_cursor: null }],
          pageParams: [null],
        },
        isFetching: false,
        isPending: false,
        restart: vi.fn(),
      } as never;
    },
  );

  const expectAuditRows = (expectedActions: readonly string[]) => {
    const dataRows = tableRows();
    expect(screen.getByTestId('audit-summary').textContent).toContain(
      `${expectedActions.length} writes`,
    );
    expect(dataRows).toHaveLength(expectedActions.length);
    expect(
      dataRows.map(
        (row) => row.cells[1]?.querySelector('.font-mono')?.textContent,
      ),
    ).toEqual(expectedActions);
  };
  const openRow = (action: string, index = 0) => {
    const table = screen.getByRole('table');
    const cell = within(table).getAllByText(action)[index];
    fireEvent.click(cell?.closest('tr') as HTMLElement);
    return screen.getByRole('dialog');
  };

  const { rerender } = renderAudit();
  expectAuditRows(unfilteredRows.map((entry) => entry.admin_action));

  Object.assign(AuditRoute, {
    useSearch: () => ({ principal_id: 'example-principal-1' }),
  });
  rerender(<AuditComponent />);
  expect(queries.useAudit).toHaveBeenLastCalledWith({
    category: 'write',
    principal_id: 'example-principal-1',
    since: undefined,
    until: undefined,
  });
  expectAuditRows(principalRows.map((entry) => entry.admin_action));

  for (const index of [0, 1]) {
    const dialog = openRow('principal.set_scopes', index);
    expect(dialog.textContent).toContain(`"revision": ${index + 1}`);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
  }

  Object.assign(AuditRoute, {
    useSearch: () => ({
      principal_id: 'example-principal-1',
      since: 100,
      until: 200,
    }),
  });
  rerender(<AuditComponent />);
  expect(queries.useAudit).toHaveBeenLastCalledWith({
    category: 'write',
    principal_id: 'example-principal-1',
    since: '100',
    until: '200',
  });
  expectAuditRows(timeRows.map((entry) => entry.admin_action));

  for (const entry of timeRows) {
    const dialog = openRow(entry.admin_action);
    expect(dialog.textContent).toContain(
      `"admin_action": "${entry.admin_action}"`,
    );
    fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
  }
});

test('background audit fetching leaves manual Refresh idle and enabled', () => {
  vi.mocked(queries.useAudit).mockReturnValue({
    data: { pages: [{ entries: [], next_cursor: null }], pageParams: [null] },
    isFetching: true,
    isPending: false,
    restart: vi.fn(),
  } as never);

  renderAudit();

  const refresh = screen.getByRole('button', { name: 'Refresh' });
  expect(refresh).toBe(screen.getByTestId('audit-refresh'));
  expect(refresh.hasAttribute('disabled')).toBe(false);
  expect(refresh.hasAttribute('aria-busy')).toBe(false);
  expect(refresh.textContent).toBe('Refresh');
});

test('a shadow decision row shows no response status', () => {
  mockEntries([
    {
      request_id: 'shadow-1',
      ts: 961_286_400,
      status: 200,
      principal_id: '',
      route: '/admin/v1/upstreams',
      upstream: 'admin',
      admin_action: 'shadow_would_deny',
      category: 'write',
    },
  ]);
  Object.assign(AuditRoute, { useSearch: () => ({ type: 'all' }) });
  render(<AuditComponent />);
  const [row] = tableRows();
  expect(row?.textContent).toContain('/upstreams');
  expect(within(row as HTMLElement).queryByText('200')).toBeNull();
});

type AuditSearch = Parameters<typeof renderAudit>[0];

async function renderPagedAudit(search: AuditSearch = {}) {
  const actual = await vi.importActual<typeof queries>('../lib/queries');
  vi.mocked(queries.useAudit).mockImplementation(actual.useAudit);
  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false, placeholderData: keepPreviousData },
    },
  });
  const view = () => (
    <QueryClientProvider client={client}>
      <AuditComponent />
    </QueryClientProvider>
  );
  Object.assign(AuditRoute, { useSearch: () => search });
  const { rerender } = render(view());
  return {
    changeSearch(next: AuditSearch) {
      Object.assign(AuditRoute, { useSearch: () => next });
      rerender(view());
    },
  };
}

function auditPage(
  entries: Array<{ id: string; action: string; category?: AuditCategory }>,
  nextCursor: string | null = null,
) {
  return Response.json({
    entries: entries.map(({ id, action, category = 'write' }) => ({
      request_id: id,
      ts: 961_286_400,
      status: 200,
      category,
      admin_action: action,
    })),
    next_cursor: nextCursor,
  });
}

function stubAuditFetch() {
  const fetchMock = vi.fn<typeof fetch>();
  vi.stubGlobal('fetch', fetchMock);
  return {
    fetchMock,
    request(index: number) {
      const call = fetchMock.mock.calls[index];
      if (!call) throw new Error(`Audit request ${index + 1} was not sent`);
      const [input, init] = call;
      return {
        url: new URL(String(input), 'https://audit.test'),
        signal: init?.signal,
      };
    },
  };
}

test('scroll loads the next opaque cursor once, retains rows on failure, and retries in server order', async () => {
  const cursor = 'page /+=?&';
  const duplicate = { id: 'duplicate-id', action: 'principal_key_issue' };
  const pending = Promise.withResolvers<Response>();
  const { fetchMock, request } = stubAuditFetch();
  fetchMock
    .mockResolvedValueOnce(
      auditPage(
        [{ id: 'newest', action: 'config_draft_put' }, duplicate],
        cursor,
      ),
    )
    .mockReturnValueOnce(pending.promise)
    .mockResolvedValueOnce(
      auditPage([duplicate, { id: 'older', action: 'upstream_delete' }]),
    );

  let intersect: (() => void) | undefined;
  vi.stubGlobal(
    'IntersectionObserver',
    class {
      constructor(callback: IntersectionObserverCallback) {
        intersect = () =>
          callback(
            [{ isIntersecting: true } as IntersectionObserverEntry],
            this as unknown as IntersectionObserver,
          );
      }
      observe() {}
      disconnect() {}
    },
  );

  await renderPagedAudit({ principal_id: 'p1', since: 4, until: 21 });
  const fallback = await screen.findByRole('button', {
    name: 'Load older entries',
  });
  expect(request(0).url.pathname).toBe('/admin/v1/audit');
  expect(Object.fromEntries(request(0).url.searchParams)).toEqual({
    category: 'write',
    admin_only: 'true',
    limit: '200',
    principal_id: 'p1',
    since: '4',
    until: '21',
  });
  const previousRows = tableRows();

  expect(intersect).toBeDefined();
  act(() => {
    intersect?.();
    intersect?.();
    fallback.click();
  });

  expect(await screen.findByText('Loading older entries…')).toBeDefined();
  expect(tableRows()).toEqual(previousRows);
  expect(fetchMock).toHaveBeenCalledTimes(2);
  expect(Object.fromEntries(request(1).url.searchParams)).toEqual({
    ...Object.fromEntries(request(0).url.searchParams),
    before: cursor,
  });

  await act(async () => {
    pending.resolve(Response.json({ error: 'unavailable' }, { status: 503 }));
  });
  const retry = await screen.findByRole('button', {
    name: 'Retry loading older entries',
  });
  expect(screen.getByText("Couldn't load older entries.")).toBeDefined();
  expect(tableRows()).toEqual(previousRows);
  expect(fetchMock).toHaveBeenCalledTimes(2);

  retry.focus();
  await userEvent.keyboard('{Enter}');

  expect(await screen.findByText('No more entries')).toBeDefined();
  expect(request(2).url.href).toBe(request(1).url.href);
  expect(tableRows().slice(0, 2)).toEqual(previousRows);
  expect(
    tableRows().map(
      (row) => row.cells[1]?.querySelector('.font-mono')?.textContent,
    ),
  ).toEqual([
    'config_draft_put',
    'principal_key_issue',
    'principal_key_issue',
    'upstream_delete',
  ]);
  expect(
    screen.queryByRole('button', { name: 'Load older entries' }),
  ).toBeNull();
});

test('new filters abort stale pages, and returning to a filter starts at the top', async () => {
  const pending = Promise.withResolvers<Response>();
  const write = { id: 'write', action: 'upstream_update' };
  const { fetchMock, request } = stubAuditFetch();
  fetchMock
    .mockResolvedValueOnce(auditPage([write], 'older-write'))
    .mockReturnValueOnce(pending.promise)
    .mockResolvedValueOnce(
      auditPage([{ id: 'auth', category: 'auth', action: 'auth_rejected' }]),
    )
    .mockResolvedValueOnce(auditPage([write]));

  const { changeSearch } = await renderPagedAudit();
  fireEvent.click(
    await screen.findByRole('button', { name: 'Load older entries' }),
  );
  expect(request(1).url.searchParams.get('before')).toBe('older-write');
  expect(request(1).signal?.aborted).toBe(false);

  fireEvent.click(screen.getByRole('radio', { name: 'All' }));
  expect(applyLastSearch({})).toEqual({ type: 'all' });
  changeSearch({ type: 'all' });

  await within(screen.getByRole('table')).findByText('auth_rejected');
  expect(request(1).signal?.aborted).toBe(true);
  expect(request(2).url.searchParams.has('category')).toBe(false);
  expect(request(2).url.searchParams.has('before')).toBe(false);
  await act(async () => {
    pending.resolve(auditPage([write]));
  });
  expect(tableRows()).toHaveLength(1);
  expect(tableRows()[0]?.textContent).toContain('auth_rejected');

  changeSearch({});
  await within(screen.getByRole('table')).findByText('upstream_update');
  expect(request(3).url.href).toBe(request(0).url.href);
  expect(
    screen.queryByRole('button', { name: 'Load older entries' }),
  ).toBeNull();
});

test('Refresh aborts an append, loads the newest entries once, and discards the old trail', async () => {
  const pending = Promise.withResolvers<Response>();
  const reloaded = Promise.withResolvers<Response>();
  const { fetchMock, request } = stubAuditFetch();
  fetchMock
    .mockResolvedValueOnce(
      auditPage(
        [{ id: 'old', action: 'upstream_update', category: 'read' }],
        'old-cursor',
      ),
    )
    .mockReturnValueOnce(pending.promise)
    .mockReturnValueOnce(reloaded.promise);

  await renderPagedAudit({ type: 'read', since: 100 });
  fireEvent.click(
    await screen.findByRole('button', { name: 'Load older entries' }),
  );
  const refresh = screen.getByRole('button', { name: 'Refresh' });
  act(() => {
    refresh.click();
    refresh.click();
  });

  expect(fetchMock).toHaveBeenCalledTimes(3);
  expect(request(1).signal?.aborted).toBe(true);
  expect(request(2).url.href).toBe(request(0).url.href);
  expect(request(2).url.searchParams.get('category')).toBe('read');
  const refreshing = screen.getByRole('button', { name: 'Refreshing...' });
  expect(refreshing.getAttribute('aria-busy')).toBe('true');
  expect(refreshing.querySelector('svg.animate-spin')).not.toBeNull();
  expect(
    within(screen.getByRole('table')).queryByText('upstream_update'),
  ).toBeNull();

  await act(async () => {
    reloaded.resolve(
      auditPage([
        { id: 'inserted', action: 'principal_keys_list', category: 'read' },
      ]),
    );
    pending.resolve(
      auditPage([
        { id: 'stale', action: 'config_draft_read', category: 'read' },
      ]),
    );
  });
  await within(screen.getByRole('table')).findByText('principal_keys_list');
  expect(tableRows()).toHaveLength(1);
  expect(
    screen.getByRole('button', { name: 'Refresh' }).hasAttribute('disabled'),
  ).toBe(false);
});

test('initial failure can be retried and an empty filtered trail has no pagination footer', async () => {
  const { fetchMock, request } = stubAuditFetch();
  fetchMock
    .mockResolvedValueOnce(
      Response.json({ error: 'unavailable' }, { status: 503 }),
    )
    .mockResolvedValueOnce(auditPage([]));

  await renderPagedAudit({ type: 'auth' });
  const desktop = within(screen.getByRole('table'));
  expect(
    await desktop.findByText("Couldn't load the audit trail"),
  ).toBeDefined();
  fireEvent.click(desktop.getByRole('button', { name: 'Retry' }));

  expect(await desktop.findByText('No auth events')).toBeDefined();
  expect(request(0).url.searchParams.get('category')).toBe('auth');
  expect(request(1).url.href).toBe(request(0).url.href);
  expect(screen.queryByText('No more entries')).toBeNull();
  expect(
    screen.queryByRole('button', { name: 'Load older entries' }),
  ).toBeNull();
});
