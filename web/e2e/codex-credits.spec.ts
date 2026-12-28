import { ID, installFixtures, scenarios } from './codexCreditsFixture';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

// How each answer is read is covered by codexCredits.test.tsx. Here: the
// figures reach the page, fit every width, and the balance chart keeps gaps.

async function expectNoOverflow(page: Page) {
  const wide = await page.evaluate(() =>
    [
      document.documentElement,
      ...document.querySelectorAll('[data-detail-pane], aside'),
    ]
      .filter((element) => element.scrollWidth > element.clientWidth)
      .map((element) => element.tagName),
  );
  expect(wide).toEqual([]);
}

for (const theme of ['dark', 'light'] as const) {
  for (const width of [390, 768, 1440]) {
    for (const scenario of scenarios) {
      test(`Credits: ${scenario.name} at ${width}px ${theme} theme`, async ({
        page,
      }, testInfo) => {
        await page.setViewportSize({ width, height: 900 });
        const latestRequests = await installFixtures(
          page,
          scenario.observations,
          theme,
        );
        await page.goto(`/upstreams?selectedId=${ID}`);
        const limits = page.getByRole('region', { name: 'Limits', exact: true });
        await expect(
          limits.getByRole('meter', { name: '5-hour limit', exact: true }),
        ).toHaveAttribute('aria-valuenow', '25');
        await expect(
          limits.getByRole('meter', { name: 'Weekly limit', exact: true }),
        ).toHaveAttribute('aria-valuenow', '50');
        // Credits are a count: a figure of their own, never a meter.
        const credits = limits.locator('[data-slot="credits"]');
        await expect(credits).toContainText(
          scenario.balance ?? scenario.reading.replace(/^—.*/, 'Unknown'),
        );
        await expect(credits.getByRole('meter')).toHaveCount(0);
        expect(
          latestRequests.some((url) => {
            const windows = url.searchParams.get('windows')?.split(',') ?? [];
            return windows.includes('overage') && windows.includes('unified');
          }),
        ).toBe(true);
        await expectNoOverflow(page);
        await page.screenshot({
          path: testInfo.outputPath('detail.png'),
          fullPage: true,
        });

        await page.goto('/upstreams');
        const row = page.locator(`[data-entity-id="${ID}"]`);
        await expect(row).toContainText('50%');
        if (scenario.balance == null) {
          await expect(row).not.toContainText(/\d credits/);
        } else {
          await expect(row).toContainText(`${scenario.balance} credits`);
        }
        await expectNoOverflow(page);
        await page.screenshot({ path: testInfo.outputPath('list.png') });
      });
    }
  }
}

test('the balance chart leaves a gap where nothing was read', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installFixtures(page, scenarios[0]!.observations);
  await page.goto(`/upstreams?selectedId=${ID}`);
  const chart = page.getByRole('figure', { name: /^Credit history of/ });
  // The first balance stands alone before the gap; the line starts after it.
  const line = chart.locator('path[data-window]').last();
  await expect(line).toBeAttached();
  const starts = [
    ...((await line.getAttribute('d')) ?? '').matchAll(/M\s*([-\d.]+)/g),
  ].map((match) => Number(match[1]));
  expect(starts.length).toBeGreaterThanOrEqual(2);
  expect(starts[1]).toBeGreaterThan(starts[0]!);
});

test('the agent can change the range, and the history follows', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installFixtures(page, scenarios[0]!.observations);
  await page.goto(`/upstreams?selectedId=${ID}`);
  const control = page.getByTestId('quota-history-range-control');
  await expect(control.getByRole('radio', { name: '7d' })).toBeChecked();
  const history = page.waitForResponse((response) => {
    const url = new URL(response.url());
    return (
      url.pathname === '/admin/v1/subscription-quotas/credit-history' &&
      url.searchParams.get('upstream_ids') === ID &&
      url.searchParams.get('relative_range_secs') === '21600'
    );
  });
  expect(
    await uiSdkFor(page).act({
      target: { component: 'radio', label: 'Chart range' },
      action: 'setValue',
      args: ['6h'],
    }),
  ).toEqual({ ok: true });
  await history;
  await expect(control.getByRole('radio', { name: '6h' })).toBeChecked();
});
