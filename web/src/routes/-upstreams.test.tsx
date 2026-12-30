// The Upstreams page over a fake admin server: what the list and the detail
// tell the operator, and what their controls send.
import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { toast } from 'sonner';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { Upstream } from '../lib/api';
import {
  Answer,
  DAY,
  type FakeServer,
  fakeServer,
  HOUR,
  keyUsage,
  nowSecs,
  reading,
  renderUpstreams,
  upstreamOf,
} from '../lib/test-utils/upstreamsPage';

/** Search and filters start at eight upstreams. */
const padding = () =>
  Array.from({ length: 8 }, (_, index) =>
    upstreamOf('xai_api_key', `other-${index}`),
  );

/** Side by side, as on a desktop. */
const matchMedia = window.matchMedia;
beforeEach(() => {
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.scrollTo = vi.fn();
  Element.prototype.scrollIntoView = vi.fn();
  window.matchMedia = vi.fn((query: string) => ({
    matches: /min-width/.test(query),
    media: query,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  })) as never;
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  window.matchMedia = matchMedia;
});

const list = () => screen.getByRole('complementary', { name: /Upstreams/ });
/** Looked up again until it is there: loading replaces the whole list. */
const row = (name: string) =>
  waitFor(() => {
    const found = document.querySelector<HTMLElement>(
      `[data-entity-id="id-${name}"]`,
    );
    if (!found) throw new Error(`no row for ${name}`);
    return found;
  });
const header = () =>
  document.querySelector<HTMLElement>('[data-detail-header]') as HTMLElement;
const headerLink = (name: string | RegExp) =>
  waitFor(() => within(header()).getByRole('button', { name }));
const section = (name: string) =>
  waitFor(
    () =>
      screen
        .getByRole('heading', { name, level: 3 })
        .closest('section') as HTMLElement,
  );
const sent = (server: FakeServer, method: string) =>
  server.requests.filter((request) => request.method === method);

async function openMenu(name: string, item: string) {
  fireEvent.click(
    await screen.findByRole('button', { name: `More actions for ${name}` }),
  );
  fireEvent.click(
    await screen.findByRole('menuitem', { name: new RegExp(`^${item}`) }),
  );
}

const rejected = {
  last_apply_error: 'status_401',
  last_apply_at_unix_secs: null,
  last_warmup_at_unix_secs: null,
};

