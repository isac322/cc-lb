import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import type {
  DashboardUsageResponse,
  PricingCompleteness,
  PrincipalTotalsByProviderResponse,
  UsageBucket,
} from '../src/lib/api';
import { expect, type Locator, type Page, test, uiSdkFor } from './ui-sdk';

const NOW = Date.parse('2026-11-14T12:00:00Z') / 1000;
const PRINCIPAL = 'pricing-principal';
const PRICING_SESSION = {
  ...ENROLLED_SESSION_POLICY,
  authority: 'e2e',
  subject: 'operator',
  kind: 'human',
  provider_id: 'static',
  email: null,
  display_name: 'Pricing QA',
  expires_at_unix_secs: null,
  auth_mode: 'static_token',
};
const STATES: readonly PricingCompleteness[] = ['priced', 'known_zero', 'partial', 'unpriced', 'unmetered', 'unknown'];
const CAPTION: Partial<Record<PricingCompleteness, string>> = {
  unpriced: 'List price unavailable', unknown: 'Price unknown', partial: '1 unpriced',
};

function scenarioBuckets(state: PricingCompleteness): UsageBucket[] {
  return Array.from({ length: 5 }, (_, index) => {
    const unpriced = state === 'unpriced' || (state === 'partial' && index === 2);
    const priced = state === 'priced' || state === 'known_zero' || (state === 'partial' && !unpriced);
    return {
      bucket_start_unix_secs: NOW - (5 - index) * 3600,
      request_count: 1, input_tokens: state === 'unmetered' ? 0 : 100,
      output_tokens: 0, cache_creation_input_tokens: 0, cache_read_input_tokens: 0,
      error_count: 0, latency_ms_sum: 10, latency_count: 1,
      virtual_cost_micros: state === 'priced' ? 500_000 : state === 'partial' && !unpriced ? (index % 2 === 0 ? 750_000 : 500_000) : 0,
      pricing_completeness: unpriced ? 'unpriced' : state === 'partial' ? 'priced' : state,
      priced_request_count: priced ? 1 : 0,
      unpriced_request_count: unpriced ? 1 : 0,
      unmetered_request_count: state === 'unmetered' ? 1 : 0,
    };
  });
}

