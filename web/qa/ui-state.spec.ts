import { randomUUID } from 'node:crypto';
import type { Page, Request } from '@playwright/test';
import { expect, test, type UiSdkTarget, uiSdkFor } from '../e2e/ui-sdk';

const principalsPath = '/admin/v1/principals';
const fixturePrincipal = 'Visual CI';
const issuedKeyPattern = /sk-cclb-([0-9A-HJKMNP-TV-Z]{26})_([A-Za-z0-9_-]{43})/;
const mode = process.env.UI_STATE_MODE ?? 'candidate';
if (mode !== 'candidate' && mode !== 'baseline') {
  throw new Error('UI_STATE_MODE must be candidate or baseline.');
}
const baseline = mode === 'baseline';
test.use({ sdkObservation: !baseline });

type Principal = { id: string; name: string; kind: string; enabled: boolean; revision: number };
type KeyRecord = { key_id: string; label: string; last_4: string; revoked_at_unix_secs: number | null };

function localAdmin() {
  const variable = baseline || !process.env.UI_CANDIDATE_URL ? 'UI_BASE_URL' : 'UI_CANDIDATE_URL';
  let url: URL;
  try {
    url = new URL(process.env[variable] ?? '');
  } catch {
    throw new Error(`${variable} must be an HTTP(S) loopback origin.`);
  }
  if (
    !['http:', 'https:'].includes(url.protocol) ||
    !['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname) ||
    url.username || url.password || url.pathname !== '/' || url.search || url.hash
  ) {
    throw new Error(`${variable} must be an HTTP(S) loopback origin without credentials, path, query or fragment.`);
  }
  const token = process.env.UI_ADMIN_TOKEN?.trim();
  if (!token) throw new Error('UI_ADMIN_TOKEN is required.');
  return { origin: url.origin, authorization: `Bearer ${token}` };
}

function principalPath(principal: Principal) {
  return `${principalsPath}/${encodeURIComponent(principal.id)}`;
}

async function usePackagedAdmin(page: Page) {
  const { origin, authorization } = localAdmin();
  const failures = new Set<string>();
  const successfulReads = new Set<string>();
  const writePermits = new Map<string, (req: Request) => boolean>();
  const pendingWrites = new Set<Promise<void>>();
  const context = page.context();

  await context.routeWebSocket('**/*', async (socket) => {
    failures.add('The app attempted to open a WebSocket.');
    await socket.close();
  });
  await context.route('**/*', async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const method = request.method();
    const read = method === 'GET' || method === 'HEAD';
    const admin = url.pathname.startsWith('/admin/v1/');
    const permit = writePermits.get(url.pathname);
    if (
      url.origin !== origin ||
      (!read && (!admin || method !== 'POST' || url.search || !permit?.(request))) ||
      url.pathname === '/admin/v1/events/stream'
    ) {
      failures.add('Blocked an off-origin request, a live stream, or an unexpected write.');
      await route.abort();
      return;
    }
    if (!read) writePermits.delete(url.pathname);

    const forward = async () => {
      try {
        const headers = await request.allHeaders();
        delete headers.authorization;
        delete headers['proxy-authorization'];
        if (admin) headers.authorization = authorization;
        const response = await route.fetch({ headers, maxRedirects: 0, timeout: 12_000 });
        try {
          const status = response.status();
          if (status >= 300 && status < 400 && status !== 304) {
            failures.add('Blocked an HTTP redirect; credentials must stay on the configured admin origin.');
            await route.abort();
            return;
          }
          if (status >= 500 || (admin && [401, 403].includes(status)) || (!read && !response.ok())) {
            failures.add(`A packaged admin request returned HTTP ${status}.`);
          }
          if (read && admin && response.ok()) successfulReads.add(url.pathname);
          await route.fulfill({ response });
        } finally {
          await response.dispose();
        }
      } catch {
        // The Playwright transport error can contain authenticated headers.
        failures.add('A packaged admin request failed in the browser interceptor.');
        await route.abort().catch(() => {});
      }
    };
    const result = forward();
    if (!read) pendingWrites.add(result);
    try {
      await result;
    } finally {
      pendingWrites.delete(result);
    }
  });
  page.on('pageerror', () => failures.add('The packaged UI threw an uncaught browser error.'));

  async function api(path: string, init: RequestInit = {}) {
    const url = new URL(path, origin);
    if (url.origin !== origin || !url.pathname.startsWith('/admin/v1/')) {
      throw new Error('API verification must stay on the configured admin origin.');
    }
    let response: Response;
    try {
      const headers = new Headers(init.headers);
      headers.set('authorization', authorization);
      response = await fetch(url, {
        ...init,
        headers,
        redirect: 'error',
        signal: AbortSignal.timeout(12_000),
      });
    } catch {
      throw new Error('A loopback admin API call failed; redirects are not permitted.');
    }
    if (!response.ok) throw new Error(`Loopback admin API returned HTTP ${response.status}.`);
    return response;
  }

  async function json<T>(path: string): Promise<T> {
    const response = await api(path);
    try {
      return (await response.json()) as T;
    } catch {
      throw new Error('Expected JSON from the loopback admin API.');
    }
  }

  return {
    async open(path: string) {
      const response = await page.goto(`${origin}${path}`);
      expect(response?.status(), 'The packaged app must serve the route document').toBe(200);
      await expect(page.getByRole('main')).toBeVisible();
      expect(successfulReads.has('/admin/v1/auth/session'), 'Admin session read succeeded').toBe(true);
      if (!baseline) {
        await expect.poll(() => uiSdkFor(page).available(), {
          message: 'Candidate must serve the packaged QA build (VITE_UI_SDK_QA=1)',
        }).toBe(true);
      }
    },
    permitPost(path: string, accepts: (body: Record<string, unknown>) => boolean) {
      writePermits.set(path, (req) => {
        try {
          return accepts(req.postDataJSON() ?? {});
        } catch {
          return false;
        }
      });
    },
    assertHealthy() {
      expect([...failures]).toEqual([]);
      expect(writePermits.size, 'Every permitted browser write must have occurred once').toBe(0);
    },
    async expectRead(path: string) {
      await expect.poll(() => successfulReads.has(path), {
        message: `The browser must read ${path} from the packaged backend`,
      }).toBe(true);
    },
    principals: async () => (await json<{ principals: Principal[] }>(principalsPath)).principals,
    status: () => json<{ proxy_keys_disabled?: boolean }>('/admin/v1/status'),
    async keys(path: string) {
      const { keys } = await json<{ keys: KeyRecord[] }>(path);
      expect(keys.every((key) => !('plaintext_key' in key)), 'List endpoint never returns plaintext').toBe(true);
      return keys;
    },
    async cleanup(name: string) {
      // Stop further browser writes, then inspect persisted state even if a UI assertion failed.
      writePermits.clear();
      await Promise.all(pendingWrites);
      const { principals } = await json<{ principals: Principal[] }>(principalsPath);
      for (const principal of principals.filter((entry) => entry.name === name)) {
        const path = principalPath(principal);
        const { keys } = await json<{ keys: KeyRecord[] }>(`${path}/keys`);
        for (const key of keys) {
          await api(`${path}/keys/${encodeURIComponent(key.key_id)}/revoke`, { method: 'POST' });
        }
        await api(path, { method: 'DELETE', headers: { 'if-match': `W/"${principal.revision}"` } });
      }
      const remaining = await json<{ principals: Principal[] }>(principalsPath);
      expect(remaining.principals.some((entry) => entry.name === name), 'Temporary principal removed').toBe(false);
    },
  };
}