describe('list', () => {
  test('a turned-off upstream says so instead of showing its limits', async () => {
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'resting', { enabled: false })],
      latest: { resting: [reading('5h', 42)] },
    });
    await renderUpstreams();
    const text = (await row('resting')).textContent;
    expect(text).toContain('Off');
    expect(text).not.toContain('No limit reading');
  });

  test('warns only about the fullest limit, and only once nearly full', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'full'),
        upstreamOf('anthropic_oauth', 'early'),
      ],
      latest: {
        full: [reading('5h', 91), reading('7d', 97)],
        // Far ahead of an even pace, but far from full.
        early: [
          reading('5h', 60, { resets_at_unix_secs: nowSecs() + 4.9 * HOUR }),
        ],
      },
    });
    await renderUpstreams();
    const full = await row('full');
    await within(full).findByText('91%');
    const marks = within(full).getAllByText(/nearly full/);
    expect(marks).toHaveLength(1);
    expect(marks[0]?.parentElement?.textContent).toContain('97%');
    expect((await row('early')).textContent).not.toContain('nearly full');
  });

  test('a stale reading never warns', async () => {
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'old')],
      latest: {
        old: [
          reading('5h', 99, {
            state: 'stale',
            observed_at_unix_millis: Date.now() - DAY * 1000,
          }),
        ],
      },
    });
    await renderUpstreams();
    const old = await row('old');
    await within(old).findAllByText(/99%/);
    expect(old.textContent).not.toContain('nearly full');
  });

  test('a fault is one mark, and every fault is told on focus', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_api_key', 'broke', {
          api_key_access: {
            ...upstreamOf('anthropic_api_key', 'x').api_key_access,
            inference: 'denied',
          } as Upstream['api_key_access'],
        }),
      ],
      replies: {
        'upstreams/id-broke/usage': keyUsage({
          month: {
            ...keyUsage().month,
            billing_stop: {
              kind: 'credits_exhausted',
              observed_at_unix_secs: nowSecs() - HOUR,
            },
          } as never,
        }),
      },
    });
    await renderUpstreams();
    const broke = await row('broke');
    await within(broke).findByText('Billing stopped');
    expect(broke.textContent).not.toContain('Key rejected');
    broke.focus();
    const hint = await screen.findByText(/Billing stopped by Anthropic/);
    expect(hint.textContent).toContain('Anthropic rejected this key');
  });

  test('finds an upstream by its plan without reading any account', async () => {
    const server = fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'team-a', {
          subscription_plan: {
            organization_metadata: {
              organization_type: 'claude_max',
              rate_limit_tier: 'default_claude_max_20x',
            },
          } as never,
        }),
        upstreamOf('openai_oauth', 'team-b', {
          subscription_plan: { plan: 'pro' } as never,
        }),
        ...padding(),
      ],
    });
    await renderUpstreams('?q=claude%20ultra');
    await row('team-a');
    expect(screen.queryByText('team-b')).toBeNull();
    expect(
      server.requests.some(({ path }) =>
        path.endsWith('subscription-metadata'),
      ),
    ).toBe(false);
  });

  test('a role that cannot read accounts neither sees nor finds the plan', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('openai_oauth', 'secret-plan', {
          subscription_plan: { plan: 'pro' } as never,
        }),
        ...padding(),
      ],
    });
    await renderUpstreams('', {
      permissions: ['upstreams:read', 'quotas:read'],
    });
    const text = (await row('secret-plan')).textContent;
    expect(text).toContain('Subscription');
    expect(document.body.textContent).not.toContain('ChatGPT');
    cleanup();
    await renderUpstreams('?q=chatgpt', {
      permissions: ['upstreams:read', 'quotas:read'],
    });
    await screen.findByText(/No upstreams match/);
  });

  test('finds an upstream by its account email, whole or in part', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'team-a', {
          account_email: 'Ada.Lovelace@example.test',
        }),
        upstreamOf('openai_oauth', 'team-b', {
          account_email: 'grace@example.test',
        }),
        ...padding(),
      ],
    });
    for (const query of ['ada.lovelace@example.test', 'lovelace']) {
      await renderUpstreams(`?q=${query}`);
      await row('team-a');
      expect(screen.queryByText('team-b')).toBeNull();
      cleanup();
    }

    await renderUpstreams('?q=lovelace', {
      permissions: ['upstreams:read', 'quotas:read'],
    });
    await screen.findByText(/No upstreams match/);
  });

  test('older ?filter= links and the nearly-full filter pick the same rows as today', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'broken', { status: rejected }),
        upstreamOf('anthropic_oauth', 'filling'),
        upstreamOf('anthropic_oauth', 'calm'),
        upstreamOf('anthropic_oauth', 'resting', { enabled: false }),
        ...padding(),
      ],
      latest: { filling: [reading('7d', 95)], calm: [reading('7d', 60)] },
    });
    const names = () =>
      [...document.querySelectorAll('[data-entity-id]')].map((node) =>
        node.getAttribute('data-entity-id')?.slice(3),
      );
    await renderUpstreams('?filter=attention');
    await waitFor(() => expect(names()).toEqual(['broken']));
    cleanup();
    await renderUpstreams('?filter=disabled');
    await waitFor(() => expect(names()).toEqual(['resting']));
    cleanup();
    await renderUpstreams('?status=near_limit');
    await waitFor(() => expect(names()).toEqual(['filling']));
  });

  test('opens the first row of the final order, not of a half-loaded one', async () => {
    const status = Promise.withResolvers<object>();
    const server = fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'aaa'),
        upstreamOf('anthropic_oauth', 'zzz'),
      ],
      latest: { aaa: [reading('7d', 10)], zzz: [reading('7d', 97)] },
      replies: { 'subscription-quotas/latest': () => status.promise },
    });
    const { router } = await renderUpstreams();
    await row('aaa');
    expect(router.state.location.search).not.toHaveProperty('selectedId');
    server.replies = {};
    status.resolve({
      now_unix_secs: nowSecs(),
      max_staleness_secs: 1_800,
      upstreams: [
        {
          upstream_id: 'id-aaa',
          upstream_name: 'aaa',
          windows: [reading('7d', 10)],
        },
        {
          upstream_id: 'id-zzz',
          upstream_name: 'zzz',
          windows: [reading('7d', 97)],
        },
      ],
    });
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'id-zzz',
      }),
    );
  });

  test('says when the opened upstream is gone', async () => {
    fakeServer({ upstreams: [upstreamOf('anthropic_oauth', 'left')] });
    await renderUpstreams('?selectedId=id-deleted');
    await screen.findByText('This upstream no longer exists');
    expect(header()).toBeNull();
  });

  test('a failed list can be retried and shows the server words on demand', async () => {
    const server = fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'back')],
      replies: { upstreams: new Answer(500, { error: 'store_down' }) },
    });
    await renderUpstreams();
    await screen.findByText('Could not load upstreams');
    server.replies = {};
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    await row('back');
  });

  test('a first run offers Add upstream only to a role that may', async () => {
    fakeServer();
    await renderUpstreams();
    await screen.findByText('No upstreams yet');
    fireEvent.click(screen.getByRole('button', { name: 'Add upstream' }));
    await screen.findByRole('dialog');
    cleanup();
    await renderUpstreams('', { permissions: ['upstreams:read'] });
    await screen.findByText('No upstreams yet');
    expect(screen.queryByRole('button', { name: 'Add upstream' })).toBeNull();
  });
});

describe('detail header', () => {
  test.each(['status_400', 'status_401', 'refresh_token_expired'])(
    'after %s it says the upstream serves nothing, and links to the fix',
    async (last_apply_error) => {
      fakeServer({
        upstreams: [
          // The access token is still valid; the router stops all the same.
          upstreamOf('anthropic_oauth', 'main', {
            status: { ...rejected, last_apply_error },
          }),
        ],
      });
      await renderUpstreams('?selectedId=id-main');
      const link = await headerLink(
        /^Sign-in (rejected|expired), not serving$/,
      );
      fireEvent.click(link);
      await waitFor(() =>
        expect(document.activeElement?.id).toBe('upstream-connection'),
      );
      expect(
        within(document.activeElement as HTMLElement).getByRole('button', {
          name: 'Reconnect',
        }),
      ).toBeDefined();
    },
  );

  test('a failing renewal is not called a stop', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('openai_oauth', 'main', {
          status: { ...rejected, last_apply_error: 'network' },
        }),
      ],
    });
    await renderUpstreams('?selectedId=id-main');
    await headerLink('Renewal failing');
    expect(header().textContent).not.toContain('not serving');
  });

  test('a billing stop says since when and leads to billing', async () => {
    fakeServer({
      upstreams: [upstreamOf('openai_api_key', 'paid')],
      replies: {
        'upstreams/id-paid/usage': keyUsage({
          month: {
            ...keyUsage().month,
            billing_stop: {
              kind: 'openai_credit_balance_exhausted',
              observed_at_unix_secs: nowSecs() - 2 * HOUR,
            },
          } as never,
        }),
      },
    });
    await renderUpstreams('?selectedId=id-paid');
    const link = await headerLink(/^Billing stopped, not serving since /);
    fireEvent.click(link);
    await waitFor(() =>
      expect(document.activeElement?.id).toBe('upstream-billing'),
    );
    const billing = within(document.activeElement as HTMLElement);
    expect(billing.getByText(/Credit balance exhausted/)).toBeDefined();
    expect(
      billing
        .getByRole('link', { name: /OpenAI billing/ })
        .getAttribute('href'),
    ).toContain('platform.openai.com');
  });

  test('says when billing could not be checked, until a retry succeeds', async () => {
    const server = fakeServer({
      upstreams: [upstreamOf('openai_api_key', 'paid')],
      replies: { 'upstreams/id-paid/usage': new Answer(500) },
    });
    await renderUpstreams('?selectedId=id-paid');
    await headerLink('Billing not checked');
    server.replies = {};
    fireEvent.click(
      within(
        (await screen.findByText('Could not load this month')).closest(
          '[role]',
        ) as HTMLElement,
      ).getByRole('button', { name: 'Retry' }),
    );
    await waitFor(() =>
      expect(header().textContent).not.toContain('Billing not checked'),
    );
  });
});

