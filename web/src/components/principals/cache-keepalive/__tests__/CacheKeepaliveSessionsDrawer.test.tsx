import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type {
  CacheKeepaliveGroup,
  CacheKeepaliveRow,
  CacheKeepaliveSummary,
} from '../../../../lib/cacheKeepaliveApi';
import * as queries from '../../../../lib/queries';
import {
  apiRowFromFixture,
  cacheKeepaliveApiRows,
  cacheKeepaliveRenewedDetailFixture,
  cacheKeepaliveSummaryFixture,
} from '../../../../lib/test-utils/cacheKeepalive-fixtures';
import { successQuery } from '../../../../lib/test-utils/hook-results';
import { renderRouted } from '../../../../lib/test-utils/routed';
import { createSdkTestAgent } from '../../../../lib/test-utils/ui-sdk';
import { cacheKeepaliveRows } from '../__fixtures__/cacheKeepaliveFixtures';
import { CacheKeepaliveSessionsDrawer } from '../CacheKeepaliveSessionsDrawer';
import { DEFAULT_KEEPALIVE_CONFIG } from '../settingsDraft';

const principalOf = (id = 'p-123', enabled = true): queries.Principal => ({
  id,
  name: 'Test Principal',
  kind: 'machine',
  enabled: true,
  revision: 42,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
  cache_keepalive: { ...DEFAULT_KEEPALIVE_CONFIG, enabled },
});

const rowOf = (overrides: Partial<CacheKeepaliveRow>): CacheKeepaliveRow => ({
  ...apiRowFromFixture(cacheKeepaliveRows[0], 0),
  ...overrides,
});

function groupsOf(rows: CacheKeepaliveRow[]): CacheKeepaliveGroup[] {
  const groups = new Map<string, CacheKeepaliveGroup>();
  for (const row of rows) {
    const group = groups.get(row.group_key);
    if (group) group.sessions += 1;
    else {
      groups.set(row.group_key, {
        key: row.group_key,
        label: row.group_label,
        kind: row.group_kind,
        sessions: 1,
        net_pnl: 0.1512,
        total_spent: 0,
        total_avoided: 0,
      });
    }
  }
  return [...groups.values()];
}

interface Page {
  rows: CacheKeepaliveRow[];
  groups?: CacheKeepaliveGroup[];
  summary?: Partial<CacheKeepaliveSummary>;
}

function mockSessions(
  pages: Page[] | undefined,
  overrides: Record<string, unknown> = {},
) {
  vi.mocked(queries.useCacheKeepaliveSessions).mockReturnValue({
    data: pages && {
      pages: pages.map(({ rows, groups, summary }) => ({
        summary: { ...cacheKeepaliveSummaryFixture, ...summary },
        groups: groups ?? groupsOf(rows),
        rows,
        next_cursor: null,
      })),
      pageParams: pages.map(() => null),
    },
    error: null,
    isLoading: false,
    isError: false,
    hasNextPage: false,
    isFetchingNextPage: false,
    fetchNextPage: vi.fn(),
    refetch: vi.fn(),
    ...overrides,
  } as never);
}

const drawer = (
  principal = principalOf(),
  props: Partial<Parameters<typeof CacheKeepaliveSessionsDrawer>[0]> = {},
) => (
  <CacheKeepaliveSessionsDrawer
    open
    onOpenChange={() => {}}
    principal={principal}
    {...props}
  />
);

const sessionRow = (id: string) => {
  const row = document.querySelector<HTMLElement>(`[data-session-id="${id}"]`);
  if (!row) throw new Error(`No session ${id}`);
  return row;
};
const summaryText = () =>
  screen.getByTestId('cache-keepalive-pnl-equation').textContent;

