import { installFixtures, principal, PRINCIPAL_ID, upstream } from './issue1282Fixture';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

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

test('a Select stays usable above its dialog on a short phone viewport', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 480 });
  await page.goto('/upstreams');
  const opener = page.getByRole('button', { name: 'Add upstream', exact: true }).first();
  await opener.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Add upstream', exact: true });
  await dialog.getByRole('button', { name: 'Gemini' }).click();
  await dialog.getByRole('button', { name: /^Workload identity/ }).click();
  const select = dialog.getByRole('combobox', { name: 'Google API', exact: true });
  const listbox = page.getByRole('listbox');
  const direct = listbox.getByRole('option', { name: /^Gemini Direct API/ });
  await expect(select).toHaveText('Vertex AI (Cloud)');

  await select.press('Enter');
  await expectOpenLayers(page, 'select', 1);
  await expect(listbox).toBeInViewport({ ratio: 1 });
  await expect(direct).toBeVisible();

  await page.keyboard.press('Escape');
  await expect(listbox).toBeHidden();
  await expectOpenLayers(page, 'select', 0);
  await expect(dialog).toBeVisible();
  await expect(select).toBeFocused();

  await select.click();
  await expect(listbox).toBeVisible();
  // Press the window's top-left edge, outside the anchored listbox.
  await page.mouse.click(8, 8);
  await expect(listbox).toBeHidden();
  await expect(dialog).toBeVisible();
  await expect(select).toHaveText('Vertex AI (Cloud)');

  const sdk = uiSdkFor(page);
  const target = { component: 'select', label: 'Google API' };
  const [control] = await sdk.read(target);
  expect(await sdk.act({ target, action: 'setOpen', args: [true] })).toEqual({ ok: true });
  await expect(listbox).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(listbox).toBeHidden();
  await expect(dialog).toBeVisible();
  const changes = (await sdk.changes()).filter(change =>
    change.ref === control.ref && change.key === 'open',
  );
  expect(changes.slice(-2).map(change => change.source)).toEqual(['agent', 'keyboard']);

  await select.click();
  await direct.click();
  await expect(listbox).toBeHidden();
  await expect(select).toHaveText(/^Gemini Direct API/);

  await dialog.getByRole('button', { name: 'Close dialog', exact: true }).click();
  await expect(dialog).toBeHidden();
  await expectOpenLayers(page, 'dialog', 0);
  await expect(opener).toBeFocused();
});

