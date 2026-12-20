import {
  installFixtures,
  RETAINED_FLEET,
} from './overviewSharedQuotaColumnsFixture';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

const VIEWPORTS = [
  { width: 390, height: 844 },
  { width: 768, height: 1024 },
  { width: 1440, height: 900 },
] as const;

async function expectNoHorizontalOverflow(page: Page) {
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
  ).toBe(true);
  const overflowing = await page
    .locator(
      '[data-testid="upstream-usage-row"], [data-testid="usage-cell"], ' +
        '[data-testid="usage-cell-group"], [data-testid="usage-slot-placeholder"], ' +
        '[data-testid="usage-cell-status"]',
    )
    .evaluateAll((elements) =>
      elements
        .filter((element) => element.scrollWidth > element.clientWidth + 1)
        .map((element) => element.getAttribute('data-window') ?? element.textContent),
    );
  expect(overflowing).toEqual([]);
}

const headerLabels = (page: Page) =>
  page.getByTestId('upstream-usage-header').locator(':scope > span').allTextContents();

async function expectDefaultUsageRange(page: Page) {
  await expect
    .poll(() =>
      uiSdkFor(page).read({
        component: 'radio',
        label: 'Usage range',
        selectedLabel: '7d',
      }),
    )
    .toHaveLength(1);
}

test('all-provider Overview omits Upstreams table and renders max-2-col Pool quota usage', async ({ page }) => {
  await page.setViewportSize(VIEWPORTS[2]);
  await installFixtures(page, { theme: 'dark' });
  await page.goto('/');
  await expect(page.getByTestId('multi-provider-overview')).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Pool quota usage' })).toBeVisible();
  await expect(page.getByTestId('upstream-usage-row')).toHaveCount(0);
  await expectDefaultUsageRange(page);
  await expectNoHorizontalOverflow(page);
});

for (const provider of ['gemini', 'anthropic'] as const) {
  test(`${provider} provider page keeps its own window columns`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await installFixtures(page, { theme: 'dark' });
    await page.goto(`/providers/${provider}`);
    await expect(page.getByTestId('upstream-usage-row').first()).toBeVisible();
    await expect.poll(() => headerLabels(page)).toEqual(
      provider === 'gemini'
        ? ['Upstream', 'Gemini 5h', 'Gemini 7d', 'Claude·OSS 5h', 'Claude·OSS 7d']
        : ['Upstream', '5h', '7d', '7d (Fable)', 'Coupons'],
    );
    await expectDefaultUsageRange(page);
    await expect(page.locator('[data-testid="usage-cell-group"]')).toHaveCount(0);
    if (provider !== 'gemini') return;
    await expect(page.getByTestId('upstream-coupons')).toHaveCount(0);

    // Weekly exhausted with the 5h withheld: the provider columns show the
    // same neutral placeholders as the shared Overview, never a blank cell.
    const weekly = page.getByTestId('upstream-usage-row').filter({ hasText: 'Gemini weekly exhausted' });
    const notReported = weekly.locator('[data-testid="usage-slot-placeholder"][data-window="gemini_5h"]');
    await expect(notReported).toBeVisible();
    await expect(notReported).toHaveAttribute('data-state', 'not-reported');
    await expect(notReported).toContainText('Not reported');
    await expect(notReported).not.toContainText('%');
    const noReading = weekly.locator('[data-testid="usage-slot-placeholder"][data-window="third_party_5h"]');
    await expect(noReading).toHaveAttribute('data-state', 'no-reading');
    await expect(noReading).toContainText('No reading');
    await expect(weekly.locator('[data-testid="usage-absent-cell"], [data-testid="usage-cell-empty"]')).toHaveCount(0);
    await expect(weekly.getByRole('meter', { name: 'Gemini models · 5-hour limit window used', exact: true })).toHaveCount(0);
    await expect(weekly.getByRole('meter', { name: 'Gemini models · weekly limit window used', exact: true })).toHaveAttribute('aria-valuenow', '100');
    await expectNoHorizontalOverflow(page);
    const table = page.getByRole('list', { name: 'Upstream usage per window' }).locator('..');
    await table.screenshot({ path: testInfo.outputPath('provider-gemini-placeholders-1440.png') });
  });
}

for (const viewport of [VIEWPORTS[0], VIEWPORTS[2]]) {
  test(`retained Gemini 5h readings read as stale on the Gemini provider page at ${viewport.width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize(viewport);
    await installFixtures(page, { theme: 'dark', fleet: RETAINED_FLEET });
    await page.goto('/providers/gemini');
    const rows = page.getByTestId('upstream-usage-row');
    const retained = rows.filter({ hasText: 'Gemini retained 5h' });
    const control = rows.filter({ hasText: 'Gemini current control' });
    for (const [window, name] of [
      ['gemini_5h', 'Gemini models · 5-hour limit'],
      ['third_party_5h', 'Claude and GPT-OSS models · 5-hour limit'],
    ] as const) {
      const cell = retained.locator(`[data-testid="usage-cell"][data-window="${window}"]`);
      await expect(cell).toHaveAttribute('data-state', 'stale');
      await expect(cell.getByText('Stale · 1h ago', { exact: true })).toBeVisible();
      await expect(cell).not.toContainText('resets in');
      const meter = cell.getByRole('meter', { name: `${name} window used, stale reading`, exact: true });
      await expect(meter).toHaveAttribute('aria-valuenow', '20');
      await expect(meter.locator('[data-slot="pace-marker"]')).toHaveCount(0);

      // Same observation time: an ordinary current reading.
      const current = control.locator(`[data-testid="usage-cell"][data-window="${window}"]`);
      await expect(current).not.toHaveAttribute('data-state', 'stale');
      await expect(current).toContainText('resets in');
      await expect(current.getByRole('meter', { name: `${name} window used`, exact: true })).toHaveAttribute('aria-valuenow', '20');
    }
    for (const window of ['gemini_7d', 'third_party_7d']) {
      const weekly = retained.locator(`[data-testid="usage-cell"][data-window="${window}"]`);
      await expect(weekly).not.toHaveAttribute('data-state', 'stale');
      await expect(weekly).toContainText('100%');
    }
    await expectNoHorizontalOverflow(page);
    const table = page.getByRole('list', { name: 'Upstream usage per window' }).locator('..');
    await table.screenshot({ path: testInfo.outputPath(`retained-provider-${viewport.width}.png`) });
  });
}
