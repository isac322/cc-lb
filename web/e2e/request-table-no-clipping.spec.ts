import { REQUEST_ERROR_CODES } from '../src/lib/requestErrorCodes';
import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { expect, type Page, test } from './ui-sdk';
import { catalogWithoutWif } from './upstreamCatalog';

const NOW_SEC = 1_794_683_225;

const PARTIAL_EVENT = {
  event_id: 'evt-partial',
  request_id: 'evt-partial',
  principal_id: 'p-1',
  upstream_id: 'u-1',
  upstream_name: 'runbear0001-max',
  event_kind: 'messages',
  model: 'claude-sonnet-5',
  status: 0,
  duration_ms: 0,
  input_tokens: 400,
  cache_read_input_tokens: 15_000,
  output_tokens: 17,
  cost_usd_micros: 4_000,
  cost_input_micros: 1_200,
  cost_cache_read_micros: 1_500,
  cost_output_micros: 1_300,
  ts: NOW_SEC - 1,
  ts_ms: (NOW_SEC - 1) * 1000,
  source_kind: 'proxy',
  request_kind: 'unknown',
};

/** Every way a request can fail, one row each, as the longest status. */
const FAILURES = [
  ...REQUEST_ERROR_CODES.map((error_code) => ({ status: 503, error_code })),
  ...[401, 403, 429].map((status) => ({ status, error_code: 'limit_rejected' })),
  ...[400, 401, 403, 404, 429, 500, 529].map((status) => ({
    status,
    error_code: status < 500 ? 'upstream_4xx' : 'upstream_5xx',
  })),
  {
    status: 101,
    error_code: 'upstream_stream_error',
    upstream_error_type: 'authentication_error',
  },
  {
    status: 200,
    error_code: 'upstream_stream_error',
    upstream_error_type: 'invalid_request_error',
  },
  { status: 200, error_code: 'upstream_stream_error' },
].map((failure, index) => ({
  ...failure,
  event_id: `evt-fail-${index}`,
  request_id: `evt-fail-${index}`,
  principal_id: 'p-1',
  upstream_id: 'u-1',
  upstream_name: 'runbear0001-max',
  event_kind: 'messages',
  model: 'claude-sonnet-5-5',
  duration_ms: 300,
  input_tokens: 1000,
  output_tokens: 5,
  cost_usd_micros: 1000,
  cost_input_micros: 1000,
  ts: NOW_SEC - 10 - index,
  ts_ms: (NOW_SEC - 10 - index) * 1000,
  source_kind: 'proxy',
  request_kind: 'main',
}));

