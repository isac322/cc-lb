import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';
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
  { name: 'overview', url: '/' },
  { name: 'provider', url: '/providers/anthropic' },
  { name: 'upstreams', url: '/upstreams', selectFirstOnMobile: 'runbear0001-max' },
  { name: 'logs', url: '/logs?event_kind=all' },
] as const;

const WIDTHS = [390, 768, 1024, 1280, 1440, 1512, 1680, 1920] as const;

for (const theme of ['dark', 'light'] as const) {
  for (const route of ROUTES) {
    test(`request table has zero clipping across widths on ${route.name} (${theme})`, async ({
      page,
    }) => {
      test.setTimeout(60_000);
      await installMockAdmin(page, theme);

      for (const width of WIDTHS) {
        await page.setViewportSize({ width, height: 900 });
        await page.goto(route.url);
        if (width < 768 && 'selectFirstOnMobile' in route) {
          const item = page
            .getByRole('button', { name: new RegExp(route.selectFirstOnMobile) })
            .first();
          await expect(item).toBeVisible({ timeout: 10_000 });
          await item.click();
        }
        const rows = page.locator('tbody tr[aria-label^="View request"]');
        await expect(rows.first()).toBeVisible({ timeout: 10_000 });
        // Ensure partial SSE row arrived and fonts finished loading.
        await expect(
          page.getByRole('row', { name: 'View request evt-partial', exact: true }),
        ).toBeVisible();
        await page.evaluate(() => document.fonts.ready);

        const report = await page.evaluate(() => {
          const requestRows = [
            ...document.querySelectorAll('tbody tr[aria-label^="View request"]'),
          ];
          const table = requestRows[0]?.closest('table');
          if (!table) return { error: 'Missing request events table' };
          const container = table.closest('.\\@container\\/events');
          const scroller = container?.parentElement;
          if (!container || !scroller) {
            return { error: 'Missing container or scroller' };
          }

          const containerWidth = container.getBoundingClientRect().width;
          const scrollerRect = scroller.getBoundingClientRect();
          const thead = table.querySelector('thead');
          const isTableMode =
            thead != null && getComputedStyle(thead).display !== 'none';

          const failures: string[] = [];
          if (document.documentElement.scrollWidth > window.innerWidth) {
            failures.push(
              `document overflow: ${document.documentElement.scrollWidth} > ${window.innerWidth}`,
            );
          }
          if (scroller.scrollWidth > scroller.clientWidth + 1) {
            failures.push(
              `scroller overflow: ${scroller.scrollWidth} > ${scroller.clientWidth}`,
            );
          }

          if (isTableMode) {
            const ths = [...table.querySelectorAll('thead th')].filter(
              (cell) => getComputedStyle(cell).display !== 'none',
            );
            const thRects = ths.map((th) => {
              const r = th.getBoundingClientRect();
              const range = document.createRange();
              if (th.firstChild) range.selectNodeContents(th);
              const tr = th.firstChild ? range.getBoundingClientRect() : r;
              return {
                text: th.textContent?.trim() ?? '',
                left: r.left,
                right: r.right,
                textLeft: tr.left,
                textRight: tr.right,
              };
            });

            // 1. Every header fits inside the scroller.
            for (const th of thRects) {
              if (
                th.left < scrollerRect.left - 0.5 ||
                th.right > scrollerRect.right + 0.5
              ) {
                failures.push(
                  `th "${th.text}" out of bounds [${th.left.toFixed(1)}, ${th.right.toFixed(1)}] vs scroller [${scrollerRect.left.toFixed(1)}, ${scrollerRect.right.toFixed(1)}]`,
                );
              }
            }

            // 2. Timestamp header text has at least 4px gap before the next header.
            if (thRects.length >= 2) {
              const gap = thRects[1].textLeft - thRects[0].textRight;
              if (gap < 4) {
                failures.push(
                  `Timestamp header gap too small: ${gap.toFixed(1)}px`,
                );
              }
            }

            // 3. Check rows (partial + completed) for cell bounds, Cost alignment,
            // spinner clearance, Token overlaps, and Model badge half-slices.
            const showsBothEntities = thRects.some((th) => th.text === 'Principal') &&
              thRects.some((th) => th.text === 'Upstream');
            const minCostEdgeInset = showsBothEntities
              ? containerWidth < 52 * 16
                ? 6
                : containerWidth < 64.25 * 16
                  ? 8
                  : 14
              : containerWidth < 57.5 * 16
                ? 8
                : 14;
            const costHeaderRight = thRects[thRects.length - 1].textRight;

            for (const row of requestRows.slice(0, 6)) {
              const cells = [...row.querySelectorAll('td')].filter(
                (cell) => getComputedStyle(cell).display !== 'none',
              );
              for (const cell of cells) {
                const cr = cell.getBoundingClientRect();
                if (
                  cr.left < scrollerRect.left - 0.5 ||
                  cr.right > scrollerRect.right + 0.5
                ) {
                  failures.push(
                    `cell out of scroller bounds [${cr.left.toFixed(1)}, ${cr.right.toFixed(1)}]`,
                  );
                }
              }

              // Spinner clearance on partial row
              const spinner = cells[0]?.querySelector('[role="status"]');
              const relTime = cells[0]?.querySelector('time, span[title]');
              if (spinner && relTime) {
                const tdRect = cells[0].getBoundingClientRect();
                const spRect = spinner.getBoundingClientRect();
                const tmRect = relTime.getBoundingClientRect();
                if (spRect.left < tdRect.left + 0.5) {
                  failures.push(
                    `spinner touches left border: ${spRect.left.toFixed(1)} vs ${tdRect.left.toFixed(1)}`,
                  );
                }
                if (spRect.right > tmRect.left + 1) {
                  failures.push(
                    `spinner overlaps time: ${spRect.right.toFixed(1)} vs ${tmRect.left.toFixed(1)}`,
                  );
                }
              }

              // Cost cell alignment & unclipped text
              const costTd = cells[cells.length - 1];
              const costBtn = costTd?.querySelector('button');
              const costFigure = costTd?.querySelector('[data-slot="cost"]');
              if (costTd && costBtn && costFigure) {
                const tdRect = costTd.getBoundingClientRect();
                const figRect = costFigure.getBoundingClientRect();
                if (costBtn.scrollWidth > costBtn.clientWidth + 1) {
                  failures.push(
                    `Cost button clipped: ${costBtn.scrollWidth} > ${costBtn.clientWidth}`,
                  );
                }
                if (Math.abs(figRect.right - costHeaderRight) > 2.5) {
                  failures.push(
                    `Cost figure right (${figRect.right.toFixed(1)}) misaligned with header (${costHeaderRight.toFixed(1)})`,
                  );
                }
                const inset = tdRect.right - figRect.right;
                if (inset < minCostEdgeInset) {
                  failures.push(
                    `Cost right inset too small: ${inset.toFixed(1)}px < ${minCostEdgeInset}px`,
                  );
                }
              }

              // Token internal slots do not overlap
              const tokenTd = cells[cells.length - 2];
              const inSlot = tokenTd?.querySelector('[data-slot="in"]');
              const outSlot = tokenTd?.querySelector('[data-slot="out"]');
              const hitSlot = tokenTd?.querySelector('[data-slot="hit"]');
              if (inSlot && outSlot && hitSlot) {
                const inR = inSlot.getBoundingClientRect();
                const outR = outSlot.getBoundingClientRect();
                const hitR = hitSlot.getBoundingClientRect();
                if (inR.right > outR.left + 1) {
                  failures.push(
                    `Tokens in/out overlap: ${inR.right.toFixed(1)} > ${outR.left.toFixed(1)}`,
                  );
                }
                if (outR.right > hitR.left + 1) {
                  failures.push(
                    `Tokens out/hit overlap: ${outR.right.toFixed(1)} > ${hitR.left.toFixed(1)}`,
                  );
                }
              }

              // Kind review badge is never truncated with ellipsis
              const kindIndex = thRects.findIndex((t) => t.text === 'Kind');
              const kindText = cells[kindIndex]?.querySelector(
                '[data-request-kind] > span',
              );
              if (
                kindText &&
                kindText.textContent === 'review' &&
                kindText.scrollWidth > kindText.clientWidth + 1
              ) {
                failures.push(
                  `Kind "review" clipped: ${kindText.scrollWidth} > ${kindText.clientWidth}`,
                );
              }

              // Session chip and suffix never clip against the cell boundary
              const sessionIndex = thRects.findIndex(
                (t) => t.text === 'Session',
              );
              const sessionTd = cells[sessionIndex];
              const sessionChip = sessionTd?.querySelector('span[title]');
              const sessionTail = sessionChip?.querySelector(
                '[data-slot="session-tail"]',
              );
              if (sessionTd && sessionChip && sessionTail) {
                const tdRect = sessionTd.getBoundingClientRect();
                const tdStyle = getComputedStyle(sessionTd);
                const innerRight =
                  tdRect.right - parseFloat(tdStyle.paddingRight);
                const chipRect = sessionChip.getBoundingClientRect();
                const tailRect = sessionTail.getBoundingClientRect();
                if (sessionChip.scrollWidth > sessionChip.clientWidth + 1) {
                  failures.push(
                    `Session chip clipped: ${sessionChip.scrollWidth} > ${sessionChip.clientWidth}`,
                  );
                }
                if (tailRect.right > innerRight + 0.5) {
                  failures.push(
                    `Session tail clipped: ${tailRect.right.toFixed(1)} > ${innerRight.toFixed(1)}`,
                  );
                }
                if (chipRect.right > innerRight + 0.5) {
                  failures.push(
                    `Session chip overflows cell: ${chipRect.right.toFixed(1)} > ${innerRight.toFixed(1)}`,
                  );
                }
              }

              // Model badges never half-sliced
              const modelIndex = thRects.findIndex((t) => t.text === 'Model');
              const modelTd = cells[modelIndex];
              const badgeBox = modelTd?.querySelector('span.flex-wrap');
              if (badgeBox) {
                const boxR = badgeBox.getBoundingClientRect();
                for (const badge of badgeBox.querySelectorAll('span')) {
                  if (badge.getAttribute('aria-hidden') === 'true') continue;
                  const bR = badge.getBoundingClientRect();
                  const visible =
                    bR.top < boxR.bottom - 1 && bR.bottom > boxR.top + 1;
                  if (visible && bR.bottom > boxR.bottom + 1) {
                    failures.push(
                      `Model badge "${badge.textContent}" half-sliced vertically`,
                    );
                  }
                  if (visible && bR.right > boxR.right + 1) {
                    failures.push(
                      `Model badge "${badge.textContent}" clipped horizontally`,
                    );
                  }
                }
              }
            }
          }

          return {
            isTableMode,
            containerWidth: Math.round(containerWidth),
            failures,
          };
        });

        expect(report.error).toBeUndefined();
        expect(
          report.failures,
          `${route.name} @ ${width}px (${theme})`,
        ).toEqual([]);

        // Verify sticky header when vertical scroll exists in table mode
        if (report.isTableMode) {
          const eventsTable = page.locator('.\\@container\\/events table');
          const canScrollY = await eventsTable.evaluate((table) => {
            const scroller = table.closest('.\\@container\\/events')?.parentElement;
            return (
              scroller != null && scroller.scrollHeight > scroller.clientHeight + 10
            );
          });
          if (canScrollY) {
            const thead = eventsTable.locator('thead');
            const before = await thead.boundingBox();
            await eventsTable.evaluate((table) => {
              const scroller =
                table.closest('.\\@container\\/events')?.parentElement;
              if (scroller) scroller.scrollTop = 120;
            });
            await expect
              .poll(async () => (await thead.boundingBox())?.y)
              .toBeCloseTo(before!.y, 0);
          }
        }
      }
    });
  }
}

