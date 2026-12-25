import { FLEET, installFixtures, NOW, usage } from './overviewSharedQuotaColumnsFixture';
import { expect, type Page, test } from './ui-sdk';

/** The answers that decide how high something is, by what they are about. */
const ANSWERS: Record<string, (url: URL) => boolean> = {
  status: ({ pathname }) => pathname.endsWith('/v1/status'),
  pool: ({ pathname }) => pathname.endsWith('/pool-history'),
  latest: ({ pathname }) => pathname.endsWith('/subscription-quotas/latest'),
  billing: ({ pathname }) => /\/upstreams\/[^/]+\/usage$/.test(pathname),
  summary: ({ pathname }) => pathname.endsWith('/dashboard/summary'),
  names: ({ pathname }) => pathname.endsWith('/v1/principals'),
  keys: ({ pathname }) => /\/principals\/[^/]+\/keys$/.test(pathname),
  identities: ({ pathname }) => pathname.endsWith('/federation/identities'),
  principals: ({ searchParams }) => searchParams.has('by_provider'),
  // `model` last: the three reads of a principal's cost are asked together.
  spend: ({ searchParams }) => searchParams.has('group_by'),
  events: ({ pathname }) => pathname.endsWith('/events/recent'),
};
const ORDER = Object.keys(ANSWERS);

const people = (count: number) =>
  Array.from({ length: count }, (_, index) => ({
    id: `p-${index}`,
    name: `Person ${index}`,
    kind: 'human',
    enabled: true,
    revision: 1,
    allowed_models: [],
    allowed_upstreams: [],
    // One counted by the minute, one with a bar of its use.
    default_limits: [
      { kind: 'requests', window_secs: 60, cap_micros: 100 },
      { kind: 'cost_usd', window_secs: 86_400, cap_micros: 5_000_000 },
    ],
    cache_keepalive: null,
  }));

/** What a principal used, by provider and by model. */
const COST_KEYS: Record<string, string[]> = {
  none: ['all'],
  provider: ['anthropic', 'openai'],
  model: ['model-a', 'model-b', 'model-c', 'model-d', 'model-e'],
};

const bucket = {
  bucket_start_unix_secs: 0,
  request_count: 10,
  input_tokens: 10,
  output_tokens: 10,
  cache_creation_input_tokens: 0,
  cache_read_input_tokens: 0,
  error_count: 0,
  virtual_cost_micros: 1_000_000,
  latency_ms_sum: 1,
  latency_count: 1,
  priced_request_count: 10,
};

