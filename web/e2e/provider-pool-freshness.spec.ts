import type {
  PoolHistoryCurrent,
  PoolHistoryWindowResponse,
} from '../src/lib/api';
import {
  installFixtures,
  NOW,
  pageFits,
  usage,
} from './overviewSharedQuotaColumnsFixture';
import { expect, test, uiSdkFor } from './ui-sdk';

const DAY = 86_400;

function pool(
  window: string,
  used: number | null,
  series: [number, number | null][] = [],
  current: Partial<PoolHistoryCurrent> = {},
): PoolHistoryWindowResponse {
  return {
    window,
    latest: null,
    current: {
      snapshot_at_unix_secs: NOW,
      utilization: used === null ? null : used / 100,
      utilization_percent: used,
      eligible_upstreams: 1,
      contributing_upstreams: used === null ? 0 : 1,
      stale_upstreams: 0,
      max_observed_at_unix_millis: NOW * 1000,
      next_reset_unix_secs: used === null ? null : NOW + 3 * DAY,
      pool_pace_fraction: used === null ? null : 0.4,
      ...current,
    },
    series: series.map(([at, utilization_percent]) => ({
      snapshot_at_unix_secs: at,
      utilization_percent,
    })),
  };
}

/** Anthropic reads late, half of OpenAI is missing, Gemini withholds its 5h. */
const POOLS: Record<string, PoolHistoryWindowResponse[]> = {
  anthropic: [
    pool('5h', 20, [[NOW - 2 * DAY, 20]], { stale_upstreams: 1 }),
    pool('7d', 97, [[NOW - 2 * DAY, 80]]),
    pool('7d_fable', 60, [[NOW - 2 * DAY, 109]]),
  ],
  openai: [
    pool('5h', 40),
    pool('7d', 50, [], { eligible_upstreams: 2 }),
  ],
  gemini: [
    pool('gemini_5h', null, [], { eligible_upstreams: 0 }),
    pool('gemini_7d', 100, [[NOW - DAY, 100]]),
  ],
  xai: [pool('xai_weekly', 30, [[NOW - DAY, 25]])],
  muse: [
    pool('muse_5h', 15, [[NOW - DAY, 10]]),
    pool('muse_7d', 97, [[NOW - 2 * DAY, 80]]),
  ],
};

const replies = {
  'subscription-quotas/pool-history': (query: URLSearchParams) => ({
    now_unix_secs: NOW,
    range_secs: Number(query.get('relative_range_secs')),
    weighting: 'equal',
    windows: POOLS[query.get('provider') ?? ''] ?? [],
  }),
};

for (const width of [390, 768, 1440]) {
  for (const theme of ['dark', 'light'] as const) {
    for (const [name, path] of [
      ['overview', '/'],
      ['anthropic', '/providers/anthropic'],
      ['muse', '/providers/muse'],
    ] as const) {
      test(`every limit of the pools fits on ${name} at ${width}px ${theme}`, async ({ page }, testInfo) => {
        await page.setViewportSize({ width, height: 900 });
        await installFixtures(page, { theme, replies });
        await page.goto(path);
        const scope =
          name === 'overview'
            ? page.getByTestId('provider-pool-anthropic')
            : page.getByTestId('provider-overview');
        const weekly = scope
          .locator(`li[data-window="${name === 'muse' ? 'muse_7d' : '7d'}"]`)
          .first();
        await expect(weekly).toContainText('97%');
        await expect(weekly).toContainText('nearly full');
        await expect(weekly).toContainText('2d 23h');
        expect(await pageFits(page)).toBe(true);
        const cut = await scope
          .locator('li[data-window]')
          .evaluateAll((rows) =>
            rows
              .filter((row) => row.scrollWidth > row.clientWidth + 1)
              .map((row) => row.textContent),
          );
        expect(cut).toEqual([]);
        await page.screenshot({
          path: testInfo.outputPath('provider-pool.png'),
          fullPage: true,
        });
      });
    }
  }
}

/** One principal who used every provider asked for, at a cost that takes room. */
function principalUsage(query: URLSearchParams) {
  if (query.get('by_provider') !== 'true') return usage(query, []);
  const bucket = {
    bucket_start_unix_secs: NOW - 3600,
    request_count: 1,
    input_tokens: 100,
    output_tokens: 20,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 80,
    error_count: 0,
    virtual_cost_micros: 1_234_560_000,
    latency_ms_sum: 0,
    latency_count: 0,
    priced_request_count: 1,
    unpriced_request_count: 0,
    unmetered_request_count: 0,
  };
  const data = usage(query, [
    { key: 'shared-columns-principal', buckets: [bucket] },
  ]);
  const providers = (query.get('providers') ?? '').split(',');
  return {
    providers: Object.fromEntries(
      providers.map((provider) => [provider, { data }]),
    ),
  };
}

