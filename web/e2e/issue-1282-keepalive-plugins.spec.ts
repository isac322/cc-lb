import { type FixtureState, installFixtures, principal, PRINCIPAL_ID } from './issue1282Fixture';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

async function expectNoHorizontalOverflow(page: Page) {
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
  ).toBe(true);
}

for (const { viewport, theme } of [
  { viewport: { width: 1440, height: 900 }, theme: 'dark' },
  { viewport: { width: 1440, height: 900 }, theme: 'light' },
  { viewport: { width: 390, height: 844 }, theme: 'dark' },
  { viewport: { width: 390, height: 844 }, theme: 'light' },
] as const) {
  test(`Cache keepalive settings show each cache's lead time without overflow at ${viewport.width}px in ${theme}`, async ({ page }, testInfo) => {
    await page.setViewportSize(viewport);
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await installFixtures(page, theme);
    await page.goto(`/principals?selectedId=${PRINCIPAL_ID}`);
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await page.getByTestId('cache-keepalive-card').getByRole('button', { name: 'Settings', exact: true }).click();

    const drawer = page.getByRole('dialog', { name: /Cache keepalive settings/i });
    await expect(drawer).toBeVisible();
    const sdk = uiSdkFor(page);
    await expect.poll(() => sdk.read({
      component: 'dialog',
      label: 'Cache keepalive settings',
      state: { open: true },
    })).toHaveLength(1);
    for (const [label, value] of [
      ['5- and 30-minute caches: renew before expiry', '45'],
      ['1-hour caches: renew before expiry', '400'],
    ]) {
      await expect(drawer.getByLabel(label, { exact: true })).toHaveValue(value);
      await expect(drawer.getByRole('combobox', { name: `${label}, unit` })).toHaveText('seconds');
    }
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: testInfo.outputPath(`keepalive-drawer-${viewport.width}-${theme}.png`) });
  });
}

const VIEWPORTS = [
  { width: 390, height: 844 },
  { width: 768, height: 1024 },
  { width: 1440, height: 900 },
];

for (const viewport of VIEWPORTS) {
  for (const theme of ['dark', 'light'] as const) {
    test(`Plugin errors recover and keep the last data at ${viewport.width}px in ${theme}`, async ({ page }, testInfo) => {
      const state: FixtureState = { registry: 'error', referencesFail: true };
      await page.setViewportSize(viewport);
      await page.emulateMedia({ reducedMotion: 'reduce' });
      await installFixtures(page, theme, state);
      await page.goto('/plugins');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      const screenshot = async (name: string) => {
        await expectNoHorizontalOverflow(page);
        await page.screenshot({ path: testInfo.outputPath(`${name}-${viewport.width}-${theme}.png`) });
      };
      const row = (name: string) => page.getByRole('row').filter({ hasText: name });

      // The app retries once before it settles on the error.
      const alert = page.getByRole('alert');
      await expect(alert).toContainText('Could not load the plugin library');
      await expect(page.getByText('No plugins yet')).toHaveCount(0);
      const retry = alert.getByRole('button', { name: 'Retry', exact: true });
      if (viewport.width < 1024) {
        expect((await retry.boundingBox())?.height).toBeGreaterThanOrEqual(44);
      }
      await screenshot('plugin-library-error');

      state.registry = 'populated';
      await retry.click();
      await expect(row('First plugin')).toBeVisible();
      await expect(row('Second plugin')).toBeVisible();
      await expect(alert).toHaveCount(0);
      // The uses cannot be read yet, but their number is known.
      await expect(row('First plugin')).toContainText('1 use');
      await screenshot('plugin-library-recovered');

      // Keep the singleton QueryClient alive. Advance only Date (not timers)
      // beyond staleTime, then reconnect to exercise its real refetch path.
      state.registry = 'error';
      const now = await page.evaluate(() => Date.now());
      await page.clock.setFixedTime(new Date(now + 10_001));
      await page.context().setOffline(true);
      await page.context().setOffline(false);
      const warning = page.getByRole('status').filter({ hasText: 'Could not refresh the plugin library' });
      await expect(warning).toContainText('This is the last list that loaded.');
      await expect(row('First plugin')).toBeVisible();
      await expect(row('Second plugin')).toBeVisible();
      await screenshot('plugin-library-stale');

      state.registry = 'populated';
      await warning.getByRole('button', { name: 'Retry', exact: true }).click();
      await expect(warning).toHaveCount(0);

      await row('First plugin').getByText('First plugin', { exact: true }).click();
      await expect(page.getByRole('heading', { name: 'First plugin', exact: true })).toBeVisible();
      await expect(alert).toContainText('Could not load where it is used');
      await expect(page.getByText('Not used anywhere.')).toHaveCount(0);
      await screenshot('plugin-uses-error');

      state.referencesFail = false;
      await alert.getByRole('button', { name: 'Retry', exact: true }).click();
      await expect(page.getByRole('link', { name: principal.name, exact: true })).toHaveAttribute('href', `/principals?selectedId=${PRINCIPAL_ID}`);
      await expect(alert).toHaveCount(0);
      await expectNoHorizontalOverflow(page);
    });
  }
}

test('An empty plugin library offers the upload, and its tabs keep their address', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installFixtures(page, 'dark');
  await page.goto('/plugins');
  await expect(page.getByText('No plugins yet')).toBeVisible();
  await expect(page.getByRole('alert')).toHaveCount(0);
  await page.getByRole('button', { name: 'Upload plugin' }).click();
  await expect(page.getByRole('dialog', { name: 'Upload plugin' })).toBeVisible();
  await page.keyboard.press('Escape');

  const sdk = uiSdkFor(page);
  const target = { component: 'document-tabs', label: 'Plugin views' };
  expect(await sdk.act({ target, action: 'setValue', args: ['defaults'] })).toEqual({ ok: true });
  await expect(page.getByRole('tab', { name: /^Defaults for new principals/ })).toHaveAttribute('aria-selected', 'true');
  await expect(page).toHaveURL(/tab=defaults/);
  await expect(page.getByRole('list', { name: "How a new principal's request finds its upstream" })).toBeVisible();
  expect(await sdk.act({ target, action: 'setValue', args: ['library'] })).toEqual({ ok: true });
  await expect(page.getByText('No plugins yet')).toBeVisible();
});