const FINAL_EVENTS = [
  {
    event_id: 'evt-review',
    request_id: 'evt-review',
    principal_id: 'p-1',
    upstream_id: 'u-1',
    upstream_name: 'runbear0001-max',
    event_kind: 'messages',
    model: 'claude-sonnet-5',
    service_tier: 'priority',
    status: 200,
    duration_ms: 2400,
    input_tokens: 8800,
    output_tokens: 8,
    cost_usd_micros: 22_100,
    cost_input_micros: 20_000,
    cost_output_micros: 2100,
    ts: NOW_SEC - 3,
    ts_ms: (NOW_SEC - 3) * 1000,
    source_kind: 'proxy',
    request_kind: 'review',
    thread_id: 'sess-abcdef123456',
  },
  {
    event_id: 'evt-ultrafast',
    request_id: 'evt-ultrafast',
    principal_id: 'p-1',
    upstream_id: 'u-2',
    upstream_name: 'dashboard-openai',
    event_kind: 'openai_responses',
    model: 'gpt-6.1',
    service_tier: 'ultrafast',
    status: 200,
    duration_ms: 1900,
    input_tokens: 300,
    cache_read_input_tokens: 14_800,
    output_tokens: 76,
    cost_usd_micros: 4200,
    cost_input_micros: 1000,
    cost_cache_read_micros: 2000,
    cost_output_micros: 1200,
    ts: NOW_SEC - 4,
    ts_ms: (NOW_SEC - 4) * 1000,
    source_kind: 'proxy',
    request_kind: 'main',
    thread_id: 'sess-xyz9876',
  },
  {
    event_id: 'evt-gemini',
    request_id: 'evt-gemini',
    principal_id: 'p-1',
    upstream_id: 'u-3',
    upstream_name: 'dashboard-gemini',
    event_kind: 'gemini_generate_content',
    model: 'gemini-3.5-flash',
    thinking_level: 'high',
    service_tier: 'flex',
    status: 200,
    duration_ms: 1600,
    input_tokens: 500,
    cache_read_input_tokens: 14_400,
    output_tokens: 105,
    cost_usd_micros: 38_000,
    cost_input_micros: 20_000,
    cost_cache_read_micros: 8000,
    cost_output_micros: 10_000,
    ts: NOW_SEC - 5,
    ts_ms: (NOW_SEC - 5) * 1000,
    source_kind: 'proxy',
    request_kind: 'main',
  },
  ...FAILURES,
  ...Array.from({ length: 30 }, (_, index) => ({
    event_id: `evt-fill-${index}`,
    request_id: `evt-fill-${index}`,
    principal_id: 'p-1',
    upstream_id: 'u-1',
    upstream_name: 'runbear0001-max',
    event_kind: 'messages',
    model: 'claude-sonnet-5-5',
    status: 200,
    duration_ms: 2100 + index * 100,
    input_tokens: 1000,
    cache_read_input_tokens: 54_000,
    output_tokens: 235 + index,
    cost_usd_micros: 14_100 + index * 100,
    cost_input_micros: 5000,
    cost_cache_read_micros: 5000,
    cost_output_micros: 4100 + index * 100,
    ts: NOW_SEC - 60 - index * 10,
    ts_ms: (NOW_SEC - 60 - index * 10) * 1000,
    source_kind: 'proxy',
    request_kind: 'main',
  })),
];

const UPSTREAMS = [
  {
    id: 'u-1',
    name: 'runbear0001-max',
    kind: 'anthropic_oauth',
    enabled: true,
    spec_revision: 1,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  },
  {
    id: 'u-2',
    name: 'dashboard-openai',
    kind: 'openai_oauth',
    enabled: true,
    spec_revision: 1,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  },
  {
    id: 'u-3',
    name: 'dashboard-gemini',
    kind: 'gemini_oauth',
    enabled: true,
    spec_revision: 1,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  },
];

const PRINCIPALS = [
  {
    id: 'p-1',
    name: 'QA Principal',
    kind: 'machine',
    enabled: true,
    revision: 1,
    allowed_models: ['claude-sonnet-5'],
    allowed_upstreams: [],
    default_limits: [],
    cache_keepalive: null,
  },
];

