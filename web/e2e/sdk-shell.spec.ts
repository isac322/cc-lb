import { installFixtures, principal, upstream } from './issue1282Fixture';
import { expect, test, uiSdkFor } from './ui-sdk';

const themeChoices = ['Night', 'Day', 'Match system'] as const;
const paletteName = 'Command palette';
const openDialog = (label: string) => ({
  component: 'dialog',
  label,
  state: { open: true },
});

test('theme radio choices stay open, persist, and follow the OS only in Match system', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ colorScheme: 'dark' });
  await installFixtures(page, 'dark');
  await page.goto('/plugins');

  const sdk = uiSdkFor(page);
  const root = page.locator('html');
  const trigger = page.getByRole('button', { name: /^Theme:/, includeHidden: true });
  const menu = page.getByRole('menu').filter({
    has: page.getByRole('menuitemradio', { name: 'Match system', exact: true }),
  });
  const radio = (name: (typeof themeChoices)[number]) =>
    menu.getByRole('menuitemradio', { name, exact: true });
  const readOpenMenu = (label?: string) =>
    sdk.read({ component: 'menu', label, state: { open: true } });
  const expectChoice = async (choice: (typeof themeChoices)[number], label: string) => {
    await expect(menu).toBeVisible();
    await expect(trigger).toHaveAttribute('aria-expanded', 'true');
    await expect(menu.getByRole('menuitemradio')).toHaveText([...themeChoices]);
    for (const name of themeChoices) {
      await expect(radio(name)).toHaveAttribute('aria-checked', String(name === choice));
    }
    await expect.poll(() => readOpenMenu(label)).toHaveLength(1);
  };
  const expectTheme = async (stored: 'dark' | 'light' | 'system', effective: 'dark' | 'light') => {
    const label = `Theme: ${effective === 'dark' ? 'Night' : 'Day'}${stored === 'system' ? ' (matching system)' : ''}`;
    await expect(trigger).toHaveAttribute('aria-label', label);
    await expect(root).toHaveAttribute('data-theme', stored);
    await expect(root).toHaveCSS('color-scheme', effective);
    await expect.poll(() => page.evaluate(() => localStorage.getItem('cclb.theme'))).toBe(stored);
    return label;
  };

  await trigger.click();
  await expectChoice('Night', await expectTheme('dark', 'dark'));

  await radio('Day').click();
  await expectChoice('Day', await expectTheme('light', 'light'));
  await page.emulateMedia({ colorScheme: 'light' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await expectChoice('Day', await expectTheme('light', 'light'));

  await page.keyboard.press('Home');
  await expect(radio('Night')).toBeFocused();
  await expect(radio('Day')).toHaveAttribute('aria-checked', 'true');
  await page.keyboard.press('Enter');
  await expectChoice('Night', await expectTheme('dark', 'dark'));

  await page.keyboard.press('End');
  await expect(radio('Match system')).toBeFocused();
  await page.keyboard.press('Space');
  await expectChoice('Match system', await expectTheme('system', 'dark'));
  await page.emulateMedia({ colorScheme: 'light' });
  await expectChoice('Match system', await expectTheme('system', 'light'));
  await page.emulateMedia({ colorScheme: 'dark' });
  await expectChoice('Match system', await expectTheme('system', 'dark'));

  await page.keyboard.press('Escape');
  await expect(menu).toBeHidden();
  await expect(trigger).toHaveAttribute('aria-expanded', 'false');
  await expect(trigger).toBeFocused();
  await expect.poll(() => readOpenMenu()).toHaveLength(0);

  await page.emulateMedia({ colorScheme: 'light' });
  await page.reload();
  const persistedLabel = await expectTheme('system', 'light');
  const search = page.getByRole('button', { name: /^Search…/ });
  await expect(search).toBeVisible();
  const searchBox = await search.boundingBox();
  if (!searchBox) throw new Error('Search button has no hit target');
  await trigger.press('ArrowDown');
  await expectChoice('Match system', persistedLabel);

  // The modal menu consumes the outside press instead of opening Search.
  await page.mouse.click(searchBox.x + searchBox.width / 2, searchBox.y + searchBox.height / 2);
  await expect(menu).toBeHidden();
  await expect(page.getByRole('dialog', { name: paletteName })).toBeHidden();
  await expect.poll(() => readOpenMenu()).toHaveLength(0);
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
      name: viewport.width < 768 ? 'Open command palette' : /^Search…/,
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
    const expectResult = async (query: string, visibleLabel: string, selectedLabel = visibleLabel) => {
      await search.fill(query);
      await expect(options).toHaveCount(1);
      const result = options.filter({ hasText: visibleLabel });
      await expect(result).toBeInViewport({ ratio: 1 });
      await expect(result).toHaveAttribute('aria-selected', 'true');
      await expect.poll(() => sdk.read({
        component: 'command',
        label: paletteName,
        selectedLabel,
        state: { query },
      })).toHaveLength(1);
      return result;
    };

    await searchTrigger.focus();
    await page.keyboard.press('Control+k');
    await expectOpenPalette();
    if (viewport.width < 768) {
      await expect(palette).toHaveCSS('width', `${viewport.width}px`);
      await expect(palette).toHaveCSS('height', `${viewport.height}px`);
      await expect(palette.getByText('Esc to close')).toBeHidden();
    } else {
      await expect(palette).toHaveCSS('width', '576px');
      await expect(palette.getByText('Esc to close')).toBeVisible();
    }
    await expect(suggestions.getByRole('option', { name: 'Go to Overview', exact: true })).toBeVisible();
    await expectResult(upstream.name, upstream.name, `upstream-${upstream.name}`);
    await expectResult(principal.name, principal.name, `principal-${principal.name}`);
    const command = { component: 'command', label: paletteName };
    // An exact item label is resolved to its command ID by the SDK agent.
    expect(await sdk.act({ target: command, action: 'setQuery', args: ['go to plug'] })).toEqual({ ok: true });
    await expect(search).toHaveValue('go to plug');
    await expect(options).toHaveText(['Go to Plugins']);
    const changes = await sdk.changes();
    expect(changes).toContainEqual(expect.objectContaining({
      component: 'command', key: 'query', source: 'agent',
    }));
    // Change history crosses the browser boundary, including for text inputs.
    for (const change of changes) {
      expect(Object.keys(change).sort()).toEqual(['component', 'key', 'reason', 'ref', 'source']);
    }
    await expect(page).toHaveURL(/\/connect$/);
    await search.fill('zzzz-no-matching-command');
    await expect(palette.getByText('No matches found.', { exact: true })).toBeVisible();
    await expect(options).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expectClosedPalette();
    await expect(searchTrigger).toBeFocused();
    await expect(page).toHaveURL(/\/connect$/);

    await page.keyboard.press('Control+k');
    await expectOpenPalette();
    await expectResult('go to plugins', 'Go to Plugins');
    await page.keyboard.press('Enter');
    await expectClosedPalette();
    await expect(page).toHaveURL(/\/plugins$/);
    await expect(page.getByRole('heading', { name: 'Plugins', level: 1 })).toBeVisible();

    await searchTrigger.click();
    await expectOpenPalette();
    const upload = await expectResult('open plugin upload', 'Open plugin upload');
    await upload.click();
    await expectClosedPalette();
    const uploadDialog = page.getByRole('dialog', { name: 'Upload plugin', exact: true });
    await expect(uploadDialog.getByRole('button', { name: 'Choose .wasm file' })).toBeFocused();
    await expect.poll(() => sdk.read(openDialog('Upload plugin'))).toHaveLength(1);
    // Consuming the route action rerenders the page without closing the upload.
    await expect(page).toHaveURL(/\/plugins$/);
    await expect(uploadDialog).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(uploadDialog).toBeHidden();
    await expect.poll(() => sdk.read(openDialog('Upload plugin'))).toHaveLength(0);

    await searchTrigger.click();
    await expectOpenPalette();
    await expectResult('open plugin upload', 'Open plugin upload');
    await expectResult('filter error logs', 'Filter error logs');
    await page.keyboard.press('Enter');
    await expectClosedPalette();
    await expect(page).toHaveURL(/\/logs\?status=errors$/);
    await expect(page.getByRole('button', { name: 'Errors only', exact: true }))
      .toHaveAttribute('aria-pressed', 'true');
  });
}
