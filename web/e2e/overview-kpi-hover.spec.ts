import { installFixtures, NOW, pageFits, usage } from './overviewSharedQuotaColumnsFixture';
import { expect, type Page, test } from './ui-sdk';

/** Twelve hours of traffic; hour `n` has `n` hundred requests. */
const HOURS = Array.from({ length: 12 }, (_, index) => ({
  bucket_start_unix_secs: NOW - (12 - index) * 3600,
  request_count: (index + 1) * 100,
  input_tokens: 1_000,
  output_tokens: 100,
  cache_creation_input_tokens: 0,
  cache_read_input_tokens: 1_000 * index,
  error_count: index,
  virtual_cost_micros: (index + 1) * 1_000_000,
  latency_ms_sum: (index + 1) * 100 * 2_000,
  latency_count: (index + 1) * 100,
  priced_request_count: (index + 1) * 100,
}));

async function open(page: Page, width: number) {
  await page.setViewportSize({ width, height: 900 });
  await installFixtures(page, {
    theme: 'dark',
    replies: {
      'dashboard/summary': (query) => ({
        ...usage(query, []),
        window_start_unix_secs: NOW - 12 * 3600,
        totals: {
          request_count: 7_800, input_tokens: 12_000, output_tokens: 1_200,
          cache_creation_input_tokens: 0, cache_read_input_tokens: 66_000,
          error_count: 66, error_rate: 0.01, virtual_cost_micros: 78_000_000,
          avg_latency_ms: 2_000, pricing_completeness: 'priced',
        },
        sparkline: { buckets: HOURS },
      }),
    },
  });
  await page.goto('/providers/anthropic?range=24h');
  await expect(page.getByTestId('overview-traffic-requests')).toContainText('7,800');
}

for (const width of [390, 1440]) {
  test(`one hour under the pointer reads across every trend at ${width}px`, async ({ page }) => {
    await open(page, width);
    const trend = page.getByTestId('overview-traffic-cost').locator('[data-trend]');
    await trend.scrollIntoViewIfNeeded();
    const box = (await trend.boundingBox())!;
    const heights = () =>
      page.getByTestId('overview-traffic-errors').evaluate((tile) => tile.getBoundingClientRect().height);
    const before = await heights();
    // The right end of the trend is the newest hour.
    await page.mouse.move(box.x + box.width - 1, box.y + box.height / 2);
    for (const [id, reading] of [
      ['requests', '1,200 requests'],
      ['tokens', '92% cache hit'],
      ['cost', '$12.00'],
      ['time', '2.0 s'],
      ['errors', '0.9%, 11 of 1,200 requests'],
    ] as const) {
      await expect(page.getByTestId(`overview-traffic-${id}`)).toContainText(reading);
    }
    // Reading a moment moves nothing.
    expect(await heights()).toBe(before);
    expect(await pageFits(page)).toBe(true);
    await page.mouse.move(0, 0);
    await expect(page.getByTestId('overview-traffic-requests')).not.toContainText('1,200 requests');
  });
}

test('the keyboard walks the hours and Escape puts them away', async ({ page }) => {
  await open(page, 1440);
  const cursor = page.getByRole('slider', { name: 'Traffic time cursor' });
  const requests = page.getByTestId('overview-traffic-requests');
  await cursor.press('End');
  await expect(requests).toContainText('1,200 requests');
  await cursor.press('ArrowLeft');
  await expect(requests).toContainText('1,100 requests');
  await expect(cursor).toHaveAttribute('aria-valuetext', /Requests 1,100 requests/);
  await cursor.press('Escape');
  await expect(requests).not.toContainText('1,100 requests');
});