beforeEach(() => {
  vi.spyOn(queries, 'useCacheKeepaliveSessions');
  mockSessions([{ rows: cacheKeepaliveApiRows }]);
  vi.spyOn(queries, 'useCacheKeepaliveSessionDetail').mockReturnValue(
    successQuery(cacheKeepaliveRenewedDetailFixture) as never,
  );
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('CacheKeepaliveSessionsDrawer', () => {
  it('leads with the result of the chosen range and closes on Escape', () => {
    const onOpenChange = vi.fn();
    mockSessions([
      {
        rows: cacheKeepaliveApiRows,
        summary: { cost_saved: 4.56, total_avoided: 8.74, total_spent: 4.18 },
      },
    ]);
    renderRouted(drawer(principalOf(), { onOpenChange }));
    expect(
      screen.getByRole('dialog', { name: 'Cache keepalive sessions' }),
    ).toBeDefined();
    expect(screen.getByText('Test Principal')).toBeDefined();
    expect(summaryText()).toContain('Saved $4.56 in 24h');
    expect(summaryText()).toContain('$8.74 avoided, $4.18 spent on renewals');
    fireEvent.keyDown(document.activeElement ?? document.body, {
      key: 'Escape',
    });
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it('starts on the range of the page and remembers another choice', async () => {
    const sdk = createSdkTestAgent();
    const principal = principalOf('range-principal');
    const view = renderRouted(drawer(principal, { range: '7d' }));
    const [range] = await sdk.query({ kind: 'radio', text: 'Time range' });
    expect(range).toMatchObject({ value: '7d' });
    await sdk.act([{ ref: range!.ref, action: 'setValue', args: ['1h'] }]);
    expect(queries.useCacheKeepaliveSessions).toHaveBeenLastCalledWith(
      principal.id,
      { horizon: '1h', status: 'visible' },
      true,
    );
    view.unmount();
    renderRouted(drawer(principal, { range: '7d' }));
    expect(
      screen.getByRole('radio', { name: '1h', checked: true }),
    ).toBeDefined();
  });

  it('retries when the sessions cannot be read', () => {
    const refetch = vi.fn();
    mockSessions(undefined, {
      isError: true,
      error: new Error('database is busy'),
      refetch,
    });
    renderRouted(drawer());
    expect(screen.getByText('database is busy')).toBeDefined();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(refetch).toHaveBeenCalledOnce();
  });

  it('moves no session while the pointer is in the list', () => {
    const [a, b] = cacheKeepaliveApiRows.map((row) => ({
      ...row,
      group_key: cacheKeepaliveApiRows[0].group_key,
    }));
    const order = () =>
      [...document.querySelectorAll<HTMLElement>('[data-session-id]')].map(
        (item) => item.dataset.sessionId,
      );
    mockSessions([{ rows: [a, b] }]);
    const view = renderRouted(drawer());
    const list = screen.getByRole('group', { name: 'Sessions' });
    fireEvent.pointerEnter(list.parentElement as HTMLElement);
    mockSessions([{ rows: [b, a] }]);
    view.rerender(drawer());
    expect(order()).toEqual([a.id, b.id]);
    fireEvent.pointerLeave(list.parentElement as HTMLElement);
    expect(order()).toEqual([b.id, a.id]);
  });

  it('keeps the sessions on screen when a refresh fails', () => {
    const refetch = vi.fn();
    mockSessions([{ rows: cacheKeepaliveApiRows }], {
      isError: true,
      error: new Error('offline'),
      refetch,
    });
    renderRouted(drawer());
    expect(sessionRow(cacheKeepaliveApiRows[0].id)).toBeDefined();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(refetch).toHaveBeenCalledOnce();
  });

  it('marks the list busy while loading and says when it is empty', () => {
    mockSessions(undefined, { isLoading: true });
    const view = renderRouted(drawer());
    expect(
      screen
        .getByTestId('cache-keepalive-session-list-region')
        .getAttribute('aria-busy'),
    ).toBe('true');
    mockSessions([{ rows: [] }]);
    view.rerender(drawer());
    expect(screen.getByText('No sessions in this range')).toBeDefined();
  });

  it('asks for every past session while keepalive is off', () => {
    renderRouted(drawer(principalOf('p-123', false)));
    expect(screen.getByText('Test Principal, keepalive is off')).toBeDefined();
    expect(sessionRow(cacheKeepaliveApiRows[0].id)).toBeDefined();
    expect(queries.useCacheKeepaliveSessions).toHaveBeenLastCalledWith(
      'p-123',
      { horizon: '24h', status: 'all' },
      true,
    );
  });

  it.each([
    ['renewed', 'Warm'],
    ['scheduled', 'Warm'],
    ['in_request', 'In use'],
    ['capped', 'At limit'],
    ['expired', 'Expired'],
    ['cancelled', 'Returned'],
    ['failed', 'Failed'],
    ['not_tracked', 'Not tracked'],
  ] as const)('shows a %s row the server sent as "%s"', (state, label) => {
    mockSessions([
      {
        rows: [
          rowOf({
            id: 'one',
            state,
            is_active: false,
            retained_renewals: 0,
            attempts: 0,
            net_pnl: 0.12,
          }),
        ],
      },
    ]);
    renderRouted(drawer());
    const row = within(sessionRow('one'));
    expect(row.getByText(label)).toBeDefined();
    expect(row.getByText('0 renewals')).toBeDefined();
    expect(row.getByText('+$0.1200')).toBeDefined();
  });

  it('keeps rows of every cache type the server lists', () => {
    const rows = (['30m', '12h', '5m'] as const).map((ttl) =>
      rowOf({ id: `openai-${ttl}`, ttl, state: 'not_tracked', attempts: null }),
    );
    mockSessions([{ rows }]);
    renderRouted(drawer());
    for (const { id } of rows) expect(sessionRow(id)).toBeDefined();
  });

  it('collapses and expands a group', async () => {
    const user = userEvent.setup();
    renderRouted(drawer());
    const group = document.querySelector<HTMLElement>(
      '[data-trigger-group="Agent in-turn"]',
    )!;
    const heading = within(group).getByRole('button', { name: /sessions/ });
    const shown = () => group.querySelectorAll('[data-session-id]').length;
    const all = shown();
    expect(all).toBeGreaterThan(0);
    await user.click(heading);
    expect(heading.getAttribute('aria-expanded')).toBe('false');
    expect(shown()).toBe(0);
    await user.click(heading);
    expect(heading.getAttribute('aria-expanded')).toBe('true');
    expect(shown()).toBe(all);
  });

  it('opens the first session, then the chosen one', async () => {
    const user = userEvent.setup();
    renderRouted(drawer());
    const [first, , third] = cacheKeepaliveApiRows;
    expect(sessionRow(first.id).getAttribute('aria-current')).toBe('true');
    await user.click(sessionRow(third.id));
    expect(sessionRow(third.id).getAttribute('aria-current')).toBe('true');
    expect(sessionRow(first.id).getAttribute('aria-current')).toBeNull();
    expect(
      vi.mocked(queries.useCacheKeepaliveSessionDetail).mock.lastCall?.[1],
    ).toBe(third.id);
  });

  it('reads the detail again when the row changes state or amounts', () => {
    const calls = () =>
      vi.mocked(queries.useCacheKeepaliveSessionDetail).mock.lastCall!;
    const show = (overrides: Partial<CacheKeepaliveRow>) => {
      const row = rowOf({ id: 'one', is_active: false, ...overrides });
      mockSessions([{ rows: [row] }]);
      return row;
    };
    const seen = new Set<unknown>();
    show({ generation: 1 });
    const view = renderRouted(drawer());
    seen.add(calls()[3]);
    for (const change of [
      { generation: 2, is_active: true },
      { generation: 2, is_active: true, net_pnl: 9 },
    ]) {
      const row = show(change);
      view.rerender(drawer());
      expect(calls().slice(0, 3)).toEqual(['p-123', 'one', '24h']);
      expect(calls()[4]).toEqual(row);
      seen.add(calls()[3]);
    }
    expect(seen.size).toBe(3);
  });

  it('loads another page only when asked, and says how many are missing', async () => {
    const user = userEvent.setup();
    const fetchNextPage = vi.fn();
    const rows = [rowOf({ id: 'one' })];
    const groups = groupsOf(rows).map((group) => ({ ...group, sessions: 2 }));
    mockSessions([{ rows, groups }], { hasNextPage: true, fetchNextPage });
    const view = renderRouted(drawer());
    expect(
      screen.getByTestId('cache-keepalive-session-count').textContent,
    ).toBe('1 of 2 sessions shown');
    expect(fetchNextPage).not.toHaveBeenCalled();
    await user.click(
      screen.getByRole('button', { name: 'Load more sessions' }),
    );
    expect(fetchNextPage).toHaveBeenCalledOnce();

    mockSessions([{ rows, groups }]);
    view.rerender(drawer());
    expect(
      screen.queryByRole('button', { name: 'Load more sessions' }),
    ).toBeNull();
  });

  it('says a selected session left the range only once every page is read', async () => {
    const user = userEvent.setup();
    const [one, two] = ['one', 'two'].map((id) => rowOf({ id }));
    mockSessions([{ rows: [one, two] }]);
    const view = renderRouted(drawer());
    await user.click(sessionRow('two'));

    mockSessions([{ rows: [one] }], { hasNextPage: true });
    view.rerender(drawer());
    expect(
      screen.queryByTestId('cache-keepalive-session-no-longer-listed'),
    ).toBeNull();
    mockSessions([{ rows: [one] }]);
    view.rerender(drawer());
    const gone = within(
      screen.getByTestId('cache-keepalive-session-no-longer-listed'),
    );
    await user.click(gone.getByRole('button', { name: 'Back to sessions' }));
    expect(sessionRow('one').getAttribute('aria-current')).toBe('true');
    await waitFor(() =>
      expect(document.activeElement?.hasAttribute('data-nav-row')).toBe(true),
    );
  });

  it('tells sessions with the same start apart, across polls and pages', () => {
    const ids = [
      'p-123/thread:01a1c484-1111-aaaaaa',
      'p-123/thread:01a1c484-2222-bbbbbb',
      'p-123/thread:01a1c484-3333-aaaaaa',
    ];
    const rows = ids.map((id) => rowOf({ id }));
    const label = (id: string) => sessionRow(id).firstElementChild?.textContent;

    mockSessions([{ rows: [rows[0]] }]);
    const view = renderRouted(drawer());
    expect(label(ids[0])).toBe('01a1c484');

    // Neither keeps the bare start once a second one loads.
    mockSessions([{ rows: rows.slice(0, 2) }]);
    view.rerender(drawer());
    expect(label(ids[0])).toBe('01a1c484…aaaaaa');
    expect(label(ids[1])).toBe('01a1c484…bbbbbb');

    // A third with the same ending gets a longer label; the others stay.
    mockSessions([{ rows: rows.slice(0, 2) }, { rows: [rows[2]] }]);
    view.rerender(drawer());
    expect(label(ids[0])).toBe('01a1c484…aaaaaa');
    expect(label(ids[1])).toBe('01a1c484…bbbbbb');
    expect(new Set(ids.map(label)).size).toBe(3);

    mockSessions([{ rows: [rows[0]] }]);
    view.rerender(drawer());
    expect(label(ids[0])).toBe('01a1c484…aaaaaa');
  });

  it.each([
    ['short', ['session-2', 'session-3']],
    ['exactly start plus end long', ['12345678aaaaaa', '12345678bbbbbb']],
  ])('shows %s IDs in full instead of repeating characters', (_name, raw) => {
    mockSessions([
      { rows: raw.map((id) => rowOf({ id: `p-123/thread:${id}` })) },
    ]);
    renderRouted(drawer());
    for (const id of raw) {
      expect(
        sessionRow(`p-123/thread:${id}`).firstElementChild?.textContent,
      ).toBe(id);
    }
  });

  it.each([
    [-0.03, '-$0.0300'],
    [null, '—'],
  ])('counts deleted sessions with their money (net %s)', (net, shown) => {
    mockSessions([
      {
        rows: [],
        summary: {
          unlisted_sessions: 2,
          unlisted_renewals: 5,
          unlisted_spent: 0.03,
          unlisted_net: net,
        },
      },
    ]);
    renderRouted(drawer());
    const deleted = within(
      screen.getByTestId('cache-keepalive-deleted-sessions'),
    );
    expect(deleted.getByText('2 deleted sessions')).toBeDefined();
    expect(deleted.getByText(shown)).toBeDefined();
    expect(deleted.getByText('5 renewals, $0.0300 spent')).toBeDefined();
  });

  it('hands its fresh summary to the page, for the range it shows', () => {
    mockSessions([{ rows: [], summary: { cost_saved: 7.5 } }]);
    const { client } = renderRouted(
      drawer(principalOf('seed-principal'), { range: '7d' }),
    );
    const cached = (range: '24h' | '7d') =>
      client.getQueryData<{ summary: CacheKeepaliveSummary }>(
        queries.qk.cacheKeepaliveSummary('seed-principal', range),
      )?.summary.cost_saved;
    expect(cached('7d')).toBe(7.5);
    expect(cached('24h')).toBeUndefined();
  });
});
