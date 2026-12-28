import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import type { UpstreamOAuthStatusResponse } from '../src/lib/api';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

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

const DAY_SECS = 24 * 60 * 60;

function oauthUpstream(): UpstreamFixture {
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

// A long-lived credential stores the refresh token but reports no expiry for
// it and never refreshes; the access token is the only real deadline.
function longLivedStatus(
  accessExpiresAtUnixSecs: number,
  overrides: Partial<UpstreamOAuthStatusResponse> = {},
): UpstreamOAuthStatusResponse {
  return {
    upstream_id: 'oauth-healthy',
    kind: 'anthropic_oauth',
    has_credentials: true,
    status: 'active',
    expires_at_unix_secs: accessExpiresAtUnixSecs,
    refresh_token_present: true,
    refresh_token_expires_at_unix_secs: null,
    mode: 'long_lived_365d',
    can_refresh: false,
    scopes: ['user:inference'],
    ...overrides,
  };
}

async function installAppFixtures(
  page: Page,
  options: {
    oauthStatus?: UpstreamOAuthStatusResponse;
    draftStartRequests?: unknown[];
  } = {},
) {
  const upstreams = [oauthUpstream()];
  const oauthStatus = options.oauthStatus ?? longLivedStatus(0);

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

    // AuthRequiredGate blocks every route until this resolves; without it the
    // app renders "Unable to verify admin session" and nothing else mounts.
    if (pathname === '/admin/v1/auth/session' && method === 'GET') {
      return json(200, {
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
    if (pathname === '/admin/v1/upstreams' && method === 'GET') {
      const {
        has_credentials,
        status,
        expires_at_unix_secs,
        refresh_token_present,
        refresh_token_expires_at_unix_secs,
        mode,
        can_refresh,
      } = oauthStatus;
      return json(200, {
        upstreams: upstreams.map((row) => ({
          ...row,
          oauth_reconnect: {
            has_credentials,
            status,
            expires_at_unix_secs,
            refresh_token_present,
            refresh_token_expires_at_unix_secs,
            mode,
            can_refresh,
          },
        })),
      });
    }
    if (pathname === '/admin/v1/principals' && method === 'GET') {
      return json(200, { principals: [] });
    }
    if (pathname === '/admin/v1/plugins/registry' && method === 'GET') {
      return json(200, { entries: [] });
    }
    const upstreamMatch = pathname.match(/^\/admin\/v1\/upstreams\/([^/]+)$/);
    if (upstreamMatch && method === 'GET') {
      const upstream = upstreams.find((candidate) => candidate.id === upstreamMatch[1]);
      return upstream ? json(200, upstream, { etag: `"${upstream.spec_revision}"` }) : json(404, { error: 'not_found' });
    }
    const oauthStatusMatch = pathname.match(/^\/admin\/v1\/upstreams\/([^/]+)\/oauth\/status$/);
    if (oauthStatusMatch && method === 'GET') {
      return json(200, { ...oauthStatus, upstream_id: oauthStatusMatch[1] });
    }
    if (pathname === '/admin/v1/oauth/draft/start' && method === 'POST') {
      const body = request.postDataJSON() as Record<string, unknown> | null;
      options.draftStartRequests?.push(body);
      return json(200, {
        authorize_url: 'https://claude.ai/oauth/authorize?mock=1',
        state_token: 'mock-state-token',
      });
    }
    if (pathname.match(/^\/admin\/v1\/upstreams\/([^/]+)\/subscription-metadata/)) {
      return json(200, { upstream_id: pathname.split('/')[4], subscription_metadata: null, organization_metadata: null });
    }
    if (pathname === '/admin/v1/status') {
      return json(200, {
        version: 'mock',
        git_sha: 'mock',
        uptime_secs: 1,
        build: { rust_version: 'mock', profile: 'debug', target: 'mock' },
        generation: 1,
        upstreams: upstreams.map((upstream) => ({ id: upstream.id, name: upstream.name, status: upstream.enabled ? 'active' : 'disabled', last_apply_at_unix_secs: null, last_apply_error: null })),
      });
    }
    if (pathname === '/admin/v1/dashboard/summary') {
      const now = Math.floor(Date.now() / 1000);
      return json(200, {
        range: url.searchParams.get('range') ?? '7d',
        step: 'hour',
        window_start_unix_secs: now - 3600,
        window_end_unix_secs: now,
        observed: true,
        sparkline: { buckets: [] },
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
    if (pathname === '/admin/v1/events/stream') {
      return route.fulfill({
        status: 200,
        contentType: 'text/event-stream',
        body: ': connected\n\n',
      });
    }
    if (pathname === '/admin/v1/upstreams/limit-resets') {
      return json(200, { upstreams: [] });
    }
    if (pathname === '/admin/v1/subscription-quotas/pool-history') {
      return json(200, {
        now_unix_secs: Math.floor(Date.now() / 1000),
        windows: [],
      });
    }
    if (pathname === '/admin/v1/subscription-quotas/latest') {
      return json(200, {
        now_unix_secs: Math.floor(Date.now() / 1000),
        max_staleness_secs: 300,
        upstreams: [{ upstream_id: 'oauth-healthy', windows: [] }],
      });
    }
    if (pathname === '/admin/v1/subscription-quotas/series') {
      return json(200, { since_unix_secs: 0, until_unix_secs: 0, bucket_secs: 60, source: 'merged', series: [] });
    }
    return json(200, {});
  });
}

const PANE = '/upstreams?selectedId=oauth-healthy&view=setup';
const connection = (page: Page) => page.locator('#upstream-connection');

test.describe('OAuth long-lived credential display', () => {
  for (const [name, refreshExpiry] of [
    ['a one-year sign-in reads as connected', null],
    // The server still reports the stored refresh token's lapsed expiry; the
    // access token has months left and is the only clock that counts.
    ['a lapsed refresh token does not end a one-year sign-in', -5 * DAY_SECS],
  ] as const) {
    test(name, async ({ page }) => {
      const now = Math.floor(Date.now() / 1000);
      await installAppFixtures(page, {
        oauthStatus: longLivedStatus(now + 335 * DAY_SECS, {
          refresh_token_expires_at_unix_secs:
            refreshExpiry === null ? null : now + refreshExpiry,
        }),
      });
      await page.goto(PANE);
      const section = connection(page);
      await expect(section.getByText('Connected', { exact: true })).toBeVisible();
      await expect(page.getByTestId('oauth-credential-mode')).toHaveText(
        'One-year token, no renewal',
      );
      await expect(section).toContainText('Saved, not used');
      await expect(page.getByTestId('oauth-refresh-token-expiry')).toHaveCount(0);
      await expect(page.getByText(/expired|expires soon/i)).toHaveCount(0);
    });
  }

  test('a one-year sign-in near its end asks for a new one, from the inventory alone', async ({
    page,
  }) => {
    await page.clock.install();
    const statusRequests: string[] = [];
    let inventoryReads = 0;
    page.on('request', (request) => {
      const path = new URL(request.url()).pathname;
      if (path.endsWith('/oauth/status')) statusRequests.push(path);
    });
    page.on('response', (response) => {
      if (new URL(response.url()).pathname === '/admin/v1/upstreams') {
        inventoryReads += 1;
      }
    });
    const now = Math.floor(Date.now() / 1000);
    await installAppFixtures(page, {
      oauthStatus: longLivedStatus(now + 10 * DAY_SECS),
    });

    await page.goto('/');
    await expect(
      page.getByText(/Sign-in expires/).filter({ visible: true }).first(),
    ).toBeVisible();
    expect(statusRequests).toEqual([]);

    await page.goto(PANE);
    const section = connection(page);
    await expect(section.getByRole('button', { name: 'Reconnect' })).toBeVisible();
    await expect(section).toContainText('One-year token, no renewal');
    const reads = statusRequests.length;
    expect(new Set(statusRequests).size).toBe(1);

    // The detail status is read once; polling stays on the shared inventory.
    const before = inventoryReads;
    await page.clock.fastForward(31_000);
    await expect.poll(() => inventoryReads).toBeGreaterThan(before);
    expect(statusRequests).toHaveLength(reads);
  });

  test('a renewing sign-in shows when its refresh token expires', async ({
    page,
  }) => {
    const now = Math.floor(Date.now() / 1000);
    await installAppFixtures(page, {
      oauthStatus: longLivedStatus(now + 3600, {
        refresh_token_expires_at_unix_secs: now + 20 * DAY_SECS,
        mode: 'refreshing',
        can_refresh: true,
      }),
    });
    await page.goto(PANE);
    await expect(
      connection(page).getByText('Connected', { exact: true }),
    ).toBeVisible();
    await expect(page.getByTestId('oauth-credential-mode')).toHaveText(
      'Renews itself',
    );
    await expect(page.getByTestId('oauth-refresh-token-expiry')).toContainText(
      /expires/i,
    );
  });

  test('adding a subscription starts one sign-in and never shows its secrets', async ({
    page,
  }) => {
    const draftStartRequests: unknown[] = [];
    const now = Math.floor(Date.now() / 1000);
    await installAppFixtures(page, {
      oauthStatus: longLivedStatus(now + 335 * DAY_SECS),
      draftStartRequests,
    });
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto('/upstreams');

    await page.getByRole('button', { name: 'Add upstream' }).first().click();
    const dialog = page.getByRole('dialog', { name: 'Add upstream' });
    await expect(dialog).toBeVisible();
    await dialog.getByRole('button', { name: /^Anthropic\b/ }).click();
    const subscription = dialog.getByRole('button', { name: /^Subscription/ });
    await expect(subscription).toBeVisible();
    expect(draftStartRequests).toEqual([]);
    await subscription.click();

    // Choosing the Claude path posts an empty body to the draft-start endpoint
    // when the sign-in step mounts: cc-lb always requests the long-lived grant
    // and decides the outcome itself.
    const signIn = dialog.getByRole('link', { name: 'Sign in with Claude' });
    await expect(signIn).toHaveAttribute(
      'href',
      'https://claude.ai/oauth/authorize?mock=1',
    );
    expect(draftStartRequests).toEqual([{ provider: 'anthropic' }]);

    // The code comes back on the paste step; the dialog never shows the raw
    // authorize URL or the state token.
    await dialog
      .getByRole('button', { name: 'I already have a code' })
      .click();
    await expect(
      dialog.getByRole('textbox', { name: 'Authorization code' }),
    ).toBeVisible();
    await expect(dialog.getByRole('button', { name: 'Connect' })).toBeVisible();
    await expect(dialog.getByText('mock-state-token')).toHaveCount(0);
    const sdk = uiSdkFor(page);
    const openWizard = {
      component: 'dialog',
      label: 'Add upstream',
      state: { open: true },
    };
    await expect.poll(() => sdk.read(openWizard)).toHaveLength(1);
    const controls = await sdk.read(openWizard);
    const ref = controls[0]!.ref;
    expect(await sdk.act({
      target: { ...openWizard, ref },
      action: 'setOpen',
      args: [false],
    })).toEqual({ ok: true });
    await expect(dialog).toBeHidden();
    await expect.poll(() => sdk.read(openWizard)).toHaveLength(0);
    expect(await sdk.changes()).toContainEqual(expect.objectContaining({
      ref, component: 'dialog', key: 'open', source: 'agent',
    }));
    await page.getByRole('button', { name: 'Add upstream' }).first().click();
    await expect(dialog.getByRole('heading', { name: 'Choose a provider' })).toBeVisible();
    expect(draftStartRequests).toEqual([{ provider: 'anthropic' }]);
  });
});
