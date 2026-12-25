import {
  installFixtures,
  plugins,
  PRINCIPAL_ID,
  principal,
  upstream,
} from './issue1282Fixture';
import { expect, type Locator, type Page, test } from './ui-sdk';

/** Enough rows for the list to scroll. */
const UPSTREAMS = Array.from({ length: 60 }, (_, index) => ({
  ...upstream,
  id: `upstream-${index}`,
  name: `upstream-${String(index).padStart(2, '0')}`,
  kind: index % 2 ? 'openai_api_key' : 'anthropic_api_key',
}));

test.beforeEach(async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await installFixtures(page, 'dark', {
    registry: 'populated',
    referencesFail: false,
  });
  await page.route('**/admin/v1/upstreams', (route) =>
    route.fulfill({ json: { upstreams: UPSTREAMS } }),
  );
  await page.route('**/admin/v1/principals', (route) =>
    route.fulfill({ json: { principals: [principal] } }),
  );
});

/** The place in this tab's history. */
const place = (page: Page) =>
  page.evaluate(() => window.history.state.__TSR_index as number);

/** Opens `path` with another page before it in the history. */
async function openAfterAnother(page: Page, path: string) {
  await page.goto('/plugins');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await page.goto(path);
  return place(page);
}

async function opened(page: Page, trigger: Locator, base: number) {
  await expect(trigger).toHaveAttribute('aria-expanded', 'true');
  await expect.poll(() => place(page)).toBe(base + 1);
}

const filter = (page: Page) => page.getByTestId('upstream-filter-trigger');
const sort = (page: Page) => page.getByTestId('upstream-sort-trigger');

const MENUS: Record<string, (page: Page) => Locator> = {
  Filter: filter,
  Sort: sort,
  Help: (page) => page.getByRole('button', { name: 'Help', exact: true }),
  Account: (page) => page.getByRole('button', { name: /Signed in as/ }),
};

for (const [name, find] of Object.entries(MENUS)) {
  test(`Back closes only ${name}, and Forward does not reopen it`, async ({
    page,
  }) => {
    const base = await openAfterAnother(page, '/upstreams');
    const trigger = find(page);
    await trigger.click();
    await opened(page, trigger, base);
    await page.goBack();
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');
    await expect(trigger).toBeFocused();
    expect(await place(page)).toBe(base);

    await forwardAndBack(page);
    expect(await place(page)).toBe(base);
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');

    await page.goBack();
    await expect(page).toHaveURL(/\/plugins/);
  });

  test(`Escape and a press outside ${name} leave no entry behind`, async ({
    page,
  }) => {
    const base = await openAfterAnother(page, '/upstreams');
    const trigger = find(page);
    await trigger.press('Enter');
    await opened(page, trigger, base);
    await page.keyboard.press('Escape');
    await expect.poll(() => place(page)).toBe(base);
    await expect(trigger).toBeFocused();

    await trigger.click();
    await opened(page, trigger, base);
    await page.getByRole('heading', { level: 1 }).click();
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');
    await expect.poll(() => place(page)).toBe(base);
    await page.goBack();
    await expect(page).toHaveURL(/\/plugins/);
  });
}

test('choices survive Back, one popover after the other', async ({ page }) => {
  const base = await openAfterAnother(page, '/upstreams');
  await filter(page).click();
  await opened(page, filter(page), base);
  const choices = page.getByTestId('upstream-filter-popover');
  await choices.getByRole('radio', { name: /^API key/ }).click();
  await expect(page).toHaveURL(/auth=api_key/);
  // One press closes this one and opens the next, on the same entry.
  await sort(page).click();
  await opened(page, sort(page), base);
  await page.goBack();
  await expect(sort(page)).toHaveAttribute('aria-expanded', 'false');
  await expect(page).toHaveURL(/auth=api_key/);
  await expect.poll(() => place(page)).toBe(base);

  // The other way round: the second one takes the entry and is chosen in.
  await sort(page).click();
  await opened(page, sort(page), base);
  await filter(page).click();
  await opened(page, filter(page), base);
  await choices.getByRole('radio', { name: 'Any status' }).press('ArrowDown');
  await expect(page).toHaveURL(/status=attention/);
  await page.goBack();
  await expect(filter(page)).toHaveAttribute('aria-expanded', 'false');
  await expect(page).toHaveURL(/status=attention/);
  await expect.poll(() => place(page)).toBe(base);

  await sort(page).click();
  await opened(page, sort(page), base);
  await page
    .getByTestId('upstream-sort-popover')
    .getByRole('radio', { checked: false })
    .first()
    .click();
  await expect(sort(page)).toHaveAttribute('aria-expanded', 'false');
  await expect.poll(() => place(page)).toBe(base);
  await expect(page).toHaveURL(/auth=api_key/);
  await expect(page).toHaveURL(/sort=/i);
  await page.goBack();
  await expect(page).toHaveURL(/\/plugins/);
});