describe('repair beside the status', () => {
  test('Reconnect opens the sign-in dialog from Usage', async () => {
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main', { status: rejected })],
    });
    await renderUpstreams('?selectedId=id-main');

    fireEvent.click(await headerLink('Reconnect'));

    await screen.findByRole('dialog', { name: 'Reconnect main' });
  });

  test.each([
    ['the header', ''],
    ['a link', '&action=reconnect'],
  ])('a missing key is added from %s', async (_, query) => {
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_api_key', 'main', {
          status: {
            ...rejected,
            last_apply_error: 'missing api_key_ciphertext',
          },
        }),
      ],
    });
    await renderUpstreams(`?selectedId=id-main${query}`);

    if (!query) fireEvent.click(await headerLink('Add key'));

    await screen.findByRole('dialog', { name: 'Add key for main' });
  });
});

describe('failed writes', () => {
  const rename = async (to: string) => {
    fireEvent.click(await headerLink('main'));
    const input = await screen.findByRole<HTMLInputElement>('textbox', {
      name: 'Upstream name',
    });
    fireEvent.change(input, { target: { value: to } });
    fireEvent.keyDown(input, { key: 'Enter' });
    return input;
  };

  test('a taken name stays in the field with the reason below', async () => {
    const toastError = vi.spyOn(toast, 'error');
    const server = fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'main'),
        upstreamOf('anthropic_oauth', 'other'),
      ],
      replies: {
        'PUT upstreams/id-main': new Answer(409, {
          error: 'conflict',
          detail: 'error returned from database: UNIQUE constraint failed',
        }),
      },
    });
    await renderUpstreams('?selectedId=id-main');

    const input = await rename('other');

    const alert = await within(header()).findByRole('alert');
    expect(alert.textContent).toBe('Another upstream already uses this name.');
    expect(input.isConnected).toBe(true);
    expect(input.value).toBe('other');
    // Leaving the field does not send the refused name again.
    fireEvent.blur(input);
    expect(sent(server, 'PUT')).toHaveLength(1);
    // Opening another upstream asks before the typed name is lost.
    fireEvent.click(await row('other'));
    const question = await screen.findByRole('alertdialog');
    expect(input.isConnected).toBe(true);
    fireEvent.click(
      within(question).getByRole('button', { name: 'Discard changes' }),
    );
    await headerLink('other');
    expect(toastError).not.toHaveBeenCalled();
  });

  test('a rename that fails after its field is gone is still told', async () => {
    const toastError = vi.spyOn(toast, 'error');
    const answer = Promise.withResolvers<Answer>();
    const server = fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'main'),
        upstreamOf('anthropic_oauth', 'other'),
      ],
      replies: { 'PUT upstreams/id-main': () => answer.promise },
    });
    await renderUpstreams('?selectedId=id-main');
    await rename('renamed');
    await waitFor(() => expect(sent(server, 'PUT')).toHaveLength(1));

    fireEvent.click(await row('other'));
    await headerLink('other');
    answer.resolve(new Answer(500, { error: 'storage_error' }));

    await waitFor(() =>
      expect(toastError).toHaveBeenCalledWith('main was not renamed', {
        description: undefined,
      }),
    );
  });

  test('turning off tells its failure once, in the dialog', async () => {
    const toastError = vi.spyOn(toast, 'error');
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main')],
      replies: {
        'PATCH upstreams/id-main': new Answer(500, { error: 'storage_error' }),
      },
    });
    const { client } = await renderUpstreams('?selectedId=id-main');
    fireEvent.click(await screen.findByRole('switch', { name: 'Use main' }));
    const dialog = await screen.findByRole('alertdialog');
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Turn off main' }),
    );

    await within(dialog).findByText('main was not turned off');
    expect(dialog.textContent).not.toContain('storage_error');
    expect(toastError).not.toHaveBeenCalled();
    expect(
      client.getMutationCache().getAll().at(-1)?.options.meta?.inlineError,
    ).toBe(true);
  });

  test.each([
    ['muse_oauth', { enabled: true }],
    ['anthropic_oauth', { enabled: true, warmup_enabled: true }],
  ] as const)('turning on %s sends %o', async (kind, body) => {
    const server = fakeServer({
      upstreams: [
        upstreamOf(kind, 'main', { enabled: false, warmup_enabled: false }),
      ],
    });
    await renderUpstreams('?selectedId=id-main');
    fireEvent.click(await screen.findByRole('switch', { name: 'Use main' }));
    await waitFor(() =>
      expect(
        server.requests.find(({ method }) => method === 'PATCH')?.body,
      ).toEqual(body),
    );
  });

  test('a warm-up failure leads with what was not changed', async () => {
    const toastError = vi.spyOn(toast, 'error');
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main')],
      replies: {
        'PATCH upstreams/id-main': new Answer(500, {
          error: { code: 'storage_error', message: 'The disk is full' },
        }),
      },
    });
    const { client } = await renderUpstreams('?selectedId=id-main&view=setup');
    fireEvent.click(await screen.findByRole('switch', { name: 'Warm-up' }));

    await waitFor(() =>
      expect(toastError.mock.calls).toEqual([
        [
          'Warm-up for main was not turned on',
          { description: 'The disk is full' },
        ],
      ]),
    );
    expect(
      client.getMutationCache().getAll().at(-1)?.options.meta?.inlineError,
    ).toBe(true);
  });
});