async function installMockAdmin(page: Page, theme: 'dark' | 'light') {
  await page.clock.install({ time: new Date(NOW_SEC * 1000) });
  await page.addInitScript((selectedTheme) => {
    localStorage.setItem('cc-lb-admin-token', 'synthetic-qa');
    localStorage.setItem('cclb.theme', selectedTheme);
    localStorage.setItem('cclb.locale', 'ko-KR');
  }, theme);

  await page.route('**/admin/**', async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname;
    const json = (body: unknown) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(body),
      });

    if (path === '/admin/v1/auth/session') {
      return json({
        authority: 'e2e',
        subject: 'operator',
        kind: 'human',
        provider_id: 'static',
        email: null,
        display_name: 'QA',
        expires_at_unix_secs: null,
        auth_mode: 'static_token',
        ...ENROLLED_SESSION_POLICY,
      });
    }
    if (path === '/admin/health') {
      return json({
        status: 'ok',
        version: 'fixture',
        git_sha: 'fixture',
        uptime_secs: 10,
      });
    }
    if (path === '/admin/v1/status') {
      return json({
        version: 'fixture',
        git_sha: 'fixture',
        uptime_secs: 10,
        generation: 1,
        build: { rust_version: 'fixture', profile: 'debug', target: 'fixture' },
        upstreams: UPSTREAMS.map((u) => ({
          id: u.id,
          name: u.name,
          status: 'active',
          last_apply_at_unix_secs: null,
          last_apply_error: null,
        })),
      });
    }
    if (path === '/admin/v1/events/recent') {
      return json({
        events: FINAL_EVENTS,
        observed: true,
        count: FINAL_EVENTS.length,
        limit: 200,
      });
    }
    if (path === '/admin/v1/events/stream') {
      return route.fulfill({
        status: 200,
        headers: {
          'content-type': 'text/event-stream',
          'cache-control': 'no-cache',
        },
        body: `data: ${JSON.stringify({ phase: 'partial', payload: PARTIAL_EVENT })}\n\n`,
      });
    }
    if (path === '/admin/v1/events/histogram') {
      return json({ buckets: [], bucket_ms: 60_000, bucket_count: 0 });
    }
    if (path === '/admin/v1/principals') {
      return json({ principals: PRINCIPALS });
    }
    if (/^\/admin\/v1\/principals\/[^/]+\/keys$/.test(path)) {
      return json({ keys: [] });
    }
    if (path === '/admin/v1/federation/issuers') {
      return json({ issuers: [] });
    }
    if (path === '/admin/v1/federation/rules') {
      return json({ rules: [] });
    }
    if (path === '/admin/v1/federation/identities') {
      return json({ identities: [] });
    }
    if (/^\/admin\/v1\/principals\/[^/]+\/plugin-chain$/.test(path)) {
      return json({ entries: [] });
    }
    if (
      /^\/admin\/v1\/principals\/[^/]+\/subscription-preference$/.test(path)
    ) {
      return json({ prefer_subscription: false, revision: 1 });
    }
    if (/^\/admin\/v1\/principals\/[^/]+\/router-terminal$/.test(path)) {
      return json({ strategy: 'first-pick', revision: 1 });
    }
    if (/^\/admin\/v1\/principals\/[^/]+\/cache-keepalive$/.test(path)) {
      return json({
        summary: {
          renewing_now: 0,
          sessions_last_5m: 0,
          retained_successful_hits: 0,
          cost_saved: 0,
          total_spent: 0,
          total_avoided: 0,
          unlisted_sessions: 0,
          unlisted_renewals: 0,
          unlisted_spent: 0,
          unlisted_net: 0,
          evidence_status: 'none',
          unknown_cycles: 0,
          not_needed_cycles: 0,
          retained_from_ms: null,
        },
        groups: null,
        rows: [],
        next_cursor: null,
      });
    }
    if (path === '/admin/v1/upstreams/catalog') {
      return json(catalogWithoutWif);
    }
    if (path === '/admin/v1/upstreams') {
      return json({ upstreams: UPSTREAMS });
    }
    if (/^\/admin\/v1\/upstreams\/[^/]+\/oauth\/status$/.test(path)) {
      const id = path.split('/').at(-3) ?? '';
      return json({
        upstream_id: id,
        kind:
          UPSTREAMS.find((u) => u.id === id)?.kind ?? 'anthropic_oauth',
        has_credentials: true,
        status: 'active',
        expires_at_unix_secs: NOW_SEC + 3600,
        refresh_token_present: true,
        can_refresh: true,
        scopes: [],
      });
    }
    if (path === '/admin/v1/upstreams/limit-resets') {
      return json({ upstreams: [] });
    }
    if (path === '/admin/v1/subscription-quotas/latest') {
      return json({
        now_unix_secs: NOW_SEC,
        max_staleness_secs: 300,
        upstreams: [],
      });
    }
    if (path === '/admin/v1/subscription-quotas/pool-history') {
      return json({ now_unix_secs: NOW_SEC, windows: [] });
    }
    if (path === '/admin/v1/subscription-quotas/series') {
      return json({
        since_unix_secs: NOW_SEC - 86_400,
        until_unix_secs: NOW_SEC,
        bucket_secs: 3600,
        source: 'merged',
        series: [],
      });
    }
    if (path === '/admin/v1/subscription-quotas/credit-history') {
      return json({
        now_unix_secs: NOW_SEC,
        since_unix_secs: NOW_SEC - 86_400,
        until_unix_secs: NOW_SEC,
        max_staleness_secs: 300,
        upstreams: [],
        pool: {
          latest: {
            at_unix_millis: NOW_SEC * 1000,
            total_balance: null,
            reported_upstreams: 0,
            total_upstreams: 0,
          },
          points: [],
        },
      });
    }
    if (path === '/admin/v1/dashboard/summary') {
      return json({
        range: '24h',
        step: 'hour',
        window_start_unix_secs: NOW_SEC - 86_400,
        window_end_unix_secs: NOW_SEC,
        totals: {
          request_count: 34,
          input_tokens: 1000,
          output_tokens: 200,
          cache_creation_input_tokens: 0,
          cache_read_input_tokens: 50_000,
          error_count: 0,
          error_rate: 0,
          virtual_cost_micros: 50_000,
          avg_latency_ms: 1500,
        },
        sparkline: { buckets: [] },
        observed: true,
      });
    }
    if (path === '/admin/v1/dashboard/usage') {
      return json({
        range: url.searchParams.get('range') ?? '24h',
        step: url.searchParams.get('step') ?? 'hour',
        group_by: url.searchParams.get('group_by') ?? 'model',
        window_start_unix_secs: NOW_SEC - 86_400,
        window_end_unix_secs: NOW_SEC,
        observed: true,
        series: [],
      });
    }
    if (path === '/admin/v1/plugins/registry') {
      return json({ entries: [] });
    }
    return json({});
  });
}