/** Goes forward, which must end where it began: over the closed popover. */
const forwardAndBack = (page: Page) =>
  page.evaluate(
    () =>
      new Promise<void>((resolve) => {
        let moves = 0;
        window.addEventListener('popstate', () => {
          moves += 1;
          if (moves === 2) resolve();
        });
        window.history.forward();
      }),
  );

test('a choice leaves no second entry of the page, for Forward or a reload', async ({ page }) => {
  const base = await openAfterAnother(page, '/upstreams');
  const pick = async (name: RegExp) => {
    await filter(page).click();
    await opened(page, filter(page), base);
    await page.getByTestId('upstream-filter-popover').getByRole('radio', { name }).click();
  };
  await pick(/^API key/);
  await expect(page).toHaveURL(/auth=api_key/);
  await page.goBack();
  await expect(filter(page)).toHaveAttribute('aria-expanded', 'false');
  await expect(page).toHaveURL(/auth=api_key/);
  await forwardAndBack(page);
  expect(await place(page)).toBe(base);
  await expect(page).toHaveURL(/auth=api_key/);

  await pick(/^Subscription/);
  await expect(page).toHaveURL(/auth=oauth/);
  await page.reload();
  await expect.poll(() => place(page)).toBe(base);
  await expect(page).toHaveURL(/auth=oauth/);
  await page.goBack();
  await expect(page).toHaveURL(/\/plugins/);
});

test('a page scrolled under a popover stays there when it closes', async ({
  page,
}) => {
  const base = await openAfterAnother(page, '/upstreams');
  const row = page.getByRole('link', { name: /upstream-/ }).first();
  const top = async () => Math.round((await row.boundingBox())?.y ?? 0);
  await row.hover();
  await page.mouse.wheel(0, 300);
  await expect.poll(top).toBeLessThan(0);
  const before = await top();
  await sort(page).click();
  await opened(page, sort(page), base);
  await page.mouse.move(400, 500);
  await page.mouse.wheel(0, 400);
  await expect.poll(top).toBeLessThan(before);
  const scrolled = await top();
  await page.keyboard.press('Escape');
  await expect.poll(() => place(page)).toBe(base);
  await expect(sort(page)).toBeFocused();
  expect(await top()).toBe(scrolled);
});

test('Back closes the calendar, then the range, then leaves', async ({
  page,
}) => {
  const base = await openAfterAnother(page, '/logs');
  const custom = page.getByRole('button', { name: 'Custom time range' });
  await custom.click();
  await opened(page, custom, base);
  await page.getByRole('button', { name: 'From calendar' }).click();
  await expect(page.getByRole('grid')).toBeVisible();
  await expect.poll(() => place(page)).toBe(base + 2);
  await page.goBack();
  await expect(page.getByRole('grid')).toHaveCount(0);
  await expect(custom).toHaveAttribute('aria-expanded', 'true');
  await page.goBack();
  await expect(custom).toHaveAttribute('aria-expanded', 'false');
  await expect(custom).toBeFocused();
  await page.goBack();
  await expect(page).toHaveURL(/\/plugins/);
});

test('Back in a drawer closes its popover first', async ({ page }) => {
  await openAfterAnother(page, `/principals?selectedId=${PRINCIPAL_ID}`);
  await page.getByRole('tab', { name: 'Routing', exact: true }).click();
  const base = await place(page);
  await page.getByRole('button', { name: 'Open how it picks an upstream' }).click();
  const drawer = page.getByRole('dialog');
  await expect(drawer).toBeVisible();
  await expect.poll(() => place(page)).toBe(base + 1);
  const add = drawer.getByRole('button', { name: 'Add a filter' });
  await add.click();
  await opened(page, add, base + 1);
  await page.goBack();
  await expect(add).toHaveAttribute('aria-expanded', 'false');
  await expect(drawer).toBeVisible();
  await page.goBack();
  await expect(drawer).toHaveCount(0);
  await expect.poll(() => place(page)).toBe(base);
});