async function installPricingFixtures(
  page: Page,
  state: PricingCompleteness,
  theme: 'dark' | 'light',
  buckets = scenarioBuckets(state),
) {
  const amount = buckets.reduce((sum, bucket) => sum + bucket.virtual_cost_micros, 0);
  const counts = {
    pricing_completeness: state,
    priced_request_count: buckets.reduce((sum, bucket) => sum + (bucket.priced_request_count ?? 0), 0),
    unpriced_request_count: buckets.reduce((sum, bucket) => sum + (bucket.unpriced_request_count ?? 0), 0),
    unmetered_request_count: buckets.reduce((sum, bucket) => sum + (bucket.unmetered_request_count ?? 0), 0),
  };
  const event = {
    event_id: 'pricing-event', request_id: 'pricing-request', ts: NOW - 60, ts_ms: (NOW - 60) * 1000,
    principal_id: PRINCIPAL, upstream_id: 'anthropic-pricing', upstream_name: 'Anthropic pricing',
    model: 'pricing-model', event_kind: 'messages', source_kind: 'proxy',
    status: 200, duration_ms: 10, input_tokens: 100, output_tokens: 10,
    cost_usd_micros: state === 'unpriced' || state === 'unknown' || state === 'partial' ? null : state === 'priced' ? 500_000 : 0,
  };
  const upstreams = ['anthropic', 'openai'].map((provider) => ({
    id: `${provider}-pricing`, name: `${provider} pricing`, kind: `${provider}_api_key`,
    enabled: true, spec_revision: 1, base_url: null, warmup_enabled: false, warmup_dialect_plugin: null,
    status: { last_apply_error: null, last_apply_at_unix_secs: null, last_warmup_at_unix_secs: null },
  }));
  await page.clock.setFixedTime(new Date(NOW * 1000));
  await page.addInitScript(({ theme }) => {
    localStorage.setItem('cc-lb-admin-token', 'synthetic-pricing-qa');
    localStorage.setItem('cclb.locale', 'en-US');
    localStorage.setItem('cclb.theme', theme);
    localStorage.setItem('cclb.timeRange', '24h');
  }, { theme });
  await page.route('**/admin/**', async (route) => {
    const url = new URL(route.request().url());
    const path = url.pathname;
    const json = (body: unknown) => route.fulfill({ json: body });
    if (path === '/admin/v1/auth/session') return json(PRICING_SESSION);
    if (path === '/admin/health') return json({ status: 'ok', version: 'fixture', git_sha: 'fixture', uptime_secs: 1 });
    if (path === '/admin/v1/upstreams') return json({ upstreams });
    if (path === '/admin/v1/principals') return json({ principals: [{ id: PRINCIPAL, name: 'Pricing principal', kind: 'machine', enabled: true, revision: 1, allowed_models: [], allowed_upstreams: [], default_limits: [] }] });
    if (path === '/admin/v1/plugins/registry') return json({ entries: [] });
    if (path === '/admin/v1/status') return json({ version: 'fixture', git_sha: 'fixture', uptime_secs: 1, generation: 1, build: { rust_version: 'fixture', profile: 'debug', target: 'fixture' }, upstreams: [] });
    if (path === '/admin/v1/dashboard/summary') return json({
      range: '24h', step: 'hour', window_start_unix_secs: NOW - 86400, window_end_unix_secs: NOW, observed: true,
      totals: { ...counts, request_count: buckets.reduce((sum, bucket) => sum + bucket.request_count, 0), input_tokens: buckets.reduce((sum, bucket) => sum + bucket.input_tokens, 0), output_tokens: 0, cache_creation_input_tokens: 0, cache_read_input_tokens: 0, error_count: 0, error_rate: 0, virtual_cost_micros: amount, avg_latency_ms: 10 },
      sparkline: { buckets },
    });
    if (path === '/admin/v1/dashboard/usage') {
      const data = {
        range: '24h', step: 'hour', group_by: url.searchParams.get('group_by') ?? 'principal',
        window_start_unix_secs: NOW - 86400, window_end_unix_secs: NOW, observed: true,
        series: [{ key: PRINCIPAL, buckets }],
      };
      if (url.searchParams.get('by_provider') === 'true') {
        const providers = url.searchParams.get('providers')?.split(',') ?? [];
        return json({
          providers: Object.fromEntries(providers.map((provider) => [provider, { data }])),
        });
      }
      return json(data);
    }
    if (path === '/admin/v1/events/recent') return json({ events: [event], observed: true, count: 1, limit: 200 });
    if (path === '/admin/v1/events/detail') return json(event);
    if (path === '/admin/v1/events/stream') return route.fulfill({ status: 200, contentType: 'text/event-stream', body: ': connected\n\n' });
    if (path === '/admin/v1/subscription-quotas/latest') return json({ now_unix_secs: NOW, max_staleness_secs: 300, upstreams: [] });
    if (path === '/admin/v1/subscription-quotas/pool-history') return json({ now_unix_secs: NOW, range_secs: 86400, windows: [] });
    if (path === '/admin/v1/upstreams/limit-resets') return json({ upstreams: [] });
    if (path.includes('/cache-keepalive')) return json({ sessions: [], tasks: [], enabled: false });
    return route.fulfill({ status: 404, json: { error: `Unmapped pricing fixture: ${path}` } });
  });
  return amount;
}

test('a direct provider visit waits for inventory before fetching usage', async ({ page }) => {
  await installPricingFixtures(page, 'priced', 'dark');
  const inventory = Promise.withResolvers<void>();
  await page.route('**/admin/v1/upstreams', async (route) => {
    await inventory.promise;
    await route.fallback();
  });
  const usage: URL[] = [];
  page.on('request', (request) => {
    const url = new URL(request.url());
    if (url.pathname === '/admin/v1/dashboard/usage') usage.push(url);
  });
  try {
    await page.goto('/providers/anthropic');
    await expect(page.getByRole('status', { name: 'Loading upstreams' })).toBeAttached();
    expect(usage).toEqual([]);
  } finally {
    inventory.resolve();
  }
  await expect.poll(() => usage.map((url) => url.searchParams.get('group_by'))).toContain('principal');
  expect(usage.map((url) => url.searchParams.get('providers'))).toEqual(
    usage.map(() => 'anthropic'),
  );
});

