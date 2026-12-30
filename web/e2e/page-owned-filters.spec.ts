import type { Page } from '@playwright/test';
import { FLEET, installFixtures } from './overviewSharedQuotaColumnsFixture';
import { expect, test } from './ui-sdk';

/** The admin API queries a page sent, by path under `/admin/v1/`. */
function recordQueries(page: Page) {
  const sent: { path: string; query: URLSearchParams }[] = [];
  page.on('request', (request) => {
    const url = new URL(request.url());
    if (!url.pathname.startsWith('/admin/v1/')) return;
    sent.push({
      path: url.pathname.replace('/admin/v1/', ''),
      query: url.searchParams,
    });
  });
  return {
    forget: () => {
      sent.length = 0;
    },
    values: (path: string, param: string) =>
      sent
        .filter((one) => one.path === path)
        .map(({ query }) => query.get(param)),
  };
}

for (const width of [390, 1440]) {
  /** By path: a link's name also says what needs action there. */
  const openFromMenu = async (page: Page, path: string) => {
    const nav = page.getByRole('navigation', { name: 'Main' });
    const link = `a[href="${path}"]`;
    if (width < 1024 && path.startsWith('/providers/')) {
      await nav.getByRole('button', { name: /^More/ }).click();
      await page.getByRole('dialog').locator(link).click();
      return;
    }
    await nav.locator(link).click();
  };

  test(`the provider of Logs stays in Logs at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await installFixtures(page, { theme: 'dark' });
    const queries = recordQueries(page);
    await page.goto('/providers/anthropic');
    await page
      .locator('a[href="/logs?provider=anthropic"]')
      .filter({ hasText: 'Open in Logs' })
      .click();
    await expect(page).toHaveURL(/\/logs\?provider=anthropic$/);
    await expect
      .poll(() => queries.values('events/recent', 'providers'))
      .toContain('anthropic');
    await expect
      .poll(() => queries.values('events/histogram', 'providers'))
      .toContain('anthropic');

    for (const path of [
      '/',
      '/upstreams',
      '/principals',
      '/providers/openai',
    ]) {
      queries.forget();
      await openFromMenu(page, path);
      await expect.poll(() => new URL(page.url()).pathname).toBe(path);
      expect(new URL(page.url()).searchParams.has('provider'), path).toBe(
        false,
      );
      if (path === '/') {
        await expect
          .poll(() =>
            queries.values('subscription-quotas/pool-history', 'provider'),
          )
          .toContain('openai');
      }
      if (path === '/providers/openai') {
        await expect
          .poll(() => queries.values('dashboard/usage', 'providers'))
          .toContain('openai');
      }
      await page.goBack();
      await expect(page).toHaveURL(/\/logs\?provider=anthropic$/);
    }
  });
}

test('a Logs address shows the same filter to whoever opens it', async ({
  page,
}) => {
  await installFixtures(page, { theme: 'dark' });
  const queries = recordQueries(page);
  await page.goto('/logs?provider=openai&range=1h');
  for (const open of ['first', 'reload']) {
    if (open === 'reload') {
      queries.forget();
      await page.reload();
    }
    await expect(
      page.getByRole('button', { name: /Provider.*OpenAI/ }).first(),
      open,
    ).toBeVisible();
    await expect(page).toHaveURL(/\/logs\?provider=openai&range=1h$/);
    for (const path of ['events/recent', 'events/histogram']) {
      await expect.poll(() => queries.values(path, 'providers')).not.toEqual([]);
      expect(new Set(queries.values(path, 'providers')), path).toEqual(
        new Set(['openai']),
      );
    }
  }
});

test('Logs keeps its range, the other pages share theirs', async ({ page }) => {
  await installFixtures(page, { theme: 'dark' });
  await page.goto('/');
  await page.getByRole('radio', { name: '6h' }).click();
  await page.goto('/?range=24h');
  const nav = page.getByRole('navigation', { name: 'Main' });
  const chosen = page.getByRole('radio', { checked: true });
  await expect(chosen).toHaveText('24h');

  await nav.getByRole('link', { name: 'Logs', exact: true }).click();
  await expect(page.getByRole('radio', { name: '7d' })).toBeChecked();
  await page.getByRole('radio', { name: '1h' }).click();
  await expect(page).toHaveURL(/range=1h/);

  await nav.getByRole('link', { name: 'OpenAI', exact: true }).click();
  await expect(page).toHaveURL(/\/providers\/openai$/);
  await expect(chosen).toHaveText('24h');

  // The link did not replace the range this reader chose.
  const own = await page.evaluate(() => localStorage.getItem('cclb.timeRange'));
  expect(own).toBe('6h');
});

test('with one provider Logs also asks for refused requests to others', async ({
  page,
}) => {
  await installFixtures(page, {
    theme: 'dark',
    fleet: FLEET.filter(({ upstream }) => upstream.kind.startsWith('openai')),
  });
  const queries = recordQueries(page);
  await page.goto('/logs');
  // The one provider is known only once the upstreams have arrived.
  await page.waitForLoadState('networkidle');
  for (const path of ['events/recent', 'events/histogram']) {
    expect(new Set(queries.values(path, 'providers')), path).toEqual(
      new Set([null]),
    );
  }
});

test('a range linked to the list of upstreams reaches the next page', async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installFixtures(page, { theme: 'dark' });
  await page.goto('/upstreams?range=24h');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await expect(page).toHaveURL(/\/upstreams\?range=24h$/);
  await page
    .getByRole('navigation', { name: 'Main' })
    .locator('a[href="/"]')
    .click();
  await expect(page.getByRole('combobox', { name: 'Time range' })).toContainText(
    '24h',
  );
});

test('a range chosen here still follows a later choice in another tab', async ({
  context,
  page,
}) => {
  await installFixtures(page, { theme: 'dark' });
  await page.goto('/');
  await page.getByRole('radio', { name: '1h' }).click();
  await expect(page).toHaveURL(/range=1h/);

  const other = await context.newPage();
  await installFixtures(other, { theme: 'dark' });
  await other.goto('/');
  await other.getByRole('radio', { name: '6h' }).click();
  await expect(other).toHaveURL(/range=6h/);

  await page
    .getByRole('navigation', { name: 'Main' })
    .locator('a[href="/providers/openai"]')
    .click();
  await expect(page).toHaveURL(/\/providers\/openai$/);
  await expect(page.getByRole('radio', { checked: true })).toHaveText('6h');
});
