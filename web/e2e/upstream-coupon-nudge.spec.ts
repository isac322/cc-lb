import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

const NOW = Date.parse('2026-12-10T12:00:00Z') / 1000;

interface MockUpstream {
  id: string;
  name: string;
  kind: 'openai_oauth' | 'anthropic_oauth';
  windows: {
    window: string;
    utilization: number;
    resetsInSecs: number;
    credits?: {
      has_credits: boolean | null;
      balance: string | null;
    };
  }[];
  coupon:
    | {
        provider: 'openai';
        expiresInSecs: number;
        usedPercent: number;
        resetInSecs: number;
        count: number;
      }
    | {
        provider: 'anthropic';
        expiresInSecs: number;
        clears: string[];
        count: number;
      };
}

const OPENAI_FLEET: MockUpstream[] = [
  {
    id: 'openai-bale',
    name: 'ChatGPT Pro 200 · bale',
    kind: 'openai_oauth',
    windows: [
      { window: '7d', utilization: 1, resetsInSecs: 41 * 3600 },
      {
        window: 'overage',
        utilization: 0,
        resetsInSecs: 0,
        credits: { has_credits: true, balance: '4502.0000000000' },
      },
    ],
    coupon: {
      provider: 'openai',
      expiresInSecs: 7 * 86400,
      usedPercent: 100,
      resetInSecs: 41 * 3600,
      count: 2,
    },
  },
  {
    id: 'openai-isac',
    name: 'isac',
    kind: 'openai_oauth',
    windows: [
      { window: '5h', utilization: 0, resetsInSecs: 5 * 3600 },
      { window: '7d', utilization: 1, resetsInSecs: 132 * 3600 },
      {
        window: 'overage',
        utilization: 0,
        resetsInSecs: 0,
        credits: { has_credits: false, balance: '0' },
      },
    ],
    coupon: {
      provider: 'openai',
      expiresInSecs: 48 * 3600,
      usedPercent: 100,
      resetInSecs: 132 * 3600,
      count: 1,
    },
  },
  {
    id: 'openai-bh',
    name: 'bh322yoo',
    kind: 'openai_oauth',
    windows: [
      { window: '7d', utilization: 0.2, resetsInSecs: 60 * 3600 },
      {
        window: 'overage',
        utilization: 0,
        resetsInSecs: 0,
        credits: { has_credits: false, balance: '0' },
      },
    ],
    coupon: {
      provider: 'openai',
      expiresInSecs: 60 * 3600,
      usedPercent: 20,
      resetInSecs: 60 * 3600,
      count: 1,
    },
  },
  {
    id: 'openai-urgent',
    name: 'urgent-soon',
    kind: 'openai_oauth',
    windows: [
      { window: '7d', utilization: 0.11, resetsInSecs: 3 * 3600 },
      {
        window: 'overage',
        utilization: 0,
        resetsInSecs: 0,
        credits: { has_credits: false, balance: '0' },
      },
    ],
    coupon: {
      provider: 'openai',
      expiresInSecs: 5 * 3600,
      usedPercent: 11,
      resetInSecs: 3 * 3600,
      count: 1,
    },
  },
  {
    id: 'openai-shuwn',
    name: 'ChatGPT Pro 200 · shuwn',
    kind: 'openai_oauth',
    windows: [
      { window: '7d', utilization: 0.11, resetsInSecs: 163 * 3600 },
      {
        window: 'overage',
        utilization: 0,
        resetsInSecs: 0,
        credits: { has_credits: false, balance: '0' },
      },
    ],
    coupon: {
      provider: 'openai',
      expiresInSecs: 14 * 86400,
      usedPercent: 11,
      resetInSecs: 163 * 3600,
      count: 2,
    },
  },
];

const ANTHROPIC_FLEET: MockUpstream[] = [
  {
    id: 'claude-full-quiet',
    name: 'Claude Max · full',
    kind: 'anthropic_oauth',
    windows: [
      { window: '5h', utilization: 0.2, resetsInSecs: 3 * 3600 },
      { window: '7d', utilization: 1, resetsInSecs: 40 * 3600 },
    ],
    coupon: {
      provider: 'anthropic',
      expiresInSecs: 10 * 86400,
      clears: ['7d'],
      count: 2,
    },
  },
  {
    id: 'claude-before-reset',
    name: 'Claude Max · before reset',
    kind: 'anthropic_oauth',
    windows: [
      { window: '5h', utilization: 0.15, resetsInSecs: 3 * 3600 },
      { window: '7d', utilization: 0.45, resetsInSecs: 110 * 3600 },
    ],
    coupon: {
      provider: 'anthropic',
      expiresInSecs: 48 * 3600,
      clears: ['7d'],
      count: 1,
    },
  },
  {
    id: 'claude-expiry',
    name: 'Claude Max · 4h expiry',
    kind: 'anthropic_oauth',
    windows: [
      { window: '5h', utilization: 0.15, resetsInSecs: 3 * 3600 },
      { window: '7d', utilization: 0.25, resetsInSecs: 80 * 3600 },
    ],
    coupon: {
      provider: 'anthropic',
      expiresInSecs: 4 * 3600,
      clears: ['7d'],
      count: 1,
    },
  },
  {
    id: 'claude-quiet',
    name: 'Claude Max · quiet',
    kind: 'anthropic_oauth',
    windows: [
      { window: '5h', utilization: 0.1, resetsInSecs: 3 * 3600 },
      { window: '7d', utilization: 0.2, resetsInSecs: 120 * 3600 },
    ],
    coupon: {
      provider: 'anthropic',
      expiresInSecs: 12 * 86400,
      clears: ['7d'],
      count: 3,
    },
  },
];

