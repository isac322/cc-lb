import { installFixtures, NOW, pageFits, usage } from './overviewSharedQuotaColumnsFixture';
import { expect, test } from './ui-sdk';

const LARGE = 9_000_000_000_000_000;

/** One principal and one hour of requests whose list price is `state`. */
function pricing(state: string, micros: number) {
  const bucket = {
    bucket_start_unix_secs: NOW - 3600,
    request_count: 2,
    input_tokens: 100,
    output_tokens: 20,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
    error_count: 0,
    virtual_cost_micros: micros,
    latency_ms_sum: 20,
    latency_count: 2,
    pricing_completeness: state,
    priced_request_count: state === 'partial' ? 1 : 0,
    unpriced_request_count: state === 'partial' ? 1 : state === 'unpriced' ? 2 : 0,
    unmetered_request_count: 0,
  };
  const series = [{ key: 'shared-columns-principal', buckets: [bucket] }];
  return {
    'dashboard/summary': (query: URLSearchParams) => ({
      ...usage(query, []),
      totals: { ...bucket, error_rate: 0, avg_latency_ms: 10 },
      sparkline: { buckets: [bucket] },
    }),
    'dashboard/usage': (query: URLSearchParams) =>
      query.get('by_provider') === 'true'
        ? {
            providers: Object.fromEntries(
              (query.get('providers') ?? '').split(',').map((provider) => [
                provider,
                { data: usage(query, provider === 'anthropic' ? series : []) },
              ]),
            ),
          }
        : usage(query, []),
  };
}

for (const width of [390, 768, 1440]) {
  for (const [name, state, micros, figure, note] of [
    ['unpriced', 'unpriced', 0, '—', 'List price unavailable'],
    ['unknown', 'unknown', 0, '—', 'Price unknown'],
    ['partly priced, huge', 'partial', LARGE, '$9,000,000,000.00', '1 unpriced'],
  ] as const) {
    test(`a cost that is ${name} stays honest and fits at ${width}px`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 900 });
      await installFixtures(page, { theme: 'dark', replies: pricing(state, micros) });

      await page.goto('/providers/anthropic?range=24h');
      const tile = page.getByTestId('overview-traffic-cost');
      await expect(tile).toContainText(figure);
      await expect(tile.getByText(note, { exact: true })).toBeVisible();
      expect(await tile.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
      const principal = page.getByTestId('top-principal-row');
      await expect(principal).toContainText(figure);
      expect(await pageFits(page)).toBe(true);
      await page.screenshot({
        path: testInfo.outputPath(`overview-${state}-${width}-dark.png`),
        fullPage: true,
      });

      await page.goto('/?range=24h');
      const merged = page.getByTestId('multi-provider-principal-row').first();
      await expect(merged).toContainText(figure);
      const total = page.locator('tfoot');
      await expect(total).toContainText(figure);
      if (figure === '—') {
        // The sum of prices nobody knows is no zero and no whole.
        await expect(total.getByRole('cell').nth(1)).toContainText(figure);
        await expect(total).not.toContainText('100%');
      }
      expect(await pageFits(page)).toBe(true);
    });
  }
}