test('cold Overview waits for inventory, then keeps principal usage scoped as the range changes', async ({ page }) => {
  await page.clock.install({ time: new Date(NOW * 1000) });
  await installPricingFixtures(page, 'priced', 'dark');
  const inventory = Promise.withResolvers<void>();
  await page.route('**/admin/v1/upstreams', async (route) => {
    await inventory.promise;
    await route.fallback();
  });

  const dashboardRequests: URL[] = [];
  page.on('request', (request) => {
    const url = new URL(request.url());
    if (request.method() === 'GET' && url.pathname.startsWith('/admin/v1/dashboard/')) {
      dashboardRequests.push(url);
    }
  });
  let shortRangeHasUsage = false;
  await page.route('**/admin/v1/dashboard/usage?**', (route) => {
    const search = new URL(route.request().url()).searchParams;
    if (search.get('range') !== '6h' || search.get('by_provider') !== 'true') {
      return route.fallback();
    }
    const data: DashboardUsageResponse = {
      range: '6h',
      step: 'minute',
      group_by: 'principal',
      window_start_unix_secs: NOW - 6 * 3600,
      window_end_unix_secs: NOW,
      observed: true,
      series: shortRangeHasUsage
        ? [{ key: PRINCIPAL, buckets: scenarioBuckets('priced').slice(0, 1) }]
        : [],
    };
    return route.fulfill({
      json: {
        providers: { anthropic: { data }, openai: { data } },
      } satisfies PrincipalTotalsByProviderResponse,
    });
  });

  const inventoryRequested = page.waitForRequest(
    (request) => new URL(request.url()).pathname === '/admin/v1/upstreams',
  );
  const title = page.getByRole('heading', { name: 'Overview', level: 1, exact: true });
  try {
    await page.goto('/?range=24h');
    await inventoryRequested;
    await expect(title).toBeAttached();
    // Let a polling interval pass while the inventory response is still held.
    await page.clock.runFor(5_000);
    expect(dashboardRequests.map((url) => url.pathname + url.search)).toEqual([]);
  } finally {
    inventory.resolve();
  }

  const principalUsage = page.getByRole('region', { name: 'Principal usage', exact: true });
  const row = principalUsage.getByTestId('multi-provider-principal-row');
  await expect(row).toContainText('Pricing principal');
  await expect(row).toContainText('$5.00');

  const rangeControl = { component: 'radio', label: 'Usage range' };
  const sdk = uiSdkFor(page);
  expect(await sdk.act({ target: rangeControl, action: 'setValue', args: ['6h'] }))
    .toEqual({ ok: true });
  await expect.poll(() => sdk.read({ ...rangeControl, selectedLabel: '6h' })).toHaveLength(1);
  await expect(principalUsage.getByText('No principals in this range')).toBeVisible();
  await expect(row).toHaveCount(0);

  // Playwright routing disables the browser HTTP cache. The live-server test
  // exercises conditional requests; this one verifies the visible poll update.
  shortRangeHasUsage = true;
  await page.clock.runFor(5_000);
  await expect(row).toContainText('Pricing principal');
  await expect(row).toContainText('$1.00');
  await expect(title).toBeAttached();

  const usageRequests = dashboardRequests.filter(
    (url) => url.pathname === '/admin/v1/dashboard/usage',
  );
  expect(usageRequests.map((url) => url.searchParams.get('range'))).toEqual(
    expect.arrayContaining(['24h', '6h']),
  );
  for (const url of usageRequests) {
    expect(url.searchParams.get('group_by')).toBe('principal');
    expect(url.searchParams.get('projection')).toBe('totals');
    expect(url.searchParams.get('by_provider')).toBe('true');
    expect(url.searchParams.get('providers')?.split(',').sort()).toEqual(['anthropic', 'openai']);
  }
  expect(dashboardRequests.filter((url) => !url.searchParams.get('providers'))).toEqual([]);
});