async function installProviderFixture(
  page: Page,
  fleet: readonly MockUpstream[],
  theme: 'dark' | 'light',
) {
  await page.clock.install({ time: new Date(NOW * 1000) });
  await page.addInitScript((selectedTheme: 'dark' | 'light') => {
    localStorage.setItem('cc-lb-admin-token', 'synthetic-e2e-token');
    localStorage.setItem('cclb.locale', 'en-US');
    localStorage.setItem('cclb.theme', selectedTheme);
  }, theme);

  const upstreams = fleet.map((entry) => ({
    id: entry.id,
    name: entry.name,
    kind: entry.kind,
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
  }));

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
        display_name: 'Synthetic QA',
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
        uptime_secs: 1,
      });
    }
    if (path === '/admin/v1/upstreams') return json({ upstreams });
    if (path.endsWith('/oauth/status')) {
      const id = path.split('/').at(-3) ?? '';
      return json({
        upstream_id: id,
        kind: upstreams.find((u) => u.id === id)?.kind ?? 'openai_oauth',
        has_credentials: true,
        status: 'active',
        expires_at_unix_secs: NOW + 3600,
        refresh_token_present: true,
        scopes: [],
      });
    }
    const couponDetail =
      /^\/admin\/v1\/upstreams\/([^/]+)\/limit-resets$/.exec(path);
    if (path === '/admin/v1/upstreams/limit-resets' || couponDetail) {
      const payload = {
        upstreams: fleet.map((entry) =>
          entry.coupon.provider === 'openai'
            ? {
                upstream_id: entry.id,
                provider: 'openai',
                account_id: `${entry.id}-acc`,
                organization_id: null,
                cedar_ember: null,
                openai: {
                  available_count: entry.coupon.count,
                  manual_redemption: {
                    windows: [
                      {
                        window: '7d',
                        used_percent: entry.coupon.usedPercent,
                        resets_at_unix_secs: NOW + entry.coupon.resetInSecs,
                        duration_seconds: 604800,
                      },
                    ],
                  },
                  credits: Array.from({ length: entry.coupon.count }, (_, i) => ({
                    id: `${entry.id}-credit-${i}`,
                    reset_type: 'codex_rate_limits',
                    status: 'available',
                    is_supported_by_plan: true,
                    granted_at: new Date((NOW - 86400) * 1000).toISOString(),
                    expires_at: new Date(
                      (NOW + entry.coupon.expiresInSecs) * 1000,
                    ).toISOString(),
                    title: 'Full reset',
                    description: null,
                  })),
                },
              }
            : {
                upstream_id: entry.id,
                provider: 'anthropic',
                account_id: `${entry.id}-acc`,
                organization_id: `${entry.id}-org`,
                openai: null,
                cedar_ember: {
                  eligible: true,
                  ineligible_reason: null,
                  at_limit: null,
                  grants: [
                    {
                      id: `${entry.id}-grant`,
                      label: 'Weekly reset',
                      type: 'weekly',
                      gives_back_weekly: false,
                      unavailable_reason: null,
                      resets_total: entry.coupon.count,
                      resets_left: entry.coupon.count,
                      starts_at: null,
                      ends_at: new Date(
                        (NOW + entry.coupon.expiresInSecs) * 1000,
                      ).toISOString(),
                      clears: entry.coupon.clears,
                      paused: false,
                      usable_now: true,
                      use_requires_limit: false,
                      percent_used: {},
                      blocking: [],
                    },
                  ],
                  next_grant_id: null,
                  weekly_resets_at: null,
                  cooldown_until: null,
                },
              },
        ),
      };
      if (!couponDetail) return json(payload);
      const coupon = payload.upstreams.find(
        (entry) => entry.upstream_id === couponDetail[1],
      );
      if (coupon) return json(coupon);
    }
    if (path === '/admin/v1/principals') {
      return json({ principals: [{ id: 'p1', name: 'Main principal' }] });
    }
    if (path === '/admin/v1/plugins/registry') return json({ entries: [] });
    if (path === '/admin/v1/status') {
      return json({
        version: 'fixture',
        git_sha: 'fixture',
        uptime_secs: 1,
        generation: 1,
        build: { rust_version: 'fixture', profile: 'debug', target: 'fixture' },
        upstreams: upstreams.map((u) => ({
          id: u.id,
          name: u.name,
          status: 'active',
          last_apply_at_unix_secs: null,
          last_apply_error: null,
        })),
      });
    }
    if (path === '/admin/v1/dashboard/summary') {
      return json({
        range: '24h',
        step: 'hour',
        window_start_unix_secs: NOW - 86400,
        window_end_unix_secs: NOW,
        totals: {
          request_count: 10,
          input_tokens: 1000,
          output_tokens: 200,
          cache_creation_input_tokens: 0,
          cache_read_input_tokens: 0,
          error_count: 0,
          error_rate: 0,
          virtual_cost_micros: 0,
          avg_latency_ms: 10,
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
        window_start_unix_secs: NOW - 86400,
        window_end_unix_secs: NOW,
        observed: true,
        series: [],
      });
    }
    if (path === '/admin/v1/events/recent') {
      return json({ events: [], observed: true, count: 0, limit: 200 });
    }
    if (path === '/admin/v1/events/stream') {
      return route.fulfill({
        status: 200,
        contentType: 'text/event-stream',
        body: ': connected\n\n',
      });
    }
    if (path === '/admin/v1/subscription-quotas/latest') {
      const requested = url.searchParams.get('windows')?.split(',');
      return json({
        now_unix_secs: NOW,
        max_staleness_secs: 300,
        upstreams: fleet.map((entry) => ({
          upstream_id: entry.id,
          upstream_name: entry.name,
          windows: entry.windows
            .filter((w) => !requested || requested.includes(w.window))
            .map((w) => ({
              window: w.window,
              state: 'fresh',
              source: 'api',
              utilization: w.credits ? null : w.utilization,
              status: null,
              resets_at_unix_secs: w.credits ? null : NOW + w.resetsInSecs,
              surpassed_threshold: null,
              representative_claim: null,
              disabled_reason: null,
              extra_usage_enabled: null,
              extra_usage_monthly_limit: null,
              extra_usage_used_credits: null,
              credits: w.credits
                ? {
                    has_credits: w.credits.has_credits,
                    unlimited: false,
                    limit_reached: false,
                    balance: w.credits.balance,
                    approx_local_messages: null,
                    approx_cloud_messages: null,
                  }
                : undefined,
              observed_at_unix_millis: NOW * 1000,
              age_secs: 0,
            })),
          period_unknown_meters: [],
        })),
      });
    }
    if (path === '/admin/v1/subscription-quotas/pool-history') {
      return json({ now_unix_secs: NOW, windows: [] });
    }
    if (path === '/admin/v1/subscription-quotas/credit-history') {
      return json({
        now_unix_secs: NOW,
        since_unix_secs: NOW - 7200,
        until_unix_secs: NOW,
        max_staleness_secs: 300,
        upstreams: fleet
          .filter((entry) => entry.kind === 'openai_oauth')
          .map((entry) => {
            const creditWindow = entry.windows.find((w) => w.credits);
            const balance = creditWindow?.credits?.balance ?? null;
            return {
              upstream_id: entry.id,
              latest: {
                balance,
                observed_at_unix_millis: balance ? NOW * 1000 : null,
                state: balance ? 'fresh' : 'unknown',
              },
              series: balance
                ? [
                    {
                      at_unix_millis: (NOW - 3600) * 1000,
                      balance: '4600.0000000000',
                      observed_at_unix_millis: (NOW - 3600) * 1000,
                      contributing_upstreams: 1,
                      eligible_upstreams: 1,
                    },
                    {
                      at_unix_millis: NOW * 1000,
                      balance,
                      observed_at_unix_millis: NOW * 1000,
                      contributing_upstreams: 1,
                      eligible_upstreams: 1,
                    },
                  ]
                : [],
            };
          }),
        pool: {
          latest: {
            at_unix_millis: NOW * 1000,
            balance: '4502.0000000000',
            observed_at_unix_millis: NOW * 1000,
            contributing_upstreams: 1,
            eligible_upstreams: 1,
          },
          series: [],
        },
      });
    }
    if (path === '/admin/v1/subscription-quotas/series') {
      return json({
        since_unix_secs: Number(url.searchParams.get('since_unix_secs')),
        until_unix_secs: Number(url.searchParams.get('until_unix_secs')),
        bucket_secs: Number(url.searchParams.get('bucket_secs')),
        source: 'merged',
        series: [],
      });
    }
    return route.fulfill({
      status: 404,
      contentType: 'application/json',
      body: JSON.stringify({ error: `Unmapped fixture: ${path}` }),
    });
  });
}