const ROUTES = [
  { name: 'provider', url: '/providers/anthropic' },
  { name: 'upstream', url: '/upstreams?selectedId=u-1' },
  { name: 'logs', url: '/logs?event_kind=all' },
] as const;

const WIDTHS = [390, 768, 1024, 1280, 1366, 1440, 1920] as const;

/** What a reader would see cut, stacked or pushed out of the table. */
function clipped(table: Element): string[] {
  const failures: string[] = [];
  const say = (what: string, element: Element) =>
    failures.push(`${what}: ${element.textContent?.trim().slice(0, 40)}`);
  if (document.documentElement.scrollWidth > window.innerWidth) {
    failures.push('the page scrolls sideways');
  }
  const frame = table.getBoundingClientRect();
  /** Where the visible text of a cell starts and ends. */
  const ink = (cell: Element) => {
    let left = Number.POSITIVE_INFINITY;
    let right = Number.NEGATIVE_INFINITY;
    const texts = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    for (let node = texts.nextNode(); node; node = texts.nextNode()) {
      const parent = node.parentElement!;
      if (parent.closest('.sr-only')) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      const box = range.getBoundingClientRect();
      // A collapsed space has no place.
      if (box.width === 0) continue;
      const cut = parent.closest('.truncate')?.getBoundingClientRect().right;
      left = Math.min(left, box.left);
      right = Math.max(right, Math.min(box.right, cut ?? box.right));
    }
    return { left, right };
  };
  const rows = [...table.querySelectorAll('tr[data-request-id]')];
  for (const cell of table.querySelectorAll('th, tr[data-request-id] td')) {
    const box = cell.getBoundingClientRect();
    if (box.left < frame.left - 0.5 || box.right > frame.right + 0.5) {
      say('outside the table', cell);
    }
    if (cell.scrollWidth > cell.clientWidth + 1) say('wider than its cell', cell);
  }
  for (const row of rows) {
    const cells = [...row.querySelectorAll('td')];
    for (const [index, cell] of cells.entries()) {
      const next = cells[index + 1];
      if (!next) continue;
      if (ink(cell).right > ink(next).left + 1) {
        say('runs into the next cell', cell);
      }
    }
  }
  const heights = new Set(
    rows.map((row) => Math.round(row.getBoundingClientRect().height)),
  );
  if (table.querySelector('thead') && heights.size > 1) {
    failures.push(`rows of ${[...heights].join(' and ')}px`);
  }
  const ok = table.querySelector('tr[data-request-id="evt-review"]');
  const okHeight = ok?.getBoundingClientRect().height ?? 0;
  for (const row of rows) {
    if (row.getBoundingClientRect().height > okHeight + 0.5)
      say('taller than a request that went well', row);
  }
  return failures;
}