test('non-Gemini Overview keeps quota permission denial separate from principal usage', async ({ page }) => {
  await installPricingFixtures(page, 'priced', 'dark');
  await page.route('**/admin/v1/auth/session', (route) =>
    route.fulfill({
      json: {
        ...PRICING_SESSION,
        mode: 'enforce',
        permissions: ['upstreams:read', 'principals:read', 'usage:read', 'status:read'],
      },
    }),
  );

  await page.goto('/?range=24h');
  await expect(page.getByRole('heading', { name: 'Overview', level: 1, exact: true })).toBeAttached();
  const pool = page.getByRole('region', { name: 'Pool quota usage', exact: true });
  const principalUsage = page.getByRole('region', { name: 'Principal usage', exact: true });
  await expect(pool.getByRole('heading', { name: 'Permission required' })).toBeVisible();
  await expect(principalUsage.getByRole('heading', { name: 'Permission required' })).toHaveCount(0);
  await expect(principalUsage.getByTestId('multi-provider-principal-row')).toContainText('Pricing principal');
});

test('batches enabled providers and recovers from partial and total usage failures', async ({ page }) => {
  await page.clock.install({ time: new Date(NOW * 1000) });
  await installPricingFixtures(page, 'priced', 'dark');
  let failure: 'partial' | 'total' | null = 'partial';
  const batches: URL[] = [];
  page.on('response', (response) => {
    const url = new URL(response.url());
    if (
      url.pathname === '/admin/v1/dashboard/usage' &&
      url.searchParams.get('by_provider') === 'true'
    ) batches.push(url);
  });
  await page.route('**/admin/v1/dashboard/usage?**', (route) => {
    const url = new URL(route.request().url());
    if (url.searchParams.get('by_provider') !== 'true') return route.fallback();
    if (failure === 'total') {
      return route.fulfill({ status: 500, json: { error: 'storage_error' } });
    }
    if (failure === 'partial') {
      const data = {
        range: '24h', step: 'hour', group_by: 'principal',
        window_start_unix_secs: NOW - 86400, window_end_unix_secs: NOW, observed: true,
        series: [{ key: PRINCIPAL, buckets: scenarioBuckets('priced') }],
      };
      return route.fulfill({
        json: {
          providers: {
            anthropic: { data },
            openai: { status: 500, error: 'storage_error' },
          },
        },
      });
    }
    return route.fallback();
  });

  await page.goto('/?range=24h');
  const error = page.getByText('Principal usage could not be loaded. Refresh to try again.');
  const row = page.getByTestId('multi-provider-principal-row');
  await expect(error).toBeVisible();
  await expect(row).toHaveCount(0);
  expect(batches).toHaveLength(1);
  expect(batches[0]?.searchParams.get('group_by')).toBe('principal');
  expect(batches[0]?.searchParams.get('providers')).toBe('anthropic,openai');

  failure = null;
  await page.clock.runFor(5_500);
  await expect(row).toContainText('Pricing principal');
  await expect(row.locator('td').nth(1)).toContainText('$5.00');

  failure = 'total';
  const beforeFailure = batches.length;
  await page.clock.runFor(5_500);
  await expect.poll(() => batches.length).toBeGreaterThan(beforeFailure);
  await page.clock.runFor(2_000);
  await expect(error).toBeVisible();
  await expect(row).toHaveCount(0);
  expect(batches.length).toBeGreaterThanOrEqual(beforeFailure + 2);

  failure = null;
  await page.clock.runFor(5_500);
  await expect(row).toContainText('Pricing principal');
  await expect(error).toHaveCount(0);

  await page.goto('/?range=24h&provider=anthropic');
  await expect(row.locator('td').nth(1)).toContainText('$2.50');
  await expect(page.getByRole('columnheader', { name: 'OpenAI' })).toHaveCount(0);
  expect(batches.at(-1)?.searchParams.get('providers')).toBe('anthropic');
});

async function expectFits(page: Page, surface: Locator) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  expect(await surface.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);
}

