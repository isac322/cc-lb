import { keepPreviousData, onlineManager } from '@tanstack/react-query';
import {
  act,
  cleanup,
  getConfig,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { savePendingLimitResetOp } from '../lib/limitResets';
import { PROVIDER_LABELS } from '../lib/providers';
import {
  asked,
  bucket,
  overviewServer,
  pool,
  poolWindow,
  renderOverview,
  summary,
} from '../lib/test-utils/overviewPage';
import {
  Answer,
  DAY,
  HOUR,
  nowSecs,
  reading,
  upstreamOf,
} from '../lib/test-utils/upstreamsPage';

const live = vi.hoisted(() => ({
  eventsMap: new Map(),
  status: 'live',
  version: 0,
  error: null,
  forceReconnect: () => {},
  lastActivityAt: null,
  lastCursor: null,
  malformedFrameCount: 0,
  permanentFailure: false,
  permanentFailureSince: null,
  reconnectAttempts: 0,
}));
vi.mock('../lib/useLiveEventStream', () => ({
  useLiveEventStream: () => live,
}));

/** How many requests a list may hold; drawing the real 500 takes jsdom long. */
const retention = vi.hoisted(() => ({ max: Number.POSITIVE_INFINITY }));
vi.mock('../lib/useRequestEventsFeed', async (importActual) => {
  const actual =
    await importActual<typeof import('../lib/useRequestEventsFeed')>();
  return {
    ...actual,
    useRequestEventsFeed: (
      options: Parameters<typeof actual.useRequestEventsFeed>[0] = {},
    ) =>
      actual.useRequestEventsFeed({
        ...options,
        maxRetained: Math.min(
          options.maxRetained ?? retention.max,
          retention.max,
        ),
      }),
  };
});

const claude = upstreamOf('anthropic_oauth', 'claude');
const codex = upstreamOf('openai_oauth', 'codex');
const openaiKey = upstreamOf('openai_api_key', 'openai-key');
const claudeKey = upstreamOf('anthropic_api_key', 'claude-key');

/** Every element is as wide as a desktop table; jsdom measures nothing. */
beforeEach(() => {
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(
    new DOMRect(0, 0, 1200, 0),
  );
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  window.localStorage.clear();
  window.sessionStorage.clear();
  retention.max = Number.POSITIVE_INFINITY;
});

const poolRow = async (provider: string, window: string) => {
  const card = await screen.findByTestId(`provider-pool-${provider}`);
  return waitFor(() => {
    const row = card.querySelector<HTMLElement>(`[data-window="${window}"]`);
    if (!row) throw new Error(`No ${window} row for ${provider}`);
    return row;
  });
};

const section = async (name: string) => {
  const heading = await screen.findByRole('heading', { name, level: 2 });
  return heading.closest('section') as HTMLElement;
};

describe('Overview', () => {
  it('asks for no usage before the upstream list has answered', async () => {
    const server = overviewServer({
      replies: { upstreams: () => new Promise(() => {}) },
    });
    await renderOverview();
    expect(
      screen.getByRole('status', { name: 'Loading upstreams' }),
    ).toBeDefined();
    expect(asked(server, 'dashboard/summary')).toEqual([]);
    expect(asked(server, 'subscription-quotas/pool-history')).toEqual([]);
  });

  it('shows every provider set up, and one provider as its own page', async () => {
    overviewServer({ upstreams: [claude, codex] });
    const { unmount } = await renderOverview();
    expect(await screen.findByTestId('provider-pool-anthropic')).toBeDefined();
    expect(screen.getByTestId('provider-pool-openai')).toBeDefined();
    expect(screen.queryByTestId('provider-pool-gemini')).toBeNull();
    unmount();

    overviewServer({ upstreams: [codex] });
    await renderOverview();
    expect(await screen.findByTestId('provider-overview')).toBeDefined();
    expect((await section('Pool usage')).textContent).toContain(
      PROVIDER_LABELS.openai,
    );
  });

  it('says once that a pool has no reading', async () => {
    overviewServer({ upstreams: [claude, codex] });
    await renderOverview();
    const card = within(await screen.findByTestId('provider-pool-anthropic'));
    expect(await card.findByText('No limit reading yet.')).toBeDefined();
    expect(card.queryByText(/No readings in this time range/)).toBeNull();
  });

  it('leads an empty installation to its first upstream', async () => {
    overviewServer();
    await renderOverview();
    const setup = await section('Set up cc-lb');
    expect(
      within(setup)
        .getByRole('link', { name: 'Add upstream' })
        .getAttribute('href'),
    ).toBe('/upstreams?action=new');
    expect(screen.queryByRole('heading', { name: 'Pool usage' })).toBeNull();
  });

  it('keeps the pools when the upstream list fails, until a retry works', async () => {
    const user = userEvent.setup();
    const server = overviewServer({
      upstreams: [claude, codex],
      pools: { anthropic: pool([poolWindow('5h', 40)]) },
      replies: { upstreams: new Answer(500, { error: 'internal' }) },
    });
    await renderOverview();
    const notice = await screen.findByRole('alert');
    expect(notice.textContent).toContain('Could not load upstreams');
    expect((await poolRow('anthropic', '5h')).textContent).toContain('40%');

    delete server.replies.upstreams;
    await user.click(within(notice).getByRole('button', { name: 'Retry' }));
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
  });

  it('invents no provider and no section when nothing can be read', async () => {
    const broken = new Answer(500, { error: 'internal' });
    overviewServer({
      replies: {
        upstreams: broken,
        principals: broken,
        'dashboard/summary': broken,
        'dashboard/usage': broken,
        'subscription-quotas/pool-history': broken,
      },
    });
    await renderOverview();
    const pools = within(await section('Pool usage'));
    expect(await pools.findAllByText('Could not load pool usage')).toHaveLength(
      1,
    );
    const usage = within(await section('Principal usage'));
    await usage.findByText('Could not load principal usage');
    for (const label of Object.values(PROVIDER_LABELS))
      expect(screen.queryByText(label)).toBeNull();
    expect(screen.queryByRole('heading', { name: 'Traffic' })).toBeNull();
  });

  it('shows pools to a role that may not list upstreams, without an error', async () => {
    overviewServer({
      pools: { anthropic: pool([poolWindow('5h', 40)]) },
      replies: { upstreams: new Answer(403, { error: 'forbidden' }) },
    });
    await renderOverview('/', { permissions: ['quotas:read', 'usage:read'] });
    expect((await poolRow('anthropic', '5h')).textContent).toContain('40%');
    expect(screen.queryByText('Could not load upstreams')).toBeNull();
  });

  it('says once that a role may not read limits, and asks for none', async () => {
    const server = overviewServer({ upstreams: [claude, codex] });
    await renderOverview('/', {
      permissions: ['upstreams:read', 'usage:read'],
    });
    const pools = await section('Pool usage');
    await waitFor(() =>
      expect(within(pools).getAllByText('Permission required')).toHaveLength(1),
    );
    expect(asked(server, 'subscription-quotas/pool-history')).toEqual([]);
  });

  describe('problems', () => {
    const rejected = upstreamOf('anthropic_oauth', 'claude-old', {
      status: {
        last_apply_error: 'status_401',
        last_apply_at_unix_secs: null,
        last_warmup_at_unix_secs: null,
      },
    });

    it('counts and names them in one line that opens to the fixes', async () => {
      const user = userEvent.setup();
      overviewServer({ upstreams: [claude, codex, rejected] });
      await renderOverview();
      const line = await screen.findByRole('button', {
        name: /1 upstream needs action.*claude-old/,
      });
      expect(screen.queryByTestId('needs-action')).toBeNull();
      await user.click(line);
      const row = within(screen.getByTestId('needs-action'));
      expect(
        row.getByText(/Anthropic rejected the saved sign-in/),
      ).toBeDefined();
      expect(row.getByRole('link', { name: /: claude-old$/ })).toBeDefined();
    });

    it('gives no count while billing answers may still raise it', async () => {
      let answer: (value: unknown) => void = () => {};
      overviewServer({
        upstreams: [claudeKey, codex, rejected],
        replies: {
          'upstreams/id-claude-key/usage': () =>
            new Promise((resolve) => {
              answer = resolve;
            }),
        },
      });
      await renderOverview();
      const line = await screen.findByRole('button', {
        name: 'Upstreams need action',
      });
      answer({ month: { billing_stop: null } });
      await waitFor(() =>
        expect(line.textContent).toContain('1 upstream needs action'),
      );
    });

    it('says whose billing could not be checked and asks again', async () => {
      const user = userEvent.setup();
      const server = overviewServer({
        upstreams: [claudeKey, codex],
        replies: {
          'upstreams/id-claude-key/usage': new Answer(500, {
            error: 'internal',
          }),
        },
      });
      await renderOverview();
      await user.click(
        await screen.findByRole('button', { name: /could not be checked/ }),
      );
      expect(screen.getByText(/claude-key.*may have stopped/)).toBeDefined();
      delete server.replies['upstreams/id-claude-key/usage'];
      await user.click(screen.getByRole('button', { name: 'Retry' }));
      await waitFor(() =>
        expect(screen.queryByTestId('problem-line')).toBeNull(),
      );
    });
  });

  describe('pool usage', () => {
    it('reads used, even pace and the next reset of each limit', async () => {
      overviewServer({
        upstreams: [claude, codex],
        pools: {
          anthropic: pool([poolWindow('5h', 40), poolWindow('7d', 99.6)]),
        },
      });
      await renderOverview();
      const row = await poolRow('anthropic', '5h');
      expect(row.textContent).toContain('40%');
      expect(row.textContent).toContain('2h');
      expect(
        within(row).getByRole('meter').getAttribute('aria-valuetext'),
      ).toBe('40% used, even pace 50%');
      // Not full yet, so never 100%.
      const full = await poolRow('anthropic', '7d');
      expect(full.textContent).toContain('99%');
      expect(within(full).getByText(/nearly full/)).toBeDefined();
      expect(within(row).queryByText(/nearly full/)).toBeNull();
    });

    it('says which upstreams a figure leaves out or reads late', async () => {
      const user = userEvent.setup();
      const stale = upstreamOf('anthropic_oauth', 'claude-late');
      overviewServer({
        upstreams: [claude, stale, codex],
        latest: {
          claude: [reading('5h', 30)],
          'claude-late': [
            reading('5h', 50, {
              state: 'stale',
              observed_at_unix_millis: Date.now() - DAY * 1000,
              age_secs: DAY,
            }),
          ],
        },
        pools: {
          anthropic: pool([
            poolWindow('5h', 40, {
              contributing_upstreams: 2,
              eligible_upstreams: 3,
              stale_upstreams: 1,
            }),
          ]),
        },
      });
      await renderOverview();
      const row = await poolRow('anthropic', '5h');
      await user.click(
        within(row).getByRole('button', { name: /about this figure/ }),
      );
      // Amber is kept for limits that are nearly full.
      expect(row.querySelector('.text-warn-text')).toBeNull();
      expect(
        await screen.findByText(
          '2 of 3 upstreams read. Old reading: claude-late.',
        ),
      ).toBeDefined();
    });

    it('states credits in whole units and how many upstreams reported', async () => {
      const user = userEvent.setup();
      const point = {
        at_unix_millis: Date.now(),
        balance: '1284.75',
        observed_at_unix_millis: Date.now(),
        contributing_upstreams: 1,
        eligible_upstreams: 2,
      };
      overviewServer({
        upstreams: [claude, codex],
        pools: {
          openai: pool([poolWindow('7d', 10)], {
            credits: { latest: point, series: [point] },
          }),
        },
      });
      await renderOverview();
      await poolRow('openai', '7d');
      const card = within(screen.getByTestId('provider-pool-openai'));
      expect(card.getByText('1,284')).toBeDefined();
      await user.click(
        card.getByRole('button', { name: 'About the credit balance' }),
      );
      expect(
        await screen.findByText('1 of 2 upstreams reported a balance.'),
      ).toBeDefined();
    });
  });

  describe('Muse', () => {
    const muse = upstreamOf('muse_oauth', 'muse-code');
    const museKey = upstreamOf('muse_api_key', 'muse-key');

    it('shows both limits of a subscription with pace and reset', async () => {
      const server = overviewServer({
        upstreams: [claude, muse],
        pools: {
          muse: pool([poolWindow('muse_5h', 40), poolWindow('muse_7d', 60)]),
        },
      });
      await renderOverview();
      const row = await poolRow('muse', 'muse_5h');
      expect(row.textContent).toContain('5h');
      expect(row.textContent).toContain('2h');
      expect(
        within(row).getByRole('meter').getAttribute('aria-valuetext'),
      ).toBe('40% used, even pace 50%');
      expect((await poolRow('muse', 'muse_7d')).textContent).toContain('60%');
      const [query] = asked(server, 'subscription-quotas/pool-history').filter(
        (candidate) => candidate.get('provider') === 'muse',
      );
      expect(query?.get('windows')).toBe('muse_5h,muse_7d');
    });

    it('shows request usage but no pool without a subscription', async () => {
      const server = overviewServer({
        upstreams: [claude, museKey],
        principals: { p1: 'Ada' },
        use: { muse: { p1: { request_count: 1, virtual_cost_micros: 1 } } },
      });
      await renderOverview();
      expect(
        await screen.findByRole('columnheader', { name: 'Muse (Meta)' }),
      ).toBeDefined();
      const card = within(screen.getByTestId('provider-pool-muse'));
      expect(card.getByText('Billed per token')).toBeDefined();
      expect(card.queryByRole('meter')).toBeNull();
      expect(
        asked(server, 'subscription-quotas/pool-history').some(
          (query) => query.get('provider') === 'muse',
        ),
      ).toBe(false);
    });

    it('has a page of its own', async () => {
      overviewServer({
        upstreams: [claude, muse, museKey],
        latest: {
          'muse-code': [reading('muse_5h', 30), reading('muse_7d', 70)],
        },
        pools: { muse: pool([poolWindow('muse_7d', 70)]) },
      });
      const { router } = await renderOverview('/providers/muse');
      const table = await screen.findByRole('table', {
        name: 'Limits of each upstream',
      });
      expect(
        within(table)
          .getAllByRole('columnheader')
          .map((head) => head.textContent),
      ).toEqual(['Upstream', '5h', '7d']);
      expect(
        within(table).getByRole('link', { name: 'muse-key' }),
      ).toBeDefined();
      expect(router.state.location.pathname).toBe('/providers/muse');
    });
  });

  describe('time range', () => {
    const ranges = (server: Parameters<typeof asked>[0]) =>
      asked(server, 'dashboard/usage')
        .filter((query) => query.get('by_provider') === 'true')
        .map((query) => query.get('range'));

    it('applies one choice to every figure, the URL and later visits', async () => {
      const user = userEvent.setup();
      const server = overviewServer({ upstreams: [claude, codex] });
      const { router } = await renderOverview();
      await waitFor(() => expect(ranges(server)).toEqual(['7d']));
      await user.click(await screen.findByRole('radio', { name: '1h' }));
      await waitFor(() => expect(ranges(server).at(-1)).toBe('1h'));
      expect(
        asked(server, 'subscription-quotas/pool-history')
          .at(-1)
          ?.get('relative_range_secs'),
      ).toBe('3600');
      expect(router.state.location.search).toEqual({ range: '1h' });
      expect(window.localStorage.getItem('cclb.timeRange')).toBe('1h');
    });

    it('says so while the figures are still those of the old range', async () => {
      const user = userEvent.setup();
      const server = overviewServer({
        upstreams: [claude, codex],
        pools: { anthropic: pool([poolWindow('5h', 40)]) },
      });
      await renderOverview('/providers/anthropic');
      await screen.findByText('40%');
      expect(screen.queryByText('Loading the new range')).toBeNull();
      let answer = (_: unknown) => {};
      server.replies['subscription-quotas/pool-history'] = () =>
        new Promise((resolve) => {
          answer = resolve;
        });
      await user.click(screen.getByRole('radio', { name: '24h' }));
      expect(await screen.findByText('Loading the new range')).toBeDefined();
      answer(pool([poolWindow('5h', 41)]));
      await screen.findByText('41%');
      expect(screen.queryByText('Loading the new range')).toBeNull();
    });

    it('keeps the old label with the old figures until the new ones are here', async () => {
      const user = userEvent.setup();
      const server = overviewServer({
        upstreams: [claude],
        principals: { p1: 'Ada' },
        use: {
          anthropic: {
            p1: { request_count: 2, virtual_cost_micros: 9_000_000 },
          },
        },
        summary: summary({ request_count: 77 }),
      });
      const { client } = await renderOverview('/providers/anthropic');
      // As in the app: a new key shows the last figures meanwhile.
      client.setDefaultOptions({
        queries: { retry: false, placeholderData: keepPreviousData },
      });
      const traffic = await section('Traffic');
      await within(traffic).findByText('77');
      expect(traffic.textContent).toContain('Last 7 days');
      let answer = (_: unknown) => {};
      server.replies['dashboard/summary'] = () =>
        new Promise((resolve) => {
          answer = resolve;
        });
      await user.click(screen.getByRole('radio', { name: '1h' }));
      expect(await screen.findByText('Loading the new range')).toBeDefined();
      expect(within(traffic).getByText('77')).toBeDefined();
      expect(traffic.textContent).toContain('Last 7 days');
      answer({ ...summary({ request_count: 5 }), range: '1h' });
      await within(traffic).findByText('5');
      expect(traffic.textContent).toContain('Last hour');
      await waitFor(() =>
        expect(screen.queryByText('Loading the new range')).toBeNull(),
      );
    });

    it('lets a linked range win over the stored one without replacing it', async () => {
      window.localStorage.setItem('cclb.timeRange', '6h');
      const server = overviewServer({ upstreams: [claude, codex] });
      await renderOverview('/?range=24h');
      await waitFor(() => expect(ranges(server)).toEqual(['24h']));
      expect(window.localStorage.getItem('cclb.timeRange')).toBe('6h');
    });
  });

  it('keeps the other providers’ figures when one fails, and says so', async () => {
    const user = userEvent.setup();
    const server = overviewServer({
      upstreams: [claude, codex],
      principals: { p1: 'Ada' },
      use: {
        anthropic: { p1: { request_count: 2, virtual_cost_micros: 2_000_000 } },
        openai: 500,
      },
    });
    await renderOverview();
    const usage = within(await section('Principal usage'));
    const notice = await usage.findByText('Could not load OpenAI');
    expect(
      usage.getByTestId('multi-provider-principal-row').textContent,
    ).toMatch(/^Ada\$2\.00/);
    expect(usage.queryByRole('columnheader', { name: 'OpenAI' })).toBeNull();

    server.use.openai = {
      p1: { request_count: 1, virtual_cost_micros: 3_000_000 },
    };
    await user.click(usage.getByRole('button', { name: 'Retry' }));
    await waitFor(() =>
      expect(
        usage.getByTestId('multi-provider-principal-row').textContent,
      ).toMatch(/^Ada\$5\.00/),
    );
    expect(notice.isConnected).toBe(false);
  });
});

describe('Provider page', () => {
  const openPage = (options?: Parameters<typeof renderOverview>[1]) =>
    renderOverview('/providers/anthropic', options);

  it('leaves for Overview when the provider is unknown or not set up', async () => {
    overviewServer({ upstreams: [claude, codex] });
    for (const provider of ['gemini', 'nope']) {
      const { router, unmount } = await renderOverview(
        `/providers/${provider}`,
      );
      await waitFor(() => expect(router.state.location.pathname).toBe('/'));
      unmount();
    }
  });

  describe('traffic', () => {
    const tile = async (id: string) =>
      within(await screen.findByTestId(`overview-traffic-${id}`));

    it('states each total, exactly where it is shortened', async () => {
      overviewServer({
        upstreams: [claude],
        summary: summary(
          {
            request_count: 20_160,
            input_tokens: 1_000,
            output_tokens: 234,
            cache_read_input_tokens: 9_000,
            error_count: 504,
            virtual_cost_micros: 12_345_678,
            avg_latency_ms: 2_500,
          },
          [bucket({ request_count: 4, error_count: 1 })],
        ),
      });
      await openPage();
      const requests = await tile('requests');
      expect(await requests.findByText('2 per minute')).toBeDefined();
      expect(requests.getByText('(20,160)')).toBeDefined();
      const tokens = await tile('tokens');
      expect(tokens.getByText('90% cache hit')).toBeDefined();
      expect(tokens.getByText('(10,234)')).toBeDefined();
      expect((await tile('cost')).getByText('$12.35')).toBeDefined();
      expect((await tile('time')).getByText('2.5 s')).toBeDefined();
      const errors = await tile('errors');
      expect(errors.getByText(/^2\.5%/)).toBeDefined();
      expect(errors.getByText('Peak 25%, 1 of 4 requests')).toBeDefined();
      expect(errors.getByRole('link').getAttribute('href')).toContain(
        'status=errors',
      );
    });

    it('says there were no requests instead of zeros', async () => {
      overviewServer({ upstreams: [claude] });
      await openPage();
      const traffic = within(await section('Traffic'));
      expect(
        await traffic.findByText('No requests in the last 7 days.'),
      ).toBeDefined();
    });

    it('offers a retry when it fails', async () => {
      const user = userEvent.setup();
      const server = overviewServer({
        upstreams: [claude],
        replies: {
          'dashboard/summary': new Answer(500, { error: 'internal' }),
        },
      });
      await openPage();
      const traffic = within(await section('Traffic'));
      await traffic.findByText('Could not load traffic');
      server.replies['dashboard/summary'] = () => summary({ request_count: 7 });
      await user.click(traffic.getByRole('button', { name: 'Retry' }));
      expect(await traffic.findByText('7')).toBeDefined();
    });

    it.each([
      ['unpriced', '—', 'List price unavailable'],
      ['unknown', '—', 'Price unknown'],
      ['partial', '$2.50', '1 unpriced'],
      ['known_zero', '$2.50', null],
    ] as const)(
      'never passes a %s cost off as complete',
      async (state, figure, note) => {
        overviewServer({
          upstreams: [claude],
          summary: summary({
            request_count: 2,
            virtual_cost_micros: 2_500_000,
            pricing_completeness: state,
            priced_request_count: 1,
            unpriced_request_count: 1,
            unmetered_request_count: 0,
          }),
        });
        await openPage();
        const cost = await tile('cost');
        expect(await cost.findByText(figure)).toBeDefined();
        if (note) expect(cost.getByText(note)).toBeDefined();
        else
          expect(cost.queryByText(/unavailable|unknown|unpriced/i)).toBeNull();
      },
    );
  });

  describe('top principals', () => {
    const rows = () => screen.getAllByTestId('top-principal-row');
    const names = () =>
      rows().map((row) => within(row).getByRole('link').textContent);

    /** Team 01 costs most; Team 30 sends most requests. */
    const many = () => {
      const ids = Array.from({ length: 30 }, (_, index) =>
        String(index + 1).padStart(2, '0'),
      );
      return {
        upstreams: [claude],
        principals: Object.fromEntries(ids.map((id) => [id, `Team ${id}`])),
        use: {
          anthropic: Object.fromEntries(
            ids.map((id, index) => [
              id,
              {
                request_count: index + 1,
                virtual_cost_micros: (30 - index) * 100_000,
              },
            ]),
          ),
        },
      };
    };

    it('ranks ten by cost, and shows or finds the rest in place', async () => {
      const user = userEvent.setup();
      overviewServer(many());
      await openPage();
      await waitFor(() => expect(rows()).toHaveLength(10));
      expect(names()[0]).toBe('Team 01');
      // $3.00 of $46.50.
      expect(within(rows()[0]!).getByText('6%')).toBeDefined();
      const filter = screen.getByRole('searchbox', {
        name: 'Filter principals by name',
      });
      await user.type(filter, 'team 30');
      expect(names()).toEqual(['Team 30']);
      await user.type(filter, 'x');
      expect(
        screen.getByRole('heading', {
          name: /^No principals match .team 30x.$/,
        }),
      ).toBeDefined();
      await user.click(
        within(await section('Top principals')).getByText('Clear search', {
          selector: 'button',
        }),
      );
      expect(document.activeElement).toBe(filter);
      const all = screen.getByRole('button', {
        name: 'Show all 30 principals',
      });
      await user.click(all);
      expect(rows()).toHaveLength(30);
      expect(all.getAttribute('aria-expanded')).toBe('true');
      await user.click(screen.getByRole('button', { name: 'Show top 10' }));
      expect(rows()).toHaveLength(10);
    }, 20_000);

    it('sorts by any figure, both ways', async () => {
      const user = userEvent.setup();
      overviewServer(many());
      await openPage();
      await waitFor(() => expect(names()[0]).toBe('Team 01'));
      const requests = screen.getByRole('button', { name: 'Requests' });
      await user.click(requests);
      expect(names()[0]).toBe('Team 30');
      expect(requests.closest('th')?.getAttribute('aria-sort')).toBe(
        'descending',
      );
      await user.click(requests);
      expect(names()[0]).toBe('Team 01');
      expect(requests.closest('th')?.getAttribute('aria-sort')).toBe(
        'ascending',
      );
    }, 20_000);

    it('keeps unknown costs last and out of the shares', async () => {
      const user = userEvent.setup();
      overviewServer({
        upstreams: [claude],
        principals: { a: 'Known', b: 'Unknown', c: 'Zero' },
        use: {
          anthropic: {
            a: { request_count: 1, virtual_cost_micros: 1_000_000 },
            b: {
              request_count: 1,
              priced_request_count: 0,
              unpriced_request_count: 1,
            },
            c: { request_count: 1 },
          },
        },
      });
      await openPage();
      await waitFor(() =>
        expect(names()).toEqual(['Known', 'Zero', 'Unknown']),
      );
      const last = (row: HTMLElement) => row.lastElementChild?.textContent;
      expect(last(rows()[0]!)).toBe('100%');
      expect(last(rows()[2]!)).toContain('Not known');
      expect(rows()[2]!.textContent).not.toContain('$0.00');
      expect(rows()[1]!.textContent).toContain('$0.00');
      expect(
        screen.getByRole('columnheader', { name: 'Known-cost share' }),
      ).toBeDefined();
      await user.click(screen.getByRole('button', { name: 'Cost' }));
      expect(names()).toEqual(['Zero', 'Known', 'Unknown']);
    });

    it('opens the cost by category, with what was never split', async () => {
      const user = userEvent.setup();
      overviewServer({
        upstreams: [claude],
        principals: { a: 'Ada' },
        use: {
          anthropic: {
            a: {
              request_count: 1,
              virtual_cost_micros: 800_000,
              cost_input_micros: 200_000,
              cost_output_micros: 200_000,
              cost_cache_read_micros: 200_000,
            },
          },
        },
      });
      await openPage();
      const cost = await screen.findByRole('button', {
        name: 'Ada cost $0.80, show breakdown',
      });
      cost.focus();
      await user.keyboard('{Enter}');
      const popover = (await screen.findByText('Total')).closest(
        '[role="dialog"], [data-popup], [popover]',
      );
      const text = (popover ?? document.body).textContent;
      for (const label of [
        'Cache read',
        'Uncached input',
        'Output',
        'Not split',
      ]) {
        expect(text).toContain(label);
      }
      expect(screen.getByText(/no split/)).toBeDefined();
    });

    it('opens the principal from anywhere in its row, also in a new tab', async () => {
      const user = userEvent.setup();
      const open = vi.spyOn(window, 'open').mockReturnValue(null);
      overviewServer({
        upstreams: [claude],
        principals: { a: 'Ada' },
        use: { anthropic: { a: { request_count: 12 } } },
      });
      const { router } = await openPage();
      const cell = within(
        await screen.findByTestId('top-principal-row'),
      ).getByText('12');
      await user.keyboard('{Meta>}');
      await user.click(cell);
      await user.keyboard('{/Meta}');
      expect(open).toHaveBeenCalledExactlyOnceWith(
        expect.stringContaining('/principals?selectedId=a'),
        '_blank',
        'noopener',
      );
      expect(router.state.location.pathname).toBe('/providers/anthropic');
      await user.click(cell);
      await waitFor(() =>
        expect(router.state.location.href).toBe('/principals?selectedId=a'),
      );
    });
  });

  it('leaves no trap for Back behind a provider that is not set up', async () => {
    overviewServer({ upstreams: [claude, codex] });
    const { router } = await renderOverview('/logs');
    await router.navigate({ to: '/providers/gemini' as never });
    await waitFor(() => expect(router.state.location.pathname).toBe('/'));
    router.history.back();
    await waitFor(() => expect(router.state.location.pathname).toBe('/logs'));
  });

  it('shows a section once those above it have their length', async () => {
    const server = overviewServer({
      upstreams: [claude],
      principals: { a: 'Ada' },
      use: { anthropic: { a: { request_count: 1 } } },
    });
    const usage = server.replies['dashboard/usage'] as (
      request: Request,
      url: URL,
    ) => unknown;
    let release = () => {};
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    server.replies['dashboard/usage'] = async (request: Request, url: URL) => {
      if (url.searchParams.has('by_provider')) await held;
      return usage(request, url);
    };
    await openPage();
    await screen.findByRole('heading', { name: 'Top principals' });
    // Out of sight, the next ones ask for their data already.
    await waitFor(() =>
      expect(asked(server, 'events/recent')).not.toHaveLength(0),
    );
    expect(screen.queryByRole('heading', { name: 'Upstreams' })).toBeNull();
    release();
    await screen.findByRole('heading', { name: 'Upstreams' });
    await screen.findByRole('heading', { name: 'Latest requests' });
  });

  it('waits for nothing that failed or that the role may not read', async () => {
    overviewServer({
      upstreams: [codex],
      replies: {
        'dashboard/summary': new Answer(500, { error: 'internal' }),
        'dashboard/usage': new Answer(500, { error: 'internal' }),
        'upstreams/limit-resets': new Answer(500, { error: 'internal' }),
      },
    });
    await renderOverview('/', {
      permissions: ['upstreams:read', 'usage:read'],
    });
    await screen.findByRole('heading', { name: 'Latest requests' });
  });

  it.each([
    ['the list of open problems', 'upstreams', '?problems=open'],
    // Nothing ever succeeded, so the setup steps are asked for.
    ['the setup steps', 'dashboard/summary', ''],
  ])(
    'waits for no read of %s that is paused offline',
    async (_, last, search) => {
      const server = overviewServer({
        upstreams: [codex, claudeKey, openaiKey],
        summary: summary({ request_count: 0 }),
      });
      const answer = server.replies[last];
      // Whatever is asked for after this answer is paused.
      server.replies[last] = (request: Request, url: URL) => {
        onlineManager.setOnline(false);
        return typeof answer === 'function'
          ? answer(request, url)
          : { upstreams: server.upstreams };
      };
      try {
        await renderOverview(`/providers/openai${search}`);
        await screen.findByRole('heading', { name: 'Latest requests' });
      } finally {
        // Back online, a page still open would ask again.
        cleanup();
        onlineManager.setOnline(true);
      }
    },
  );

  it('hides nothing for longer than a few seconds', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      overviewServer({
        upstreams: [codex],
        replies: { 'dashboard/usage': () => new Promise(() => {}) },
      });
      await renderOverview();
      await screen.findByRole('heading', { name: 'Top principals' });
      expect(
        screen.queryByRole('heading', { name: 'Latest requests' }),
      ).toBeNull();
      await act(() => vi.advanceTimersByTimeAsync(5_000));
      await screen.findByRole('heading', { name: 'Latest requests' });
    } finally {
      vi.useRealTimers();
    }
  });

  describe('what the address keeps', () => {
    const three = {
      upstreams: [claude],
      principals: { a: 'Ada', b: 'Bob' },
      use: {
        anthropic: {
          a: { request_count: 1, virtual_cost_micros: 5_000_000 },
          b: { request_count: 9, virtual_cost_micros: 1_000_000 },
        },
      },
    };

    it('brings the order of the principals back after Back', async () => {
      const user = userEvent.setup();
      overviewServer(three);
      const { router } = await openPage();
      await user.click(await screen.findByRole('button', { name: 'Requests' }));
      await waitFor(() =>
        expect(router.state.location.search).toMatchObject({
          sort: 'requests',
        }),
      );
      await user.click(screen.getAllByTestId('top-principal-row')[0]!);
      await waitFor(() =>
        expect(router.state.location.href).toBe('/principals?selectedId=b'),
      );
      router.history.back();
      const rows = await screen.findAllByTestId('top-principal-row');
      expect(rows[0]?.textContent).toContain('Bob');
    });

    it('names requests and tokens on phones too, where their columns are gone', async () => {
      overviewServer(three);
      await openPage();
      const [row] = await screen.findAllByTestId('top-principal-row');
      expect(row?.textContent).toContain('1 request, 0 tokens');
      expect(
        screen.getByRole('combobox', { name: 'Sort principals' }),
      ).toBeDefined();
      expect(
        within(await section('Top principals'))
          .getByRole('link', { name: /View all/ })
          .getAttribute('href'),
      ).toBe('/principals?sort=cost');
    });
  });

  it('shows the newest step as soon as the traffic cursor has focus', async () => {
    const user = userEvent.setup();
    overviewServer({
      upstreams: [claude],
      summary: summary({ request_count: 5 }, [
        bucket({ bucket_start_unix_secs: nowSecs() - 2 * HOUR }),
        bucket({ request_count: 5 }),
      ]),
    });
    await openPage();
    const slider = await screen.findByRole('slider', {
      name: 'Traffic time cursor',
    });
    slider.focus();
    await waitFor(() =>
      expect(slider.getAttribute('aria-valuetext')).toContain('Requests'),
    );
    const newest = Number(slider.getAttribute('aria-valuenow'));
    await user.keyboard('{ArrowLeft}');
    const before = Number(slider.getAttribute('aria-valuenow'));
    expect(before).toBeLessThan(newest);
    await user.keyboard('{ArrowRight}');
    expect(Number(slider.getAttribute('aria-valuenow'))).toBe(newest);
  });

  describe('upstreams', () => {
    const upstreamRow = async (name: string) => {
      const table = await screen.findByRole('table', {
        name: 'Limits of each upstream',
      });
      return within(table).getByRole('link', { name }).closest('tr')!;
    };

    it('warns once per upstream, on its fullest limit', async () => {
      overviewServer({
        upstreams: [claude],
        latest: { claude: [reading('5h', 92), reading('7d', 97)] },
      });
      await openPage();
      await screen.findByText('97%');
      const row = await upstreamRow('claude');
      expect(within(row).getAllByText(/nearly full/)).toHaveLength(1);
      expect(
        within(row)
          .getByText(/nearly full/)
          .closest('td')?.textContent,
      ).toContain('97%');
    });

    it('marks an old reading as old, not as free capacity', async () => {
      overviewServer({
        upstreams: [claude],
        latest: {
          claude: [
            reading('5h', 95, {
              state: 'stale',
              observed_at_unix_millis: Date.now() - (2 * DAY + 60) * 1000,
              age_secs: 2 * DAY,
            }),
          ],
        },
      });
      await openPage();
      expect(await screen.findByText('Last read 2d ago')).toBeDefined();
      expect(
        within(await upstreamRow('claude')).queryByText(/nearly full/),
      ).toBeNull();
    });

    it('states what an API key spent and leads to its requests', async () => {
      overviewServer({
        upstreams: [claude, claudeKey],
        spend: {
          'claude-key': { request_count: 1, virtual_cost_micros: 1_500_000 },
        },
      });
      await openPage();
      const spend = await screen.findByRole('link', {
        name: '$1.50 in the last 7 days, requests of claude-key in Logs',
      });
      expect(spend.getAttribute('href')).toContain('upstream_id=id-claude-key');
    });

    it('names what is missing from a spend that is only partly priced', async () => {
      overviewServer({
        upstreams: [claude, claudeKey],
        spend: {
          'claude-key': {
            request_count: 13,
            priced_request_count: 1,
            unpriced_request_count: 12,
            virtual_cost_micros: 1_500_000,
          },
        },
      });
      await openPage();
      expect(
        await screen.findByText('$1.50 in the last 7 days, 12 unpriced'),
      ).toBeDefined();
    });

    it('keeps the old range beside the old spend while a new one loads', async () => {
      const user = userEvent.setup();
      const server = overviewServer({
        upstreams: [claude, claudeKey],
        spend: {
          'claude-key': { request_count: 1, virtual_cost_micros: 1_500_000 },
        },
      });
      const { client } = await openPage();
      client.setDefaultOptions({
        queries: { retry: false, placeholderData: keepPreviousData },
      });
      await screen.findByText('$1.50 in the last 7 days');
      server.replies['dashboard/usage'] = () => new Promise(() => {});
      await user.click(screen.getByRole('radio', { name: '1h' }));
      await screen.findByText('Loading the new range');
      expect(screen.getByText('$1.50 in the last 7 days')).toBeDefined();
    });

    describe('saved limit resets', () => {
      /** One reset for the weekly limit, which resets by itself in 3 days. */
      const withReset = (endsInSecs: number | null, replies = {}) =>
        overviewServer({
          upstreams: [claude],
          latest: {
            claude: [
              reading('7d', 60, { resets_at_unix_secs: nowSecs() + 3 * DAY }),
            ],
          },
          replies: {
            'upstreams/limit-resets': () => ({
              upstreams: [
                {
                  upstream_id: 'id-claude',
                  provider: 'anthropic',
                  account_id: 'account',
                  organization_id: null,
                  openai: null,
                  cedar_ember: {
                    eligible: true,
                    at_limit: false,
                    weekly_resets_at: null,
                    cooldown_until: null,
                    grants: [
                      {
                        id: 'one',
                        type: 'weekly',
                        resets_left: 1,
                        starts_at: null,
                        ends_at:
                          endsInSecs === null
                            ? null
                            : new Date(
                                (nowSecs() + endsInSecs) * 1000,
                              ).toISOString(),
                        clears: ['7d'],
                        paused: false,
                        usable_now: true,
                        percent_used: {},
                        blocking: [],
                      },
                    ],
                  },
                },
              ],
            }),
            ...replies,
          },
        });
      const ticket = () =>
        screen.findByRole('button', {
          name: /^1 limit reset left for claude/,
        });
      const dot = (button: HTMLElement) =>
        button.querySelector('[data-slot="expires-soon"]');
      const PLAIN = '1 limit reset left for claude, use one';

      it.each([
        [
          'within a day',
          5 * HOUR,
          /, use one\. One expires unused .*\d\d:\d\d$/,
        ],
        [
          'before the limit resets by itself',
          2 * DAY,
          /, use one\. One expires unused .*\d\d:\d\d, before the limits reset by themselves$/,
        ],
      ])('marks one that expires %s and says when', async (_, endsIn, name) => {
        withReset(endsIn);
        await openPage();
        // One step at a time: a search by role reads the whole page, too much
        // to repeat within the second that also has to open it.
        await screen.findByText('60%');
        const button = await ticket();
        await waitFor(() => expect(dot(button)).not.toBeNull());
        expect(button.getAttribute('aria-label')).toMatch(name);
        await userEvent.setup().hover(button);
        expect(
          await screen.findByText(/1 limit reset left\..*One expires unused/),
        ).toBeDefined();
      });

      it.each([
        ['outlasts the limit', 4 * DAY],
        ['never expires', null],
      ])('stays plain when it %s', async (_, endsIn) => {
        withReset(endsIn);
        await openPage();
        await screen.findByText('60%');
        const button = await ticket();
        expect(button.getAttribute('aria-label')).toBe(PLAIN);
        expect(dot(button)).toBeNull();
      });

      it('stays plain while a reset is still being used', async () => {
        savePendingLimitResetOp({
          upstream_id: 'id-claude',
          account_id: 'account',
          organization_id: null,
          grant_id: 'one',
          request_id: 'request',
          started_at_unix_secs: nowSecs(),
        });
        withReset(5 * HOUR);
        await openPage();
        await screen.findByText('60%');
        expect((await ticket()).getAttribute('aria-label')).toBe(PLAIN);
      });

      it('does not urge on limits that could not be read', async () => {
        withReset(5 * HOUR, {
          'subscription-quotas/latest': () => new Answer(500, {}),
        });
        await openPage();
        await screen.findByText('Could not load limits');
        expect((await ticket()).getAttribute('aria-label')).toBe(PLAIN);
      });
    });

    it('offers no reset to a role that may not read accounts', async () => {
      const server = overviewServer({ upstreams: [claude] });
      await openPage({
        permissions: ['upstreams:read', 'quotas:read', 'usage:read'],
      });
      await upstreamRow('claude');
      expect(screen.queryByRole('columnheader', { name: /Resets/ })).toBeNull();
      expect(asked(server, 'upstreams/limit-resets')).toEqual([]);
    });
  });

  describe('latest requests', () => {
    const events = (count: number) =>
      Array.from({ length: count }, (_, index) => ({
        event_id: `e${index}`,
        request_id: `r${index}`,
        ts: nowSecs() - HOUR - index,
        ts_ms: (nowSecs() - HOUR - index) * 1000,
        status: 200,
        duration_ms: 10,
        event_kind: 'messages',
      }));
    /**
     * Serves `all` in pages, as the server does. `older` resolves once the
     * page after the first is served. jsdom has no layout, so the list draws
     * all it has before it asks for that one: far more than one `findBy`, which
     * waits a second, can count on when the machine is busy.
     */
    const paged = (all: ReturnType<typeof events>) => {
      let served = () => {};
      const older = new Promise<void>((resolve) => {
        served = resolve;
      });
      const reply = (_request: Request, url: URL) => {
        const limit = Number(url.searchParams.get('limit'));
        const last = url.searchParams.get('until_event_id');
        const after = all.findIndex(({ event_id }) => event_id === last);
        const page = all.slice(after + 1, after + 1 + limit);
        if (last !== null) served();
        return { events: page, count: page.length, limit, observed: true };
      };
      return { reply, older };
    };
    /** Waits as `findBy` does, with React drawing meanwhile, but by no clock. */
    const rendering = (event: Promise<void>) =>
      getConfig().asyncWrapper(() => event);

    it('asks for this provider’s model requests only, newest 50 first', async () => {
      const server = overviewServer({ upstreams: [claude] });
      await openPage();
      await screen.findByText('No requests yet');
      const [query] = asked(server, 'events/recent').filter(
        (candidate) => candidate.get('limit') === '50',
      );
      expect(query?.get('providers')).toBe('anthropic');
      expect(query?.get('event_kind')).toContain('messages');
      expect(query?.get('event_kind')).not.toContain('count_tokens');
    });

    it('ends where the history ends', async () => {
      const { reply, older } = paged(events(60));
      overviewServer({
        upstreams: [claude],
        replies: { 'events/recent': reply },
      });
      await openPage();
      await rendering(older);
      expect(await screen.findByText('No older requests')).toBeDefined();
      expect(document.querySelectorAll('[data-request-id]')).toHaveLength(60);
    }, 20_000);

    it('leads to Logs when it holds no more, instead of calling it the end', async () => {
      retention.max = 60;
      const { reply, older } = paged(events(61));
      overviewServer({
        upstreams: [claude],
        replies: { 'events/recent': reply },
      });
      await openPage();
      await rendering(older);
      const link = await screen.findByRole('link', {
        name: 'Older requests in Logs',
      });
      expect(link.getAttribute('href')).toBe('/logs?provider=anthropic');
      expect(document.querySelectorAll('[data-request-id]')).toHaveLength(60);
      expect(screen.queryByText('No older requests')).toBeNull();
    });
  });
});