describe('failed limits read', () => {
  test('rows say so, and Retry on Usage reads again', async () => {
    const server = fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main')],
      latest: { main: [reading('5h', 42)] },
      replies: { 'subscription-quotas/latest': new Answer(500) },
    });
    await renderUpstreams('?selectedId=id-main');
    await within(await row('main')).findByText('Could not load');
    const limits = within(await section('Limits'));
    await limits.findByText('Could not load limits');
    expect(limits.queryByText(/No limit reading/)).toBeNull();

    server.replies = {};
    fireEvent.click(limits.getByRole('button', { name: 'Retry' }));

    await within(await row('main')).findAllByText(/42%/);
    expect(screen.queryByText('Could not load limits')).toBeNull();
  });
});

test('one outage of limits and history has one notice and one Retry', async () => {
  const down = () => new Answer(500);
  const server = fakeServer({
    upstreams: [upstreamOf('anthropic_oauth', 'main')],
    latest: { main: [reading('5h', 42)] },
    replies: {
      'subscription-quotas/latest': down,
      'subscription-quotas/series': down,
    },
  });
  await renderUpstreams('?selectedId=id-main');
  const limits = within(await section('Limits'));
  await limits.findByText('Could not load limits');
  const history = () =>
    server.requests.filter(
      ({ path, url }) =>
        path === 'subscription-quotas/series' &&
        url.searchParams.get('upstream_ids') === 'id-main',
    ).length;
  await waitFor(() => expect(history()).toBeGreaterThan(0));
  expect(limits.getAllByRole('button', { name: 'Retry' })).toHaveLength(1);

  server.replies = {};
  const asked = history();
  fireEvent.click(limits.getByRole('button', { name: 'Retry' }));

  await limits.findByText('42%');
  await waitFor(() => expect(history()).toBeGreaterThan(asked));
  expect(limits.queryByRole('button', { name: 'Retry' })).toBeNull();
});

test('Escape closes Link API credits and gives focus back', async () => {
  fakeServer({
    upstreams: [
      upstreamOf('anthropic_oauth', 'main'),
      upstreamOf('anthropic_api_key', 'paid'),
    ],
  });
  await renderUpstreams('?selectedId=id-main&view=setup');
  const trigger = await screen.findByTestId('link-api-credits-btn');
  fireEvent.click(trigger);
  const link = await screen.findByTestId('confirm-link-upstream-btn');
  link.focus();
  fireEvent.keyDown(link, { key: 'Escape' });

  expect(screen.queryByTestId('link-api-credits-panel')).toBeNull();
  expect(document.activeElement).toBe(trigger);
});

test('Compare limits and back keep focus on the way back', async () => {
  fakeServer({
    upstreams: [upstreamOf('anthropic_oauth', 'main')],
    latest: { main: [reading('5h', 42)] },
  });
  await renderUpstreams();

  fireEvent.click(
    await screen.findByRole('button', { name: 'Compare limits' }),
  );
  const back = await screen.findByRole('button', { name: 'All upstreams' });
  await waitFor(() => expect(document.activeElement).toBe(back));

  fireEvent.click(back);
  const compare = await screen.findByRole('button', { name: 'Compare limits' });
  await waitFor(() => expect(document.activeElement).toBe(compare));
});

