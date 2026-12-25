import type { Principal } from '../src/lib/queries';
import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { quietUpstreamState } from './fixtures/upstreamState';
import { expect, type Locator, type Page, test, uiSdkFor } from './ui-sdk';

type ApiKeyRecord = {
  key_id: string;
  label: string | null;
  issued_at_unix_secs: number;
  revoked_at_unix_secs: number | null;
  last_4: string;
  last_used_at_unix_secs: number | null;
};

type Deferred<T> = {
  promise: Promise<T>;
  resolve: (value: T) => void;
};

const PRINCIPAL_ID = 'principal-pending-actions';
const ISSUED_PLAINTEXT = 'cc-live-e2e-plaintext-once';
const HEALTH_RESPONSE = {
  status: 'ok',
  version: 'e2e',
  git_sha: 'fixture',
  uptime_secs: 120,
};

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((next) => {
    resolve = next;
  });
  return { promise, resolve };
}

function principal(
  id: string,
  name: string,
  overrides: Partial<Principal> = {},
): Principal {
  return {
    id,
    name,
    kind: 'machine',
    enabled: true,
    revision: 7,
    allowed_models: ['claude-sonnet-4-5'],
    allowed_upstreams: [],
    default_limits: [],
    cache_keepalive: null,
    ...overrides,
  };
}

async function storeAdminToken(page: Page) {
  await page.addInitScript(() => {
    window.localStorage.setItem('cc-lb-admin-token', 'mock-token');
  });
}

async function tryModalDismissals(
  page: Page,
  dialog: Locator,
) {
  const close = dialog.getByRole('button', { name: 'Close dialog' });
  await expect(close).toBeDisabled();
  await close.click({ force: true });
  await expect(dialog).toBeVisible();

  await page.keyboard.press('Escape');
  await expect(dialog).toBeVisible();

  await expect(page.locator('.bg-modal-backdrop:visible').last()).toBeVisible();
  // The viewport sits above the backdrop. Its padding is outside the dialog.
  const viewport = page.locator('[data-slot="dialog-viewport"]:visible').last();
  await viewport.click({ position: { x: 4, y: 4 } });
  await expect(dialog).toBeVisible();
}

/** A shown key is asked about on every way out but Done; Stay keeps it. */
async function tryLeavingShownKey(page: Page, dialog: Locator) {
  const question = page.getByRole('alertdialog', { name: 'Leave without the key?' });
  const viewport = page.locator('[data-slot="dialog-viewport"]:visible').last();
  for (const leave of [
    () => dialog.getByRole('button', { name: 'Close dialog' }).click(),
    () => page.keyboard.press('Escape'),
    () => viewport.click({ position: { x: 4, y: 4 } }),
  ]) {
    await leave();
    await expect(question).toBeVisible();
    await question.getByRole('button', { name: 'Stay' }).click();
    await expect(question).toBeHidden();
    await expect(dialog).toBeVisible();
  }
}

