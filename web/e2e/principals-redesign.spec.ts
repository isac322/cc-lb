import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

const PRINCIPAL_PROD = 'prn-prod';
const PRINCIPAL_HUMAN = 'prn-human';
const PRINCIPAL_DISABLED = 'prn-disabled';

const json = (body: unknown, status = 200) => ({
  status,
  contentType: 'application/json',
  body: JSON.stringify(body),
});

async function installPrincipalsFixtures(page: Page, theme: 'dark' | 'light' = 'dark') {
  await page.addInitScript((selectedTheme) => {
    localStorage.setItem('cc-lb-admin-token', 'test-token');
    localStorage.setItem('cclb.theme', selectedTheme);
    localStorage.setItem('cclb.locale', 'en-US');
  }, theme);

  await page.route('**/admin/health', (route) =>
    route.fulfill(json({ status: 'ok', version: '0.6.4' })),
  );
  await page.route('**/admin/v1/auth/session', (route) =>
    route.fulfill(
      json({
        authority: 'e2e',
        subject: 'operator',
        kind: 'human',
        provider_id: 'static-token',
        email: 'isac@runbear.io',
        display_name: 'Isac',
        expires_at_unix_secs: null,
        auth_mode: 'static_token',
        ...ENROLLED_SESSION_POLICY,
      }),
    ),
  );
  await page.route('**/admin/v1/status', (route) =>
    route.fulfill(
      json({
        status: 'ok',
        version: '0.6.4',
        git_sha: 'fixture',
        uptime_secs: 1,
        build: { rust_version: 'fixture', profile: 'dev', target: 'fixture' },
        generation: 1,
        upstreams: [],
      }),
    ),
  );
  await page.route('**/admin/v1/config**', (route) =>
    route.fulfill(
      json({
        effective_config: {
          openai_oauth_compat: {
            store_true: 'coerce',
            sampling: 'drop',
            logprobs: 'drop',
            truncation_auto: 'emulate',
            prompt_cache_in_memory: 'drop',
            prompt_cache_breakpoint: 'drop',
            prompt_cache_options: 'drop',
            system_message_type: 'drop',
            service_tier: 'coerce',
            web_search_preview: 'coerce',
            metadata: 'drop_echo',
            max_tool_calls: 'drop',
            background: 'drop',
            hosted_tools: 'drop_tool',
            compact: 'emulate',
            chat_n: 'emulate',
            chat_stop: 'emulate',
            chat_seed_penalties: 'drop',
            transcription: 'disabled',
          },
        },
      }),
    ),
  );
  await page.route('**/admin/v1/upstreams', (route) =>
    route.fulfill(
      json({
        upstreams: [
          {
            id: 'anthropic-sub-01',
            name: 'Anthropic Sub',
            kind: 'anthropic_oauth',
            enabled: true,
            base_url: null,
            spec_revision: 1,
            warmup_enabled: false,
            warmup_dialect_plugin: null,
            status: {
              last_apply_error: null,
              last_apply_at_unix_secs: null,
              last_warmup_at_unix_secs: null,
            },
          },
          {
            id: 'openai-codex-01',
            name: 'OpenAI Codex',
            kind: 'openai_oauth',
            enabled: true,
            base_url: null,
            spec_revision: 1,
            warmup_enabled: false,
            warmup_dialect_plugin: null,
            status: {
              last_apply_error: null,
              last_apply_at_unix_secs: null,
              last_warmup_at_unix_secs: null,
            },
          },
        ],
      }),
    ),
  );
  await page.route('**/admin/v1/principals', (route) =>
    route.fulfill(
      json({
        principals: [
          {
            id: PRINCIPAL_PROD,
            name: 'claude-team-prod',
            kind: 'machine',
            enabled: true,
            revision: 3,
            allowed_models: ['claude-sonnet-4-6'],
            allowed_upstreams: [],
            default_limits: [{ kind: 'requests', window_secs: 60, cap_micros: 120 }],
            cache_keepalive: { enabled: true },
            openai_oauth_compat: { sampling: 'reject', service_tier: 'reject' },
          },
          {
            id: PRINCIPAL_HUMAN,
            name: 'isac-macbook',
            kind: 'human',
            enabled: true,
            revision: 1,
            allowed_models: [],
            allowed_upstreams: [],
            default_limits: [],
            cache_keepalive: null,
          },
          {
            id: PRINCIPAL_DISABLED,
            name: 'ci-eval-runner',
            kind: 'machine',
            enabled: false,
            revision: 2,
            allowed_models: [],
            allowed_upstreams: [],
            default_limits: [],
            cache_keepalive: null,
          },
        ],
      }),
    ),
  );
  await page.route('**/admin/v1/dashboard/usage**', (route) => {
    const url = new URL(route.request().url());
    const groupBy = url.searchParams.get('group_by');
    if (groupBy === 'principal') {
      return route.fulfill(
        json({
          series: [
            { key: PRINCIPAL_PROD, buckets: [{ bucket_start_unix_secs: 0, request_count: 4820, input_tokens: 34000000, output_tokens: 1900000, error_count: 14, virtual_cost_micros: 142800000, priced_request_count: 4820 }] },
            { key: PRINCIPAL_HUMAN, buckets: [{ bucket_start_unix_secs: 0, request_count: 342, input_tokens: 3900000, output_tokens: 210000, error_count: 0, virtual_cost_micros: 19400000, priced_request_count: 342 }] },
          ],
        }),
      );
    }
    return route.fulfill(
      json({
        series: [
          { key: 'anthropic', buckets: [{ bucket_start_unix_secs: 0, request_count: 3910, input_tokens: 34200000, output_tokens: 1900000, error_count: 9, virtual_cost_micros: 118200000, priced_request_count: 3910 }] },
          { key: 'openai', buckets: [{ bucket_start_unix_secs: 0, request_count: 910, input_tokens: 6100000, output_tokens: 620000, error_count: 5, virtual_cost_micros: 24600000, priced_request_count: 910 }] },
        ],
      }),
    );
  });
  await page.route('**/admin/v1/principals/*/keys', (route) =>
    route.fulfill(json({ keys: [] })),
  );
  await page.route('**/admin/v1/principals/*/plugin-chain**', (route) =>
    route.fulfill(json({ entries: [] })),
  );
  await page.route('**/admin/v1/principals/*/router-terminal', (route) =>
    route.fulfill(json({ strategy: 'first-pick', revision: 1 })),
  );
  await page.route('**/admin/v1/principals/*/cache-keepalive/summary', (route) =>
    route.fulfill(
      json({
        renewing_now: 4,
        sessions_last_5m: 19,
        retained_successful_hits: 312,
        net_saved_usd_micros: 18400000,
        evidence_status: 'observed',
      }),
    ),
  );
  await page.route('**/admin/v1/plugins**', (route) =>
    route.fulfill(json({ entries: [] })),
  );
  await page.route('**/admin/v1/federation/**', (route) => {
    const p = new URL(route.request().url()).pathname;
    if (p.endsWith('/issuers')) return route.fulfill(json({ issuers: [] }));
    if (p.endsWith('/rules')) return route.fulfill(json({ rules: [] }));
    return route.fulfill(json({ identities: [] }));
  });
  await page.route('**/admin/v1/events/stream**', (route) =>
    route.fulfill({ status: 200, contentType: 'text/event-stream', body: '' }),
  );
}

