import { installFixtures, principal, upstream } from './issue1282Fixture';
import { expect, test, uiSdkFor } from './ui-sdk';

const themeChoices = ['Night', 'Day', 'System'] as const;
const paletteName = 'Command palette';
const openDialog = (label: string) => ({
  component: 'dialog',
  label,
  state: { open: true },
});

test('theme choices apply at once, persist, and follow the OS only in System', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ colorScheme: 'dark' });
  await installFixtures(page, 'dark');
  await page.goto('/plugins');

  const root = page.locator('html');
  const account = page.getByRole('button', { name: /^Signed in as/ });
  const themes = page.getByRole('radiogroup', { name: 'Theme' });
  const radio = (name: (typeof themeChoices)[number]) =>
    themes.getByRole('radio', { name, exact: true });
  const expectTheme = async (
    choice: (typeof themeChoices)[number],
    stored: 'dark' | 'light' | 'system',
    effective: 'dark' | 'light',
  ) => {
    for (const name of themeChoices) {
      await expect(radio(name)).toHaveAttribute('aria-checked', String(name === choice));
    }
    await expect(root).toHaveAttribute('data-theme', stored);
    await expect(root).toHaveCSS('color-scheme', effective);
    await expect.poll(() => page.evaluate(() => localStorage.getItem('cclb.theme'))).toBe(stored);
  };

  await account.click();
  await expect(themes.getByRole('radio')).toHaveText([...themeChoices]);
  await expectTheme('Night', 'dark', 'dark');
  await radio('Day').click();
  await expectTheme('Day', 'light', 'light');
  // A fixed theme ignores the OS, and the menu stays open for another choice.
  await page.emulateMedia({ colorScheme: 'light' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await expectTheme('Day', 'light', 'light');

  await page.keyboard.press('Home');
  await expect(radio('Night')).toBeFocused();
  await expectTheme('Night', 'dark', 'dark');
  await page.keyboard.press('End');
  await expect(radio('System')).toBeFocused();
  await expectTheme('System', 'system', 'dark');
  await page.emulateMedia({ colorScheme: 'light' });
  await expectTheme('System', 'system', 'light');

  await page.keyboard.press('Escape');
  await expect(themes).toBeHidden();
  await expect(account).toBeFocused();

  await page.reload();
  await account.click();
  await expectTheme('System', 'system', 'light');
});

test('phone bar and More sheet reach every page and hand focus on', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installFixtures(page, 'dark');
  await page.goto('/logs');

  const bar = page.getByRole('navigation', { name: 'Main' });
  await expect(bar.getByRole('link')).toHaveText([/^Overview/, /^Upstreams/, /^Principals/, /^Logs/]);
  await expect(bar.getByRole('link', { name: 'Logs' })).toHaveAttribute('aria-current', 'page');

  const more = bar.getByRole('button', { name: /^More/ });
  const sheet = page.getByRole('dialog', { name: 'Navigation' });
  await more.click();
  await expect(sheet.getByRole('navigation', { name: 'All pages' }).getByRole('link')).toHaveText([
    /^Connect/, /^Overview/, /^Upstreams/, /^Principals/, /^Federation/, /^Logs/,
    /^Plugins/, /^Audit/, /^Console access/, /^Settings/,
  ]);
  await page.keyboard.press('Escape');
  await expect(sheet).toBeHidden();
  await expect(more).toBeFocused();

  await more.click();
  await sheet.getByRole('link', { name: 'Plugins' }).click();
  await expect(sheet).toBeHidden();
  await expect(page).toHaveURL(/\/plugins$/);
  await expect(page.getByRole('heading', { name: 'Plugins', level: 1 })).toBeFocused();
  await expect(more).toHaveAttribute('aria-current', 'true');
});

