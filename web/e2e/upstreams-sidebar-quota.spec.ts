import { expect, type Page, test } from './ui-sdk';
import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import type { AuthSession, QuotaSnapshot } from '../src/lib/api';

type UpstreamFixture = {
  id: string;
  name: string;
  kind: 'anthropic_api_key' | 'anthropic_oauth';
  enabled: boolean;
  spec_revision: number;
  base_url: string;
  warmup_enabled: boolean;
  warmup_dialect_plugin: null;
  status: {
    last_apply_error: string | null;
    last_apply_at_unix_secs: number | null;
    last_warmup_at_unix_secs: number | null;
  };
};

function oauthHealthy(): UpstreamFixture {
  return {
    id: 'oauth-healthy',
    name: 'oauth-healthy',
    kind: 'anthropic_oauth',
    enabled: true,
    spec_revision: 4,
    base_url: 'https://api.anthropic.com',
    warmup_enabled: true,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: Math.floor(Date.now() / 1000) - 20 * 60,
    },
  };
}

async function installAppFixtures(
  page: Page,
  options: {
    latestWindows?: QuotaSnapshot[];
  } = {},
) {
  const upstreams = [oauthHealthy()];
  let latestWindows = options.latestWindows ?? [];

  await page.addInitScript(() => {
    window.localStorage.setItem('cc-lb-admin-token', 'mock-token');
  });

  await page.route('**/admin/**', async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const pathname = url.pathname;
    const method = request.method();
    const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
      route.fulfill({
        status,
        contentType: 'application/json',
        headers,
        body: JSON.stringify(body),
      });

    if (pathname === '/admin/v1/auth/session' && method === 'GET') {
      return json(200, {
        authority: 'e2e',
        subject: 'e2e-operator',
        kind: 'human',
        provider_id: 'e2e',
        email: null,
        display_name: 'E2E operator',
        expires_at_unix_secs: Math.floor(Date.now() / 1000) + 3600,
        auth_mode: 'static_token',
        ...ENROLLED_SESSION_POLICY,
      } satisfies AuthSession);
    }
    if (pathname === '/admin/v1/upstreams' && method === 'GET') {
      return json(200, { upstreams });
    }
    if (pathname === '/admin/v1/plugins/registry' && method === 'GET') {
      return json(200, { entries: [] });
    }
    const upstreamMatch = pathname.match(/^\/admin\/v1\/upstreams\/([^/]+)$/);
    if (upstreamMatch && method === 'GET') {
      const upstream = upstreams.find((candidate) => candidate.id === upstreamMatch[1]);
      return upstream
        ? json(200, upstream, { etag: `"${upstream.spec_revision}"` })
        : json(404, { error: 'not_found' });
    }
    if (pathname.match(/^\/admin\/v1\/upstreams\/([^/]+)\/oauth\/status$/)) {
      return json(200, {
        upstream_id: pathname.split('/')[4],
        kind: 'anthropic_oauth',
        has_credentials: true,
        status: 'active',
        expires_at_unix_secs: Math.floor(Date.now() / 1000) + 3600,
        refresh_token_present: true,
        scopes: ['user:inference'],
      });
    }
    if (pathname.match(/^\/admin\/v1\/upstreams\/([^/]+)\/subscription-metadata/)) {
      return json(200, {
        upstream_id: pathname.split('/')[4],
        subscription_metadata: null,
        organization_metadata: null,
      });
    }
    if (pathname === '/admin/v1/status') {
      return json(200, {
        version: 'mock',
        git_sha: 'mock',
        uptime_secs: 1,
        build: { rust_version: 'mock', profile: 'debug', target: 'mock' },
        generation: 1,
        upstreams: upstreams.map((upstream) => ({
          id: upstream.id,
          name: upstream.name,
          status: upstream.enabled ? 'active' : 'disabled',
          last_apply_at_unix_secs: null,
          last_apply_error: null,
        })),
      });
    }
    if (pathname === '/admin/v1/dashboard/usage') {
      return json(200, {
        range: url.searchParams.get('range') ?? '24h',
        step: url.searchParams.get('step') ?? 'hour',
        group_by: url.searchParams.get('group_by') ?? 'model',
        window_start_unix_secs: Math.floor(Date.now() / 1000) - 3600,
        window_end_unix_secs: Math.floor(Date.now() / 1000),
        observed: true,
        series: [],
      });
    }
    if (pathname === '/admin/v1/events/recent') {
      return json(200, { events: [], observed: true, count: 0, limit: 5 });
    }
    if (pathname === '/admin/v1/subscription-quotas/latest') {
      return json(200, {
        now_unix_secs: Math.floor(Date.now() / 1000),
        max_staleness_secs: 300,
        upstreams: [{ upstream_id: 'oauth-healthy', windows: latestWindows }],
      });
    }
    if (pathname === '/admin/v1/subscription-quotas/series') {
      return json(200, {
        since_unix_secs: 0,
        until_unix_secs: 0,
        bucket_secs: 60,
        source: 'merged',
        series: [],
      });
    }
    return json(200, {});
  });

  return {
    setLatestWindows(nextWindows: QuotaSnapshot[]) {
      latestWindows = nextWindows;
    },
  };
}