for (const theme of ['dark', 'light'] as const) {
  for (const width of [390, 1440] as const) {
    test(`OpenAI Upstreams table hides sparkline and highlights urgent coupons (${width}px, ${theme})`, async ({
      page,
    }, testInfo) => {
      await page.setViewportSize({ width, height: 900 });
      await installProviderFixture(page, OPENAI_FLEET, theme);
      await page.goto('/providers/openai');
      const rows = page.getByTestId('upstream-usage-row');
      await expect(rows).toHaveCount(OPENAI_FLEET.length);

      const mini = page.getByTestId('codex-credit-mini');
      await expect(mini).toHaveCount(1);
      await expect(mini).toHaveText('4,502');
      await expect(mini.locator('svg')).toHaveCount(0);

      const baleTrigger = page.getByRole('button', {
        name: /^Coupons for ChatGPT Pro 200 · bale:/,
      });
      await expect(baleTrigger).toHaveAttribute('data-nudge', 'quiet');
      await expect(baleTrigger).not.toHaveAttribute('data-expires-soon');

      const isacTrigger = page.getByRole('button', {
        name: /^Coupons for isac:/,
      });
      await expect(isacTrigger).toHaveAttribute('data-nudge', 'expiry');
      await expect(isacTrigger).toHaveAttribute('data-expires-soon', 'true');

      const bhTrigger = page.getByRole('button', {
        name: 'Coupons for bh322yoo: 1, Expires before reset',
      });
      // A coupon that expires exactly at the covered reset is at risk even at 20% usage.
      await expect(bhTrigger).toHaveAttribute('data-expires-soon', 'true');

      const urgentTrigger = page.getByRole('button', {
        name: 'Coupons for urgent-soon: 1, Reset expiring soon',
      });
      // The 24-hour warning still applies when the natural reset comes first.
      await expect(urgentTrigger).toHaveAttribute('data-expires-soon', 'true');

      const shuwnTrigger = page.getByRole('button', {
        name: /^Coupons for ChatGPT Pro 200 · shuwn:/,
      });
      await expect(shuwnTrigger).toHaveAttribute('data-nudge', 'quiet');

      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= window.innerWidth,
        ),
      ).toBe(true);

      const table = page
        .getByRole('list', { name: 'Upstream usage per window' })
        .locator('..');
      await table.screenshot({
        path: testInfo.outputPath(`openai-table-${width}-${theme}.png`),
      });
    });
  }
}

