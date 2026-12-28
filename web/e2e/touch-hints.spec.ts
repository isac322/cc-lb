import { ID, installFixtures, scenarios } from './codexCreditsFixture';
import { expect, type Locator, type Page, test } from './ui-sdk';

// A hint describes its row; it must never take the tap from it.
test.use({
  viewport: { width: 390, height: 844 },
  hasTouch: true,
  isMobile: true,
});

async function open(page: Page, path: string) {
  await installFixtures(page, scenarios[0]!.observations);
  // A rejected sign-in: every place that names this upstream explains it.
  await page.route('**/admin/v1/upstreams', async (route) => {
    if (route.request().method() !== 'GET') return route.abort();
    await route.fulfill({
      json: {
        upstreams: [{
          id: ID, name: 'Codex credit fixture', kind: 'openai_oauth', enabled: true,
          spec_revision: 1, base_url: 'https://api.openai.com', warmup_enabled: false,
          warmup_dialect_plugin: null,
          status: {
            last_apply_error: 'status_401', last_apply_at_unix_secs: null,
            last_warmup_at_unix_secs: null,
          },
        }],
      },
    });
  });
  await page.goto(path);
}

/** Puts a finger where people do: the middle of the target. */
async function tapMiddle(page: Page, target: Locator) {
  await expect(target).toContainText('Sign-in rejected');
  await target.scrollIntoViewIfNeeded();
  const box = (await target.boundingBox())!;
  await page.touchscreen.tap(box.x + box.width / 2, box.y + box.height / 2);
}

const openHints = (page: Page) =>
  page.locator('[data-slot="tooltip-content"][data-open]');
const detail = (page: Page) => page.locator('[data-detail-header]');

test('a tap on a faulty upstream opens it, also after coming back', async ({ page }) => {
  await open(page, '/upstreams');
  const row = page.locator(`[data-entity-id="${ID}"]`);
  await tapMiddle(page, row);
  await expect(page).toHaveURL(new RegExp(`selectedId=${ID}`));
  await expect(detail(page)).toBeVisible();

  await page.getByRole('button', { name: 'All upstreams' }).tap();
  await expect(detail(page)).toBeHidden();
  await expect(row).toBeFocused();
  await expect(openHints(page)).toHaveCount(0);
  await tapMiddle(page, row);
  await expect(detail(page)).toBeVisible();
});

test('a tap on a faulty row in Compare limits opens it', async ({ page }) => {
  await open(page, '/upstreams?compare=true');
  await tapMiddle(page, page.locator('main tr, main li').filter({ hasText: 'Codex credit fixture' }).last());
  await expect(page).toHaveURL(new RegExp(`selectedId=${ID}`));
});

test('on a provider page a tap opens the upstream, and help still answers', async ({ page }) => {
  await open(page, '/providers/openai');
  const help = page.locator('[data-slot="help-hint"]').first();
  await help.tap();
  await expect(openHints(page)).toBeVisible();
  await page.getByRole('link', { name: 'Codex credit fixture', exact: true }).tap();
  await expect(page).toHaveURL(new RegExp(`selectedId=${ID}`));
});

test('a keyboard still opens the hint of a row', async ({ page }) => {
  await open(page, '/upstreams');
  const row = page.locator(`[data-entity-id="${ID}"]`);
  await expect(row).toContainText('Sign-in rejected');
  for (let i = 0; i < 40 && !(await row.evaluate((el) => el === document.activeElement)); i += 1) {
    await page.keyboard.press('Tab');
  }
  await expect(openHints(page)).toContainText('rejected the saved sign-in');
});