test('a link in the menu takes the place of its entry', async ({ page }) => {
  const base = await openAfterAnother(page, '/upstreams');
  const trigger = MENUS.Account!(page);
  await trigger.click();
  await opened(page, trigger, base);
  await page.getByRole('link', { name: /Dates and times/ }).click();
  await expect(page).toHaveURL(/\/settings/);
  expect(await place(page)).toBe(base + 1);
  await page.goBack();
  await expect(page).toHaveURL(/\/upstreams/);
  await expect(trigger).toHaveAttribute('aria-expanded', 'false');
  await page.goBack();
  await expect(page).toHaveURL(/\/plugins/);
});

test.describe('on a phone', () => {
  test.use({
    viewport: { width: 390, height: 844 },
    hasTouch: true,
    isMobile: true,
  });

  test('Back closes a popover that a tap opened', async ({ page }) => {
    const base = await openAfterAnother(page, '/upstreams');
    await filter(page).tap();
    await opened(page, filter(page), base);
    await page
      .getByTestId('upstream-filter-popover')
      .getByRole('radio', { name: /^API key/ })
      .tap();
    await page.goBack();
    await expect(filter(page)).toHaveAttribute('aria-expanded', 'false');
    await expect(page).toHaveURL(/\/upstreams\?.*auth=api_key/);
    await expect.poll(() => place(page)).toBe(base);
  });
});

test('a link in the menu asks about unsaved work first', async ({ page }) => {
  const base = await openAfterAnother(
    page,
    `/principals?selectedId=${PRINCIPAL_ID}&view=policy`,
  );
  await page.getByRole('button', { name: 'Edit the models it can use' }).click();
  await page.getByRole('radio', { name: /^Any model/ }).click();
  const trigger = MENUS.Account!(page);
  const ask = page.getByRole('alertdialog');
  const follow = async () => {
    await trigger.click();
    await opened(page, trigger, base);
    await page.getByRole('link', { name: /Dates and times/ }).click();
    await expect(ask).toBeVisible();
  };
  await follow();
  await page.goBack();
  await expect(ask).toHaveCount(0);
  await expect(page).toHaveURL(/\/principals/);
  await expect.poll(() => place(page)).toBe(base);

  await follow();
  await ask.getByRole('button', { name: /leave|discard/i }).click();
  await expect(page).toHaveURL(/\/settings/);
  await page.goBack();
  await expect(page).toHaveURL(/\/principals/);
  await page.goBack();
  await expect(page).toHaveURL(/\/plugins/);
});

const more = (page: Page) =>
  page.getByRole('button', { name: `More actions for ${principal.name}` });

test.describe('menus', () => {
  test('Back, Escape and a press outside close only the menu of an object', async ({
    page,
  }) => {
    const base = await openAfterAnother(page, `/principals?selectedId=${PRINCIPAL_ID}`);
    const close = [
      () => page.goBack(),
      () => page.keyboard.press('Escape'),
      () => page.getByRole('heading', { level: 1 }).click({ force: true }),
    ];
    for (const way of close) {
      await more(page).click();
      await opened(page, more(page), base);
      await way();
      await expect(more(page)).toHaveAttribute('aria-expanded', 'false');
      await expect.poll(() => place(page)).toBe(base);
      await expect(page).toHaveURL(/\/principals/);
    }
    await page.goBack();
    await expect(page).toHaveURL(/\/plugins/);
  });

  test('a dialog from a menu closes with one Back, a link leaves with one entry', async ({
    page,
  }) => {
    const base = await openAfterAnother(page, `/principals?selectedId=${PRINCIPAL_ID}`);
    await more(page).click();
    await opened(page, more(page), base);
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    const dialog = page.getByRole('alertdialog');
    await expect(dialog).toBeVisible();
    await expect.poll(() => place(page)).toBe(base + 1);
    await page.goBack();
    await expect(dialog).toHaveCount(0);
    await expect.poll(() => place(page)).toBe(base);

    await more(page).click();
    await opened(page, more(page), base);
    await page.getByRole('menuitem', { name: 'Open in Logs' }).click();
    await expect(page).toHaveURL(/\/logs/);
    expect(await place(page)).toBe(base + 1);
    await page.goBack();
    await expect(page).toHaveURL(/\/principals/);
    await expect(more(page)).toHaveAttribute('aria-expanded', 'false');
    await page.goBack();
    await expect(page).toHaveURL(/\/plugins/);
  });

  test('Back closes only the menu of upstreams on a plugin', async ({ page }) => {
    await page.route('**/admin/v1/plugins/registry', (route) =>
      route.fulfill({
        json: {
          entries: [{ ...plugins[0], supported_slots: ['router', 'shape'], hook_metadata: { shape_openai: {} } }],
        },
      }),
    );
    await page.route('**/admin/v1/upstreams', (route) =>
      route.fulfill({ json: { upstreams: [{ ...upstream, kind: 'openai_oauth' }] } }),
    );
    await page.goto('/logs');
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
    await page.goto('/plugins?plugin=plugin-1');
    const trigger = page.getByRole('button', { name: 'Choose an upstream' });
    await expect(trigger).toBeVisible();
    const base = await place(page);
    await trigger.click();
    await opened(page, trigger, base);
    await page.goBack();
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');
    await expect(page).toHaveURL(/\/plugins/);
    await expect.poll(() => place(page)).toBe(base);
  });
});

