import { execFileSync } from 'node:child_process';
import { expect, type Locator, type Page, type Route, test } from '@playwright/test';
import type { AuthSession } from '../../src/lib/api';
import type { RbacE2e, TestActor } from './global-setup';

const VIEWER = 'builtin:viewer';
const ADMIN = 'builtin:admin';
const IDENTITIES = {
  manager: ['manager', 'manager@example.test', 'human'],
  viewer: ['viewer', 'viewer@example.test', 'human'],
  reader: ['role-reader', 'reader@example.test', 'human'],
  agent: ['automation', 'automation', 'service'],
} as const;

async function select(trigger: Locator, page: Page, value: string) {
  await trigger.click();
  await page.getByRole('option', { name: value, exact: true }).click();
}

test('enroll, stage, hand off, enforce, and recover against the real admin API', async ({ browser }, testInfo) => {
  const state: RbacE2e = JSON.parse(process.env.CCLB_RBAC_E2E_STATE!);
  async function api<T>(path: string, {
    auth = state.emergency,
    status = 200,
    method = 'GET',
    etag,
    body,
  }: {
    auth?: Record<string, string>;
    status?: number;
    method?: string;
    etag?: number;
    body?: unknown;
  } = {}): Promise<T> {
    const headers = new Headers(auth);
    if (etag !== undefined) headers.set('If-Match', `W/"${etag}"`);
    if (body !== undefined) headers.set('Content-Type', 'application/json');
    const response = await fetch(`${state.admin}/admin/v1${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
    expect(response.status, `${method} ${path}`).toBe(status);
    return response.json();
  }
  const people = state.people;
  const session = (name: TestActor) => {
    if (!people) throw new Error('The local HTTPS issuer is not available');
    return api<AuthSession>('/auth/session', { auth: people[name] });
  };
  const actorState = (id: string) => api<{ actors: { actor: { id: string; etag: number }; bindings: { role_id: string }[] }[] }>('/rbac/actors').then(({ actors }) => actors.find(({ actor }) => actor.id === id)!);
  const sqlite = (sql: string, readOnly = false) => execFileSync('sqlite3', [
    ...(readOnly ? ['-readonly'] : []), '-cmd', '.timeout 5000', state.db, sql,
  ], { encoding: 'utf8' }).trim();

  const breakGlass = await api<AuthSession>('/auth/session');
  const [manager, viewer, reader, agent] = await Promise.all(
    (['manager', 'viewer', 'reader', 'agent'] as const).map((name) => {
      if (people) return session(name);
      const [subject, displayName, kind] = IDENTITIES[name];
      sqlite(`INSERT INTO rbac_actors (id, authority, subject, kind, display_name, first_seen_at, etag) VALUES
        ('${name}', 'seeded:test', '${subject}', '${kind}', '${displayName}', unixepoch(), 0);`);
      return {
        ...breakGlass, subject, kind, email: kind === 'human' ? displayName : null,
        authority: 'seeded:test', display_name: displayName, permissions: [], actor_id: name, actor_etag: 0,
      } satisfies AuthSession;
    }),
  );
  expect(manager).toMatchObject({ mode: 'off', permissions: [], kind: 'human' });
  expect(agent).toMatchObject({ mode: 'off', permissions: [], kind: 'service' });
  expect(breakGlass).toMatchObject({ kind: 'break_glass', actor_id: null, actor_etag: null });
  expect(sqlite('SELECT count(*) FROM rbac_actors;', true)).toBe('4');

  async function grantCustom(key: string, permission: string, enrollment: AuthSession) {
    const role = await api<{ id: string; etag: number }>('/rbac/roles', {
      method: 'POST', status: 201, body: { name: key, key, permissions: [permission] },
    });
    await api(`/rbac/actors/${enrollment.actor_id}/bindings`, {
      method: 'POST', status: 201, etag: enrollment.actor_etag!,
      body: { role_id: role.id, role_etag: role.etag },
    });
    return role.id;
  }
  const custom = await grantCustom('automation-observer', 'status:read', agent);
  await grantCustom('role-reader', 'admin_roles:read', reader);
  await api('/upstreams', {
    method: 'POST', status: 201, body: { kind: 'anthropic_api_key', name: 'Observer upstream' },
  });

  // Model the row changes from a new release at this binary's catalog epoch.
  // The SQLite database belongs to this test; all follow-on writes use HTTP.
  sqlite(`
    BEGIN IMMEDIATE;
    INSERT INTO rbac_role_pending_permissions SELECT * FROM rbac_role_permissions WHERE role_id = '${ADMIN}';
    DELETE FROM rbac_role_permissions WHERE role_id = '${ADMIN}' AND permission = 'plugins:upload';
    INSERT INTO rbac_role_pending_permissions SELECT * FROM rbac_role_permissions WHERE role_id = '${VIEWER}' AND permission <> 'plugins:read';
    INSERT INTO rbac_role_pending_permissions VALUES ('${VIEWER}', 'config:export');
    UPDATE rbac_roles SET pending_release = '${state.release}', pending_epoch = (SELECT catalog_epoch FROM rbac_settings), etag = etag + 1
      WHERE id IN ('${ADMIN}', '${VIEWER}');
    COMMIT;
  `);

  const open = async (auth: Record<string, string>, pathname = '/access', replay?: AuthSession) => {
    const context = await browser.newContext({ colorScheme: 'dark', reducedMotion: 'reduce', viewport: { width: 1440, height: 900 } });
    await context.addInitScript(() => localStorage.setItem('cclb.theme', 'system'));
    await context.route(`${state.web}/admin/**`, (route) => {
      // On hosts that cannot trust a process-local CA, the real server is
      // tested with break-glass and seeded rows. These two responses are
      // replayed only to exercise the read-only and permission-state UI.
      const path = new URL(route.request().url()).pathname;
      if (replay && path === '/admin/v1/auth/session') return route.fulfill({ json: replay });
      if (replay?.mode === 'enforce' && path === '/admin/v1/audit') {
        return route.fulfill({ status: 403, json: { error: 'authz_denied' } });
      }
      return route.continue({ headers: { ...route.request().headers(), ...auth } });
    });
    const page = await context.newPage();
    await page.goto(`${state.web}${pathname}`);
    return page;
  };
  const emergency = await open(state.emergency);
  const policy = emergency.getByRole('heading', { name: 'Authorization mode' });
  const defaultRole = emergency.getByRole('combobox', { name: 'Default role' });
  const toggleActorRole = async (page: Page, actorName: string, roleLabel: RegExp | string) => {
    const trigger = page.getByRole('button', { name: `Manage roles for ${actorName}`, exact: true });
    await trigger.click();
    await page.getByRole('checkbox', { name: roleLabel }).click();
    await page.keyboard.press('Escape');
  };
  const removeRole = (page: Page, roleName: string, actorName: string) => page.getByRole('button', { name: `Remove ${roleName} from ${actorName}`, exact: true });
  const applyAdmin = emergency.getByRole('button', { name: 'Apply Admin update' });
  const applyViewer = emergency.getByRole('button', { name: 'Apply Viewer update' });
  const noOverflow = (page: Page) => expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(1);

  await test.step('show staged releases, adopted default eligibility, and read-only proposals', async () => {
    await expect(policy).toBeVisible();
    await expect(emergency.getByText('Off', { exact: true })).toBeVisible();
    await expect(emergency.getByText('plugins:upload', { exact: true })).toBeVisible();
    await expect(emergency.getByText('plugins:read', { exact: true })).toBeVisible();
    await expect(emergency.getByText('Higher-risk permission', { exact: true })).toHaveCount(2);
    await expect(emergency.getByText('Applies to everyone with this role.', { exact: true })).toHaveCount(2);
    await expect(emergency.getByText(`Admin update · ${state.release}`, { exact: true })).toBeVisible();
    await select(defaultRole, emergency, 'Viewer');
    await expect(defaultRole).toHaveText('Viewer');
    await expect(applyViewer).toBeEnabled();
    expect(sqlite('SELECT default_role_id FROM rbac_settings;', true)).toBe(VIEWER);

    const readOnly = people
      ? await open(people.reader)
      : await open(state.emergency, '/access', { ...reader, permissions: ['admin_roles:read'] });
    await expect(readOnly.getByText('plugins:upload', { exact: true })).toBeVisible();
    await expect(readOnly.getByRole('button', { name: /^Apply/ })).toHaveCount(0);
    await expect(readOnly.getByRole('tab', { name: /^People/ })).toHaveCount(0);
    await expect(readOnly.getByRole('table', { name: 'Enrolled identities' })).toHaveCount(0);
    await readOnly.context().close();

    for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
      await emergency.setViewportSize(viewport);
      for (const colorScheme of ['light', 'dark'] as const) {
        await emergency.emulateMedia({ colorScheme });
        expect(await emergency.evaluate(() => matchMedia('(prefers-color-scheme: light)').matches)).toBe(colorScheme === 'light');
        await noOverflow(emergency);
        await emergency.screenshot({ animations: 'disabled', fullPage: true, path: testInfo.outputPath(`proposal-${viewport.width}-${colorScheme}.png`) });
      }
    }
    await emergency.setViewportSize({ width: 1440, height: 900 });
  });

  await test.step('add and remove built-in and custom role bindings', async () => {
    await expect(removeRole(emergency, 'automation-observer', 'automation')).toBeVisible();
    await toggleActorRole(emergency, 'automation', /^Viewer\b/);
    await expect(removeRole(emergency, 'Viewer', 'automation')).toBeVisible();
    expect((await actorState(agent.actor_id!)).bindings.map(({ role_id }) => role_id).sort()).toEqual([custom, VIEWER].sort());
    await toggleActorRole(emergency, 'automation', /Admin.*Replaces Viewer/);
    await expect(removeRole(emergency, 'Admin', 'automation')).toBeVisible();
    await expect(removeRole(emergency, 'Viewer', 'automation')).toHaveCount(0);
    expect((await actorState(agent.actor_id!)).bindings.map(({ role_id }) => role_id).sort()).toEqual([custom, ADMIN].sort());

    const reviewed = await actorState(agent.actor_id!);
    const roles = await api<{ roles: { id: string; etag: number }[] }>('/rbac/roles');
    await api(`/rbac/actors/${agent.actor_id}/bindings/builtin`, {
      method: 'PUT', etag: reviewed.actor.etag,
      body: { role_id: VIEWER, role_etag: roles.roles.find(({ id }) => id === VIEWER)!.etag },
    });
    const current = await actorState(agent.actor_id!);
    await removeRole(emergency, 'Admin', 'automation').click();
    await expect(emergency.getByText('Access changed before this update.', { exact: false })).toBeVisible();
    await expect(removeRole(emergency, 'Viewer', 'automation')).toBeVisible();
    expect((await actorState(agent.actor_id!)).actor.etag).toBe(current.actor.etag);

    const noCas = `${state.web}/admin/v1/rbac/actors/${agent.actor_id}/bindings/builtin`;
    const stripCas = (route: Route) => {
      const headers = { ...route.request().headers(), ...state.emergency };
      delete headers['if-match'];
      return route.continue({ headers });
    };
    await emergency.route(noCas, stripCas, { times: 1 });
    await toggleActorRole(emergency, 'automation', /Admin.*Replaces Viewer/);
    await expect(emergency.getByText('The server needs a fresh review', { exact: false })).toBeVisible();
    await expect(removeRole(emergency, 'Admin', 'automation')).toHaveCount(0);
    await removeRole(emergency, 'Viewer', 'automation').click();
    await expect(removeRole(emergency, 'Viewer', 'automation')).toHaveCount(0);
    expect((await actorState(agent.actor_id!)).bindings).toMatchObject([{ role_id: custom }]);
    if (people) expect((await session('agent')).permissions).toEqual(['status:read']);

    const enabled = emergency.getByLabel('Enabled for automation');
    await enabled.press('Space');
    await emergency.getByRole('button', { name: 'Disable actor' }).click();
    await expect(enabled).not.toBeChecked();
    expect((await actorState(agent.actor_id!)).bindings).toEqual([]);
    await enabled.press('Space');
    await emergency.getByRole('button', { name: 'Enable actor' }).click();
    await expect(enabled).toBeChecked();
    if (people) expect((await session('agent')).permissions).toEqual([]);

    await toggleActorRole(emergency, 'manager@example.test', /^Admin\b/);
    await expect(removeRole(emergency, 'Admin', 'manager@example.test')).toBeVisible();
    await toggleActorRole(emergency, 'viewer@example.test', /^Viewer\b/);
    await expect(removeRole(emergency, 'Viewer', 'viewer@example.test')).toBeVisible();
  });

  const managerPage = people ? await open(people.manager) : emergency;
  await test.step('advance one mode at a time; show Viewer the permission state', async () => {
    await expect(managerPage.getByRole('button', { name: 'Move to enforce' })).toHaveCount(0);
    const next = managerPage.getByRole('button', { name: 'Move to shadow' });
    await next.focus();
    await managerPage.keyboard.press('Enter');
    const confirmation = managerPage.getByRole('alertdialog');
    await expect(confirmation).toContainText('audit trail records requests');
    await managerPage.keyboard.press('Escape');
    await expect(confirmation).toHaveCount(0);
    await expect(next).toBeFocused();
    await next.click();
    await confirmation.getByRole('button', { name: 'Move to shadow' }).click();
    await expect(managerPage.getByText('Shadow', { exact: true })).toBeVisible();
    expect(sqlite('SELECT mode FROM rbac_settings;', true)).toBe('shadow');
    if (people) await expect(managerPage.getByRole('button', { name: /^Downgrade/ })).toHaveCount(0);
    await managerPage.getByRole('button', { name: 'Move to enforce' }).click();
    await confirmation.getByRole('button', { name: 'Move to enforce' }).click();
    await expect(managerPage.getByText('Enforce', { exact: true })).toBeVisible();
    if (people) {
      expect((await session('manager')).mode).toBe('enforce');
      await expect(managerPage.getByRole('button', { name: /^(Move to|Downgrade to)/ })).toHaveCount(0);
    } else {
      expect(sqlite('SELECT mode FROM rbac_settings;', true)).toBe('enforce');
    }

    const viewerPage = people
      ? await open(people.viewer, '/upstreams')
      : await open(state.emergency, '/upstreams', { ...viewer, mode: 'enforce', permissions: ['upstreams:read', 'status:read'] });
    await expect(viewerPage.getByRole('heading', { name: 'Upstreams' })).toHaveCount(1);
    await expect(viewerPage.getByRole('button', { name: 'Add upstream' })).toHaveCount(0);
    await expect(viewerPage.getByRole('switch', { name: 'Enabled' })).toBeDisabled();
    await expect(viewerPage.getByRole('button', { name: 'Delete', exact: true })).toBeDisabled();
    const denied = viewerPage.waitForResponse((response) => new URL(response.url()).pathname === '/admin/v1/audit');
    await viewerPage.getByRole('link', { name: 'Audit', exact: true }).click();
    expect((await denied).status()).toBe(403);
    await expect(viewerPage.getByRole('heading', { name: 'Permission required' })).toBeVisible();
    await expect(viewerPage.getByRole('link', { name: 'Access', exact: true })).toBeVisible();
    await expect(viewerPage.locator('[data-sonner-toast]')).toHaveCount(0);
    await viewerPage.setViewportSize({ width: 390, height: 844 });
    await noOverflow(viewerPage);
    await viewerPage.screenshot({ path: testInfo.outputPath('viewer-permission-mobile.png') });
    await viewerPage.context().close();
  });

  await test.step('apply both reviewed updates, then downgrade with the fleet warning', async () => {
    if (people) expect((await session('manager')).permissions).not.toContain('plugins:upload');
    const result = managerPage.waitForResponse((response) => /rbac\/roles\/[^/]+\/apply$/.test(new URL(response.url()).pathname));
    await managerPage.getByRole('button', { name: 'Apply Admin update' }).click();
    expect((await result).status()).toBe(200);
    await expect(managerPage.getByRole('button', { name: 'Apply Admin update' })).toHaveCount(0);
    if (people) expect((await session('manager')).permissions).toContain('plugins:upload');
    expect(sqlite(`SELECT count(*) FROM rbac_role_permissions WHERE role_id = '${ADMIN}' AND permission = 'plugins:upload';`, true)).toBe('1');

    await emergency.reload();
    await expect(applyAdmin).toHaveCount(0);
    await expect(applyViewer).toBeEnabled();
    await applyViewer.click();
    await expect(applyViewer).toHaveCount(0);
    await expect(emergency.getByText('Elevated default')).toBeVisible();
    await select(defaultRole, emergency, 'None');
    await expect(defaultRole).toHaveText('None');
    if (people) {
      const grants = (await session('viewer')).permissions;
      expect(grants).toContain('config:export');
      expect(grants).not.toContain('plugins:read');
    }

    await emergency.setViewportSize({ width: 390, height: 844 });
    await expect(emergency.getByRole('button', { name: 'Downgrade to off' })).toBeVisible();
    await emergency.getByRole('button', { name: 'Downgrade to shadow' }).click();
    const warning = emergency.getByRole('alertdialog');
    await expect(warning).toContainText('reopens ordinary admin routes across the entire admin fleet');
    await expect(warning.getByRole('button', { name: 'Cancel' })).toBeFocused();
    await emergency.screenshot({ path: testInfo.outputPath('downgrade-mobile-dark.png') });
    await warning.getByRole('button', { name: 'Downgrade to shadow' }).click();
    await expect(emergency.getByText('Shadow', { exact: true })).toBeVisible();
    expect(sqlite('SELECT mode FROM rbac_settings;', true)).toBe('shadow');
    if (people) expect(await api('/audit', { auth: people.viewer })).toBeDefined();
  });
});