async function installPrincipalFixtures(page: Page) {
  await storeAdminToken(page);

  const principals = [
    principal('principal-other', 'other-principal', { kind: 'human' }),
    principal(PRINCIPAL_ID, 'pending-actions-fixture'),
  ];
  let keys: ApiKeyRecord[] = [
    {
      key_id: 'key-existing',
      label: 'workstation',
      issued_at_unix_secs: 1_724_000_000,
      revoked_at_unix_secs: null,
      last_4: '1234',
      last_used_at_unix_secs: 1_724_003_600,
    },
  ];
  const issuedKey: ApiKeyRecord = {
    key_id: 'key-new',
    label: 'e2e-ci',
    issued_at_unix_secs: 1_724_010_000,
    revoked_at_unix_secs: null,
    last_4: '9abc',
    last_used_at_unix_secs: null,
  };
  const responseGate = deferred<void>();
  const requestStarted = deferred<void>();
  const issueBodies: unknown[] = [];
  const unexpectedRequests: string[] = [];
  let issuePostCount = 0;
  let keyListGetCount = 0;
  let keepaliveSessionGetCount = 0;

  await page.route('**/admin/**', async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const { pathname } = url;
    const method = request.method();
    const json = (status: number, body: unknown) =>
      route.fulfill({
        status,
        contentType: 'application/json',
        body: JSON.stringify(body),
      });

    if (method === 'GET' && pathname === '/admin/health') {
      return json(200, HEALTH_RESPONSE);
    }
    if (method === 'GET' && pathname === '/admin/v1/status') {
      return json(200, { ...HEALTH_RESPONSE, proxy_keys_disabled: false, upstreams: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/auth/session') {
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
    if (method === 'GET' && pathname === '/admin/v1/principals') {
      return json(200, { principals });
    }
    if (method === 'GET' && pathname === '/admin/v1/upstreams') {
      return json(200, {
        upstreams: [
          {
            id: 'upstream-keepalive-fixture',
            name: 'anthropic-oauth-fixture',
            kind: 'anthropic_oauth',
            enabled: true,
            base_url: null,
            warmup_enabled: false,
            warmup_dialect_plugin: null,
            spec_revision: 1,
            status: {
              last_apply_error: null,
              last_apply_at_unix_secs: null,
              last_warmup_at_unix_secs: null,
            },
          },
        ],
      });
    }
    if (
      method === 'GET' &&
      /^\/admin\/v1\/upstreams\/[^/]+\/oauth\/status$/.test(pathname)
    ) {
      return json(200, {
        upstream_id: 'upstream-keepalive-fixture',
        kind: 'anthropic_oauth',
        has_credentials: true,
        status: 'active',
        expires_at_unix_secs: 1_900_000_000,
        refresh_token_present: true,
        can_refresh: true,
        scopes: ['user:inference'],
      });
    }
    if (
      method === 'GET' &&
      /^\/admin\/v1\/principals\/[^/]+\/subscription-preference$/.test(pathname)
    ) {
      return json(200, {
        prefer_subscription: false,
        revision: 1,
      });
    }
    if (method === 'GET' && pathname === '/admin/v1/events/stream') {
      return route.fulfill({
        status: 200,
        headers: {
          'content-type': 'text/event-stream',
          'cache-control': 'no-cache',
        },
        body: ': connected\n\n',
      });
    }
    if (method === 'GET' && pathname === '/admin/v1/upstreams/limit-resets') {
      return json(200, { upstreams: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/dashboard/usage') {
      return json(200, {
        range: url.searchParams.get('range') ?? '7d',
        step: url.searchParams.get('step') ?? 'hour',
        group_by: url.searchParams.get('group_by') ?? 'principal',
        window_start_unix_secs: 1_799_395_200,
        window_end_unix_secs: 1_800_000_000,
        observed: true,
        series: [],
      });
    }
    if (method === 'GET' && pathname === '/admin/v1/plugins/registry') {
      return json(200, { entries: [] });
    }
    if (
      method === 'GET' &&
      /^\/admin\/v1\/principals\/[^/]+\/plugin-chain$/.test(pathname)
    ) {
      return json(200, { entries: [] });
    }
    if (
      method === 'GET' &&
      /^\/admin\/v1\/principals\/[^/]+\/router-terminal$/.test(pathname)
    ) {
      return json(200, { strategy: 'first-pick', revision: 7 });
    }
    if (
      method === 'GET' &&
      /^\/admin\/v1\/principals\/[^/]+\/cache-keepalive$/.test(pathname)
    ) {
      if (url.searchParams.get('limit') !== '0') {
        keepaliveSessionGetCount += 1;
      }
      return json(200, {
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
    if (method === 'GET' && pathname === '/admin/v1/federation/issuers') {
      return json(200, { issuers: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/federation/rules') {
      return json(200, { rules: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/federation/identities') {
      return json(200, { identities: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/events/recent') {
      return json(200, { events: [], observed: true, count: 0, limit: 5 });
    }
    const principalKeysMatch = pathname.match(
      /^\/admin\/v1\/principals\/([^/]+)\/keys$/,
    );
    if (method === 'GET' && principalKeysMatch) {
      if (principalKeysMatch[1] === PRINCIPAL_ID) {
        keyListGetCount += 1;
        return json(200, { keys });
      }
      return json(200, { keys: [] });
    }
    if (
      method === 'POST' &&
      pathname === `/admin/v1/principals/${PRINCIPAL_ID}/keys`
    ) {
      issuePostCount += 1;
      issueBodies.push(request.postDataJSON());
      requestStarted.resolve(undefined);
      await responseGate.promise;
      keys = [...keys, issuedKey];
      return json(200, {
        key_id: issuedKey.key_id,
        plaintext_key: ISSUED_PLAINTEXT,
      });
    }

    // The shell reads these on every page.
    if (method === 'GET' && pathname === '/admin/v1/config/history') {
      return json(200, { entries: [] });
    }
    const quiet = method === 'GET' ? quietUpstreamState(pathname) : undefined;
    if (quiet) return json(200, quiet);

    unexpectedRequests.push(`${method} ${pathname}${url.search}`);
    return json(501, { error: 'unmocked_e2e_request' });
  });

  return {
    issueBodies,
    issuePostCount: () => issuePostCount,
    keyListGetCount: () => keyListGetCount,
    keepaliveSessionGetCount: () => keepaliveSessionGetCount,
    releaseIssue: () => responseGate.resolve(undefined),
    requestStarted: requestStarted.promise,
    unexpectedRequests,
  };
}

test.describe('pending admin actions', () => {
  test('cache keepalive sessions load only after opening the drawer', async ({
    page,
  }) => {
    const fixtures = await installPrincipalFixtures(page);
    await page.goto('/principals');
    await page.locator(`[data-entity-id="${PRINCIPAL_ID}"]`).click();

    expect(fixtures.keepaliveSessionGetCount()).toBe(0);
    await page.getByRole('button', { name: 'Sessions' }).click();
    await expect(
      page.getByRole('dialog', { name: 'Cache keepalive sessions' }),
    ).toBeVisible();
    await expect.poll(() => fixtures.keepaliveSessionGetCount()).toBe(1);
    await expect
      .poll(() =>
        uiSdkFor(page).read({
          component: 'dialog',
          label: 'Cache keepalive sessions',
          state: { open: true },
        }),
      )
      .toHaveLength(1);
    expect(fixtures.unexpectedRequests).toEqual([]);
  });

  test('API key issuance submits once, locks dismissal, preserves plaintext, and refreshes the key list', async ({
    page,
  }) => {
    const fixtures = await installPrincipalFixtures(page);
    await page.goto('/principals');

    await page.locator(`[data-entity-id="${PRINCIPAL_ID}"]`).click();
    await expect(
      page.getByRole('heading', { name: 'pending-actions-fixture' }),
    ).toBeVisible();

    await page.getByRole('tab', { name: 'Keys and sign-in' }).click();
    await page.getByRole('button', { name: 'Issue key' }).click();
    let dialog = page.getByRole('dialog', { name: 'Issue a key for pending-actions-fixture' });
    await expect(dialog).toBeVisible();
    await dialog.getByRole('textbox', { name: 'Label' }).fill('e2e-ci');

    const issue = dialog.getByRole('button', { name: 'Issue key' });
    await issue.evaluate((button) => {
      const element = button as HTMLButtonElement;
      element.click();
      element.click();
    });
    await fixtures.requestStarted;

    const issuing = dialog.getByRole('button', { name: 'Issuing...' });
    await expect(issuing).toBeVisible();
    await expect(issuing).toBeDisabled();
    await expect(issuing).toHaveAttribute('aria-busy', 'true');
    await expect(dialog.getByRole('textbox', { name: 'Label' })).toBeDisabled();

    const cancel = dialog.getByRole('button', { name: 'Cancel' });
    await expect(cancel).toBeDisabled();
    await cancel.click({ force: true });
    await expect(dialog).toBeVisible();
    await issuing.click({ force: true });
    await tryModalDismissals(page, dialog);
    await expect
      .poll(() =>
        uiSdkFor(page).read({
          component: 'dialog',
          label: 'Issue a key for pending-actions-fixture',
          state: { open: true },
        }),
      )
      .toHaveLength(1);

    const sdk = uiSdkFor(page);
    const pendingIssue = { component: 'button', label: 'Issuing...', state: { disabled: true } };
    await expect.poll(() => sdk.read(pendingIssue)).toMatchObject([{ actions: [], disabled: true }]);
    expect(await sdk.act({ target: pendingIssue, action: 'press' })).toEqual({
      ok: false,
      reason: 'action-refused',
    });
    await expect(dialog).toBeVisible();
    expect(fixtures.issuePostCount()).toBe(1);
    expect(fixtures.issueBodies).toEqual([{ label: 'e2e-ci' }]);

    fixtures.releaseIssue();

    dialog = page.getByRole('dialog', { name: 'New key for pending-actions-fixture' });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByText(ISSUED_PLAINTEXT, { exact: true })).toBeVisible();
    await expect(dialog).toContainText('It is not shown again.');
    await tryLeavingShownKey(page, dialog);
    await expect(dialog.getByText(ISSUED_PLAINTEXT, { exact: true })).toBeVisible();
    const readRevealDialog = () =>
      uiSdkFor(page).read({
        component: 'dialog',
        label: 'New key for pending-actions-fixture',
        state: { open: true },
      });
    await expect.poll(readRevealDialog).toHaveLength(1);

    await expect(
      page.getByTestId('api-keys-table').getByText('e2e-ci', { exact: true }),
    ).toBeVisible();
    expect(fixtures.keyListGetCount()).toBeGreaterThan(1);

    await dialog.getByRole('button', { name: 'Done' }).click();
    await expect(dialog).toBeHidden();
    await expect.poll(readRevealDialog).toHaveLength(0);
    await expect(page.getByText(ISSUED_PLAINTEXT, { exact: true })).toBeHidden();
    expect(fixtures.unexpectedRequests).toEqual([]);
  });
});