for (const width of [390, 1024, 1440]) {
  test(`five providers fit on Overview and in the navigation at ${width}px`, async ({ page }, testInfo) => {
    const names = ['Anthropic', 'OpenAI', 'Gemini', 'xAI (Grok)', 'Muse (Meta)'];
    await page.setViewportSize({ width, height: 900 });
    await installFixtures(page, {
      theme: 'dark',
      replies: {
        ...replies,
        'dashboard/usage': principalUsage,
      },
    });
    await page.goto('/');
    const muse = page.getByTestId('provider-pool-muse');
    await expect(muse.locator('li[data-window="muse_5h"]')).toContainText('15%');
    await expect(muse.locator('li[data-window="muse_7d"]')).toContainText('97%');

    const table = page.getByRole('region', { name: 'Principal usage by provider' });
    for (const name of names) await expect(table.getByText(name).first()).toBeVisible();
    // Every provider's figures are in view without scrolling the table either.
    expect(
      await table.evaluate((box) => box.scrollWidth <= box.clientWidth + 1),
    ).toBe(true);
    expect(await pageFits(page)).toBe(true);
    await page.screenshot({
      path: testInfo.outputPath(`five-providers-${width}.png`),
      fullPage: true,
    });

    if (width < 1024) {
      await page
        .getByRole('navigation', { name: 'Main' })
        .getByRole('button', { name: /^More/ })
        .click();
    }
    const links = page.getByRole('list', { name: 'Providers' }).getByRole('link');
    await expect(links).toHaveText(names);
    await links.last().click();
    await expect(page).toHaveURL(/\/providers\/muse/);
    await expect(
      page.getByRole('heading', { name: 'Muse (Meta)', level: 1 }),
    ).toBeVisible();
  });
}

test('says "Not reported" for a withheld 5-hour limit, beside a full week', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installFixtures(page, { theme: 'dark', replies });
  await page.goto('/');
  const card = page.getByTestId('provider-pool-gemini');
  const withheld = card.locator('li[data-window="gemini_5h"]');
  await expect(withheld).toContainText('Not reported');
  await expect(withheld).not.toContainText('%');
  await expect(withheld.getByRole('meter')).toHaveCount(0);
  await expect(card.locator('li[data-window="gemini_7d"]')).toContainText('100%');
  await card.screenshot({ path: testInfo.outputPath('gemini-pool-placeholder.png') });
});

for (const width of [390, 1440]) {
  test(`the chart reads the past, its outage and the range at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await installFixtures(page, {
      theme: 'dark',
      replies: {
        'subscription-quotas/pool-history': (query) => ({
          now_unix_secs: NOW,
          range_secs: Number(query.get('relative_range_secs')),
          weighting: 'equal',
          windows:
            query.get('provider') === 'openai'
              ? [
                  pool('7d', 64, [
                    [NOW - 6 * DAY, 20],
                    [NOW - 4 * DAY, null],
                    [NOW - 2 * DAY, 44],
                    [NOW - 1800, 44],
                  ]),
                ]
              : [],
        }),
      },
    });
    await page.goto('/providers/openai?range=7d');
    const cursor = page.getByRole('slider', { name: 'OpenAI pool history, time cursor' });
    const tooltip = page.getByTestId('quota-chart-tooltip');
    /** Points at a moment of the last seven days. */
    const readAt = async (daysAgo: number) => {
      await cursor.scrollIntoViewIfNeeded();
      const box = (await cursor.boundingBox())!;
      await page.mouse.move(box.x + box.width * (1 - daysAgo / 7), box.y + 20);
    };
    await expect(cursor).toBeVisible();
    await readAt(5.98);
    await expect(tooltip).toContainText('20%');
    await expect(cursor).toHaveAttribute('aria-valuetext', /20%/);
    await readAt(3);
    await expect(tooltip).not.toContainText('%');
    await readAt(1.99);
    await expect(tooltip).toContainText('44%');
    await page.mouse.move(0, 0);
    await expect(tooltip).toHaveCount(0);

    // The one range control, reached the way an agent does on phones too.
    const start = Number(await cursor.getAttribute('aria-valuemin'));
    expect(start).toBe(NOW - 7 * DAY);
    if (width === 1440) {
      const sdk = uiSdkFor(page);
      const [control] = await sdk.read({ component: 'radio', label: 'Time range' });
      expect(control).toBeDefined();
      await page.getByRole('radio', { name: '1h' }).click();
      await expect(cursor).toHaveAttribute('aria-valuemin', String(NOW - 3600));
      await expect(page).toHaveURL(/range=1h/);
    }
  });
}