describe('Principal usage on Overview', () => {
  const crowd = () => {
    const ids = Array.from({ length: 12 }, (_, index) => `p${index}`);
    return {
      upstreams: [claude, codex],
      principals: Object.fromEntries(ids.map((id) => [id, `Team ${id}`])),
      use: {
        anthropic: Object.fromEntries(
          ids.map((id) => [
            id,
            { request_count: 1, virtual_cost_micros: 1_000_000 },
          ]),
        ),
      },
    };
  };

  it('holds its height while it is filtered, and says whose the sum is', async () => {
    const user = userEvent.setup();
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(640);
    overviewServer(crowd());
    const { router } = await renderOverview();
    const field = await screen.findByRole('searchbox', {
      name: 'Filter principals by name',
    });
    const usage = within(await section('Principal usage'));
    expect(usage.getByText('Total')).toBeDefined();
    await user.type(field, 'p11');
    const row = usage.getByTestId('multi-provider-principal-row');
    expect(row.closest<HTMLElement>('[style]')?.style.minHeight).toBe('640px');
    expect(usage.queryByText('Total')).toBeNull();
    expect(usage.getByText('All principals')).toBeDefined();
    await waitFor(() =>
      expect(router.state.location.search).toEqual({ q: 'p11' }),
    );

    // Back from a principal finds the filter as it was.
    await user.click(row);
    await waitFor(() =>
      expect(router.state.location.pathname).toBe('/principals'),
    );
    router.history.back();
    expect(
      await screen.findByRole<HTMLInputElement>('searchbox', {
        name: 'Filter principals by name',
      }),
    ).toHaveProperty('value', 'p11');
  });
});
