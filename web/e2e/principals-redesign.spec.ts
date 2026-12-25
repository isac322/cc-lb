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
            cache_keepalive: {
              enabled: true,
              refresh_lead_time_5m_secs: 30,
              refresh_lead_time_1h_secs: 300,
              max_refreshes_per_session: 6,
              max_total_duration_secs: 14400,
              snapshot_max_bytes: 8388608,
              min_cache_tokens: 10000,
              classifier: {
                openai_responses_enabled: false,
                extra_wait_for_user_tools: [],
                treat_end_turn_as_ambiguous: false,
              },
            },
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
  await page.route('**/admin/v1/principals/*/cache-keepalive**', (route) =>
    route.fulfill(
      json({
        summary: {
          renewing_now: 4,
          sessions_last_5m: 19,
          retained_successful_hits: 312,
          cost_saved: 18.4,
          total_spent: 1.6,
          total_avoided: 20,
          unlisted_sessions: 0,
          unlisted_renewals: 0,
          unlisted_spent: 0,
          unlisted_net: 0,
          evidence_status: 'observed',
          unknown_cycles: 0,
          not_needed_cycles: 0,
          retained_from_ms: 0,
        },
        groups: null,
        rows: [],
        next_cursor: null,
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

test.describe('Principals', () => {
  test('filters, tabs, drawers and links work, and nothing scrolls sideways', async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on('pageerror', (err) => errors.push(err.message));
    await installPrincipalsFixtures(page, 'dark');
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/principals?selectedId=${PRINCIPAL_PROD}`);

    // Filter: the choice shows as a pill and can be cleared.
    await page.getByTestId('principal-filter-trigger').click();
    await expect
      .poll(() =>
        uiSdkFor(page).read({
          component: 'popover',
          label: 'Filter',
          state: { open: true },
        }),
      )
      .toHaveLength(1);
    const filter = page.getByTestId('principal-filter-popover');
    await filter.getByRole('radio', { name: /^Off/ }).click();
    await page.keyboard.press('Escape');
    const list = page.getByRole('complementary', { name: 'Principals list' });
    await expect(list.locator('[data-entity-id]')).toHaveCount(1);
    await expect(page.getByTestId('principal-active-filter-pill')).toContainText(
      'Off',
    );
    await page.getByRole('button', { name: 'Clear filter: Off' }).click();
    await expect(list.locator('[data-entity-id]')).toHaveCount(3);

    // Cost, tokens and keepalive are there on arrival.
    await expect(page.getByTestId('principal-usage-total-cost')).toBeVisible();
    await expect(page.getByTestId('cost-share-row').first()).toContainText(
      '34,200,000',
    );
    await expect(
      page.getByTestId('cache-keepalive-metric-value'),
    ).toContainText('Saved $18.40');

    // The caps shortcut lands in the open caps editor.
    await page.getByRole('button', { name: 'Edit caps' }).click();
    await expect(page.getByRole('button', { name: 'Add cap' })).toBeVisible();
    await expect(page).toHaveURL(/view=policy/);
    await page.getByRole('button', { name: 'Cancel' }).click();

    // Drawers of the routing tab.
    await page.getByRole('tab', { name: 'Routing' }).click();
    await page
      .getByRole('button', { name: 'Open how it picks an upstream' })
      .click();
    await expect(page.getByTestId('principal-policy-drawer')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('principal-policy-drawer')).toBeHidden();
    await page.getByRole('button', { name: 'Open OpenAI compatibility' }).click();
    const compat = page.getByTestId('openai-oauth-compat-drawer');
    await expect(compat).toBeVisible();
    await expect(compat.getByRole('button', { name: /Save/ })).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(compat).toBeHidden();

    // Back and forth in history follows the selected principal.
    await list.locator(`[data-entity-id="${PRINCIPAL_HUMAN}"]`).click();
    await expect(
      page.getByRole('heading', { level: 2, name: 'isac-macbook' }),
    ).toBeVisible();
    await page.goBack();
    await expect(
      page.getByRole('heading', { level: 2, name: 'claude-team-prod' }),
    ).toBeVisible();

    for (const width of [1440, 768, 390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      for (const tab of ['Cost and keepalive', 'Policy', 'Keys and sign-in', 'Routing']) {
        await page.getByRole('tab', { name: tab }).click();
        const overflow = await page.evaluate(
          () =>
            document.documentElement.scrollWidth -
            document.documentElement.clientWidth,
        );
        expect(overflow, `${tab} at ${width}px`).toBeLessThanOrEqual(1);
      }
    }
    expect(errors).toEqual([]);
  });

  test('on a phone the list and one principal take turns', async ({ page }) => {
    await installPrincipalsFixtures(page, 'light');
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto('/principals');
    const list = page.getByRole('complementary', { name: 'Principals list' });
    await expect(list).toBeVisible();
    await expect(page.getByTestId('principal-detail-pane')).toBeHidden();
    await list.locator(`[data-entity-id="${PRINCIPAL_PROD}"]`).click();
    await expect(page.getByTestId('principal-usage-total-cost')).toBeVisible();
    await expect(list).toBeHidden();
    await page.getByRole('button', { name: 'All principals' }).click();
    await expect(list).toBeVisible();
  });

  test('the Upstreams list has the same search, filter and sort', async ({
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
    await expect(page.getByTestId('upstream-sort-trigger')).toContainText('Sort: Problems first');

    await page.getByTestId('upstream-filter-trigger').click();
    await expect(page.getByTestId('upstream-filter-popover')).toBeVisible();
    await page
      .getByTestId('upstream-filter-popover')
      .getByRole('radio', { name: 'Subscription' })
      .click();
    await expect(page.getByTestId('upstream-active-filter-pill')).toContainText('Subscription');
    // The open filter lies over its own chip.
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: 'Clear filter: Subscription' }).click();
    await expect(page.getByTestId('upstream-active-filter-pill')).toHaveCount(0);

    await page.getByTestId('upstream-sort-trigger').click();
    await expect(page.getByTestId('upstream-sort-popover')).toBeVisible();
    const readOpenSort = () =>
      uiSdkFor(page).read({ component: 'popover', state: { open: true } });
    await expect.poll(readOpenSort).toHaveLength(1);
    await page.getByRole('radio', { name: 'Name', exact: true }).click();
    await expect(page.getByTestId('upstream-sort-trigger')).toContainText('Sort: Name');
    await expect.poll(readOpenSort).toHaveLength(0);

    const sdk = uiSdkFor(page);
    expect(await sdk.act({
      target: { component: 'popover', label: 'Filter' }, action: 'setOpen', args: [true],
    })).toEqual({ ok: true });
    await expect(page.getByTestId('upstream-filter-popover')).toBeVisible();
    expect(await sdk.act({
      target: { component: 'radio', label: 'Signs in with' },
      action: 'setValue',
      args: ['oauth'],
    })).toEqual({ ok: true });
    await expect(page.getByTestId('upstream-active-filter-pill')).toContainText('Subscription');
    await expect(page.getByTestId('upstream-filter-popover')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('upstream-filter-popover')).toBeHidden();
    await expect(page.getByTestId('upstream-sort-trigger')).toContainText('Sort: Name');

    expect(errors).toEqual([]);
  });
});
