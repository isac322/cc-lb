import {
  keepPreviousData,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query';
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type React from 'react';
import { useState } from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { AuditCategory } from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import { sessionWith } from '../lib/test-utils/sessionPolicy';
import { Route as AuditRoute } from './audit';

type Search = Record<string, unknown>;

const navigate = vi.hoisted(() => vi.fn());

vi.mock('@tanstack/react-router', async () => ({
  ...(await vi.importActual<object>('@tanstack/react-router')),
  Link: (await import('../lib/test-utils/router')).Link,
  useNavigate: () => navigate,
  // No entry counts as opened here, so closing writes to the URL.
  useRouter: () => ({
    history: { location: { state: {} }, createHref: (href: string) => href },
    buildLocation: () => ({ publicHref: '/audit' }),
  }),
}));

const AuditComponent = AuditRoute.options.component as React.ComponentType;
const NOW = new Date('2001-06-18T00:00:01.000Z');
const UPSTREAM = '22222222-2222-4222-8222-222222222222';
const PRINCIPAL = '11111111-1111-4111-8111-111111111111';

let currentSearch: Search;
/** Answers to the audit requests, in order. */
let answers: Array<Response | Promise<Response>>;
let requests: { params: URLSearchParams; signal?: AbortSignal | null }[];
let intersect: (() => void) | undefined;

const PEOPLE = [
  {
    actor: {
      id: 'actor-1',
      authority: 'https://sso.example.com',
      subject: 'user-ada',
      kind: 'human',
      email: 'ada@example.com',
      display_name: 'Ada',
      disabled_at_unix_secs: null,
      etag: 1,
      first_seen_at_unix_secs: 1,
      last_seen_at_unix_secs: 1,
    },
    bindings: [],
  },
];

function Page() {
  const [search, setSearch] = useState(currentSearch);
  currentSearch = search;
  navigate.mockImplementation(
    (args: { search: Search | ((previous: Search) => Search) }) =>
      setSearch(
        typeof args.search === 'function' ? args.search(search) : args.search,
      ),
  );
  Object.assign(AuditRoute, { useSearch: () => search });
  return <AuditComponent />;
}

function renderAudit(search: Search = {}, permissions?: string[]) {
  currentSearch = search;
  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false, placeholderData: keepPreviousData },
    },
  });
  render(
    <QueryClientProvider client={client}>
      {permissions ? (
        <AuthSessionProvider
          session={sessionWith(permissions)}
          refreshSession={async () => {}}
        >
          <Page />
        </AuthSessionProvider>
      ) : (
        <Page />
      )}
    </QueryClientProvider>,
  );
}

interface EntryInput extends Record<string, unknown> {
  id: string;
  action: string;
  category?: AuditCategory;
}

function auditPage(entries: EntryInput[], nextCursor: string | null = null) {
  return Response.json({
    entries: entries.map(({ id, action, category = 'write', ...rest }) => ({
      request_id: id,
      ts: 961_286_400,
      status: 200,
      category,
      actor: 'ops',
      admin_action: action,
      ...rest,
    })),
    next_cursor: nextCursor,
  });
}

const unavailable = () =>
  Response.json({ error: 'unavailable' }, { status: 503 });

const params = (index: number) =>
  Object.fromEntries(requests[index]?.params ?? []);

const rows = () =>
  screen.queryAllByRole('row').filter((row) => row.hasAttribute('data-entry'));

/** What happened, per entry, without the time and the result. */
const sentences = () =>
  rows().map((row) => within(row).getAllByRole('cell')[1]?.textContent);

const button = (name: string | RegExp) =>
  screen.queryByRole('button', { name });

async function openRow(index: number) {
  fireEvent.click(rows()[index] as HTMLElement);
  const dialog = await screen.findByRole('dialog');
  fireEvent.click(
    within(dialog).getByRole('button', { name: /^Technical details/ }),
  );
  return dialog;
}

const LOADING_OLDER = 'Load older entries';