async function expectNeutralReadable(element: Locator) {
  await expect(element).not.toHaveClass(/(?:warn|danger|amber|red|zinc)-/);
  const contrast = await element.evaluate((element) => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const context = canvas.getContext('2d');
    if (!context) throw new Error('Canvas is required for computed contrast');
    const ancestors: Element[] = [];
    for (let parent: Element | null = element; parent; parent = parent.parentElement) ancestors.unshift(parent);
    for (const ancestor of ancestors) {
      context.fillStyle = getComputedStyle(ancestor).backgroundColor;
      context.fillRect(0, 0, 1, 1);
    }
    const background = context.getImageData(0, 0, 1, 1).data;
    context.clearRect(0, 0, 1, 1);
    context.fillStyle = getComputedStyle(element).color;
    context.fillRect(0, 0, 1, 1);
    const foreground = context.getImageData(0, 0, 1, 1).data;
    const luminance = (channels: Uint8ClampedArray) => {
      const linear = Array.from(channels).slice(0, 3).map((channel) => {
        const value = channel / 255;
        return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
      });
      return linear[0] * 0.2126 + linear[1] * 0.7152 + linear[2] * 0.0722;
    };
    const fg = luminance(foreground);
    const bg = luminance(background);
    return (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05);
  });
  expect(contrast).toBeGreaterThanOrEqual(4.5);
}

for (const width of [390, 768, 1440]) {
  for (const theme of ['dark', 'light'] as const) {
    for (const state of STATES) {
      test(`List-price ${state} stays honest at ${width}px in ${theme}`, async ({ page }, testInfo) => {
        await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
        await page.emulateMedia({ colorScheme: theme, reducedMotion: 'reduce' });
        const amount = await installPricingFixtures(page, state, theme);
        await page.goto('/providers/anthropic?range=24h');
        const tile = page.getByTestId('overview-kpi-cost');
        await expect(tile).toBeVisible();
        const indeterminate = state === 'unpriced' || state === 'unknown';
        const figure = `$${(amount / 1_000_000).toFixed(2)}`;
        await expect(tile.locator('[data-slot="value"]')).toContainText(indeterminate ? '—' : figure);
        if (state === 'partial') await expect(tile.locator('[data-slot="value"]')).not.toContainText('+');
        const caption = CAPTION[state];
        if (caption) {
          const reason = tile.getByText(caption, { exact: true });
          await expect(reason).toBeVisible();
          await expect(reason).toHaveClass(/text-text-faint/);
          await expectNeutralReadable(reason);
        }
        if (indeterminate) await expect(tile).not.toContainText('$0.00');
        const principal = page.getByTestId('top-principal-row');
        await expect(principal).toHaveCount(1);
        const cost = principal.locator('[data-slot="cost"]');
        await expect(cost).toHaveText(indeterminate ? '—' : figure);
        if (indeterminate) await expect(principal.locator('td').last()).toHaveText('—');
        if (state === 'partial') {
          const stroke = tile.locator('path.recharts-area-curve');
          await expect(stroke).toHaveCount(1);
          expect(await stroke.getAttribute('d')).toMatch(/M.*M/);
        }
        await expectFits(page, tile);
        await expectFits(page, principal);
        const capture = state === 'unpriced' || state === 'partial' || state === 'known_zero';
        if (capture) {
          await page.evaluate(() => document.fonts.ready);
          await page.screenshot({
            path: testInfo.outputPath(`overview-${state}-${width}-${theme}.png`),
            fullPage: true,
            animations: 'disabled',
          });
        }

        await page.goto('/?range=24h');
        const multi = page.getByTestId('multi-provider-overview');
        await expect(multi).toBeVisible();
        const merged = page.getByTestId('multi-provider-principal-row');
        await expect(merged).toHaveCount(1);
        const totalCost = merged.locator('td').nth(1);
        await expect(totalCost).toContainText(indeterminate ? '—' : `$${(amount * 2 / 1_000_000).toFixed(2)}`);
        if (state === 'partial') await expect(totalCost).not.toContainText('+');
        if (indeterminate) {
          const reason = merged.getByTitle(CAPTION[state]!).first();
          await expectNeutralReadable(reason);
          await expect(merged.locator('td').nth(2)).toHaveText('—');
          await expect(multi.locator('tfoot')).not.toContainText('100%');
          await expect(multi.locator('tfoot')).not.toContainText('$0.00');
        }
        if (state === 'partial') await expect(totalCost).toContainText('2 unpriced');
        await expectFits(page, totalCost);

        const request = page.getByRole('row', { name: 'View request pricing-event' });
        await request.getByText('pricing-model', { exact: true }).click();
        const drawer = page.getByRole('dialog', { name: 'Request detail' });
        await expect(drawer).toBeVisible();
        await expect.poll(() => uiSdkFor(page).read({
          component: 'dialog',
          label: 'Request detail',
          state: { open: true },
        })).toHaveLength(1);
        if (indeterminate || state === 'partial') {
          const unavailable = drawer.getByText('List price unavailable', { exact: true });
          await expect(unavailable).toBeVisible();
          await expectNeutralReadable(unavailable);
          await expect(drawer).not.toContainText('No cost');
          await expect(drawer).not.toContainText('$0.0000');
        } else if (state === 'priced') {
          await expect(drawer.getByText('Per-category cost not recorded')).toBeVisible();
          await expect(drawer.getByText('$0.5000')).toBeVisible();
          await expect(drawer).not.toContainText('No cost');
        } else {
          await expect(drawer.getByText('No cost', { exact: true })).toBeVisible();
        }
        await expectFits(page, drawer);
        if (capture) {
          await page.screenshot({
            path: testInfo.outputPath(`drawer-${state}-${width}-${theme}.png`),
            animations: 'disabled',
          });
        }
      });
    }
  }
}

