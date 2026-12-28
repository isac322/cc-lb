import {
  installFixtures,
  pageFits,
  RETAINED_FLEET,
} from './overviewSharedQuotaColumnsFixture';
import { expect, type Page, test } from './ui-sdk';

const limitsTable = (page: Page) =>
  page.getByRole('table', { name: 'Limits of each upstream' });

for (const [provider, windows] of [
  ['gemini', ['Gemini 5h', 'Gemini 7d', 'Claude·OSS 5h', 'Claude·OSS 7d']],
  ['anthropic', ['5h', '7d', '7d (Fable)']],
] as const) {
  test(`${provider} upstreams compare under their own limits`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await installFixtures(page, { theme: 'dark' });
    await page.goto(`/providers/${provider}`);
    const table = limitsTable(page);
    await expect(table).toBeVisible();
    const heads = await table.getByRole('columnheader').allInnerTexts();
    expect(heads.map((text) => text.trim()).slice(1, 1 + windows.length)).toEqual([...windows]);
    expect(await pageFits(page)).toBe(true);

    if (provider === 'anthropic') return;
    // A full week never stands in for the 5-hour limit Google withholds.
    const row = table.getByRole('row', { name: /Gemini weekly exhausted/ });
    const cells = row.getByRole('cell');
    await expect(cells.nth(1)).toHaveText('Not reported');
    await expect(cells.nth(2)).toContainText('100%');
    await expect(cells.nth(3)).toHaveText('No reading');
    await table.screenshot({ path: testInfo.outputPath('provider-gemini-placeholders-1440.png') });
  });
}

for (const width of [390, 1440]) {
  test(`limits an hour behind their group read as old at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: 900 });
    await installFixtures(page, { theme: 'dark', fleet: RETAINED_FLEET });
    await page.goto('/providers/gemini');
    const upstreams = page.locator('section', { has: page.getByRole('heading', { name: 'Upstreams' }) });
    const row = (name: string) =>
      upstreams.locator('tr, li').filter({ has: page.getByRole('link', { name, exact: true }) });
    // Both 5-hour limits of the lagging upstream, neither weekly one.
    await expect(row('Gemini retained 5h').getByText(/^Last read 1h ago$/)).toHaveCount(2);
    await expect(row('Gemini current control')).not.toContainText('Last read');
    expect(await pageFits(page)).toBe(true);
    await upstreams.screenshot({ path: testInfo.outputPath(`retained-provider-${width}.png`) });
  });
}