describe('turning off and deleting', () => {
  const pool = () => [
    upstreamOf('anthropic_oauth', 'main', { warmup_enabled: true }),
    upstreamOf('anthropic_api_key', 'spare'),
    upstreamOf('anthropic_oauth', 'broken', { status: rejected }),
  ];

  test('asks first, names who takes over, then turns warm-up off too', async () => {
    const server = fakeServer({ upstreams: pool() });
    await renderUpstreams('?selectedId=id-main');
    fireEvent.click(await screen.findByRole('switch', { name: 'Use main' }));
    const dialog = await screen.findByRole('alertdialog');
    await within(dialog).findByText(
      'New requests go to 1 other Anthropic upstream that is serving: spare.',
    );
    expect(dialog.textContent).toContain('Its scheduled warm-up stops too.');
    expect(sent(server, 'PATCH')).toHaveLength(0);

    const answer = Promise.withResolvers<object>();
    server.replies['PATCH upstreams/id-main'] = () => answer.promise;
    const confirm = within(dialog).getByRole('button', {
      name: 'Turn off main',
    });
    fireEvent.click(confirm);
    await waitFor(() => expect(sent(server, 'PATCH')).toHaveLength(1));
    // Locked while it runs: no second change, no way out.
    fireEvent.click(confirm);
    fireEvent.keyDown(dialog, { key: 'Escape' });
    expect(sent(server, 'PATCH')).toHaveLength(1);
    expect(sent(server, 'PATCH')[0]?.body).toMatchObject({
      enabled: false,
      warmup_enabled: false,
    });
    expect(screen.getByRole('alertdialog')).toBeDefined();
    const [main, ...others] = server.upstreams as [Upstream, ...Upstream[]];
    const off = { ...main, enabled: false, warmup_enabled: false };
    server.upstreams = [off, ...others];
    answer.resolve(off);
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  });

  test('names the principals left without an upstream', async () => {
    fakeServer({
      upstreams: pool(),
      replies: {
        principals: {
          principals: [
            {
              id: 'p1',
              name: 'only-main',
              enabled: true,
              // The other one it may use does not serve.
              allowed_upstreams: ['id-main', 'id-broken'],
            },
          ],
        },
      },
    });
    await renderUpstreams('?selectedId=id-main');
    fireEvent.click(await screen.findByRole('switch', { name: 'Use main' }));
    await within(await screen.findByRole('alertdialog')).findByText(
      /1 principal may use no other upstream that serves and will get errors: only-main/,
    );
  });

  test('warns that every request fails when nothing else serves', async () => {
    fakeServer({ upstreams: [upstreamOf('anthropic_oauth', 'only')] });
    await renderUpstreams('?selectedId=id-only');
    fireEvent.click(await screen.findByRole('switch', { name: 'Use only' }));
    await within(await screen.findByRole('alertdialog')).findByText(
      'No other upstream is serving. Every request will fail until one is.',
    );
  });

  test('a failed delete keeps the dialog and says why; a successful one leaves', async () => {
    const server = fakeServer({ upstreams: pool() });
    server.replies['DELETE upstreams/id-main'] = new Answer(500, {
      error: 'store_down',
      message: 'Store is down',
    });
    await renderUpstreams('?selectedId=id-main');
    await openMenu('main', 'Delete');
    const dialog = await screen.findByRole('alertdialog');
    expect(dialog.textContent).toContain('The saved sign-in.');
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Delete main' }),
    );
    await within(dialog).findByText(/Store is down/);

    server.replies['DELETE upstreams/id-main'] = () => {
      server.upstreams = server.upstreams.filter(({ id }) => id !== 'id-main');
      return new Answer(204);
    };
    fireEvent.click(
      within(dialog).getByRole('button', { name: 'Delete main' }),
    );
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    await waitFor(() => expect(within(list()).queryByText('main')).toBeNull());
  });

  test('the delete dialog names a credit grant that would be lost', async () => {
    fakeServer({
      upstreams: [upstreamOf('openai_api_key', 'paid')],
      replies: {
        'upstreams/id-paid/usage': keyUsage({
          credit_grant: {
            total_amount_usd_micros: 500_000_000,
            baseline_spent_usd_micros: 0,
            observed_spend_usd_micros: 0,
            estimated_remaining_usd_micros: 500_000_000,
            tracking_start_unix_secs: nowSecs() - HOUR,
            label: 'Startup credits',
            superseded_by_billing_stop: false,
            updated_at_unix_secs: nowSecs(),
          },
        }),
      },
    });
    await renderUpstreams('?selectedId=id-paid');
    await screen.findByText('Startup credits');
    await openMenu('paid', 'Delete');
    expect((await screen.findByRole('alertdialog')).textContent).toContain(
      'The credit grant “Startup credits”.',
    );
  });

  // What crates/cc-lb-admin/src/rbac/catalog.rs grants the built-in role.
  const VIEWER = [
    'usage:read',
    'quotas:read',
    'status:read',
    'upstreams:read',
    'principals:read',
    'plugins:read',
    'request_events:list',
  ];

  test.each([
    'anthropic_oauth',
    'anthropic_api_key',
    'vertex_credential',
  ] as const)(
    'a Viewer cannot turn off or delete a %s upstream',
    async (kind) => {
      const server = fakeServer({ upstreams: [upstreamOf(kind, 'main')] });
      await renderUpstreams('?selectedId=id-main', { permissions: VIEWER });
      const toggle = await screen.findByRole('switch', { name: 'Use main' });
      expect((toggle as HTMLInputElement).disabled).toBe(true);
      await openMenu('main', 'Delete');
      const item = screen.getByRole('menuitem', { name: /^Delete/ });
      expect(item.getAttribute('aria-disabled')).toBe('true');
      expect(item.textContent).toContain('Your role cannot delete upstreams');
      const turnOff = screen.getByRole('menuitem', { name: /^Turn off/ });
      expect(turnOff.getAttribute('aria-disabled')).toBe('true');
      fireEvent.click(turnOff);
      expect(screen.queryByRole('alertdialog')).toBeNull();
      expect(
        server.requests.filter(({ method }) => method !== 'GET'),
      ).toHaveLength(0);
    },
  );

  test('a read-only role is told whom to ask instead of offered Reconnect', async () => {
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main', { status: rejected })],
    });
    await renderUpstreams('?selectedId=id-main&view=setup', {
      permissions: VIEWER,
    });
    expect(
      within(await section('Connection')).getByText(
        /Ask someone who can edit upstreams/,
      ),
    ).toBeDefined();
    expect(screen.queryByRole('button', { name: 'Reconnect' })).toBeNull();
  });
});