async function openUpstreams(
  page: Page,
  selectedId?: string,
): Promise<void> {
  const query = selectedId
    ? `?selectedId=${encodeURIComponent(selectedId)}`
    : '';
  await page.goto(`/upstreams${query}`, { waitUntil: 'commit' });
  if (selectedId) {
    await expect(page.getByTestId('quota-snapshot-grid')).toBeVisible();
  } else {
    await expect(
      page.getByRole('complementary', { name: 'Upstreams list' }),
    ).toBeVisible();
  }
}

async function reloadSelectedUpstream(page: Page): Promise<void> {
  await page.reload({ waitUntil: 'commit' });
  await expect(page.getByTestId('quota-snapshot-grid')).toBeVisible();
}


const reading = (
  window: QuotaSnapshot['window'],
  utilization: number | null,
  overrides: Partial<QuotaSnapshot> = {},
): QuotaSnapshot => ({
  window,
  utilization,
  state: 'fresh',
  source: 'api',
  status: null,
  resets_at_unix_secs: Math.floor(Date.now() / 1000) + 3 * 3600,
  surpassed_threshold: null,
  representative_claim: null,
  disabled_reason: null,
  extra_usage_enabled: null,
  extra_usage_monthly_limit: null,
  extra_usage_used_credits: null,
  observed_at_unix_millis: Date.now(),
  age_secs: 0,
  ...overrides,
});
const extraUsage = () =>
  reading('overage', null, {
    extra_usage_enabled: true,
    extra_usage_monthly_limit: 100,
    extra_usage_used_credits: 50,
  });

test.describe('Upstream limits in the list and the detail', () => {
  test('a model limit comes and goes with its readings', async ({ page }) => {
    const fixtures = await installAppFixtures(page, {
      latestWindows: [
        reading('5h', 0.1),
        reading('7d', 0.2),
        reading('7d_fable', 0.3),
        extraUsage(),
      ],
    });
    await page.setViewportSize({ width: 1280, height: 800 });
    await openUpstreams(page, 'oauth-healthy');
    const limits = page.getByTestId('quota-snapshot-grid');
    const used = (name: string) =>
      limits.getByRole('meter', { name, exact: true });
    await expect(used('5-hour limit')).toHaveAttribute('aria-valuenow', '10');
    await expect(used('Weekly limit')).toHaveAttribute('aria-valuenow', '20');
    await expect(used('Weekly limit, Fable only')).toHaveAttribute(
      'aria-valuenow',
      '30',
    );
    await expect(
      used('Extra usage this month, paid on top of the plan'),
    ).toHaveAttribute('aria-valuenow', '50');

    for (const state of ['unobserved', 'absent'] as const) {
      fixtures.setLatestWindows([
        reading('5h', 0.1),
        reading('7d', 0.2),
        reading('7d_fable', null, { state }),
        extraUsage(),
      ]);
      await reloadSelectedUpstream(page);
      await expect(limits.getByRole('meter')).toHaveCount(3);
      await expect(used('Weekly limit, Fable only')).toHaveCount(0);
    }
  });

  for (const viewport of [
    { width: 1280, height: 800 },
    { width: 768, height: 1024 },
    { width: 375, height: 667 },
  ]) {
    test(`a plan without a 5-hour limit never shows one, at ${viewport.width}px`, async ({
      page,
    }) => {
      await installAppFixtures(page, {
        latestWindows: [
          reading('5h', null, { state: 'absent', resets_at_unix_secs: null }),
          reading('7d', 0.2),
          reading('7d_fable', 0.3),
          extraUsage(),
        ],
      });
      await page.setViewportSize(viewport);
      await openUpstreams(page);
      const row = page.locator('[data-entity-id="oauth-healthy"]');
      await expect(row).toContainText('7d (Fable)');
      await expect(row).not.toContainText(/5h|No reading/);
      if (viewport.width < 768) {
        // A phone shows the list alone until a row is opened.
        await expect(page.locator('[data-detail-header]')).toHaveCount(0);
      }
      await row.click();
      await expect(page).toHaveURL(/selectedId=oauth-healthy/);
      const limits = page.getByTestId('quota-snapshot-grid');
      await expect(limits.getByRole('meter')).toHaveCount(3);
      await expect(
        limits.getByRole('meter', { name: '5-hour limit', exact: true }),
      ).toHaveCount(0);
      expect(
        await page.evaluate(() =>
          [
            document.documentElement,
            ...document.querySelectorAll('[data-detail-pane]'),
          ].every((element) => element.scrollWidth <= element.clientWidth),
        ),
      ).toBe(true);
    });
  }
});