// jsdom has no layout. At this width the open entry is a drawer.
Element.prototype.scrollIntoView ??= () => {};

beforeEach(() => {
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
    new DOMRect(0, 0, 900, 40),
  );
  vi.useFakeTimers({ toFake: ['Date'], now: NOW });
  vi.clearAllMocks();
  answers = [];
  requests = [];
  intersect = undefined;
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(input.toString(), 'https://audit.test');
      switch (url.pathname) {
        case '/admin/v1/audit': {
          requests.push({ params: url.searchParams, signal: init?.signal });
          const answer = answers.shift();
          if (!answer)
            throw new Error(`Unexpected audit request ${url.search}`);
          return answer;
        }
        case '/admin/v1/principals':
          return Response.json({
            principals: [{ id: PRINCIPAL, name: 'example-principal' }],
          });
        case '/admin/v1/upstreams':
          return Response.json({
            upstreams: [{ id: UPSTREAM, name: 'example-upstream' }],
          });
        case '/admin/v1/plugins/registry':
          return Response.json({ entries: [] });
        case '/admin/v1/rbac/actors':
          return Response.json({ actors: PEOPLE });
        default:
          return unavailable();
      }
    }),
  );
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
      disconnect() {
        intersect = undefined;
      }
    },
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

test('the page opens on changes, and a principal and range go to the server', async () => {
  answers = [auditPage([]), auditPage([])];
  renderAudit();
  await screen.findByText('No changes yet');
  expect(params(0)).toEqual({
    category: 'write',
    admin_only: 'true',
    limit: '200',
  });

  act(() =>
    navigate({ search: { principal_id: PRINCIPAL, since: 100, until: 200 } }),
  );
  await waitFor(() => expect(requests).toHaveLength(2));
  expect(params(1)).toMatchObject({
    principal_id: PRINCIPAL,
    since: '100',
    until: '200',
  });
  expect(
    await screen.findByRole('button', {
      name: 'Remove filter Affects: example-principal',
    }),
  ).toBeDefined();
});

test('Clear all filters returns to every change, whatever range was carried in', async () => {
  answers = [
    auditPage([{ id: 'a', action: 'config_draft_put' }]),
    auditPage([{ id: 'b', action: 'config_draft_put' }]),
  ];
  renderAudit({ type: 'all', range: '24h', principal_id: PRINCIPAL });
  await waitFor(() => expect(rows()).toHaveLength(1));
  // A link may carry the preset alone.
  expect(params(0).since).toBe(String(NOW.getTime() / 1000 - 86_400));

  fireEvent.click(screen.getByRole('button', { name: 'Clear all filters' }));
  await waitFor(() => expect(requests).toHaveLength(2));
  expect(params(1)).toEqual({
    category: 'write',
    admin_only: 'true',
    limit: '200',
  });
  expect(currentSearch).toEqual({ range: undefined });
  await waitFor(() => expect(button('Clear all filters')).toBeNull());
});

test('the range presets end with All, and 6h counts back from now', async () => {
  answers = [auditPage([]), auditPage([])];
  renderAudit();
  const group = screen.getByRole('radiogroup', { name: 'Time range' });
  expect(
    within(group)
      .getAllByRole('radio')
      .map((radio) => radio.textContent),
  ).toEqual(['1h', '6h', '24h', '7d', 'All']);

  fireEvent.click(within(group).getByRole('radio', { name: '6h' }));
  const since = Math.floor(NOW.getTime() / 1000) - 6 * 3600;
  // A fixed start would make a saved link show other hours than it says.
  expect(currentSearch).toEqual({ range: '6h' });
  // The reader keeps their place.
  expect(navigate).toHaveBeenLastCalledWith(
    expect.objectContaining({ resetScroll: false }),
  );
  await waitFor(() => expect(params(1).since).toBe(String(since)));
});