describe('limits', () => {
  test('waits for a first reading without claiming there is none', async () => {
    const latest = Promise.withResolvers<never>();
    fakeServer({
      upstreams: [upstreamOf('gemini_oauth', 'gem')],
      replies: { 'subscription-quotas/latest': () => latest.promise },
    });
    await renderUpstreams('?selectedId=id-gem');
    const limits = await section('Limits');
    expect(within(limits).getByTestId('quota-snapshot-grid')).toBeDefined();
    expect(limits.textContent).not.toMatch(/No limit reading|no limits to/);
  });

  test('tells no reading yet apart from a plan without limits', async () => {
    const server = fakeServer({
      upstreams: [upstreamOf('gemini_oauth', 'gem')],
      latest: { gem: [] },
    });
    await renderUpstreams('?selectedId=id-gem');
    await screen.findByText('No limit reading yet');
    cleanup();
    server.latest = {
      gem: (
        ['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d'] as const
      ).map((window) => reading(window, null, { state: 'absent' })),
    };
    await renderUpstreams('?selectedId=id-gem');
    await screen.findByText('This plan has no limits to report');
  });

  test('a full weekly limit still shows that its 5-hour limit has no figure', async () => {
    fakeServer({
      upstreams: [upstreamOf('gemini_oauth', 'gem')],
      latest: {
        gem: [
          reading('gemini_5h', null, { state: 'absent' }),
          reading('gemini_7d', 100),
        ],
      },
    });
    await renderUpstreams('?selectedId=id-gem');
    const limits = await section('Limits');
    await waitFor(() =>
      expect(
        limits.querySelector('li[data-window="gemini_5h"]')?.textContent,
      ).toContain('Not reported'),
    );
    expect(
      limits.querySelector('li[data-window="gemini_7d"]')?.textContent,
    ).toContain('100%');
  });

  test('a reading kept from an earlier poll shows its age, never as current', async () => {
    fakeServer({
      upstreams: [upstreamOf('gemini_oauth', 'gem')],
      latest: {
        gem: [
          reading('gemini_5h', 20, {
            observed_at_unix_millis: Date.now() - 2.5 * HOUR * 1000,
          }),
          reading('gemini_7d', 100),
        ],
      },
    });
    await renderUpstreams('?selectedId=id-gem');
    const limits = await section('Limits');
    const old = await waitFor(() => {
      const found = limits.querySelector<HTMLElement>(
        '[data-window="gemini_5h"]',
      );
      if (!found) throw new Error('no 5-hour row');
      return found;
    });
    expect(old.textContent).toMatch(/Last read 2.?h.* ago/);
    expect(
      limits.querySelector('[data-window="gemini_7d"]')?.textContent,
    ).not.toContain('Last read');
  });

  test('meters without a named window keep their own rows', async () => {
    const meter = {
      group: 'gemini',
      model_id: 'gemini-pro',
      bucket_id: null,
      remaining_fraction: 0.4,
      utilization: 0.6,
      reset_time_unix_secs: null,
      origin: 'retrieve_user_quota',
      source: 'api',
      state: 'fresh',
      observed_at_unix_millis: Date.now(),
      age_secs: 0,
    };
    fakeServer({
      upstreams: [upstreamOf('gemini_oauth', 'gem')],
      latest: { gem: [] },
      latestExtra: {
        gem: {
          period_unknown_meters: [
            { ...meter, known_period: '5h' },
            { ...meter, known_period: '7d', remaining_fraction: 0.7 },
          ],
        },
      },
    });
    await renderUpstreams('?selectedId=id-gem');
    const limits = await section('Limits');
    await waitFor(() =>
      expect(
        limits.querySelectorAll('li[data-window^="period_unknown"]'),
      ).toHaveLength(2),
    );
    expect(limits.textContent).toContain('60%');
    expect(limits.textContent).toContain('30%');
  });

  test('extra usage shows the money, not only a share', async () => {
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main')],
      latest: {
        main: [
          reading('5h', 20),
          reading('overage', 50, {
            extra_usage_enabled: true,
            extra_usage_monthly_limit: 4_000,
            extra_usage_used_credits: 2_000,
          }),
        ],
      },
    });
    await renderUpstreams('?selectedId=id-main');
    await within(await section('Limits')).findByText('$20.00 of $40.00');
  });

  test('Grok credits stand beside its limits', async () => {
    fakeServer({
      upstreams: [upstreamOf('xai_oauth', 'grok')],
      latest: { grok: [reading('xai_weekly', 53)] },
      replies: {
        'upstreams/id-grok/subscription-metadata': {
          upstream_id: 'id-grok',
          subscription_metadata: null,
          organization_metadata: null,
          account_email: 'grok@example.com',
          account_team_name: 'Sample Team',
          plan: 'SuperGrokPlus',
          plan_name: 'SuperGrok Plus',
          xai_credit_balances: {
            prepaid_usd_cents: 1_234,
            on_demand_used_usd_cents: 0,
            on_demand_cap_usd_cents: 5_000,
          },
        },
      },
    });
    await renderUpstreams('?selectedId=id-grok');
    await screen.findByText('$12.34');
    expect(screen.getByText('$0.00 of $50.00')).toBeDefined();
    expect(header().textContent).toContain('SuperGrok Plus');
    expect(header().textContent).toContain('grok@example.com');
    expect(header().textContent).toContain('Sample Team');
  });

  test('a Muse Code sign-in is healthy without a reported lifetime', async () => {
    const muse = upstreamOf('muse_oauth', 'muse', {
      oauth_reconnect: {
        status: 'active',
        has_credentials: true,
        can_refresh: false,
        mode: null,
        expires_at_unix_secs: null,
        refresh_token_present: false,
        refresh_token_expires_at_unix_secs: null,
      },
    });
    fakeServer({
      upstreams: [muse],
      latest: { muse: [reading('muse_5h', 14), reading('muse_7d', 32)] },
    });
    await renderUpstreams('?selectedId=id-muse');
    await waitFor(() => {
      const text = document.querySelector(
        '[data-testid="quota-snapshot-grid"]',
      )?.textContent;
      expect(text).toContain('5-hour limit');
      expect(text).toContain('14%');
      expect(text).toContain('Weekly limit');
      expect(text).toContain('32%');
    });
    expect(
      screen.getByRole('button', { name: 'Muse Code subscription routing' }),
    ).toBeDefined();
    expect(screen.queryByRole('button', { name: /reset limits/i })).toBeNull();

    fireEvent.click(screen.getByRole('tab', { name: 'Connection' }));
    const connection = await section('Connection');
    expect(await within(connection).findByText('Connected')).toBeDefined();
    expect(
      within(connection).getByRole('button', { name: 'Reconnect' }),
    ).toBeDefined();
    expect(within(connection).queryByText('Refresh token')).toBeNull();
    expect(screen.getByRole('switch', { name: 'Warm-up' })).toBeDefined();
  });

  test('an inactive Muse plan is neither exhaustion nor a rejected sign-in', async () => {
    const plan = (usedPct: number | null, disabled_reason: string | null) =>
      (['muse_5h', 'muse_7d'] as const).map((window) =>
        reading(window, usedPct, { state: 'fresh', disabled_reason }),
      );
    fakeServer({
      upstreams: [
        upstreamOf('muse_oauth', 'ended'),
        upstreamOf('muse_oauth', 'full'),
      ],
      latest: {
        ended: plan(null, 'subscription_inactive'),
        full: plan(100, null),
      },
    });
    await renderUpstreams('?selectedId=id-ended&view=setup');
    await waitFor(async () =>
      expect((await row('ended')).textContent).toContain('Plan inactive'),
    );
    expect((await row('full')).textContent).not.toContain('Plan inactive');
    const connection = await section('Connection');
    expect(await within(connection).findByText('Connected')).toBeDefined();

    fireEvent.click(await headerLink('Plan inactive'));
    expect(
      await screen.findByText(/Meta reports no active Muse Code plan/),
    ).toBeDefined();
  });

  test('the chosen range is kept, shared and asked of the server', async () => {
    const server = fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main')],
      latest: { main: [reading('5h', 20)] },
    });
    const { router } = await renderUpstreams('?selectedId=id-main');
    const control = await screen.findByTestId('quota-history-range-control');
    fireEvent.click(within(control).getByRole('radio', { name: '6h' }));
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ range: '6h' }),
    );
    expect(window.localStorage.getItem('cclb.timeRange')).toBe('6h');
    await waitFor(() =>
      expect(
        server.requests.some(
          ({ path, url }) =>
            path === 'subscription-quotas/series' &&
            Number(url.searchParams.get('until_unix_secs')) -
              Number(url.searchParams.get('since_unix_secs')) ===
              6 * HOUR,
        ),
      ).toBe(true),
    );
  });
});