/** Notes every place at which a visible heading or tab was drawn. */
async function watchHeadings(page: Page) {
  await page.addInitScript(() => {
    const places: Record<string, string[]> = {};
    Object.assign(window, { places });
    const look = () => {
      for (const heading of document.querySelectorAll('main section :is(h2, h3, h4), main [role="tab"]')) {
        if (heading.closest('[data-testid="problem-line"]')) continue;
        if (getComputedStyle(heading).visibility === 'hidden') continue;
        const { left, top } = heading.getBoundingClientRect();
        const at = `${Math.round(left)}, ${Math.round(top + window.scrollY)}`;
        // Without the count that a tab gets.
        const seen = (places[(heading.textContent ?? '').replace(/[\d\s]+$/, '')] ??= []);
        if (seen.at(-1) !== at) seen.push(at);
      }
      requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
  });
}

const frames = (page: Page, count: number) =>
  page.evaluate(async (left) => {
    for (let i = left; i > 0; i -= 1) await new Promise(requestAnimationFrame);
  }, count);

const places = (page: Page) =>
  page.evaluate(() => (window as unknown as { places: Record<string, string[]> }).places);

async function open(
  page: Page,
  path: string,
  {
    principals,
    notice,
    order,
    first = 'Pool usage',
    ahead = [],
  }: { principals: number; notice: boolean; order: string[]; first?: string; ahead?: string[] },
) {
  await installFixtures(page, {
    theme: 'light',
    // The key's billing answers 404 here, which is what the notice is about.
    fleet: notice ? FLEET : FLEET.filter(({ upstream }) => upstream.id !== 'claude-key'),
    replies: {
      principals: () => ({ principals: people(principals) }),
      'principals/p-0/keys': () => ({
        keys: [{ id: 'k', name: 'laptop', revoked_at_unix_secs: null, last_used_at_unix_secs: NOW - 60 }],
      }),
      'federation/identities': () => ({
        identities: [{ id: 'i', last_seen_unix_secs: NOW - 120 }],
      }),
      'dashboard/usage': (query) =>
        query.get('by_provider') === 'true'
          ? {
              providers: Object.fromEntries(
                (query.get('providers') ?? '').split(',').map((provider) => [
                  provider,
                  {
                    data: usage(
                      query,
                      people(principals).map(({ id }) => ({ key: id, buckets: [bucket] })),
                    ),
                  },
                ]),
              ),
            }
          : usage(
              query,
              query.has('principal_id')
                ? COST_KEYS[query.get('group_by') ?? '']?.map((key) => ({ key, buckets: [bucket] })) ?? []
                : [],
            ),
    },
  });
  const release: Record<string, () => void> = {};
  const held = Object.fromEntries(
    ORDER.map((name) => [
      name,
      new Promise<void>((resolve) => {
        release[name] = resolve;
      }),
    ]),
  );
  for (const name of ahead) release[name]?.();
  const waiting = new Set<string>();
  await page.route('**/admin/v1/**', async (route) => {
    const url = new URL(route.request().url());
    const name = ORDER.find((candidate) => ANSWERS[candidate]?.(url));
    if (name) {
      waiting.add(name);
      await held[name];
    }
    await route.fallback();
  });
  await watchHeadings(page);
  await page.goto(path);
  await expect(page.getByRole('heading', { name: first })).toBeVisible();
  for (const name of order) {
    // An answer may only be asked for once another has come.
    if (waiting.has(name)) {
      const answered = page.waitForResponse((response) => !!ANSWERS[name]?.(new URL(response.url())));
      release[name]?.();
      await answered;
    } else release[name]?.();
    await frames(page, 2);
  }
  return release;
}

const CASES = [
  { name: 'three principals under a notice', principals: 3, notice: true },
  { name: 'twelve principals without one', principals: 12, notice: false },
];

for (const width of [1440, 768, 390]) {
  for (const { name, ...page_ } of CASES) {
    for (const [direction, order] of [
      ['first to last', ORDER],
      ['last to first', [...ORDER].reverse()],
    ] as const) {
      test(`no section moves at ${width}px with ${name}, answers ${direction}`, async ({ page }) => {
        await page.setViewportSize({ width, height: 900 });
        await open(page, '/providers/anthropic', { ...page_, order: [...order] });
        await expect(page.getByRole('heading', { name: 'Latest requests' })).toBeVisible();
        await expect(page.getByTestId('top-principal-row')).toHaveCount(
          Math.min(page_.principals, 10),
        );
        await expect(page.getByTestId('problem-line')).toHaveCount(page_.notice ? 1 : 0);
        await expect(page.getByRole('heading', { name: 'No requests yet' })).toBeVisible();
        // What a new size of something changes is drawn some frames later.
        await frames(page, 5);
        for (const [heading, tops] of Object.entries(await places(page)))
          expect(tops, heading).toHaveLength(1);
      });
    }
  }

  test(`an empty list of requests stays in place at ${width}px when it answers last`, async ({
    page,
  }) => {
    await page.setViewportSize({ width, height: 900 });
    const release = await open(page, '/providers/anthropic', {
      principals: 3,
      notice: true,
      order: ORDER.filter((name) => name !== 'events'),
    });
    // The loading rows are on show, and more of them than the box can hold.
    await expect(page.getByRole('heading', { name: 'Latest requests' })).toBeVisible();
    await frames(page, 5);
    // Not every run draws the frame between two shapes, so compare them too.
    const shape = () =>
      page
        .getByRole('region', { name: 'Latest requests' })
        .locator('[data-rows]')
        .evaluate((rows) => [rows.getAttribute('data-rows'), rows.getBoundingClientRect().width]);
    const loading = await shape();
    release.events?.();
    await expect(page.getByRole('heading', { name: 'No requests yet' })).toBeVisible();
    await frames(page, 5);
    expect(await shape()).toEqual(loading);
    expect((await places(page))['No requests yet']).toHaveLength(1);
  });

  for (const [direction, order] of [
    ['first to last', ORDER],
    ['last to first', [...ORDER].reverse()],
  ] as const) {
    test(`nothing of a principal moves at ${width}px, answers ${direction}`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      // The list decides which principal opens, so it is there first.
      const later = order.filter((name) => name !== 'names');
      await open(page, '/principals?selectedId=p-0', {
        principals: 3,
        notice: true,
        order: later,
        first: 'Person 0',
        ahead: ['names'],
      });
      await expect(page.getByRole('heading', { name: 'Cache keepalive' })).toBeVisible();
      await expect(page.getByText('Last seen')).toBeVisible();
      await expect(page.getByText('all keys and sign-ins together')).toBeVisible();
      await expect(page.getByTestId('cost-share-row')).toHaveCount(7);
      for (const [what, spots] of Object.entries(await places(page)))
        expect(spots, what).toHaveLength(1);
    });
  }

  test(`the principals of the Overview stay in place at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await open(page, '/', { principals: 12, notice: true, order: ORDER });
    await expect(page.getByRole('heading', { name: 'Principal usage' })).toBeVisible();
    await expect(page.getByTestId('problem-line')).toBeVisible();
    for (const [heading, tops] of Object.entries(await places(page)))
      expect(tops, heading).toHaveLength(1);
  });
}

test('the notice about upstreams fits its place on a phone', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installFixtures(page, {
    theme: 'light',
    fleet: FLEET.map((entry) =>
      entry.upstream.id === 'claude-max'
        ? {
            ...entry,
            upstream: {
              ...entry.upstream,
              status: { ...entry.upstream.status, last_apply_error: 'status_401' },
            },
          }
        : entry,
    ),
  });
  await page.goto('/providers/anthropic');
  const line = page.getByTestId('problem-line');
  // The longest it gets: both facts on two lines.
  await expect(line).toContainText('2 upstreams need action, billing of 1 not checked');
  expect((await line.boundingBox())?.height).toBe(44);
});