test.describe('Principals S1 sidebar + U1 usage + Thin Identity Record', () => {
  test('S1 sidebar search, faceted filter popover, explicit sort menu, U1 usage order, and drawers work at 1440px and 390px', async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(err.message));

    await installPrincipalsFixtures(page, 'dark');
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/principals?selectedId=${PRINCIPAL_PROD}`);

    // 1. S1 Sidebar always-on search + Filter popover + explicit Sort popover
    await expect(page.getByTestId('entity-list-search')).toBeVisible();
    await expect(page.getByTestId('principal-filter-trigger')).toBeVisible();
    await expect(page.getByTestId('principal-sort-trigger')).toContainText('Sort: Name');

    await page.getByTestId('principal-filter-trigger').click();
    await expect(page.getByTestId('principal-filter-popover')).toBeVisible();
    await expect
      .poll(() =>
        uiSdkFor(page).read({
          component: 'popover',
          label: 'Filter',
          state: { open: true },
        }),
      )
      .toHaveLength(1);
    await page.getByRole('button', { name: /Disabled only/ }).click();
    await expect(page.getByTestId('principal-active-filter-pill')).toContainText('Disabled');
    await expect(page.locator('aside button', { hasText: 'ci-eval-runner' })).toBeVisible();
    await page.getByRole('button', { name: 'Clear active filters' }).click();
    await expect(page.getByTestId('principal-active-filter-pill')).toHaveCount(0);

    // 2. U1 Usage: 4-column non-table breakdown + Open in Logs to the LEFT of rightmost time range
    const usageCols = page.getByTestId('principal-usage-columns');
    await expect(usageCols).toBeVisible();
    await expect(usageCols.locator('table')).toHaveCount(0);
    const logsBox = await page.getByRole('link', { name: /Open in Logs/ }).boundingBox();
    const rangeBox = await page.getByLabel('Usage time range').boundingBox();
    expect(logsBox).not.toBeNull();
    expect(rangeBox).not.toBeNull();
    expect((logsBox?.x ?? 0) + (logsBox?.width ?? 0)).toBeLessThanOrEqual((rangeBox?.x ?? 0) + 1);

    // 2b. Whole-dollar cost display (no decimals), fixed '/' I/O alignment, right-aligned sides, and 4-col baseline parity
    await expect(page.getByTestId('principal-usage-total-cost')).toHaveText('$143');
    const alignment = await page.evaluate(() => {
      const seps = Array.from(document.querySelectorAll('[data-testid="usage-io-sep"]')).map(
        (el) => el.getBoundingClientRect().left,
      );
      const ins = Array.from(document.querySelectorAll('[data-testid="usage-io-in"]')).map(
        (el) => getComputedStyle(el).textAlign,
      );
      const outs = Array.from(document.querySelectorAll('[data-testid="usage-io-out"]')).map(
        (el) => getComputedStyle(el).textAlign,
      );
      const firstRowTops = [
        'usage-row-req',
        'usage-row-io',
        'usage-row-err',
        'usage-row-cost',
      ].map((id) => document.querySelector(`[data-testid="${id}"]`)?.getBoundingClientRect().top ?? -1);
      return { seps, ins, outs, firstRowTops };
    });
    expect(alignment.seps.length).toBe(2);
    expect(Math.abs(alignment.seps[0] - alignment.seps[1])).toBeLessThanOrEqual(0.5);
    expect(alignment.ins.every((t) => t === 'right')).toBe(true);
    expect(alignment.outs.every((t) => t === 'right')).toBe(true);
    const minTop = Math.min(...alignment.firstRowTops);
    const maxTop = Math.max(...alignment.firstRowTops);
    expect(maxTop - minTop).toBeLessThanOrEqual(1);

    // 3. No 500-row Recent requests section
    await expect(page.getByRole('heading', { name: /^Recent requests/ })).toHaveCount(0);

    // 4. Policy drawer & 19-field OpenAI OAuth compat drawer
    await page.getByTestId('open-policy-drawer').click();
    await expect(page.getByTestId('principal-policy-drawer')).toBeVisible();
    await page.getByRole('dialog', { name: 'Routing & shaping policy' }).getByRole('button', { name: 'Close' }).click();

    await page.getByTestId('open-openai-compat-drawer').click();
    await expect(page.getByTestId('openai-oauth-compat-drawer')).toBeVisible();
    await expect(page.getByTestId('openai-oauth-compat-overrides-toggle')).toContainText('Overrides only (2)');
    const readCompatDrawer = () =>
      uiSdkFor(page).read({
        component: 'dialog',
        label: 'Public OpenAI API compatibility',
        state: { open: true },
      });
    await expect.poll(readCompatDrawer).toHaveLength(1);

    const drawer = page.getByRole('dialog', { name: 'Public OpenAI API compatibility' });
    const overrides = drawer.getByRole('button', { name: 'Overrides only (2)', exact: true });
    const sampling = drawer.getByRole('combobox', { name: 'Sampling controls', exact: true });
    const sdk = uiSdkFor(page);
    const overrideToggle = { component: 'button', label: 'Overrides only (2)' };
    await expect(overrides).toHaveAttribute('aria-pressed', 'true');
    await expect(drawer.getByRole('combobox')).toHaveCount(2);
    expect(await sdk.act({ target: overrideToggle, action: 'press' })).toEqual({ ok: true });
    await expect(overrides).toHaveAttribute('aria-pressed', 'false');
    await expect(drawer.getByRole('combobox')).toHaveCount(16);
    await expect(sampling).toHaveText('Reject the request');
    await expect(drawer.getByRole('button', { name: 'Save changes' })).toBeDisabled();
    await drawer.getByRole('button', { name: 'Close' }).click();
    await expect.poll(readCompatDrawer).toHaveLength(0);

    // 5. Exception-first Access on unrestricted principal
    await page.locator('aside button', { hasText: 'isac-macbook' }).click();
    await expect(page.getByTestId('access-unrestricted-summary')).toBeVisible();

    // 6. Zero horizontal overflow at 1440px, 768px, and 390px
    for (const width of [1440, 768, 390]) {
      await page.setViewportSize({ width, height: 844 });
      const overflow = await page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      );
      expect(overflow, `overflow at ${width}px`).toBeLessThanOrEqual(1);
    }

    expect(errors).toEqual([]);
  });

  test('Upstreams S1 sidebar matches Principals: always-on search, orthogonal Filter popover, explicit Sort popover', async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(err.message));

    await installPrincipalsFixtures(page, 'dark');
    await page.route('**/admin/v1/subscription-quotas/latest**', (route) =>
      route.fulfill(json({ upstreams: [] })),
    );
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/upstreams');

    await expect(page.getByTestId('upstream-sidebar-toolbar')).toBeVisible();
    await expect(page.getByTestId('entity-list-search')).toBeVisible();
    await expect(page.getByTestId('upstream-filter-trigger')).toBeVisible();
    await expect(page.getByTestId('upstream-sort-trigger')).toContainText('Sort: Attention');

    await page.getByTestId('upstream-filter-trigger').click();
    await expect(page.getByTestId('upstream-filter-popover')).toBeVisible();
    await page
      .getByTestId('upstream-filter-popover')
      .getByRole('button', { name: 'Subscription' })
      .click();
    await expect(page.getByTestId('upstream-active-filter-pill')).toContainText('Subscription');
    await page.getByRole('button', { name: 'Clear active filters' }).click();
    await expect(page.getByTestId('upstream-active-filter-pill')).toHaveCount(0);

    await page.getByTestId('upstream-sort-trigger').click();
    await expect(page.getByTestId('upstream-sort-popover')).toBeVisible();
    const readOpenSort = () =>
      uiSdkFor(page).read({ component: 'popover', state: { open: true } });
    await expect.poll(readOpenSort).toHaveLength(1);
    await page.getByRole('button', { name: 'Name (A–Z)' }).click();
    await expect(page.getByTestId('upstream-sort-trigger')).toContainText('Sort: Name');
    await expect.poll(readOpenSort).toHaveLength(0);

    const sdk = uiSdkFor(page);
    expect(await sdk.act({
      target: { component: 'popover', label: 'Filter' }, action: 'setOpen', args: [true],
    })).toEqual({ ok: true });
    await expect(page.getByTestId('upstream-filter-popover')).toBeVisible();
    expect(await sdk.act({
      target: { component: 'button', label: 'Subscription' }, action: 'press',
    })).toEqual({ ok: true });
    await expect(page.getByTestId('upstream-active-filter-pill')).toContainText('Subscription');
    await expect(page.getByTestId('upstream-filter-popover')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('upstream-filter-popover')).toBeHidden();
    await expect(page.getByTestId('upstream-sort-trigger')).toContainText('Sort: Name');

    expect(errors).toEqual([]);
  });
});