describe('API usage', () => {
  test('a new range keeps the old figures until the new ones arrive', async () => {
    const series = (model: string) =>
      keyUsage({
        series: [
          {
            key: model,
            buckets: [
              {
                bucket_start_unix_secs: nowSecs() - HOUR,
                request_count: 1,
                input_tokens: 100,
                output_tokens: 0,
                cache_creation_input_tokens: 0,
                cache_read_input_tokens: 0,
                error_count: 0,
                virtual_cost_micros: 1_000,
              },
            ],
          },
        ] as never,
      });
    const next = Promise.withResolvers<object>();
    fakeServer({
      upstreams: [upstreamOf('anthropic_api_key', 'key')],
      replies: {
        'upstreams/id-key/usage': (_: Request, url: URL) =>
          url.searchParams.get('range') === '1h'
            ? next.promise
            : series('old-model'),
      },
    });
    await renderUpstreams('?selectedId=id-key');
    const usage = await section('Usage by model');
    await within(usage).findByText('old-model');
    fireEvent.click(within(usage).getByRole('radio', { name: '1h' }));
    expect(within(usage).getByText('old-model')).toBeDefined();
    await within(usage).findByText('Loading the new range');
    next.resolve(series('new-model'));
    await within(usage).findByText('new-model');
    expect(within(usage).queryByText('old-model')).toBeNull();
    expect(within(usage).queryByText('Loading the new range')).toBeNull();
  });

  test('another upstream never shows the previous one’s figures', async () => {
    const pending = Promise.withResolvers<never>();
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_api_key', 'one'),
        upstreamOf('anthropic_api_key', 'two'),
      ],
      replies: {
        'upstreams/id-one/usage': keyUsage({
          month: { ...keyUsage().month, tokens: 987_654_321 } as never,
        }),
        'upstreams/id-two/usage': () => pending.promise,
      },
    });
    await renderUpstreams('?selectedId=id-one');
    await screen.findByText('987.7M');
    fireEvent.click(await row('two'));
    await waitFor(() => within(header()).getByText('two'));
    expect(screen.queryByText('987.7M')).toBeNull();
  });

  test('a role without usage sees that, not zeros', async () => {
    fakeServer({ upstreams: [upstreamOf('anthropic_api_key', 'key')] });
    await renderUpstreams('?selectedId=id-key', {
      permissions: ['upstreams:read'],
    });
    const usage = await section('API usage');
    expect(within(usage).getByText('Permission required')).toBeDefined();
    expect(usage.textContent).not.toContain('$0');
  });
});

describe('tabs', () => {
  const tab = (name: string) => screen.findByRole('tab', { name });

  test('a fault is told once and opens the tab that fixes it', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'main', { status: rejected }),
        upstreamOf('openai_api_key', 'paid'),
      ],
      replies: {
        'upstreams/id-paid/usage': keyUsage({
          month: {
            ...keyUsage().month,
            billing_stop: {
              kind: 'openai_credit_balance_exhausted',
              observed_at_unix_secs: nowSecs() - 2 * HOUR,
            },
          } as never,
        }),
      },
    });
    await renderUpstreams('?selectedId=id-main');
    const faults = await screen.findAllByRole('button', {
      name: /Sign-in rejected, not serving$/,
    });
    expect(faults).toHaveLength(1);
    fireEvent.click(faults[0] as HTMLElement);
    expect(
      within(await section('Connection')).getByRole('button', {
        name: 'Reconnect',
      }),
    ).toBeDefined();
    cleanup();
    await renderUpstreams('?selectedId=id-paid&view=setup');
    fireEvent.click(await headerLink(/^Billing stopped, not serving since /));
    await waitFor(() =>
      expect(document.activeElement?.id).toBe('upstream-billing'),
    );
  });

  test.each([
    ['', 'Usage', 'upstream-requests'],
    ['&view=requests', 'Usage', 'upstream-requests'],
    ['&view=setup', 'Connection', 'upstream-connection'],
    ['&action=reconnect', 'Connection', 'upstream-connection'],
  ])('?selectedId=id-main%s opens %s', async (query, name, id) => {
    fakeServer({ upstreams: [upstreamOf('anthropic_api_key', 'main')] });
    await renderUpstreams(`?selectedId=id-main${query}`);
    await waitFor(() => expect(document.getElementById(id)).not.toBeNull());
    expect((await tab(name)).getAttribute('aria-selected')).toBe('true');
    // The list brings its selected row into view on its own.
    expect(
      vi
        .mocked(Element.prototype.scrollIntoView)
        .mock.contexts.filter((element) => (element as Element).id !== ''),
    ).toEqual(query === '&view=requests' ? [document.getElementById(id)] : []);
  });
});

