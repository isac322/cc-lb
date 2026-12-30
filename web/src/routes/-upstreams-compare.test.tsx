// Compare limits and the list's search, sort and filter counts.
import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { Upstream } from '../lib/api';
import {
  Answer,
  fakeServer,
  nowSecs,
  reading,
  renderUpstreams,
  upstreamOf,
} from '../lib/test-utils/upstreamsPage';

let width = 1200;
beforeEach(() => {
  width = 1200;
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.scrollTo = vi.fn();
  Element.prototype.scrollIntoView = vi.fn();
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(
    () => new DOMRect(0, 0, width, 40),
  );
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const link = (peer: string, direction: 'incoming' | 'outgoing') =>
  ({
    links: [
      {
        id: `link-${peer}`,
        peer_id: `id-${peer}`,
        peer_name: peer,
        direction,
        relation: 'subscription_credits',
      },
    ],
  }) as unknown as Partial<Upstream>;

const spend = (name: string, micros: number) => ({
  key: `id-${name}`,
  buckets: [
    {
      start_unix_secs: nowSecs() - 3600,
      virtual_cost_micros: micros,
      input_tokens: 1,
      output_tokens: 1,
      cache_read_tokens: 0,
      cache_creation_tokens: 0,
    },
  ],
});

const pool = () =>
  fakeServer({
    upstreams: [
      upstreamOf('anthropic_oauth', 'alpha', link('zoe-key', 'outgoing')),
      upstreamOf('anthropic_oauth', 'beta'),
      upstreamOf('anthropic_oauth', 'gamma', { enabled: false }),
      upstreamOf('anthropic_api_key', 'amy-key'),
      upstreamOf('anthropic_api_key', 'zoe-key', link('alpha', 'incoming')),
    ],
    latest: {
      alpha: [reading('5h', 10), reading('7d', 60)],
      beta: [reading('5h', 80), reading('7d', 20)],
      gamma: [reading('5h', 1), reading('7d', 5)],
    },
    replies: {
      'dashboard/usage': {
        range: '7d',
        step: 'hour',
        group_by: 'upstream',
        series: [spend('amy-key', 1_000_000), spend('zoe-key', 90_000_000)],
      },
    },
  });

const rows = () =>
  [...document.querySelectorAll('[data-upstream-row]')].map((row) =>
    row.getAttribute('data-upstream-row')?.replace('id-', ''),
  );
const subscriptions = () => rows().slice(0, 3);

describe('Compare limits', () => {
  test('a column sorts both ways, then hands back to the sort of the toolbar', async () => {
    pool();
    const { router } = await renderUpstreams('?compare=true&sort=name');
    const head = await screen.findByRole('button', { name: '7d' });
    expect(subscriptions()).toEqual(['alpha', 'beta', 'gamma']);

    fireEvent.click(head);
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ column: '-7d' }),
    );
    fireEvent.click(head);
    await waitFor(() =>
      expect(subscriptions()).toEqual(['gamma', 'beta', 'alpha']),
    );
    fireEvent.click(head);
    await waitFor(() =>
      expect(subscriptions()).toEqual(['alpha', 'beta', 'gamma']),
    );
    expect(router.state.location.search).not.toHaveProperty('column');
  });

  test('choosing a sort replaces the column sort', async () => {
    pool();
    await renderUpstreams('?compare=true&column=7d');
    await screen.findByRole('button', { name: '7d' });
    expect(subscriptions()).toEqual(['gamma', 'beta', 'alpha']);
    const trigger = screen.getByTestId('upstream-sort-trigger');
    expect(trigger.textContent).toContain('Column');
    fireEvent.click(trigger);
    fireEvent.click(await screen.findByRole('radio', { name: 'Most used' }));
    await waitFor(() =>
      expect(subscriptions()).toEqual(['beta', 'alpha', 'gamma']),
    );
    expect(trigger.textContent).toContain('Most used');
  });

  test('a linked upstream opens, and the way back leads to the row it was opened from', async () => {
    pool();
    const { router } = await renderUpstreams('?compare=true&column=-7d');
    const from = await screen.findByRole('link', {
      name: 'Credits for zoe-key, open it',
    });
    const at = router.history.location.state.__TSR_index;
    fireEvent.click(from);
    await screen.findByRole('heading', { name: 'zoe-key' });
    fireEvent.click(
      await screen.findByRole('button', { name: 'All upstreams' }),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute('data-upstream-row')).toBe(
        'id-alpha',
      ),
    );
    // Closing goes back instead of adding an entry that would reopen it.
    expect(router.history.location.state.__TSR_index).toBe(at);
    expect(router.state.location.search).toMatchObject({ column: '-7d' });
  });

  test('a phone has the links and the column sort too', async () => {
    width = 360;
    pool();
    await renderUpstreams('?compare=true&sort=name');
    await screen.findByRole('link', { name: 'Credits for zoe-key, open it' });
    expect(
      screen.getByRole('link', { name: 'Credits from alpha, open it' }),
    ).toBeDefined();
    fireEvent.click(await screen.findByRole('button', { name: '7d' }));
    await waitFor(() =>
      expect(subscriptions()).toEqual(['alpha', 'beta', 'gamma']),
    );
    fireEvent.click(
      screen.getByRole('button', { name: /^7d.*sorted descending/ }),
    );
    await waitFor(() =>
      expect(subscriptions()).toEqual(['gamma', 'beta', 'alpha']),
    );
  });
});