test('Changed by filters by the whole identity of a person', async () => {
  answers = [auditPage([]), auditPage([])];
  renderAudit();
  await screen.findByText('No changes yet');
  const user = userEvent.setup();
  await user.type(
    screen.getByRole('combobox', { name: 'Filter audit entries' }),
    'ada',
  );
  await user.click(
    await screen.findByRole('option', { name: /^Changed by.*ada@example/ }),
  );
  await waitFor(() => expect(requests).toHaveLength(2));
  expect(params(1)).toMatchObject({
    actor_authority: 'https://sso.example.com',
    actor_subject: 'user-ada',
  });
});

test('author and principal together: the server gets the author only', async () => {
  // It rejects both in one request, so the page matches the principal itself.
  answers = [
    auditPage([
      { id: 'a', action: 'principal_key_issue', principal_id: PRINCIPAL },
      { id: 'b', action: 'principal_key_issue', principal_id: 'other' },
    ]),
  ];
  renderAudit({
    actor_authority: 'https://sso.example.com',
    actor_subject: 'user-ada',
    principal_id: PRINCIPAL,
  });
  await waitFor(() => expect(rows()).toHaveLength(1));
  expect(params(0)).not.toHaveProperty('principal_id');
  expect(params(0)).toMatchObject({ actor_subject: 'user-ada' });
});

test('a search in loaded entries says how far it got and goes on when asked', async () => {
  const other = { id: 'other', action: 'config_draft_put' };
  answers = [
    auditPage([other, { ...other, id: 'other-2' }], 'older'),
    auditPage([{ id: 'hit', action: `upstream_delete(id=${UPSTREAM})` }]),
  ];
  renderAudit({ target_kind: 'upstream', target_id: UPSTREAM });

  expect(
    await screen.findByText('Nothing about example-upstream so far'),
  ).toBeDefined();
  expect(
    screen.getByText(/^Searched 2 changes back to /).textContent,
  ).toContain('Older entries may still match.');
  expect(params(0)).not.toHaveProperty('principal_id');
  expect(intersect).toBeUndefined();
  expect(requests).toHaveLength(1);

  fireEvent.click(screen.getByRole('button', { name: 'Search older' }));
  await waitFor(() =>
    expect(sentences()).toEqual(['ops deleted example-upstream']),
  );
  expect(params(1).before).toBe('older');
  expect(button('Search older')).toBeNull();
});

test('All marks what kind of entry each one is and how it ended', async () => {
  answers = [
    auditPage([
      { id: 'w', action: 'config_draft_put' },
      { id: 'r', action: 'audit_query', category: 'read' },
      { id: 's', action: 'federation_token_exchange', category: 'auth' },
      { id: 'd', action: 'authz_denied', category: 'auth', status: 403 },
      { id: 'f', action: 'config_save_failed', status: 500 },
      // Recorded with 200, but nothing was carried out by this entry.
      { id: 'x', action: 'shadow_would_deny', status: 200 },
    ]),
  ];
  renderAudit({ type: 'all' });
  await waitFor(() => expect(rows()).toHaveLength(6));
  expect(params(0)).not.toHaveProperty('category');
  expect(
    rows().map((row) => within(row).getAllByRole('cell')[2]?.textContent),
  ).toEqual(['', 'Read', 'Sign-in', 'Refused', 'Failed', 'Allowed']);
});

test('a row opens from the keyboard with links, changed fields and IDs', async () => {
  answers = [
    auditPage([
      {
        id: 'request-update',
        action: `upstream_update(id=${UPSTREAM}, fields=weight,enabled)`,
        route: `/admin/v1/upstreams/${UPSTREAM}`,
        upstream: 'example-upstream',
        actor: 'static-token/example',
        actor_kind: 'break_glass',
      },
    ]),
  ];
  renderAudit();
  await waitFor(() =>
    expect(sentences()).toEqual([
      'The shared admin token changed the weight and the on/off switch for example-upstream',
    ]),
  );
  act(() => rows()[0]?.focus());
  await userEvent.keyboard('{Enter}');

  const dialog = await screen.findByRole('dialog');
  expect(
    within(dialog)
      .getByRole('link', { name: 'example-upstream' })
      .getAttribute('href'),
  ).toBe(`/upstreams?selectedId=${UPSTREAM}`);
  expect(within(dialog).getByText('Changed fields')).toBeDefined();
  expect(dialog.textContent).toContain('Jun 18, 2000');

  fireEvent.click(
    within(dialog).getByRole('button', { name: /^Technical details/ }),
  );
  expect(dialog.textContent).toContain('request-update');
  expect(dialog.textContent).toContain(UPSTREAM);
  expect(dialog.textContent).toContain('upstream_update');
});

