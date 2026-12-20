import { installFixtures, principal, PRINCIPAL_ID, upstream } from './issue1282Fixture';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

const DRAWER_TITLE = 'Public OpenAI API compatibility';
const CONFIRM_TITLE = 'Reset OpenAI compatibility settings?';

async function openCompatibilityDrawer(page: Page) {
  await page.goto(`/principals?selectedId=${PRINCIPAL_ID}`);
  const opener = page.getByRole('button', { name: 'Edit overrides', exact: true });
  await opener.press('Enter');
  const drawer = page.getByRole('dialog', { name: DRAWER_TITLE, exact: true });
  await expect(drawer).toBeVisible();
  return { drawer, opener };
}

async function expectOpenLayers(page: Page, component: 'dialog' | 'select', count: number) {
  await expect.poll(async () => (
    await uiSdkFor(page).read({ component, state: { open: true } })
  ).length).toBe(count);
}

test.beforeEach(async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await installFixtures(page, 'dark');
  await page.route('**/admin/v1/principals', (route) => route.fulfill({
    json: { principals: [{ ...principal, openai_oauth_compat: { sampling: 'reject' } }] },
  }));
  await page.route('**/admin/v1/upstreams', (route) => route.fulfill({
    json: { upstreams: [{ ...upstream, kind: 'openai_oauth', name: 'OpenAI subscription' }] },
  }));
  await page.route('**/admin/v1/config/editor', (route) => route.fulfill({
    json: { effective_config: { openai_oauth_compat: { sampling: 'drop' } } },
  }));
});

test('a Select stays usable above its drawer on a short phone viewport', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 480 });
  const { drawer, opener } = await openCompatibilityDrawer(page);
  const select = drawer.getByRole('combobox', { name: 'Sampling controls', exact: true });
  const listbox = page.getByRole('listbox');
  const ignore = listbox.getByRole('option', { name: 'Ignore the unsupported option', exact: true });
  const save = drawer.getByRole('button', { name: 'Save changes', exact: true });
  await expect(select).toBeEnabled();
  await expect(save).toBeInViewport({ ratio: 1 });

  await select.press('Enter');
  await expectOpenLayers(page, 'select', 1);
  await expect(listbox).toBeInViewport({ ratio: 1 });
  await expect(ignore).toBeVisible();

  await page.keyboard.press('Escape');
  await expect(listbox).toBeHidden();
  await expectOpenLayers(page, 'select', 0);
  await expect(drawer).toBeVisible();
  await expect(select).toBeFocused();

  await select.click();
  await expect(listbox).toBeVisible();
  // Press the drawer's top-left edge, outside the anchored listbox.
  await page.mouse.click(8, 8);
  await expect(listbox).toBeHidden();
  await expect(drawer).toBeVisible();
  await expect(select).toHaveText('Reject the request');

  const sdk = uiSdkFor(page);
  const target = { component: 'select', label: 'Sampling controls' };
  const [control] = await sdk.read(target);
  expect(await sdk.act({ target, action: 'setOpen', args: [true] })).toEqual({ ok: true });
  await expect(listbox).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(listbox).toBeHidden();
  await expect(drawer).toBeVisible();
  const changes = (await sdk.changes()).filter(change =>
    change.ref === control.ref && change.key === 'open',
  );
  expect(changes.slice(-2).map(change => change.source)).toEqual(['agent', 'keyboard']);

  await select.click();
  await ignore.click();
  await expect(listbox).toBeHidden();
  await expect(select).toHaveText('Ignore the unsupported option');
  await expect(save).toBeEnabled();

  await page.keyboard.press('Escape');
  await expect(drawer).toBeHidden();
  await expectOpenLayers(page, 'dialog', 0);
  await expect(opener).toBeFocused();
});

test('the pending reset traps dismissal while its failure toast remains above both dialogs', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const response = Promise.withResolvers<void>();
  const errorMessage = 'Compatibility reset could not be completed';
  const resetSubmissions: unknown[] = [];
  await page.route(`**/admin/v1/principals/${PRINCIPAL_ID}`, async (route) => {
    const request = route.request();
    if (request.method() !== 'PATCH') return route.fallback();
    resetSubmissions.push(request.postDataJSON());
    await response.promise;
    await route.fulfill({ status: 500, json: { message: errorMessage } });
  });

  const { drawer, opener } = await openCompatibilityDrawer(page);
  const reset = drawer.getByRole('button', { name: 'Reset to defaults', exact: true });
  const confirm = page.getByRole('alertdialog', { name: CONFIRM_TITLE, exact: true });
  const cancel = confirm.getByRole('button', { name: 'Cancel', exact: true });
  const resetAll = confirm.getByRole('button', { name: 'Reset all', exact: true });

  await expect(reset).toBeEnabled();
  await reset.press('Enter');
  await expect(confirm).toBeVisible();
  await expectOpenLayers(page, 'dialog', 2);
  await expect(cancel).toBeFocused();
  await page.keyboard.press('Shift+Tab');
  await expect(resetAll).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(cancel).toBeFocused();

  try {
    await resetAll.click();
    await expect(resetAll).toHaveAttribute('aria-busy', 'true');
    await expect(cancel).toBeDisabled();
    await page.keyboard.press('Escape');
    await page.mouse.click(8, 8);
    await expect(confirm).toBeVisible();
    await expectOpenLayers(page, 'dialog', 2);
  } finally {
    response.resolve();
  }

  // The mutation cache and reset callback can both report the same failed PATCH.
  const frontToast = page
    .locator('[data-sonner-toast][data-front="true"][data-visible="true"][data-removed="false"]')
    .filter({ hasText: errorMessage });
  await expect(frontToast).toBeInViewport();
  // Keep this toast's identity when the next notification moves to the front.
  const displayedToast = await frontToast.elementHandle();
  // A normal pointer click proves the toast isn't just rendered behind a modal.
  await frontToast.getByRole('button', { name: 'Close toast', exact: true }).click();
  await displayedToast.waitForElementState('hidden');
  await expect(confirm).toBeVisible();

  await cancel.press('Escape');
  await expect(confirm).toBeHidden();
  await expectOpenLayers(page, 'dialog', 1);
  await expect(drawer).toBeVisible();
  await expect(reset).toBeFocused();
  await expect(drawer.getByRole('combobox', { name: 'Sampling controls', exact: true })).toHaveText('Reject the request');

  await page.keyboard.press('Escape');
  await expect(drawer).toBeHidden();
  await expect(opener).toBeFocused();
  expect(resetSubmissions, 'Reset must send exactly one PATCH').toEqual([{ openai_oauth_compat: null }]);
});
