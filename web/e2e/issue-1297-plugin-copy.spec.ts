import { installFixtures } from './issue1282Fixture';
import { subscriptionPreference } from './issue1297Fixture';
import { expect, test } from './ui-sdk';

for (const width of [390, 768, 1440]) {
  test(`The built-in filter is explained in the library and on its page at ${width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize({ width, height: width === 390 ? 844 : 1024 });
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await installFixtures(page, 'dark');
    await page.route('**/admin/v1/plugins/registry', (route) => route.fulfill({ json: { entries: [subscriptionPreference] } }));

    const expectNoOverflow = async () =>
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);

    await page.goto('/plugins');
    const row = page.getByRole('row').filter({ hasText: subscriptionPreference.name });
    await expect(row).toContainText('API keys only when no subscription has quota left.');
    await expectNoOverflow();
    await page.screenshot({ path: testInfo.outputPath(`library-${width}.png`) });

    await row.getByText(subscriptionPreference.name, { exact: true }).click();
    await expect(page.getByRole('button', { name: 'Back to plugins' })).toBeVisible();
    const { metadata } = subscriptionPreference;
    for (const sentence of [metadata.purpose, metadata.keeps, metadata.drops, metadata.empty_behavior, ...metadata.examples]) {
      await expect(page.getByText(sentence, { exact: true })).toBeVisible();
    }
    await expectNoOverflow();
    await page.screenshot({ path: testInfo.outputPath(`plugin-${width}.png`), fullPage: true });
  });
}
