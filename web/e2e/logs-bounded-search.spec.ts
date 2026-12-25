import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { quietUpstreamState } from './fixtures/upstreamState';
import { expect, test } from './ui-sdk';

const NEWEST_MS = 1_800_000_000_000;
const HOUR_MS = 3_600_000;

function event(index: number, tsMs: number) {
  return {
    event_id: `event-${index}`,
    request_id: `event-${index}`,
    event_kind: 'openai_responses',
    ts: Math.floor(tsMs / 1_000),
    ts_ms: tsMs,
    status: 200,
    error_code: null,
    model: 'gpt-5.6-luna',
    duration_ms: 1_200,
  };
}

for (const width of [390, 1440]) {
  test(`a sparse filter reports how far it searched at ${width}px`, async ({
    page,
  }, testInfo) => {
    const cursors: Array<string | null> = [];
    await page.setViewportSize({ width, height: 900 });
    await page.addInitScript(() => {
      window.localStorage.setItem('cc-lb-admin-token', 'mock-token');
      window.localStorage.setItem('cclb.locale', 'en-US');
      window.localStorage.setItem('cclb.timezone', 'UTC');
    });
    await page.route('**/admin/**', async (route) => {
      const url = new URL(route.request().url());
      const json = (body: unknown) =>
        route.fulfill({
          status: 200,
          contentType: 'application/json',
          body: JSON.stringify(body),
        });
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
          const until = url.searchParams.get('until_ts_ms');
          cursors.push(until);
          expect(url.searchParams.has('until_event_id')).toBe(false);
          const [events, searchedTo] =
            until === null
              ? [[], NEWEST_MS - 24 * HOUR_MS]
              : until === String(NEWEST_MS - 24 * HOUR_MS)
                ? [
                    [1, 2, 3].map((index) =>
                      event(index, NEWEST_MS - (30 + index) * HOUR_MS),
                    ),
                    NEWEST_MS - 72 * HOUR_MS,
                  ]
                : [[event(4, NEWEST_MS - 90 * HOUR_MS)], null];
          return json({
            events,
            observed: true,
            count: events.length,
            limit: Number(url.searchParams.get('limit')),
            cursor: 1,
            searched_to_ts_ms: searchedTo,
          });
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
          return json({
            status: 'ok',
            version: 'test',
            git_sha: 'test',
            uptime_secs: 1,
          });
        default:
          return json(quietUpstreamState(url.pathname) ?? {});
      }
    });

    await page.goto('/logs?model=gpt-5.6-luna&since_unix_secs=1&until_unix_secs=1800000000');
    const pagination = page.getByRole('navigation', { name: 'Log pagination' });
    const searchOlder = page.getByRole('button', { name: 'Search older' });
    await expect(
      page.getByText(/^No matches since/).locator('time'),
    ).toHaveAttribute('datetime', '2027-01-14T08:00:00.000Z');
    await expect(page.getByText('No matching requests')).toHaveCount(0);
    await page.screenshot({ path: testInfo.outputPath('empty.png') });

    await searchOlder.click();
    await expect(
      page.getByText(/^Searched back to/).locator('time'),
    ).toHaveAttribute('datetime', '2027-01-12T08:00:00.000Z');
    await expect(pagination).toContainText('of 3+');
    const overflow = await page.evaluate(
      () =>
        document.documentElement.scrollWidth -
        document.documentElement.clientWidth,
    );
    expect(overflow).toBeLessThanOrEqual(0);
    await page.screenshot({ path: testInfo.outputPath('partial.png') });

    await searchOlder.click();
    await expect(searchOlder).toHaveCount(0);
    await expect(pagination).toContainText('of 4');
    await expect(pagination).not.toContainText('+');
    await page.screenshot({ path: testInfo.outputPath('complete.png') });
    expect(cursors).toEqual([
      null,
      String(NEWEST_MS - 24 * HOUR_MS),
      String(NEWEST_MS - 72 * HOUR_MS),
    ]);
  });
}