test('Anthropic Upstreams table highlights before-reset and 24h expiry coupons', async ({
  page,
}, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installProviderFixture(page, ANTHROPIC_FLEET, 'dark');
  await page.goto('/providers/anthropic');
  await expect(page.getByTestId('upstream-usage-row')).toHaveCount(
    ANTHROPIC_FLEET.length,
  );
  await expect(
    page.getByRole('button', { name: /^Coupons for Claude Max · full:/ }),
  ).toHaveAttribute('data-nudge', 'quiet');
  const beforeReset = page.getByRole('button', {
    name: /^Coupons for Claude Max · before reset:/,
  });
  await expect(beforeReset).toHaveAttribute('data-expires-soon', 'true');
  await expect(
    page.getByRole('button', { name: /^Coupons for Claude Max · 4h expiry:/ }),
  ).toHaveAttribute('data-expires-soon', 'true');
  await expect(
    page.getByRole('button', { name: /^Coupons for Claude Max · quiet:/ }),
  ).toHaveAttribute('data-nudge', 'quiet');

  const table = page
    .getByRole('list', { name: 'Upstream usage per window' })
    .locator('..');
  await table.screenshot({
    path: testInfo.outputPath('anthropic-table-1440-dark.png'),
  });

  // The highlighted entry opens the coupon review for its own upstream.
  await beforeReset.click();
  const couponDialog = page.getByRole('dialog', { name: 'Use a reset coupon?' });
  await expect(
    couponDialog.getByText('Claude Max · before reset', { exact: true }),
  ).toBeVisible();
  await expect(
    couponDialog.getByText('Expires', { exact: true }),
  ).toBeVisible();
  const sdk = uiSdkFor(page);
  const openCouponDialog = {
    component: 'dialog',
    label: 'Use a reset coupon?',
    state: { open: true },
  };
  await expect.poll(() => sdk.read(openCouponDialog)).toHaveLength(1);
  await couponDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect.poll(() => sdk.read(openCouponDialog)).toHaveLength(0);
});