test('a confirmation above a drawer traps focus and closes alone', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/principals?selectedId=${PRINCIPAL_ID}`);
  await page.getByRole('tab', { name: 'Routing', exact: true }).click();
  const opener = page.getByRole('button', { name: 'Open OpenAI compatibility', exact: true });
  await opener.press('Enter');
  const drawer = page.getByRole('dialog', { name: 'OpenAI compatibility', exact: true });
  await drawer.getByRole('button', { name: /^Chat, compact and audio/ }).click();
  await drawer.getByRole('button', { name: /^Edit .*transcription/i }).click();
  const enable = drawer.getByTestId('openai-oauth-compat-select-transcription')
    .getByRole('radio').last();
  await enable.click();

  const confirm = page.getByRole('alertdialog', { name: `Turn on audio transcription for ${principal.name}?` });
  await expect(confirm).toBeVisible();
  await expectOpenLayers(page, 'dialog', 2);
  await page.keyboard.press('Tab');
  await page.keyboard.press('Tab');
  await page.keyboard.press('Tab');
  await expect(confirm.locator(':focus')).toHaveCount(1);

  await page.keyboard.press('Escape');
  await expect(confirm).toBeHidden();
  await expectOpenLayers(page, 'dialog', 1);
  await expect(drawer).toBeVisible();
  await expect(enable).not.toBeChecked();
  await expect(drawer.locator(':focus')).toHaveCount(1);

  // Nothing was changed, so the drawer closes without asking.
  await drawer.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(drawer).toBeHidden();
  await expect(opener).toBeFocused();
});

test('a pending confirmation traps dismissal and its failure stays reachable', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const response = Promise.withResolvers<void>();
  const errorMessage = 'The model list could not be written';
  const submissions: string[] = [];
  await page.route(`**/admin/v1/principals/${PRINCIPAL_ID}**`, async (route) => {
    const request = route.request();
    if (request.method() === 'GET') return route.fallback();
    submissions.push(request.method());
    await response.promise;
    await route.fulfill({ status: 500, json: { message: errorMessage } });
  });

  await page.goto(`/principals?selectedId=${PRINCIPAL_ID}`);
  await page.getByRole('tab', { name: 'Policy', exact: true }).click();
  await page.getByRole('button', { name: 'Edit the models it can use', exact: true }).click();
  await page.getByRole('radio', { name: /^Any model/ }).click();
  const save = page.getByRole('button', { name: /^Save/ });
  await save.press('Enter');

  const confirm = page.getByRole('alertdialog', { name: `Let ${principal.name} use any model?` });
  const cancel = confirm.getByRole('button', { name: 'Cancel', exact: true });
  const allow = confirm.getByRole('button', { name: 'Allow any model', exact: true });
  await expect(cancel).toBeFocused();
  await page.keyboard.press('Shift+Tab');
  await expect(allow).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(cancel).toBeFocused();

  try {
    await allow.click();
    await expect(allow).toHaveAttribute('aria-busy', 'true');
    await expect(cancel).toBeDisabled();
    await page.keyboard.press('Escape');
    await page.mouse.click(8, 8);
    await expect(confirm).toBeVisible();
    await expectOpenLayers(page, 'dialog', 1);
  } finally {
    response.resolve();
  }

  await expect(confirm.getByText(errorMessage)).toBeInViewport();
  await cancel.click();
  await expect(confirm).toBeHidden();
  await expect(save).toBeFocused();
  await expect(page.getByRole('radio', { name: /^Any model/ })).toBeChecked();
  expect(submissions, 'one confirmation sends one write').toHaveLength(1);
});

test('a failure toast beside an open dialog is usable', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 900 });
  const dialogOpen = Promise.withResolvers<void>();
  let failing = true;
  await page.route('**/admin/v1/upstreams', async (route) => {
    await dialogOpen.promise;
    if (!failing) return route.fallback();
    await route.fulfill({ status: 500, json: { message: 'storage is down' } });
  });

  await page.goto('/plugins');
  await page.getByRole('button', { name: 'Upload plugin', exact: true }).first().click();
  const dialog = page.getByRole('dialog', { name: 'Upload plugin', exact: true });
  await expect(dialog).toBeVisible();

  // Upstreams are read behind the page, so only a toast tells about them.
  dialogOpen.resolve();
  const toast = page.locator('[data-sonner-toast]').filter({ hasText: 'Could not load upstreams' });
  await expect(toast).toBeInViewport({ ratio: 1 });

  // An ordinary pointer click: it fails if the backdrop covers the toast.
  failing = false;
  const reread = page.waitForResponse((response) =>
    new URL(response.url()).pathname === '/admin/v1/upstreams' && response.ok(),
  );
  await toast.getByRole('button', { name: 'Retry', exact: true }).click();
  await reread;
  await expect(toast).toBeHidden();
  await expect(dialog).toBeVisible();
});

test('a failure toast waits for the dialog it would cover', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 420 });
  const dialogOpen = Promise.withResolvers<void>();
  const failed = page.waitForResponse((response) =>
    new URL(response.url()).pathname === '/admin/v1/upstreams' && response.status() === 500,
  );
  await page.route('**/admin/v1/upstreams', async (route) => {
    await dialogOpen.promise;
    await route.fulfill({ status: 500, json: { message: 'storage is down' } });
  });

  await page.goto('/plugins');
  await page.getByRole('button', { name: 'Upload plugin', exact: true }).first().click();
  const dialog = page.getByRole('dialog', { name: 'Upload plugin', exact: true });
  await expect(dialog).toBeVisible();
  dialogOpen.resolve();
  await failed;
  // One retry follows the first failure before the read counts as failed.
  await page.waitForTimeout(2_500);
  const toast = page.locator('[data-sonner-toast]').filter({ hasText: 'Could not load upstreams' });
  await expect(toast).toHaveCount(0);

  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(toast).toBeInViewport({ ratio: 1 });
});
