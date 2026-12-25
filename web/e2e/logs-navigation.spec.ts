import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { quietUpstreamState } from './fixtures/upstreamState';
import { expect, type Page, test } from './ui-sdk';

const NEWEST = 1_800_000_000;
const EVENTS = Array.from({ length: 150 }, (_, index) => ({
  event_id: `event-${String(index).padStart(3, '0')}`,
  request_id: `request-${String(index).padStart(3, '0')}`,
  event_kind: 'messages',
  model: index % 2 ? 'claude-opus-5-5' : 'claude-sonnet-5-5',
  ts: NEWEST - index,
  ts_ms: (NEWEST - index) * 1000,
  status: index === 1 ? 500 : 200,
  error_code: null,
  duration_ms: 1200,
}));

async function openLogs(page: Page, search = '') {
  const failing = { on: false };
  await page.addInitScript(() => {
    window.localStorage.setItem('cc-lb-admin-token', 'mock-token');
  });
  await page.route('**/admin/**', async (route) => {
    const url = new URL(route.request().url());
    const json = (body: unknown) => route.fulfill({ json: body });
    switch (url.pathname) {
      case '/admin/v1/auth/session':
        return json({
          authority: 'e2e',
          subject: 'e2e-operator',
          kind: 'human',
          provider_id: 'static',
          email: null,
          display_name: 'E2E Operator',
          expires_at_unix_secs: null,
          auth_mode: 'static_token',
          ...ENROLLED_SESSION_POLICY,
        });
      case '/admin/v1/events/recent': {
        if (failing.on) {
          return route.fulfill({ status: 500, json: { error: 'database is locked' } });
        }
        const cursor = Number(url.searchParams.get('until_ts_ms'));
        const model = url.searchParams.get('model');
        const events = EVENTS.filter(
          (event) => (!cursor || event.ts_ms < cursor) && (!model || event.model === model),
        ).slice(0, Number(url.searchParams.get('limit')));
        return json({ events, observed: true, count: events.length, limit: 50 });
      }
      case '/admin/v1/events/histogram':
        return json({ buckets: [], bucket_ms: 60_000, bucket_count: 0 });
      case '/admin/v1/upstreams':
      case '/admin/v1/upstreams/limit-resets':
        return json({ upstreams: [] });
      case '/admin/v1/principals':
        return json({ principals: [] });
      case '/admin/v1/plugins/registry':
        return json({ entries: [] });
      case '/admin/health':
        return json({ status: 'ok', version: 'test', git_sha: 'test', uptime_secs: 1 });
      default:
        return json(quietUpstreamState(url.pathname) ?? {});
    }
  });
  await page.goto(`/logs${search}`);
  await expect(page.locator('[data-request-id]').first()).toBeVisible();
  return failing;
}

const scrolled = (page: Page) =>
  page.evaluate(() =>
    Math.round(document.querySelector('[data-console-pane]')!.scrollTop),
  );
const scrollRows = (page: Page, top: number) =>
  page.evaluate((to) => {
    document.querySelector('[data-console-pane]')!.scrollTop = to;
  }, top);

test('Back returns to the place in the list, from another page, range or filter', async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openLogs(page);
  const row = page.locator('[data-request-id="event-025"]');
  const detail = page.getByRole('dialog');
  const leave: Record<string, () => Promise<void>> = {
    'the next page': async () => {
      await page.getByRole('button', { name: 'Next page' }).click();
      await expect(page.locator('[data-request-id="event-060"]')).toBeAttached();
      await expect.poll(() => scrolled(page)).toBe(0);
    },
    'the minutes around a request': async () => {
      await row.locator('td').nth(3).click();
      await detail.getByRole('button', { name: 'Show 1 min before and after this request' }).click();
      await expect(page).toHaveURL(/since_unix_secs/);
    },
    'a filter from the detail': async () => {
      await row.locator('td').nth(3).click();
      await detail.getByRole('button', { name: 'Filter by claude-opus-5-5' }).click();
      await expect(page).toHaveURL(/model=/);
      await expect.poll(() => scrolled(page)).toBe(0);
    },
  };
  for (const [from, go] of Object.entries(leave)) {
    await scrollRows(page, 900);
    await go();
    await expect(detail).toHaveCount(0);
    await page.goBack();
    await expect(page).toHaveURL(/\/logs$/);
    await expect.poll(() => scrolled(page), { message: from }).toBe(900);
    await expect(row, from).toBeInViewport();
  }
});

test('a failed refresh is told once, beside the rows it kept', async ({ page }) => {
  const failing = await openLogs(page);
  failing.on = true;
  await page.getByRole('button', { name: 'More actions for logs' }).click();
  await page.getByRole('menuitem', { name: 'Refresh' }).click();
  const told = page.getByText(/^Could not (refresh|load)/);
  await expect(told.first()).toBeVisible();
  await page.waitForTimeout(500);
  await expect(told).toHaveCount(1);
  await expect(page.locator('[data-request-id]').first()).toBeVisible();
});

test('on a phone filters and a lost stream leave the controls in one row', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  for (const [search, says] of [
    ['', 'Filter'],
    ['?model=claude-opus-5-5', 'opus-5-5'],
    ['?model=claude-opus-5-5&status=2xx', 'Filter (2)'],
    // The Errors button beside it says the rest.
    ['?status=errors', 'Filter'],
  ] as const) {
    await page.unrouteAll();
    await openLogs(page, search);
    await expect(page.getByRole('button', { name: 'Live updates' })).toHaveText(/Reconnecting/);
    await expect(page.getByRole('button', { name: /^Filters?\b/ }).first()).toHaveText(says);
    const top = async (name: RegExp) =>
      (await page.getByRole('button', { name }).first().boundingBox())!.y;
    expect(await top(/^Filters?\b/), search).toBe(await top(/^More actions for logs/));
  }
});