for (const route of [
  { name: 'logs-10col', url: '/logs?event_kind=all' },
  { name: 'provider-9col', url: '/providers/anthropic' },
] as const) {
  test(`session chip tail stays unclipped right at the 43.25rem breakpoint on ${route.name}`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1024, height: 900 });
    await installMockAdmin(page, 'dark');
    await page.goto(route.url);
    const chip = page
      .locator('.\\@container\\/events tbody span[title="sess-abcdef123456"]')
      .first();
    await expect(chip).toBeVisible({ timeout: 10_000 });
    await page.evaluate(() => document.fonts.ready);

    const container = page.locator('.\\@container\\/events').first();
    await container.evaluate((el) => {
      el.style.width = '692px';
    });

    const result = await container.evaluate((el) => {
      const thead = el.querySelector('thead');
      const isTableMode =
        thead != null && getComputedStyle(thead).display !== 'none';
      const scroller = el.parentElement;
      const chipEl = el.querySelector('span[title="sess-abcdef123456"]');
      const tailEl = chipEl?.querySelector('[data-slot="session-tail"]');
      const td = chipEl?.closest('td');
      if (!chipEl || !tailEl || !td || !scroller) {
        return { error: 'Missing session chip elements' };
      }
      const tdRect = td.getBoundingClientRect();
      const tdCs = getComputedStyle(td);
      const innerRight = tdRect.right - parseFloat(tdCs.paddingRight);
      return {
        isTableMode,
        scrollerOverflow: scroller.scrollWidth > scroller.clientWidth + 1,
        chipScrollWidth: chipEl.scrollWidth,
        chipClientWidth: chipEl.clientWidth,
        tailRight: tailEl.getBoundingClientRect().right,
        innerRight,
      };
    });

    expect(result.error).toBeUndefined();
    expect(result.isTableMode).toBe(true);
    expect(result.scrollerOverflow).toBe(false);
    expect(result.chipScrollWidth).toBeLessThanOrEqual(
      result.chipClientWidth! + 1,
    );
    expect(result.tailRight).toBeLessThanOrEqual(result.innerRight! + 0.5);

    await page
      .getByRole('row', { name: 'View request evt-review', exact: true })
      .press('Enter');
    const detail = page.getByRole('dialog', { name: 'Request detail' });
    await expect(detail).toBeVisible();
    const sdk = uiSdkFor(page);
    const dialog = { component: 'dialog', label: 'Request detail', state: { open: true } };
    await expect.poll(() => sdk.read(dialog)).toHaveLength(1);
    const url = page.url();
    expect(await sdk.act({ target: dialog, action: 'setOpen', args: [false] })).toEqual({ ok: true });
    await expect(detail).toBeHidden();
    await expect.poll(() => sdk.read(dialog)).toHaveLength(0);
    await expect(page).toHaveURL(url);
  });
}
