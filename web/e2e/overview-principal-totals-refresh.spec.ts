import { installFixtures, usage } from './overviewSharedQuotaColumnsFixture';
import { expect, test } from './ui-sdk';

const totals = (query: URLSearchParams, dollars: number) => ({
  providers: {
    anthropic: {
      data: usage(query, [
        {
          key: 'shared-columns-principal',
          buckets: [
            {
              bucket_start_unix_secs: 0,
              request_count: 1,
              input_tokens: 10,
              output_tokens: 10,
              cache_creation_input_tokens: 0,
              cache_read_input_tokens: 0,
              error_count: 0,
              virtual_cost_micros: dollars * 1_000_000,
              cost_input_micros: dollars * 1_000_000,
              latency_ms_sum: 1,
              latency_count: 1,
              priced_request_count: 1,
            },
          ],
        },
      ]),
    },
  },
});

test('new totals arrive under an open cost breakdown, which stays open', async ({ page }) => {
  let dollars = 1.5;
  await page.setViewportSize({ width: 1440, height: 900 });
  await installFixtures(page, {
    theme: 'dark',
    replies: {
      'dashboard/usage': (query) =>
        query.get('by_provider') === 'true' ? totals(query, dollars) : usage(query, []),
    },
  });
  await page.goto('/providers/anthropic');
  const cost = page.getByRole('button', { name: /^Shared columns principal cost/ });
  await expect(cost).toContainText('$1.50');
  // A click opens the principal, so the breakdown opens from the keyboard.
  await cost.press('Enter');
  const breakdown = page.getByRole('tooltip');
  await expect(breakdown).toContainText(/Total\s*\$1\.50$/);

  dollars = 2;
  await page.clock.runFor(60_000);
  await expect(cost).toContainText('$2.00');
  await expect(breakdown).toContainText(/Total\s*\$2\.00$/);
});

test('a failed read says so and the next one brings the figures', async ({ page }) => {
  let failing = true;
  await page.setViewportSize({ width: 1440, height: 900 });
  await installFixtures(page, { theme: 'dark' });
  await page.route('**/admin/v1/dashboard/usage?**', (route) => {
    const query = new URL(route.request().url()).searchParams;
    if (query.get('by_provider') !== 'true') return route.fallback();
    return failing
      ? route.fulfill({ status: 500, json: { error: 'internal' } })
      : route.fulfill({ json: totals(query, 2) });
  });
  await page.goto('/providers/anthropic');
  await expect(page.getByText('Could not load principal usage').first()).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTestId('top-principal-row')).toHaveCount(0);
  failing = false;
  await page.clock.runFor(60_000);
  await expect(page.getByTestId('top-principal-row')).toContainText('$2.00');
  await expect(page.getByText('Could not load principal usage')).toHaveCount(0);
});