async function expectSdk(page: Page, target: UiSdkTarget) {
  if (baseline) return;
  await expect.poll(async () => (await uiSdkFor(page).read(target)).length, {
    message: `Candidate SDK must observe the ${target.label ?? target.component} interaction`,
  }).toBe(1);
}

async function containsPlaintext(page: Page) {
  return page.evaluate(
    (source) => new RegExp(source).test(document.body.textContent ?? ''),
    issuedKeyPattern.source,
  );
}

test('creates a principal, issues a one-time proxy key, and persists revocation', async ({ page }) => {
  const admin = await usePackagedAdmin(page);
  const seed = (await admin.principals()).find((entry) => entry.name === fixturePrincipal);
  expect(seed?.kind === 'machine' && seed.enabled, 'Use only the seeded, isolated SQLite instance').toBe(true);
  expect((await admin.status()).proxy_keys_disabled).not.toBe(true);
  const name = `UI-state-${randomUUID()}`;
  const label = 'UI-state disposable key';

  await admin.open('/principals');
  const main = page.getByRole('main');
  await expect(main.getByRole('heading', { name: 'Principals' })).toBeAttached();
  const newButton = main.getByRole('button', { name: 'New', exact: true });
  await newButton.press('Enter');
  const create = page.getByRole('dialog', { name: 'New principal', exact: true });
  await expect(create).toBeVisible();
  await expectSdk(page, { component: 'dialog', label: 'New principal', state: { open: true } });
  await create.getByRole('textbox', { name: 'Name' }).fill(name);

  try {
    admin.permitPost(principalsPath, (body) => body.name === name && body.kind === 'human');
    await create.getByRole('button', { name: 'Create', exact: true }).press('Enter');
    await expect(create).toBeHidden();
    const detail = page.getByTestId('principal-detail-pane');
    const heading = detail.getByRole('heading', { name, exact: true });
    await expect(heading).toBeVisible();
    const principal = (await admin.principals()).find((entry) => entry.name === name);
    if (!principal?.id) throw new Error('New principal was not found in the persisted inventory.');
    expect(principal.kind).toBe('human');
    expect(principal.enabled).toBe(true);
    const keysPath = `${principalPath(principal)}/keys`;
    const empty = detail.getByText('No proxy keys issued.', { exact: true });
    await expect(empty).toBeVisible();
    expect((await admin.keys(keysPath)).length).toBe(0);

    await detail.getByRole('button', { name: 'Issue key', exact: true }).press('Enter');
    const issue = page.getByRole('dialog', { name: 'Issue proxy key', exact: true });
    await expect(issue).toBeVisible();
    await expectSdk(page, { component: 'dialog', label: 'Issue proxy key', state: { open: true } });
    await issue.getByRole('textbox', { name: 'Label' }).fill(label);
    admin.permitPost(keysPath, (body) => body.label === label);
    await issue.getByRole('button', { name: 'Issue', exact: true }).press('Enter');

    const issued = page.getByRole('dialog', { name: 'Proxy key issued', exact: true });
    await expect(issued).toBeVisible();
    await expectSdk(page, { component: 'dialog', label: 'Proxy key issued', state: { open: true } });
    // Only the public identifier and four-character suffix leave the browser.
    const key = await page.evaluate((source) => {
      const pattern = new RegExp(`^${source}$`);
      for (const code of document.querySelectorAll('[role="dialog"] code')) {
        const match = pattern.exec(code.textContent?.trim() ?? '');
        if (match) return { key_id: match[1], last_4: match[2].slice(-4) };
      }
      return null;
    }, issuedKeyPattern.source);
    if (!key) throw new Error('The one-time dialog did not render a valid proxy key.');
    await page.keyboard.press('Escape');
    await expect(issued).toBeVisible();
    await issued.getByRole('button', { name: 'Done', exact: true }).press('Enter');
    await expect(issued).toBeHidden();
    expect(await containsPlaintext(page), 'Plaintext leaves the DOM when acknowledged').toBe(false);

    const row = detail.getByRole('row').filter({ hasText: key.key_id });
    const expectActiveKey = async () => {
      await expect(row).toBeVisible();
      // Project a boolean, even if a regression leaks plaintext into a row.
      const masked = await row.evaluate((node, { label, suffix }) => {
        const text = node.textContent ?? '';
        return text.includes(label) && text.includes(`···${suffix}`);
      }, { label, suffix: key.last_4 });
      expect(masked, 'The active row shows the label and masked suffix').toBe(true);
      const active = await admin.keys(keysPath);
      expect(active.length).toBe(1);
      expect(
        active[0].key_id === key.key_id && active[0].last_4 === key.last_4 &&
        active[0].label === label && active[0].revoked_at_unix_secs === null,
        'API returns the matching active key',
      ).toBe(true);
    };
    await expectActiveKey();
    await page.reload();
    await expect(heading).toBeVisible();
    await expectActiveKey();
    expect(await containsPlaintext(page), 'Reload cannot recover plaintext').toBe(false);

    await row.getByRole('button', { name: /^Revoke key/ }).press('Enter');
    const revoke = page.getByRole('alertdialog', { name: 'Revoke proxy key?', exact: true });
    await expect(revoke).toBeVisible();
    await expect(revoke.getByRole('button', { name: 'Cancel', exact: true })).toBeFocused();
    await expectSdk(page, { component: 'dialog', label: 'Revoke proxy key?', state: { open: true } });
    admin.permitPost(`${keysPath}/${encodeURIComponent(key.key_id)}/revoke`, (body) => Object.keys(body).length === 0);
    await revoke.getByRole('button', { name: 'Revoke', exact: true }).press('Enter');
    await expect(revoke).toBeHidden();
    await expect(empty).toBeVisible();
    await expect(row).toHaveCount(0);
    await page.reload();
    await expect(heading).toBeVisible();
    await expect(empty).toBeVisible();
    expect((await admin.keys(keysPath)).length).toBe(0);
    const revoked = await admin.keys(`${keysPath}?status=revoked`);
    expect(revoked.length).toBe(1);
    expect(
      revoked[0].key_id === key.key_id && revoked[0].last_4 === key.last_4 &&
      revoked[0].label === label && (revoked[0].revoked_at_unix_secs ?? 0) > 0,
      'Revoked list retains the same key metadata and records the revoke time',
    ).toBe(true);
    expect(await containsPlaintext(page)).toBe(false);
    admin.assertHealthy();
  } finally {
    await admin.cleanup(name);
  }
});

