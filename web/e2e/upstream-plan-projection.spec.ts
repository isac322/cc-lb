import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';
import { catalogWithoutWif } from './upstreamCatalog';

const NOW = new Date('2026-12-10T12:00:00Z');
const KEY_ID = 'static-key';
const REGULAR_ID = 'east-workspace';
const LATE_ID = 'west-workspace';
const LATE_PLAN = 'Google AI Ultra';
const LATE_EMAIL = 'west-operator@example.com';
const latePlan = { plan: 'g1-ultra-tier', plan_name: LATE_PLAN };

function upstream(id: string, name: string, kind: string) {
  return {
    id,
    name,
    kind,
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
  };
}

const fleet = [
  upstream(KEY_ID, 'Static key', 'anthropic_api_key'),
  {
    ...upstream(REGULAR_ID, 'East workspace', 'openai_oauth'),
    subscription_plan: { plan: 'pro' },
  },
  upstream(LATE_ID, 'West workspace', 'gemini_oauth'),
  ...Array.from({ length: 8 }, (_, index) => ({
    ...upstream(`reserve-${index}`, `Reserve ${index}`, 'openai_oauth'),
    subscription_plan: { plan: 'plus' },
  })),
];

async function installFixtures(page: Page) {
  const metadataGets: string[] = [];
  let backfilled = false;
  const now = Math.floor(NOW.getTime() / 1_000);

  await page.clock.install({ time: NOW });
  await page.addInitScript(() => {
    localStorage.setItem('cc-lb-admin-token', 'synthetic-e2e-token');
    localStorage.setItem('cclb.locale', 'en-US');
  });
  await page.route('**/admin/**', async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname;
    const json = (body: unknown, headers: Record<string, string> = {}) =>
      route.fulfill({ json: body, headers });

    switch (path) {
      case '/admin/v1/config/editor':
        return route.fulfill({ status: 404, json: { error: 'not_found' } });
      case '/admin/v1/auth/session':
        return json({
          authority: 'e2e',
          subject: 'operator',
          kind: 'human',
          provider_id: 'static',
          email: null,
          display_name: 'E2E operator',
          expires_at_unix_secs: null,
          auth_mode: 'static_token',
          ...ENROLLED_SESSION_POLICY,
        });
      case '/admin/health':
        return json({ status: 'ok', version: 'fixture', uptime_secs: 1 });
      case '/admin/v1/upstreams/catalog':
        return json(catalogWithoutWif);
      case '/admin/v1/upstreams':
        return json({
          upstreams: fleet.map((entry) =>
            entry.id === LATE_ID
              ? { ...entry, subscription_plan: backfilled ? latePlan : null }
              : entry,
          ),
        });
      case '/admin/v1/upstreams/limit-resets':
        return json({ upstreams: [] });
      case '/admin/v1/principals':
        return json({ principals: [] });
      case '/admin/v1/plugins/registry':
        return json({ entries: [] });
      case '/admin/v1/status':
        return json({
          version: 'fixture',
          generation: 1,
          upstreams: fleet.map(({ id, name }) => ({ id, name, status: 'active' })),
        });
      case '/admin/v1/dashboard/usage':
        return json({
          range: url.searchParams.get('range') ?? '24h',
          step: url.searchParams.get('step') ?? 'hour',
          group_by: url.searchParams.get('group_by') ?? 'model',
          window_start_unix_secs: now - 86_400,
          window_end_unix_secs: now,
          observed: true,
          series: [],
        });
      case '/admin/v1/subscription-quotas/latest':
        return json({ now_unix_secs: now, max_staleness_secs: 300, upstreams: [] });
      case '/admin/v1/subscription-quotas/series':
        return json({
          since_unix_secs: now - 86_400,
          until_unix_secs: now,
          bucket_secs: 1_800,
          source: 'merged',
          series: [],
        });
      case '/admin/v1/events/recent':
        return json({ events: [], observed: true, count: 0, limit: 5 });
      case '/admin/v1/events/stream':
        return route.fulfill({ contentType: 'text/event-stream', body: ': connected\n\n' });
    }

    const entry = fleet.find(({ id }) => path.startsWith(`/admin/v1/upstreams/${id}/`) || path === `/admin/v1/upstreams/${id}`);
    if (entry && path.endsWith('/subscription-metadata') && request.method() === 'GET') {
      metadataGets.push(entry.id);
      return json({
        upstream_id: entry.id,
        subscription_metadata: null,
        organization_metadata: null,
        ...('subscription_plan' in entry ? entry.subscription_plan : {}),
        ...(entry.id === LATE_ID && backfilled
          ? { ...latePlan, account_email: LATE_EMAIL }
          : {}),
      });
    }
    if (entry && path.endsWith('/oauth/status')) {
      return json({
        upstream_id: entry.id,
        kind: entry.kind,
        status: 'active',
        has_credentials: true,
        expires_at_unix_secs: now + 3_600,
        refresh_token_present: true,
        scopes: [],
      });
    }
    if (entry && path === `/admin/v1/upstreams/${entry.id}`) {
      return json(entry, { etag: '"1"' });
    }
    return json({});
  });

  return {
    metadataGets,
    backfillPlan() {
      backfilled = true;
    },
  };
}

