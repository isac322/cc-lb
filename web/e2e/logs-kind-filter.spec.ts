import type { RequestEvent } from '../src/lib/api';
import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { quietUpstreamState } from './fixtures/upstreamState';
import { expect, test } from './ui-sdk';

test('every kind includes history, streamed, and resumed renewals without changing Messages', async ({
  page,
}) => {
  const now = Math.floor(Date.now() / 1_000);
  const event = (
    id: string,
    offset: number,
    renewal = false,
  ): RequestEvent => ({
    event_id: id,
    request_id: id,
    ts: now - 10 + offset,
    ts_ms: (now - 10 + offset) * 1_000,
    source_kind: renewal ? 'renewal' : 'proxy',
    event_kind: renewal ? null : 'messages',
    status: 200,
    duration_ms: 10,
  });
  const message = event('history-message', 0);
  const renewal = event('history-renewal', 1, true);
  const streamedRenewal = event('stream-renewal', 2, true);
  const resumedRenewal = event('delta-renewal', 3, true);
  const requests: URL[] = [];

  await page.addInitScript(() => {
    window.localStorage.setItem('cc-lb-admin-token', 'mock-token');
  });
  await page.route('**/admin/**', async (route) => {
    const url = new URL(route.request().url());
    const json = (body: unknown) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(body),
      });
    if (url.pathname === '/admin/v1/auth/session') {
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
    }
    if (url.pathname.startsWith('/admin/v1/events/')) {
      requests.push(url);
      if (url.searchParams.get('event_kind') === 'all') {
        return route.fulfill({
          status: 400,
          contentType: 'application/json',
          body: JSON.stringify({ error: 'invalid_event_kind' }),
        });
      }
      // Mirror the API's default renewal exclusion, not the selected UI label.
      const kind = url.searchParams.get('event_kind');
      const includeRenewals =
        url.searchParams.get('source_kind') === 'all' || kind === 'renewal';
      if (url.pathname.endsWith('/recent')) {
        const events = [renewal, message].filter((row) =>
          row.source_kind === 'renewal' ? includeRenewals : kind !== 'renewal',
        );
        return json({
          events,
          observed: true,
          count: events.length,
          limit: 50,
          cursor: 2,
        });
      }
      if (url.pathname.endsWith('/histogram')) {
        return json({ buckets: [], bucket_ms: 60_000, bucket_count: 0 });
      }
      if (url.pathname.endsWith('/delta')) {
        return json({
          events: includeRenewals ? [resumedRenewal] : [],
          next_cursor: 4,
          exhausted: true,
        });
      }
      if (url.pathname.endsWith('/stream')) {
        const update = {
          phase: 'final',
          payload: { event: streamedRenewal, cursor: 3 },
        };
        return route.fulfill({
          status: 200,
          contentType: 'text/event-stream',
          body: includeRenewals
            ? `id: 3\ndata: ${JSON.stringify(update)}\n\n`
            : 'event: cursor\nid: 2\ndata: {}\n\n',
        });
      }
    }
    if (url.pathname === '/admin/v1/upstreams') return json({ upstreams: [] });
    if (url.pathname === '/admin/v1/principals') return json({ principals: [] });
    if (url.pathname === '/admin/health') {
      return json({ status: 'ok', version: 'test', git_sha: 'test', uptime_secs: 1 });
    }
    return json(quietUpstreamState(url.pathname) ?? {});
  });

  const requestRow = (id: string) =>
    page.locator(`tr[data-request-id="${id}"]`);
  const chooseKind = async (name: string) => {
    const applied = page.getByRole('button', { name: /^Change filter Kind/ });
    if (await applied.isVisible()) {
      await applied.click();
    } else {
      await page.getByRole('combobox', { name: 'Filter requests' }).click();
      await page.getByRole('option', { name: /^Kind/ }).click();
    }
    await page.getByRole('option', { name, exact: true }).click();
  };

  await page.goto('/logs');
  await expect(requestRow('history-message')).toBeVisible();
  await expect(requestRow('history-renewal')).toHaveCount(0);

  await chooseKind('Everything');
  await expect(page).toHaveURL(/event_kind=all/);
  await expect(requestRow('history-renewal')).toBeVisible();
  await expect(requestRow('history-message')).toBeVisible();
  await expect(requestRow('stream-renewal')).toBeVisible();

  const live = page.getByRole('button', { name: 'Live updates', exact: true });
  await live.click();
  await expect(live).toHaveAttribute('aria-pressed', 'false');
  await live.click();
  await expect(requestRow('delta-renewal')).toBeVisible();

  for (const endpoint of ['recent', 'histogram', 'stream', 'delta']) {
    const allRequests = requests.filter(
      (url) =>
        url.pathname.endsWith(`/${endpoint}`) &&
        url.searchParams.get('source_kind') === 'all',
    );
    expect(
      allRequests.length,
      `${endpoint} preserves every kind`,
    ).toBeGreaterThan(0);
    expect(allRequests.every((url) => !url.searchParams.has('event_kind'))).toBe(
      true,
    );
  }
  expect(
    requests.some((url) => url.searchParams.get('event_kind') === 'all'),
  ).toBe(false);
  const delta = requests.find((url) => url.pathname.endsWith('/delta'));
  expect(delta?.searchParams.get('since_cursor')).toBe('3');

  await chooseKind('Renewals');
  await expect(page).toHaveURL(/event_kind=renewal/);
  await expect(requestRow('history-renewal')).toBeVisible();
  await expect(requestRow('history-message')).toHaveCount(0);

  await chooseKind('Messages');
  await expect(page).toHaveURL(/event_kind=messages/);
  await expect(requestRow('history-message')).toBeVisible();
  for (const renewal of ['history', 'stream', 'delta']) {
    await expect(requestRow(`${renewal}-renewal`)).toHaveCount(0);
  }

  await page.getByRole('button', { name: /^Remove filter Kind/ }).click();
  await expect(page).not.toHaveURL(/event_kind=/);
  await expect(requestRow('history-message')).toBeVisible();
  await expect(requestRow('history-renewal')).toHaveCount(0);
});