for (const viewport of [
  { width: 390, height: 844 },
  { width: 768, height: 900 },
  { width: 1440, height: 900 },
]) {
  test(`command palette filters and runs navigation and actions at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await installFixtures(page, 'dark', { registry: 'populated', referencesFail: false });
    await page.goto('/connect');

    const sdk = uiSdkFor(page);
    const palette = page.getByRole('dialog', { name: paletteName, exact: true });
    const search = palette.getByRole('combobox', { name: paletteName });
    const suggestions = palette.getByRole('listbox');
    const options = suggestions.getByRole('option');
    const searchTrigger = page.getByRole('button', {
      name: viewport.width < 1024 ? 'Open command palette' : /^Search or jump to/,
    });
    const expectOpenPalette = async () => {
      await expect(palette).toBeVisible();
      await expect(search).toBeFocused();
      await expect(search).toHaveValue('');
      await expect.poll(() => sdk.read(openDialog(paletteName))).toHaveLength(1);
    };
    const expectClosedPalette = async () => {
      await expect(palette).toBeHidden();
      await expect.poll(() => sdk.read(openDialog(paletteName))).toHaveLength(0);
    };
    const expectResult = async (query: string, visibleLabel: string) => {
      await search.fill(query);
      // The best match comes first and is what Enter runs.
      const result = options.first();
      await expect(result).toHaveText(new RegExp(`^${visibleLabel}`));
      await expect(result).toBeInViewport({ ratio: 1 });
      await expect(result).toHaveAttribute('aria-selected', 'true');
      await expect.poll(() => sdk.read({
        component: 'command',
        label: paletteName,
        selectedLabel: visibleLabel,
        state: { query },
      })).toHaveLength(1);
      return result;
    };

    await searchTrigger.focus();
    await page.keyboard.press('ControlOrMeta+k');
    await expectOpenPalette();
    if (viewport.width < 768) {
      await expect(palette).toHaveCSS('width', `${viewport.width}px`);
      await expect(palette).toHaveCSS('height', `${viewport.height}px`);
    } else {
      await expect(palette).toHaveCSS('width', '672px');
    }
    await expect(suggestions.getByRole('option', { name: 'Overview', exact: true })).toBeVisible();
    await expectResult(upstream.name, upstream.name);
    await expectResult(principal.name, principal.name);
    const command = { component: 'command', label: paletteName };
    // An exact item label is resolved to its command ID by the SDK agent.
    expect(await sdk.act({ target: command, action: 'setQuery', args: ['go to plug'] })).toEqual({ ok: true });
    await expect(search).toHaveValue('go to plug');
    await expect(options.first()).toHaveText('Plugins');
    const changes = await sdk.changes();
    expect(changes).toContainEqual(expect.objectContaining({
      component: 'command', key: 'query', source: 'agent',
    }));
    // Change history crosses the browser boundary, including for text inputs.
    for (const change of changes) {
      expect(Object.keys(change).sort()).toEqual(['component', 'key', 'reason', 'ref', 'source']);
    }
    await expect(page).toHaveURL(/\/connect\?tool=claude&auth=\w+/);
    await search.fill('zzzz-no-matching-command');
    await expect(palette.getByText('No matches found.', { exact: true })).toBeVisible();
    await expect(options).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expectClosedPalette();
    await expect(searchTrigger).toBeFocused();
    await expect(page).toHaveURL(/\/connect\?tool=claude&auth=\w+/);

    await page.keyboard.press('ControlOrMeta+k');
    await expectOpenPalette();
    await expectResult('go to plugins', 'Plugins');
    await page.keyboard.press('Enter');
    await expectClosedPalette();
    await expect(page).toHaveURL(/\/plugins$/);
    await expect(page.getByRole('heading', { name: 'Plugins', level: 1 })).toBeVisible();

    await searchTrigger.click();
    await expectOpenPalette();
    const upload = await expectResult('open plugin upload', 'Upload plugin');
    await upload.click();
    await expectClosedPalette();
    const uploadDialog = page.getByRole('dialog', { name: 'Upload plugin', exact: true });
    // The palette's own focus target must not pull focus back out of the dialog.
    await expect(uploadDialog.getByRole('heading', { name: 'Upload plugin' })).toBeFocused();
    await expect.poll(() => sdk.read(openDialog('Upload plugin'))).toHaveLength(1);
    // Consuming the route action rerenders the page without closing the upload.
    await expect(page).toHaveURL(/\/plugins$/);
    await expect(uploadDialog).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(uploadDialog).toBeHidden();
    await expect.poll(() => sdk.read(openDialog('Upload plugin'))).toHaveLength(0);

    await searchTrigger.click();
    await expectOpenPalette();
    await expectResult('open plugin upload', 'Upload plugin');
    await expectResult('failed requests', 'Show failed requests');
    await page.keyboard.press('Enter');
    await expectClosedPalette();
    await expect(page).toHaveURL(/\/logs\?status=errors$/);
    const errorsOnly = page.getByRole('button', { name: 'Errors only', exact: true });
    await expect(errorsOnly).toBeVisible();
    await expect(errorsOnly).toHaveAttribute('aria-pressed', 'true');
  });
}

for (const { system, userAgent, opens, ignored } of [
  {
    system: 'Windows',
    userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36',
    opens: 'Control+k',
    ignored: 'Meta+k',
  },
  {
    system: 'a Mac',
    userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36',
    opens: 'Meta+k',
    // In a text field this deletes to the end of the line.
    ignored: 'Control+k',
  },
]) {
  test.describe(`on ${system}`, () => {
    test.use({ userAgent });
    test(`${opens} opens the command palette and ${ignored} does not`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await installFixtures(page, 'dark', { registry: 'populated', referencesFail: false });
      await page.goto('/connect');
      await expect(page.getByRole('button', { name: /^Search or jump to/ })).toBeVisible();
      const palette = page.getByRole('dialog', { name: paletteName, exact: true });
      await page.keyboard.press(ignored);
      await page.keyboard.press(opens);
      // Had both keys counted, the second would have closed it again.
      await expect(palette).toBeVisible();
      await page.keyboard.press(opens);
      await expect(palette).toBeHidden();
    });
  });
}