for (const theme of ['dark', 'light'] as const) {
  for (const route of ROUTES) {
    test(`request rows are never cut on ${route.name} (${theme})`, async ({ page }) => {
      test.setTimeout(60_000);
      await installMockAdmin(page, theme);
      for (const width of WIDTHS) {
        await page.setViewportSize({ width, height: 900 });
        await page.goto(route.url);
        const table = page.getByRole('table', { name: 'Requests' });
        // The request in flight arrives over the live stream.
        await expect(table.locator('[data-request-id="evt-partial"]')).toBeVisible();
        await expect(table.locator('[data-request-id="evt-review"]')).toBeVisible();
        await page.evaluate(() => document.fonts.ready);
        expect(await table.evaluate(clipped), `${route.name} at ${width}px`).toEqual([]);
      }
    });
  }
}

for (const { name, url } of ROUTES.filter(({ name }) => name !== 'logs')) {
  test(`the list on ${name} scrolls in its own box and loads more`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await installMockAdmin(page, 'dark');
    await page.goto(url);
    const table = page.getByRole('table', { name: 'Requests' });
    const row = table.locator('[data-request-id="evt-review"]');
    await expect(row).toBeVisible();
    const count = await table.locator('[data-request-id]').count();
    // Until the whole box is on screen the wheel moves the page.
    const box = page.locator('section').filter({ has: table }).last();
    await box.evaluate((element) => element.scrollIntoView({ block: 'end' }));
    await expect(box).toHaveCSS('overflow-y', 'auto');
    // `hover` may scroll the page on a second try, and the box off the screen.
    const { x, y, width, height } = (await row.boundingBox())!;
    await page.mouse.move(x + width / 2, y + height / 2);
    const head = table.locator('thead');
    const before = (await head.boundingBox())!.y;
    await page.mouse.wheel(0, 200);
    await expect(row).not.toBeInViewport();
    expect(Math.abs((await head.boundingBox())!.y - before)).toBeLessThan(2);
    await page.mouse.wheel(0, 5000);
    await expect
      .poll(() => table.locator('[data-request-id]').count())
      .toBeGreaterThan(count);
  });
}

test('an open request keeps the rows and the filter where they were', async ({
  page,
}) => {
  await installMockAdmin(page, 'dark');
  for (const width of [1280, 1440, 1600, 1920]) {
    await page.setViewportSize({ width, height: 900 });
    await page.goto(ROUTES.find(({ name }) => name === 'logs')!.url);
    const row = page.locator('tr[data-request-id="evt-review"]');
    await expect(row).toBeVisible();
    const filter = page.getByLabel('Filter requests').first();
    const filterBefore = await filter.boundingBox();
    const heightBefore = (await row.boundingBox())!.height;
    await row.locator('td').first().click();
    const detail = page
      .getByRole('complementary', { name: 'Request details' })
      .or(page.getByRole('dialog'));
    await expect(detail).toBeVisible();
    expect(await filter.boundingBox(), `${width}px`).toEqual(filterBefore);
    // Collapsed borders round to half a pixel.
    const grown = (await row.boundingBox())!.height - heightBefore;
    expect(Math.abs(grown), `${width}px`).toBeLessThan(1);
  }
});