describe('Connection', () => {
  test('the account is told once, and its IDs and codes wait in Details', async () => {
    fakeServer({
      upstreams: [upstreamOf('openai_oauth', 'main', { status: rejected })],
      replies: {
        'upstreams/id-main/subscription-metadata': {
          account_email: 'ops@example.com',
          account_name: 'Ops',
          account_id: 'acct-123',
          subscription_metadata: { organization_role: 'owner' },
          organization_metadata: { organization_name: 'Example Org' },
        },
      },
    });
    await renderUpstreams('?selectedId=id-main&view=setup');
    const connection = await section('Connection');
    await within(connection).findByText('Ops');
    expect(within(connection).getByText('owner')).toBeDefined();
    expect(screen.getAllByText('ops@example.com')).toHaveLength(1);
    expect(screen.getAllByText('Example Org')).toHaveLength(1);
    const details = within(connection).getByTestId('connection-details');
    expect((details as HTMLDetailsElement).open).toBe(false);
    for (const text of ['id-main', 'acct-123', 'status_401', 'openai_oauth']) {
      expect(within(details).getByText(text)).toBeDefined();
      expect(screen.getAllByText(text)).toHaveLength(1);
    }
  });

  test('a workload identity goes by its names, with its IDs in Details', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_api_key', 'main', {
          credential_mode: 'wif',
          api_key_access: null,
          status: {
            ...rejected,
            last_apply_error: 'wif_reconfiguration_required',
          },
          wif_config: {
            version: 1,
            identity_id: 'cluster',
            exchange: {
              kind: 'anthropic_rfc7523',
              federation_rule_id: 'fdrl_1',
              organization_id: 'org_1',
              service_account_id: 'svac_1',
            },
          },
          wif_principal: {
            scopes: ['org:admin'],
            checked_at_unix_secs: nowSecs() - HOUR,
            service_account: {
              id: 'svac_1',
              name: 'Usage tests',
              organization_role: 'admin',
            },
            organization: { id: 'org_1', name: 'Example Org' },
            workspace: { id: 'wrkspc_1', name: 'Default workspace' },
          },
        }),
      ],
    });
    await renderUpstreams('?selectedId=id-main&view=setup');
    const connection = await section('Connection');
    for (const text of ['cluster', 'Example Org', 'Default workspace']) {
      expect(within(header()).getByText(text)).toBeDefined();
      expect(within(connection).queryByText(text)).toBeNull();
    }
    expect(within(connection).getByText('Usage tests')).toBeDefined();
    const details = within(
      within(connection).getByTestId('connection-details'),
    );
    for (const text of [
      'fdrl_1',
      'org_1',
      'svac_1',
      'wrkspc_1',
      'org:admin',
      'wif_reconfiguration_required',
    ]) {
      expect(details.getByText(text)).toBeDefined();
    }
  });
});

describe('links into the page', () => {
  test('Back returns to the tab left through a status link', async () => {
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main', { status: rejected })],
    });
    const { router } = await renderUpstreams('?selectedId=id-main');
    fireEvent.click(
      await screen.findByRole('button', {
        name: /Sign-in rejected, not serving$/,
      }),
    );
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ view: 'setup' }),
    );
    router.history.back();
    await waitFor(() =>
      expect(router.state.location.search).not.toMatchObject({ view: 'setup' }),
    );
    expect(router.state.location.search).toMatchObject({
      selectedId: 'id-main',
    });
  });

  test('Tokens or Cost is part of the address', async () => {
    fakeServer({ upstreams: [upstreamOf('openai_api_key', 'paid')] });
    const { router } = await renderUpstreams('?selectedId=id-paid&metric=cost');
    const metric = await screen.findByRole('radiogroup', { name: 'Metric' });
    expect(
      within(metric)
        .getByRole('radio', { name: 'Cost' })
        .getAttribute('aria-checked'),
    ).toBe('true');
    fireEvent.click(within(metric).getByRole('radio', { name: 'Tokens' }));
    await waitFor(() =>
      expect(router.state.location.search).not.toMatchObject({
        metric: 'cost',
      }),
    );
  });

  test('?view=setup survives another choice', async () => {
    fakeServer({
      upstreams: [
        upstreamOf('anthropic_oauth', 'one'),
        upstreamOf('anthropic_oauth', 'two'),
      ],
    });
    const { router } = await renderUpstreams('?selectedId=id-one&view=setup');
    fireEvent.click(await row('two'));
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        selectedId: 'id-two',
        view: 'setup',
      }),
    );
  });

  test('?action=reconnect opens the dialog once, for roles that may', async () => {
    fakeServer({
      upstreams: [upstreamOf('anthropic_oauth', 'main', { status: rejected })],
    });
    const { router } = await renderUpstreams(
      '?selectedId=id-main&action=reconnect',
    );
    await screen.findByRole('dialog', { name: 'Reconnect main' });
    expect(router.state.location.search).not.toHaveProperty('action');
    expect(router.state.location.search).toMatchObject({ view: 'setup' });
    cleanup();
    await renderUpstreams('?selectedId=id-main&action=reconnect', {
      permissions: ['upstreams:read'],
    });
    await waitFor(header);
    expect(screen.queryByRole('dialog')).toBeNull();
  });
});