test('reads Connect and Settings and preserves keyboard selection and focus', async ({ page }) => {
  const admin = await usePackagedAdmin(page);
  await admin.open('/connect?auth=static&tool=claude');
  const main = page.getByRole('main');
  await expect(main.getByRole('heading', { name: 'Provider endpoints & headers' })).toBeVisible();
  const tools = main.getByRole('tablist', { name: 'Client / tool' });
  const claude = tools.getByRole('tab', { name: 'Claude Code', exact: true });
  const codex = tools.getByRole('tab', { name: 'Codex CLI', exact: true });
  await expect(claude).toHaveAttribute('aria-selected', 'true');
  await claude.press('ArrowRight');
  await expect(codex).toBeFocused();
  await expect(codex).toHaveAttribute('aria-selected', 'true');
  await expect(main.getByRole('heading', { name: 'Codex CLI prompt', exact: true })).toBeVisible();
  const output = main.getByRole('radiogroup', { name: 'Setup output format' });
  const prompt = output.getByRole('radio', { name: 'Agent prompt', exact: true });
  const manual = output.getByRole('radio', { name: 'Manual snippets', exact: true });
  const format = { component: 'radio', label: 'Setup output format' };
  await expectSdk(page, { ...format, selectedLabel: 'Agent prompt' });
  await prompt.press('ArrowRight');
  await expect(manual).toBeFocused();
  await expect(manual).toBeChecked();
  const codexPrompt = main.getByRole('heading', { name: 'Codex CLI prompt', exact: true });
  await expect(codexPrompt).toHaveCount(0);
  await expectSdk(page, { ...format, selectedLabel: 'Manual snippets' });
  await admin.expectRead('/admin/v1/status');
  if (!baseline) {
    const sdk = uiSdkFor(page);
    const [control] = await sdk.read({ ...format, selectedLabel: 'Manual snippets' });
    expect(control.actions).toContain('setValue');
    const { ref } = control;
    expect(await sdk.act({
      target: { ...format, ref, selectedLabel: 'Manual snippets' },
      action: 'setValue',
      args: ['prompt'],
    })).toEqual({ ok: true });
    await expect(prompt).toBeChecked();
    await expect(codexPrompt).toBeVisible();
    await expectSdk(page, { ...format, ref, selectedLabel: 'Agent prompt' });
    expect(await sdk.changes()).toEqual(expect.arrayContaining([
      { ref, component: 'radio', key: 'value', source: 'keyboard', reason: 'list-navigation' },
      { ref, component: 'radio', key: 'value', source: 'agent', reason: 'imperative' },
    ]));
  }

  await admin.open('/settings');
  await expect(main.getByRole('heading', { name: 'Configuration', exact: true })).toBeVisible();
  await admin.expectRead('/admin/v1/config/editor');
  await admin.expectRead('/admin/v1/config/history');
  const showHistory = main.getByRole('button', { name: /^Show \(\d+\)$/ });
  await expect(showHistory).toHaveAttribute('aria-expanded', 'false');
  const showLabel = (await showHistory.innerText()).trim();
  await expectSdk(page, { component: 'button', label: showLabel });
  await showHistory.press('Enter');
  const hideHistory = main.getByRole('button', { name: 'Hide', exact: true });
  await expect(hideHistory).toBeFocused();
  await expect(hideHistory).toHaveAttribute('aria-expanded', 'true');
  await expect(main.getByTestId('config-history-slot')).toBeVisible();
  await expectSdk(page, { component: 'button', label: 'Hide' });
  await hideHistory.press('Space');
  await expect(showHistory).toBeFocused();
  await expect(main.getByTestId('config-history-slot')).toHaveCount(0);
  admin.assertHealthy();
});