describe('the list', () => {
  const rowOf = (id: string) =>
    waitFor(() => {
      const row = document.querySelector(`[data-entity-id="${id}"]`);
      if (!row) throw new Error(`no row ${id}`);
      return row;
    });
  const listed = () =>
    [...document.querySelectorAll('[data-entity-id]')].map((row) =>
      row.getAttribute('data-entity-id')?.replace('id-', ''),
    );

  test('"Most used" orders API keys by what they cost', async () => {
    pool();
    await renderUpstreams('?sort=usage');
    await waitFor(() =>
      expect(listed()).toEqual([
        'beta',
        'alpha',
        'zoe-key',
        'amy-key',
        'gamma',
      ]),
    );
  });

  test('a filter counts what it would show beside the other filters', async () => {
    pool();
    await renderUpstreams('?status=disabled');
    await waitFor(() => expect(listed()).toEqual(['gamma']));
    fireEvent.click(screen.getByTestId('upstream-filter-trigger'));
    const filters = within(
      await screen.findByTestId('upstream-filter-popover'),
    );
    expect(
      filters.getByRole('radio', { name: 'Subscription (1)' }),
    ).toBeDefined();
    expect(filters.getByRole('radio', { name: 'API key (0)' })).toBeDefined();
    expect(
      filters.getByRole('radio', { name: 'Turned off (1)' }),
    ).toBeDefined();
  });

  test.each([
    ['off', ['gamma']],
    ['key zoe', ['zoe-key', 'alpha']],
  ])('finds by state and by words in any order: %s', async (query, names) => {
    pool();
    await renderUpstreams(`?q=${encodeURIComponent(query)}`);
    await waitFor(() => expect(listed().sort()).toEqual([...names].sort()));
  });

  test('Back between two upstreams puts focus on the title of the one that opens', async () => {
    pool();
    const { router } = await renderUpstreams('?selectedId=id-alpha');
    await screen.findByRole('heading', { name: 'alpha' });
    fireEvent.click(await rowOf('id-beta'));
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('beta'),
    );
    router.history.back();
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('alpha'),
    );
  });

  test('Forward to an upstream opened from Compare puts focus on its title', async () => {
    pool();
    const { router } = await renderUpstreams('?compare=true&sort=name');
    fireEvent.click(await screen.findByRole('link', { name: 'beta' }));
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('beta'),
    );
    router.history.back();
    await waitFor(() => expect(rows()).toContain('beta'));
    router.history.forward();
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('beta'),
    );
  });

  test('the way to Compare is there before the list is', async () => {
    const server = pool();
    server.replies.upstreams = () => new Promise(() => {});
    await renderUpstreams();
    const pane = await screen.findByRole('complementary', {
      name: 'Upstreams list',
    });
    const names = within(pane)
      .getAllByRole('button')
      .map((button) => button.textContent);
    expect(names).toEqual(['Compare limits', 'Add upstream']);
  });

  test('a list that did not load says so in its own pane', async () => {
    const server = pool();
    server.replies.upstreams = new Answer(500, {
      error: 'x',
      message: 'database is down',
    });
    await renderUpstreams();
    const pane = await screen.findByRole('complementary', {
      name: 'Upstreams list',
    });
    expect(
      await within(pane).findByText('Could not load upstreams'),
    ).toBeDefined();
    expect(
      within(pane).getByRole('button', { name: 'Add upstream' }),
    ).toBeDefined();
    server.replies = {};
    fireEvent.click(within(pane).getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(listed()).toContain('alpha'));
  });

  test('after a deletion the next upstream opens and takes focus', async () => {
    // Side by side, as on a desktop.
    vi.stubGlobal('matchMedia', (query: string) => ({
      matches: /min-width/.test(query),
      media: query,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    }));
    const server = pool();
    server.replies['DELETE upstreams/id-alpha'] = () => {
      server.upstreams = server.upstreams.filter(({ id }) => id !== 'id-alpha');
      return {};
    };
    const { router } = await renderUpstreams('?selectedId=id-alpha&sort=name');
    fireEvent.click(
      await screen.findByRole('button', { name: 'More actions for alpha' }),
    );
    fireEvent.click(await screen.findByRole('menuitem', { name: /Delete/ }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Delete alpha' }),
    );
    // Rows by name: alpha, amy-key, beta.
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'id-amy-key',
      }),
    );
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('amy-key'),
    );
  });

  test('a wrong value in a link does not take the page away', async () => {
    pool();
    await renderUpstreams('?action=new&wifProvider=bad');
    expect(
      await screen.findByRole('dialog', { name: 'Add upstream' }),
    ).toBeDefined();
  });
});