test.describe('selects', () => {
  test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });

  const range = (page: Page) => page.getByRole('combobox', { name: 'Time range' });

  test('Back closes only the list, and a choice stays in the address', async ({ page }) => {
    const base = await openAfterAnother(page, '/logs');
    await range(page).tap();
    await opened(page, range(page), base);
    await page.goBack();
    await expect(page.getByRole('listbox')).toHaveCount(0);
    await expect(range(page)).toBeFocused();
    await expect(page).toHaveURL(/\/logs$/);
    expect(await place(page)).toBe(base);

    for (const preset of ['1h', '6h']) {
      await range(page).tap();
      await opened(page, range(page), base);
      await page.getByRole('option', { name: preset, exact: true }).tap();
      await expect(page.getByRole('listbox')).toHaveCount(0);
      await expect.poll(() => place(page)).toBe(base);
      await expect(range(page)).toHaveText(preset);
      await expect(page).toHaveURL(new RegExp(`range=${preset}`));
    }
    // Opened again and left by Back, the last choice still stands.
    await range(page).tap();
    await opened(page, range(page), base);
    await page.goBack();
    await expect(page).toHaveURL(/range=6h/);
    await page.goBack();
    await expect(page).toHaveURL(/\/plugins/);
  });

  test('a choice that opens a dialog hands its entry on', async ({ page }) => {
    const base = await openAfterAnother(page, '/logs');
    await range(page).tap();
    await opened(page, range(page), base);
    await page.getByRole('option', { name: 'Custom', exact: true }).tap();
    const dialog = page.getByRole('dialog', { name: 'Custom time range' });
    await expect(dialog).toBeVisible();
    await page.goBack();
    await expect(dialog).toHaveCount(0);
    await expect.poll(() => place(page)).toBe(base);
    await page.goBack();
    await expect(page).toHaveURL(/\/plugins/);
  });

  test('Back in a dialog closes the list of its select first', async ({ page }) => {
    await openAfterAnother(page, '/upstreams');
    await page.getByRole('button', { name: 'Add upstream' }).first().tap();
    const dialog = page.getByRole('dialog', { name: 'Add upstream', exact: true });
    await dialog.getByRole('button', { name: 'Gemini' }).tap();
    await dialog.getByRole('button', { name: /^Workload identity/ }).tap();
    const select = dialog.getByRole('combobox', { name: 'Google API', exact: true });
    await expect(select).toBeVisible();
    const base = await place(page);
    await select.tap();
    await opened(page, select, base);
    await page.goBack();
    await expect(page.getByRole('listbox')).toHaveCount(0);
    await expect(select).toBeVisible();
    await expect.poll(() => place(page)).toBe(base);
  });
});

test.describe('on Android', () => {
  test.use({
    userAgent:
      'Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36',
  });

  // There the SDK answers the back gesture itself, through a CloseWatcher that
  // Escape triggers here. The history must not be left twice.
  for (const [name, path, find] of [
    ['popover', '/upstreams', filter],
    ['menu', `/principals?selectedId=${PRINCIPAL_ID}`, more],
  ] as const) {
    test(`a ${name} that the browser closes takes its entry along, once`, async ({ page }) => {
      const base = await openAfterAnother(page, path);
      const trigger = find(page);
      for (const way of [() => page.keyboard.press('Escape'), () => page.goBack()]) {
        await trigger.click();
        await opened(page, trigger, base);
        await way();
        await expect(trigger).toHaveAttribute('aria-expanded', 'false');
        await expect.poll(() => place(page)).toBe(base);
      }
      await page.goBack();
      await expect(page).toHaveURL(/\/plugins/);
    });
  }
});