for (const theme of ['dark', 'light'] as const) {
  test(`Large partial list-price cost fits the 390px KPI row in ${theme}`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.emulateMedia({ colorScheme: theme, reducedMotion: 'reduce' });
    const buckets = scenarioBuckets('partial').slice(1, 3).map((bucket, index) => ({
      ...bucket,
      virtual_cost_micros: index === 0 ? 9_000_000_000_000_000 : 0,
    }));
    await installPricingFixtures(page, 'partial', theme, buckets);
    await page.goto('/providers/anthropic?range=24h');
    const tile = page.getByTestId('overview-kpi-cost');
    const neighbor = page.getByTestId('overview-kpi-latency');
    await expect(tile).toBeVisible();
    await expect(neighbor).toBeVisible();
    await page.evaluate(() => document.fonts.ready);
    await expect(tile.locator('[data-slot="value"]')).toContainText('$9000000000.00');
    await expect(tile.locator('[data-slot="value"]')).not.toContainText('+');
    await expect(tile.getByTitle('$9000000000.00 (1 unpriced)')).toBeAttached();
    expect(await tile.evaluate((element) => element.scrollWidth <= element.clientWidth)).toBe(true);

    const tileBox = await tile.boundingBox();
    const neighborBox = await neighbor.boundingBox();
    expect(tileBox).not.toBeNull();
    expect(neighborBox).not.toBeNull();
    expect(tileBox!.y).toBe(neighborBox!.y);
    expect(tileBox!.x + tileBox!.width).toBeLessThanOrEqual(neighborBox!.x);
  });
}