for (const viewport of [
  { name: 'desktop', width: 1_440, height: 900 },
  { name: 'mobile', width: 390, height: 844 },
]) {
  test(`lists and finds projected plans without per-row metadata reads on ${viewport.name}`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    const { metadataGets, backfillPlan } = await installFixtures(page);
    const mobile = viewport.name === 'mobile';
    // Desktop always selects a row. Start on the API key so no subscription
    // detail needs to load until the user selects one from the palette.
    await page.goto(mobile ? '/upstreams' : `/upstreams?selectedId=${KEY_ID}`);

    const list = page.getByRole('complementary', { name: 'Upstreams list' });
    const rows = list.locator('[data-entity-id]');
    const row = (id: string) => list.locator(`[data-entity-id="${id}"]`);
    await expect(row(REGULAR_ID).getByText('ChatGPT Pro 200', { exact: true })).toBeVisible();
    await expect(row(LATE_ID).getByText('Subscription', { exact: true })).toBeVisible();
    expect(metadataGets).toEqual([]);

    const sdk = uiSdkFor(page);
    const searchTarget = { component: 'input', label: 'Search upstreams' };
    const search = page.getByRole('searchbox', { name: 'Search upstreams' });
    await search.fill('ChatGPT Pro 200');
    await expect(rows).toHaveCount(1);
    await expect(row(REGULAR_ID)).toBeVisible();

    await search.fill(LATE_PLAN);
    await expect(page.getByText(`No upstreams match “${LATE_PLAN}”`)).toBeVisible();
    expect(metadataGets).toEqual([]);

    backfillPlan();
    // Advance the real inventory polling timer without waiting 30 seconds.
    await page.clock.fastForward(31_000);
    await expect(row(LATE_ID).getByText(LATE_PLAN, { exact: true })).toBeVisible();
    await expect(rows).toHaveCount(1);
    await expect(search).toHaveValue(LATE_PLAN);
    expect(metadataGets).toEqual([]);

    const searchControls = await sdk.read(searchTarget);
    expect(searchControls).toMatchObject([
      { actions: expect.arrayContaining(['setValue']) },
    ]);
    const ref = searchControls[0]!.ref;
    expect(await sdk.act({
      target: { ...searchTarget, ref },
      action: 'setValue',
      args: ['ChatGPT Pro 200'],
    })).toEqual({ ok: true });
    await expect(search).toHaveValue('ChatGPT Pro 200');
    await expect(row(REGULAR_ID)).toBeVisible();
    await expect(row(LATE_ID)).toHaveCount(0);
    await expect(rows).toHaveCount(1);
    expect(await sdk.changes()).toContainEqual(expect.objectContaining({
      ref, component: 'input', key: 'value', source: 'agent',
    }));
    await search.fill(LATE_PLAN);
    await expect(row(LATE_ID).getByText(LATE_PLAN, { exact: true })).toBeVisible();
    expect(metadataGets).toEqual([]);

    if (mobile) {
      await page.getByRole('button', { name: 'Open command palette' }).click();
    } else {
      await page.keyboard.press('ControlOrMeta+k');
    }
    const palette = page.getByRole('dialog', { name: 'Command palette' });
    const openPalette = {
      component: 'dialog',
      label: 'Command palette',
      state: { open: true },
    };
    await expect.poll(() => sdk.read(openPalette)).toHaveLength(1);
    const paletteSearch = palette.getByPlaceholder('Search or paste a request ID');
    await paletteSearch.fill('East workspace');
    await expect(palette.locator(`[data-value="upstream:${REGULAR_ID}"]`)).toContainText('ChatGPT Pro 200');
    await paletteSearch.fill('West workspace');
    const result = palette.locator(`[data-value="upstream:${LATE_ID}"]`);
    await expect(result).toContainText(LATE_PLAN);
    expect(metadataGets).toEqual([]);

    await result.click();
    await expect(palette).toBeHidden();
    await expect.poll(() => sdk.read(openPalette)).toHaveLength(0);
    const detail = page.locator('[data-detail-pane]');
    await expect(detail.getByText(LATE_EMAIL, { exact: true }).first()).toBeVisible();
    expect(metadataGets).toEqual([LATE_ID]);

    if (mobile) {
      await expect(list).toBeHidden();
      await detail.getByRole('button', { name: 'All upstreams' }).click();
      await expect(row(LATE_ID).getByText(LATE_PLAN, { exact: true })).toBeVisible();
      expect(metadataGets).toEqual([LATE_ID]);
    }
  });
}