test('an unbounded limit is left out instead of shown with wrong digits', async () => {
  answers = [
    auditPage([
      {
        id: 'list',
        action: 'principal_keys_list',
        category: 'read',
        principal_id: PRINCIPAL,
        // u64::MAX as the JSON parser delivers it.
        payload: { status: 'active', until: 2 ** 64, actor_subject: null },
      },
    ]),
  ];
  renderAudit({ type: 'read' });
  await waitFor(() =>
    expect(sentences()).toEqual([
      'ops looked at the proxy keys of example-principal',
    ]),
  );
  const labels = Array.from(
    (await openRow(0)).querySelectorAll('dt'),
    (term) => term.textContent,
  );
  expect(labels).toContain('Status');
  expect(labels).not.toContain('Until');
  expect(labels).not.toContain('Actor subject');
});

test('entries that share a request ID stay separate and open their own record', async () => {
  answers = [
    auditPage([
      { id: 'same', action: 'principal_update', payload: { revision: 1 } },
      { id: 'same', action: 'principal_update', payload: { revision: 2 } },
    ]),
  ];
  renderAudit();
  await waitFor(() => expect(rows()).toHaveLength(2));
  for (const index of [0, 1]) {
    const dialog = await openRow(index);
    const revision = within(dialog).getByText('Revision').nextElementSibling;
    expect(revision?.textContent).toBe(String(index + 1));
    fireEvent.click(within(dialog).getByRole('button', { name: 'Close' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  }
});

test('a session that may not read the audit is told so', () => {
  renderAudit({}, ['upstreams:read']);
  expect(screen.queryByRole('table')).toBeNull();
  expect(screen.getByText('Permission required')).toBeDefined();
  expect(requests).toHaveLength(0);
});

test('scrolling loads older entries once, keeps the list on failure and retries', async () => {
  const cursor = 'page /+=?&';
  const pending = Promise.withResolvers<Response>();
  const issued = { id: 'duplicate-id', action: 'principal_key_issue' };
  answers = [
    auditPage([{ id: 'newest', action: 'config_draft_put' }, issued], cursor),
    pending.promise,
    auditPage([issued, { id: 'older', action: 'upstream_delete' }]),
  ];
  renderAudit({ principal_id: PRINCIPAL, since: 4, until: 21 });
  const fallback = await screen.findByRole('button', { name: LOADING_OLDER });
  // A partial count says that it is partial.
  expect(screen.getByText('2 changes loaded')).toBeDefined();
  const previous = rows();

  act(() => {
    intersect?.();
    intersect?.();
    fallback.click();
  });
  await waitFor(() => expect(requests).toHaveLength(2));
  expect(params(1)).toEqual({ ...params(0), before: cursor });
  expect(rows()).toEqual(previous);

  await act(async () => pending.resolve(unavailable()));
  expect((await screen.findByRole('alert')).textContent).toContain(
    'Could not load older entries',
  );
  expect(rows()).toEqual(previous);
  expect(intersect).toBeUndefined();
  expect(requests).toHaveLength(2);

  screen.getByRole('button', { name: 'Retry' }).focus();
  await userEvent.keyboard('{Enter}');
  await waitFor(() => expect(rows()).toHaveLength(4));
  expect(params(2)).toEqual(params(1));
  expect(rows().slice(0, 2)).toEqual(previous);
  expect(sentences().at(-1)).toBe('ops deleted an upstream');
  expect(screen.queryByRole('alert')).toBeNull();
  expect(button(LOADING_OLDER)).toBeNull();
});

test('a new filter drops the running page, and coming back starts at the top', async () => {
  const pending = Promise.withResolvers<Response>();
  const change = { id: 'change', action: 'config_draft_put' };
  answers = [
    auditPage([change], 'older-change'),
    pending.promise,
    auditPage([
      { id: 'auth', category: 'auth', action: 'auth_rejected', status: 401 },
    ]),
    auditPage([change]),
  ];
  renderAudit();
  fireEvent.click(await screen.findByRole('button', { name: LOADING_OLDER }));
  await waitFor(() => expect(requests).toHaveLength(2));
  expect(requests[1]?.signal?.aborted).toBe(false);

  const types = screen.getByRole('radiogroup', { name: 'Type' });
  fireEvent.click(within(types).getByRole('radio', { name: 'All' }));
  expect(currentSearch).toEqual({ type: 'all' });
  await waitFor(() =>
    expect(sentences()).toEqual(['cc-lb refused an admin requestRefused']),
  );
  expect(requests[1]?.signal?.aborted).toBe(true);
  expect(params(2)).toEqual({ admin_only: 'true', limit: '200' });
  await act(async () => pending.resolve(auditPage([change])));
  expect(rows()).toHaveLength(1);

  fireEvent.click(screen.getByRole('radio', { name: 'Changes' }));
  await waitFor(() =>
    expect(sentences()).toEqual(['ops edited a settings draft']),
  );
  expect(params(3)).toEqual(params(0));
  expect(button(LOADING_OLDER)).toBeNull();
});

test('Refresh stops a running page and loads the newest entries once', async () => {
  const pending = Promise.withResolvers<Response>();
  const reloaded = Promise.withResolvers<Response>();
  const read = { category: 'read' as const };
  answers = [
    auditPage([{ id: 'old', action: 'audit_query', ...read }], 'old-cursor'),
    pending.promise,
    reloaded.promise,
  ];
  renderAudit({ type: 'read', since: 100 });
  fireEvent.click(await screen.findByRole('button', { name: LOADING_OLDER }));
  await waitFor(() => expect(requests).toHaveLength(2));
  // Loading older entries is not a refresh.
  const refresh = screen.getByRole('button', { name: 'Refresh audit' });
  expect(refresh.hasAttribute('aria-disabled')).toBe(false);

  act(() => {
    refresh.click();
    refresh.click();
  });
  await screen.findByRole('button', { name: 'Refreshing audit' });
  fireEvent.click(screen.getByTestId('audit-refresh'));
  expect(requests).toHaveLength(3);
  expect(requests[1]?.signal?.aborted).toBe(true);
  expect(params(2)).toEqual(params(0));
  expect(rows()).toHaveLength(0);

  await act(async () => {
    reloaded.resolve(
      auditPage([{ id: 'new', action: 'config_history_read', ...read }]),
    );
    pending.resolve(
      auditPage([{ id: 'stale', action: 'config_editor_read', ...read }]),
    );
  });
  await waitFor(() =>
    expect(sentences()).toEqual(['ops opened the settings history']),
  );
  expect(button('Refresh audit')).not.toBeNull();
});

test('a failed load is not an empty audit, and Retry sends the same filter', async () => {
  answers = [unavailable(), auditPage([])];
  renderAudit({ type: 'auth' });
  const alert = await screen.findByRole('alert');
  expect(alert.textContent).toContain('Could not load the audit entries');
  expect(screen.queryByText(/^No /)).toBeNull();

  fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));
  expect(
    await screen.findByText('No sign-in events match these filters'),
  ).toBeDefined();
  expect(params(1)).toEqual(params(0));
  expect(params(0).category).toBe('auth');
  expect(button(LOADING_OLDER)).toBeNull();
});

test('a failed first load recovers by itself, with the failure on screen until then', async () => {
  vi.useFakeTimers({ now: NOW, shouldAdvanceTime: true });
  const third = Promise.withResolvers<Response>();
  answers = [unavailable(), unavailable(), third.promise];
  renderAudit();
  const alert = await screen.findByRole('alert');
  await act(() => vi.advanceTimersByTimeAsync(10_000));
  expect(requests).toHaveLength(2);
  await act(() => vi.advanceTimersByTimeAsync(10_000));
  expect(requests).toHaveLength(3);
  // The third read is on its way: nothing on the page moves.
  expect(alert.isConnected).toBe(true);
  expect(alert.textContent).toContain('Could not load the audit entries');
  await act(async () =>
    third.resolve(auditPage([{ id: 'a', action: 'config_draft_put' }])),
  );
  await waitFor(() => expect(rows()).toHaveLength(1));
  expect(screen.queryByRole('alert')).toBeNull();
  await act(() => vi.advanceTimersByTimeAsync(30_000));
  expect(requests).toHaveLength(3);
});

test('a linked entry older than the loaded ones is found by its time', async () => {
  answers = [
    auditPage([{ id: 'new', action: 'config_draft_put' }], 'older'),
    auditPage([
      { id: 'other', action: 'config_draft_put', ts: 900_000_000 },
      { id: 'old', action: 'principal_delete', ts: 900_000_000 },
    ]),
  ];
  renderAudit({ entry: 'old~900000000' });
  const dialog = await screen.findByRole('dialog');
  await waitFor(() => expect(dialog.textContent).toContain('ops deleted'));
  expect(params(1)).toMatchObject({
    category: 'write',
    since: '900000000',
    until: '900000000',
  });
  expect(requests).toHaveLength(2);
});

test('a linked entry that is gone says so without searching the pages', async () => {
  answers = [auditPage([], 'older'), auditPage([])];
  renderAudit({ entry: 'gone~900000000' });
  await screen.findByText('No entry with this ID');
  expect(requests).toHaveLength(2);
});

test('an open entry is in the URL as its own step, and stepping stays in it', async () => {
  answers = [
    auditPage([
      { id: 'a', action: 'config_draft_put' },
      { id: 'b', action: 'config_draft_put' },
    ]),
  ];
  renderAudit();
  await waitFor(() => expect(rows()).toHaveLength(2));
  await openRow(0);
  expect(currentSearch).toEqual({ entry: 'a~961286400' });
  expect(navigate).toHaveBeenLastCalledWith(
    expect.objectContaining({ replace: false, state: { openedDetail: true } }),
  );
  fireEvent.keyDown(await screen.findByRole('dialog'), { key: 'ArrowDown' });
  expect(currentSearch).toEqual({ entry: 'b~961286400' });
  expect(navigate).toHaveBeenLastCalledWith(
    expect.objectContaining({ replace: true }),
  );
});

test('a preset counts back from now, whatever start an old link carries', async () => {
  answers = [auditPage([])];
  const search = AuditRoute.options.validateSearch as unknown as {
    parse: (search: Search) => Search;
  };
  renderAudit(search.parse({ range: '1h', since: 5 }));
  await waitFor(() => expect(requests).toHaveLength(1));
  expect(params(0).since).toBe(String(NOW.getTime() / 1000 - 3600));
});

test('Refresh keeps the open entry', async () => {
  answers = [
    auditPage([{ id: 'a', action: 'config_draft_put' }]),
    auditPage([{ id: 'a', action: 'config_draft_put' }]),
  ];
  renderAudit();
  await waitFor(() => expect(rows()).toHaveLength(1));
  fireEvent.click(rows()[0] as HTMLElement);
  const dialog = await screen.findByRole('dialog');
  fireEvent.click(screen.getByTestId('audit-refresh'));
  await waitFor(() => expect(requests).toHaveLength(2));
  expect(dialog.textContent).toContain('edited a settings draft');
  expect(currentSearch).toEqual({ entry: 'a~961286400' });
});