for (const width of [390, 768, 1440]) {
  for (const theme of ['dark', 'light'] as const) {
    for (const [name, overrides, state, figure, caption] of [
      ['legacy all-zero/native omitted', {}, 'unknown', '—', 'Price unknown'],
      ['legacy plus unpriced', { request_count: 2, unpriced_request_count: 1 }, 'unknown', '—', 'Price unknown'],
      ['legacy plus auxiliary', { request_count: 2, unmetered_request_count: 1 }, 'unknown', '—', 'Price unknown'],
      ['legacy plus priced zero', { request_count: 2, priced_request_count: 1 }, 'partial', '$0.00', 'Partly priced'],
      ['positive legacy', { virtual_cost_micros: 2_500_000 }, 'partial', '$2.50', 'Partly priced'],
    ] as const) {
      test(`Forward-only ${name} at ${width}px in ${theme}`, async ({ page }) => {
        await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
        await page.emulateMedia({ colorScheme: theme, reducedMotion: 'reduce' });
        const buckets: UsageBucket[] = [{
          bucket_start_unix_secs: NOW - 3600,
          request_count: 1,
          input_tokens: 0,
          output_tokens: 0,
          cache_creation_input_tokens: 0,
          cache_read_input_tokens: 0,
          error_count: 0,
          latency_ms_sum: 10,
          latency_count: 1,
          virtual_cost_micros: 0,
          priced_request_count: 0,
          unpriced_request_count: 0,
          unmetered_request_count: 0,
          ...overrides,
        }];
        const amount = await installPricingFixtures(page, state, theme, buckets);
        await page.goto('/providers/anthropic?range=24h');
        const tile = page.getByTestId('overview-kpi-cost');
        await expect(tile.locator('[data-slot="value"]')).toContainText(figure);
        await expect(tile.getByText(caption, { exact: true })).toBeVisible();
        const row = page.getByTestId('top-principal-row');
        await expect(row.locator('[data-slot="cost"]')).toHaveText(figure);
        await expect(page.getByRole('columnheader', { name: 'Known-cost share' })).toBeVisible();
        if (state === 'unknown') {
          await expect(tile).not.toContainText('$0.00');
          await expect(tile).not.toContainText('No billable usage');
          await expect(row.locator('td').last()).toHaveText('—');
        }
        await expectFits(page, tile);
        await expectFits(page, row);

        await page.goto('/?range=24h');
        const merged = page.getByTestId('multi-provider-principal-row');
        await expect(merged.locator('td').nth(1)).toContainText(
          state === 'unknown' ? '—' : `$${(amount * 2 / 1_000_000).toFixed(2)}`,
        );
        if (state === 'partial') await expect(merged.locator('td').nth(1)).not.toContainText('+');

        await expect(page.getByRole('columnheader', { name: 'Known-cost share' })).toBeVisible();
        if (state === 'unknown') {
          await expect(merged.locator('td').nth(2)).toHaveText('—');
          await expect(page.locator('tfoot')).not.toContainText('$0.00');
          await expect(page.locator('tfoot')).not.toContainText('100%');
        }
        await expectFits(page, merged.locator('td').nth(1));
      });
    }
  }
}

for (const width of [768, 1024, 1440]) {
for (const theme of ['dark', 'light'] as const) {
  test(`Known-cost share header stays inside its cell and card at ${width}px in ${theme}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await page.emulateMedia({ colorScheme: theme, reducedMotion: 'reduce' });
    const buckets = scenarioBuckets('unknown').slice(0, 1).map((bucket) => ({
      ...bucket,
      input_tokens: 0,
      virtual_cost_micros: 2_500_000,
      pricing_completeness: 'partial' as const,
    }));
    await installPricingFixtures(page, 'partial', theme, buckets);
    await page.goto('/providers/anthropic?range=24h');
    const principals = page.getByTestId('overview-principal-area');
    const header = principals.getByRole('columnheader', { name: 'Known-cost share' });
    await expect(header).toBeVisible();
    await page.evaluate(() => document.fonts.ready);
    const bounds = await header.evaluate((element) => {
      const card = element.closest('[data-testid="overview-principal-area"]');
      if (!card) throw new Error('Principal card boundary is required');
      const text = document.createRange();
      text.selectNodeContents(element);
      const textBounds = text.getBoundingClientRect();
      const cellBounds = element.getBoundingClientRect();
      const cardBounds = card.getBoundingClientRect();
      const style = getComputedStyle(element);
      return {
        text: { left: textBounds.left, right: textBounds.right },
        cell: { left: cellBounds.left, right: cellBounds.right },
        card: { left: cardBounds.left, right: cardBounds.right },
        paddingLeft: Number.parseFloat(style.paddingLeft),
        paddingRight: Number.parseFloat(style.paddingRight),
      };
    });
    expect(bounds.cell.right).toBeLessThanOrEqual(bounds.card.right + 1);
    expect(bounds.text.left).toBeGreaterThanOrEqual(bounds.cell.left + bounds.paddingLeft - 1);
    expect(bounds.text.right).toBeLessThanOrEqual(bounds.cell.right - bounds.paddingRight + 1);
    expect(bounds.text.right).toBeLessThanOrEqual(bounds.card.right + 1);
    await expectFits(page, principals);
  });
}
}
