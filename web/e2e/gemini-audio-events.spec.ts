import type { RequestEvent } from '../src/lib/api';
import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { quietUpstreamState } from './fixtures/upstreamState';
import { expect, test } from './ui-sdk';

for (const width of [1440, 390]) {
  test(`Audio filter and drawer show Gemini audio at ${width}px`, async ({
    page,
  }, testInfo) => {
    await page.setViewportSize({ width, height: 1000 });
    const now = Math.floor(Date.now() / 1_000);
    // Token counts measured from gemini-3.8-live and gemini-3.8-flash.
    const live: RequestEvent = {
      event_id: 'gemini-live',
      request_id: 'gemini-live',
      ts: now - 10,
      ts_ms: (now - 10) * 1_000,
      source_kind: 'proxy',
      event_kind: 'gemini_generate_content',
      audio_activity: 'live',
      protocol: 'websocket',
      request_kind: 'live',
      model: 'gemini-3.8-live',
      upstream_name: 'vertex-global',
      status: 101,
      duration_ms: 12_400,
      upstream_ttfb_ms: 180,
      stream_first_output_ms: 4,
      first_meaningful_output_ms: 640,
      stream_last_chunk_ms: 12_100,
      stream_total_ms: 12_100,
      body_chunk_count: 84,
      input_tokens: 431,
      input_audio_tokens: 400,
      cache_read_input_tokens: 0,
      output_tokens: 209,
      output_audio_tokens: 104,
      cost_usd_micros: null,
    };
    const understanding: RequestEvent = {
      event_id: 'gemini-understanding',
      request_id: 'gemini-understanding',
      ts: now - 20,
      ts_ms: (now - 20) * 1_000,
      source_kind: 'proxy',
      event_kind: 'gemini_generate_content',
      audio_activity: 'understanding',
      protocol: 'http',
      model: 'gemini-3.8-flash',
      upstream_name: 'vertex-global',
      status: 200,
      duration_ms: 900,
      input_tokens: 110,
      input_audio_tokens: 107,
      output_tokens: 39,
      cost_usd_micros: 410,
      cost_input_micros: 120,
      cost_output_micros: 290,
    };
    const events = [live, understanding];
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
        if (url.pathname.endsWith('/recent')) {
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
          return json({ events: [], next_cursor: 2, exhausted: true });
        }
        if (url.pathname.endsWith('/stream')) {
          return route.fulfill({
            status: 200,
            contentType: 'text/event-stream',
            body: 'event: cursor\nid: 2\ndata: {}\n\n',
          });
        }
        return json(
          events.find(
            (event) => event.event_id === url.searchParams.get('id'),
          ) ?? {},
        );
      }
      if (url.pathname === '/admin/v1/upstreams') return json({ upstreams: [] });
      if (url.pathname === '/admin/v1/principals') {
        return json({ principals: [] });
      }
      if (url.pathname === '/admin/health') {
        return json({
          status: 'ok',
          version: 'test',
          git_sha: 'test',
          uptime_secs: 1,
        });
      }
      return json(quietUpstreamState(url.pathname) ?? {});
    });

    await page.goto('/logs?event_kind=audio');
    const requestRow = (id: string) =>
      page.locator(`tr[data-request-id="${id}"]`);
    // The time cell: other cells offer a filter button under the pointer.
    const openRow = (id: string) => requestRow(id).locator('td').first().click();
    await expect(requestRow('gemini-live')).toBeVisible();
    await expect(requestRow('gemini-understanding')).toBeVisible();
    for (const endpoint of ['recent', 'histogram', 'stream']) {
      await expect
        .poll(() =>
          requests.some(
            (url) =>
              url.pathname.endsWith(`/${endpoint}`) &&
              url.searchParams.get('event_kind') === 'audio',
          ),
        )
        .toBe(true);
    }

    await openRow('gemini-understanding');
    const drawer = page
      .getByRole('complementary', { name: 'Request details' })
      .or(page.getByRole('dialog'));
    const openGroup = (name: RegExp) =>
      drawer.getByRole('button', { name }).first().click();
    await openGroup(/^Client/);
    await openGroup(/^Tokens and cost/);
    await expect(drawer.getByText('Audio understanding')).toBeVisible();
    await expect(
      drawer.getByRole('row', { name: 'of which audio 107' }),
    ).toBeVisible();
    await expect(
      drawer.getByRole('row', { name: 'Input 110 74%' }),
    ).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(drawer).toHaveCount(0);

    await openRow('gemini-live');
    await openGroup(/^Client/);
    await openGroup(/^Tokens and cost/);
    await expect(drawer.getByText('Live conversation')).toBeVisible();
    await expect(drawer.getByText('List price unavailable')).toBeVisible();
    await expect(drawer.getByText('No cost', { exact: true })).toHaveCount(0);
    await expect(drawer.getByText('First response')).toBeVisible();
    // A turning chevron is wider than its box: measure the settled drawer.
    await drawer.evaluate((root) =>
      Promise.all(
        root.getAnimations({ subtree: true }).map(({ finished }) => finished),
      ),
    );
    const overflow = await drawer.evaluate((root) =>
      [root, ...root.querySelectorAll('table, section')].some(
        (element) => element.scrollWidth > element.clientWidth + 1,
      ),
    );
    expect(overflow).toBe(false);
    await drawer.getByText('of which audio').first().scrollIntoViewIfNeeded();
    await page.screenshot({
      path: testInfo.outputPath(`gemini-audio-${width}.png`),
    });
    await drawer.getByText('First response').scrollIntoViewIfNeeded();
    await page.screenshot({
      path: testInfo.outputPath(`gemini-audio-latency-${width}.png`),
    });
  });
}
