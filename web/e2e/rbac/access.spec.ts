import { execFileSync } from 'node:child_process';
import type { AuthSession } from '../../src/lib/api';
import { expect, type Locator, type Page, type Route, test } from '../ui-sdk';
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
      // tested with break-glass and seeded rows. Replay only the session
      // to exercise the read-only and permission-state UI.
      const path = new URL(route.request().url()).pathname;
      if (replay && path === '/admin/v1/auth/session') return route.fulfill({ json: replay });
      return route.continue({ headers: { ...route.request().headers(), ...auth } });
    });
    const page = await context.newPage();
    await page.goto(`${state.web}${pathname}`);
    return page;
  };
  const emergency = await open(state.emergency);
  const sentence = (page: Page) => page.getByRole('region', { name: 'Access policy' });
  const openPolicy = async (page: Page) => {
    await page.getByRole('button', { name: 'Change access policy' }).click();
    const dialog = page.getByRole('dialog', { name: 'Change access policy' });
    await expect(dialog).toBeVisible();
    return dialog;
  };
  const reviewUpdate = (page: Page, role: string) => page.getByRole('button', { name: `Review update of the ${role} role` });
  const tab = (page: Page, name: RegExp) => page.getByRole('tab', { name });
  const panel = emergency.getByRole('complementary', { name: 'Person details' });
  const openPerson = async (name: string) => {
    await emergency.getByRole('button', { name: `Edit roles of ${name}`, exact: true }).click();
    await expect(panel.getByRole('heading', { name, level: 2, exact: true })).toBeVisible();
  };
  const role = (name: string) => panel.getByRole('checkbox', { name, exact: true });
  const save = panel.getByRole('button', { name: 'Save roles' });
  const roleIds = async (id: string) => (await actorState(id)).bindings.map(({ role_id }) => role_id).sort();
  /** Admin-level roles are confirmed before they are saved. */
  const confirmRoles = async (name: string) => {
    await panel.getByRole('button', { name: 'Review and save' }).click();
    await emergency.getByRole('alertdialog').getByRole('button', { name: `Change the roles of ${name}` }).click();
  };
  const noOverflow = (page: Page) => expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(1);

  await test.step('show waiting updates, the role for new people, and read-only updates', async () => {
    await expect(sentence(emergency)).toContainText('Permissions are not checked.');
    const policy = await openPolicy(emergency);
    await select(policy.getByRole('combobox', { name: 'Role for new people' }), emergency, 'Viewer');
    await policy.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(policy).toHaveCount(0);
    await expect(sentence(emergency)).toContainText('New people get the Viewer role.');
    expect(sqlite('SELECT default_role_id FROM rbac_settings;', true)).toBe(VIEWER);

    await tab(emergency, /^Roles/).click();
    await expect(emergency).toHaveURL(/[?&]tab=roles/);
    await reviewUpdate(emergency, 'Admin').click();
    const update = emergency.getByRole('alertdialog', { name: `Update the Admin role to ${state.release}?` });
    await expect(update.getByText('plugins:upload', { exact: true })).toBeVisible();
    await expect(update.getByText('High risk', { exact: true })).toHaveCount(1);
    await update.getByRole('button', { name: 'Cancel' }).click();
    await reviewUpdate(emergency, 'Viewer').click();
    const viewerUpdate = emergency.getByRole('alertdialog', { name: `Update the Viewer role to ${state.release}?` });
    await expect(viewerUpdate.getByText('config:export', { exact: true })).toBeVisible();
    await expect(viewerUpdate.getByText('plugins:read', { exact: true })).toBeVisible();
    await viewerUpdate.getByRole('button', { name: 'Cancel' }).click();

    const readOnly = people
      ? await open(people.reader)
      : await open(state.emergency, '/access', { ...reader, permissions: ['admin_roles:read'] });
    await reviewUpdate(readOnly, 'Admin').click();
    const reading = readOnly.getByRole('dialog', { name: `Admin role update ${state.release}` });
    await expect(reading.getByText('plugins:upload', { exact: true })).toBeVisible();
    await expect(reading.getByRole('button', { name: /^(Apply|Update)/ })).toHaveCount(0);
    await expect(readOnly.getByRole('tab', { name: /^People/ })).toHaveCount(0);
    await expect(readOnly.getByRole('table')).toHaveCount(0);
    await readOnly.context().close();

    for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
      await emergency.setViewportSize(viewport);
      for (const colorScheme of ['light', 'dark'] as const) {
        await emergency.emulateMedia({ colorScheme });
        expect(await emergency.evaluate(() => matchMedia('(prefers-color-scheme: light)').matches)).toBe(colorScheme === 'light');
        await noOverflow(emergency);
        await emergency.screenshot({ animations: 'disabled', fullPage: true, path: testInfo.outputPath(`roles-${viewport.width}-${colorScheme}.png`) });
      }
    }
    await emergency.setViewportSize({ width: 1440, height: 900 });
  });

  await test.step('add and remove built-in and custom roles', async () => {
    const agentId = agent.actor_id!;
    await tab(emergency, /^People/).click();
    await openPerson('automation');
    await expect(role('automation-observer')).toBeChecked();
    await role('Viewer').check();
    await save.click();
    await expect.poll(() => roleIds(agentId)).toEqual([custom, VIEWER].sort());
    await expect(save).toHaveCount(0);

    // The two built-in roles replace each other.
    await role('Admin').check();
    await expect(role('Viewer')).not.toBeChecked();
    await confirmRoles('automation');
    await expect.poll(() => roleIds(agentId)).toEqual([custom, ADMIN].sort());
    await expect(save).toHaveCount(0);

    // Someone else saves while the panel holds an edit.
    await role('Admin').uncheck();
    const reviewed = await actorState(agentId);
    const roles = await api<{ roles: { id: string; etag: number }[] }>('/rbac/roles');
    await api(`/rbac/actors/${agentId}/bindings/builtin`, {
      method: 'PUT', etag: reviewed.actor.etag, body: { role_id: VIEWER, role_etag: roles.roles.find(({ id }) => id === VIEWER)!.etag },
    });
    const current = await actorState(agentId);
    // Asks first: nobody else manages console access yet.
    await confirmRoles('automation');
    await expect(panel.getByText('Access changed before this update.', { exact: false })).toBeVisible();
    expect((await actorState(agentId)).actor.etag).toBe(current.actor.etag);
    await expect(role('Viewer')).toBeChecked();

    const noCas = `${state.web}/admin/v1/rbac/actors/${agentId}/bindings/builtin`;
    const stripCas = (route: Route) => {
      const headers = { ...route.request().headers(), ...state.emergency };
      delete headers['if-match'];
      return route.continue({ headers });
    };
    await emergency.route(noCas, stripCas, { times: 1 });
    await role('Admin').check();
    await confirmRoles('automation');
    const question = emergency.getByRole('alertdialog');
    await expect(question).toContainText('The server needs a fresh review');
    expect(await roleIds(agentId)).toEqual([custom, VIEWER].sort());
    await question.getByRole('button', { name: 'Cancel' }).click();
    await panel.getByRole('button', { name: 'Cancel' }).click();

    await role('Viewer').uncheck();
    await save.click();
    await expect.poll(() => roleIds(agentId)).toEqual([custom]);
    if (people) expect((await session('agent')).permissions).toEqual(['status:read']);

    const enabled = panel.getByRole('switch', { name: 'Can sign in' });
    await enabled.press('Space');
    await emergency.getByRole('button', { name: 'Turn off sign-in for automation' }).click();
    await expect(enabled).not.toBeChecked();
    expect(await roleIds(agentId)).toEqual([]);
    await enabled.press('Space');
    await emergency.getByRole('button', { name: 'Turn on sign-in for automation' }).click();
    await expect(enabled).toBeChecked();
    if (people) expect((await session('agent')).permissions).toEqual([]);

    await openPerson('manager@example.test');
    await role('Admin').press('Space');
    await confirmRoles('manager@example.test');
    await expect.poll(() => roleIds(manager.actor_id!)).toEqual([ADMIN]);
    await expect(save).toHaveCount(0);
    await openPerson('viewer@example.test');
    await role('Viewer').check();
    await save.click();
    await expect.poll(() => roleIds(viewer.actor_id!)).toEqual([VIEWER]);
  });

  const managerPage = people ? await open(people.manager) : emergency;
  await test.step('advance one mode at a time; show Viewer the permission state', async () => {
    let policy = await openPolicy(managerPage);
    await expect(policy.getByRole('radio', { name: /^Enforce/ })).toBeDisabled();
    await policy.getByRole('radio', { name: /^Shadow/ }).click();
    const review = policy.getByRole('button', { name: 'Review and save' });
    await review.focus();
    await managerPage.keyboard.press('Enter');
    // The review is a step of the same dialog.
    const confirmation = managerPage.getByRole('dialog', { name: /\?$/ });
    await expect(confirmation).toContainText('Audit records what Enforce would refuse.');
    await managerPage.keyboard.press('Escape');
    await expect(confirmation).toHaveCount(0);
    await expect(review).toBeFocused();
    await review.click();
    await confirmation.getByRole('button', { name: 'Switch to Shadow' }).click();
    await expect(managerPage.getByRole('dialog')).toHaveCount(0);
    await expect(sentence(managerPage)).toContainText('Permissions are checked but not enforced.');
    expect(sqlite('SELECT mode FROM rbac_settings;', true)).toBe('shadow');

    policy = await openPolicy(managerPage);
    if (people) await expect(policy.getByRole('radio', { name: /^Off/ })).toBeDisabled();
    await policy.getByRole('radio', { name: /^Enforce/ }).click();
    await policy.getByRole('button', { name: 'Review and save' }).click();
    await confirmation.getByRole('button', { name: 'Enforce permissions' }).click();
    await expect(managerPage.getByRole('dialog')).toHaveCount(0);
    await expect(sentence(managerPage)).toContainText('Permissions are enforced.');
    expect(sqlite('SELECT mode FROM rbac_settings;', true)).toBe('enforce');
    if (people) {
      expect((await session('manager')).mode).toBe('enforce');
      policy = await openPolicy(managerPage);
      await expect(policy.getByRole('radio', { name: /^Shadow/ })).toBeDisabled();
      await expect(policy.getByRole('radio', { name: /^Off/ })).toBeDisabled();
      await policy.getByRole('button', { name: 'Cancel' }).click();
    }

    const viewerPage = people
      ? await open(people.viewer, '/upstreams')
      : await open(state.emergency, '/upstreams', { ...viewer, mode: 'enforce', permissions: ['upstreams:read', 'status:read'] });
    await expect(viewerPage.getByRole('heading', { name: 'Upstreams', level: 1 })).toBeVisible();
    await expect(viewerPage.getByText('Observer upstream', { exact: true }).first()).toBeVisible();
    await expect(viewerPage.getByRole('button', { name: /^Add/ })).toHaveCount(0);
    await viewerPage.screenshot({ animations: 'disabled', path: testInfo.outputPath('viewer-upstreams.png') });
    // The Audit page already knows the Viewer lacks permission, so it does
    // not query the API. Check the service's enforcement independently.
    if (people) await api('/audit', { auth: people.viewer, status: 403 });
    let auditQueried = false;
    viewerPage.on('request', (request) => {
      if (new URL(request.url()).pathname === '/admin/v1/audit') auditQueried = true;
    });
    await viewerPage.goto(`${state.web}/audit`);
    await expect(viewerPage.getByRole('heading', { name: 'Audit', level: 1, exact: true })).toBeVisible();
    await expect(viewerPage.getByRole('main').getByRole('heading', { name: 'Permission required', level: 2, exact: true })).toBeVisible();
    await expect(viewerPage.locator('[data-sonner-toast]')).toHaveCount(0);
    await viewerPage.setViewportSize({ width: 390, height: 844 });
    await noOverflow(viewerPage);
    await viewerPage.screenshot({ animations: 'disabled', path: testInfo.outputPath('viewer-permission-mobile.png') });
    expect(auditQueried, 'the denied Audit view does not query the API').toBe(false);
    await viewerPage.context().close();
  });

  await test.step('apply both reviewed updates, then loosen the policy with a warning', async () => {
    if (people) expect((await session('manager')).permissions).not.toContain('plugins:upload');
    await tab(managerPage, /^Roles/).click();
    await reviewUpdate(managerPage, 'Admin').click();
    const result = managerPage.waitForResponse((response) => /rbac\/roles\/[^/]+\/apply$/.test(new URL(response.url()).pathname));
    await managerPage.getByRole('alertdialog').getByRole('button', { name: 'Apply to 1 person' }).click();
    expect((await result).status()).toBe(200);
    await expect(reviewUpdate(managerPage, 'Admin')).toHaveCount(0);
    if (people) expect((await session('manager')).permissions).toContain('plugins:upload');
    expect(sqlite(`SELECT count(*) FROM rbac_role_permissions WHERE role_id = '${ADMIN}' AND permission = 'plugins:upload';`, true)).toBe('1');

    await emergency.goto(`${state.web}/access?tab=roles`);
    await reviewUpdate(emergency, 'Viewer').click();
    await expect(emergency.getByRole('alertdialog')).toContainText('cc-lb cannot go back to the current Viewer permissions.');
    await emergency.getByRole('alertdialog').getByRole('button', { name: 'Apply to 1 person' }).click();
    await expect(reviewUpdate(emergency, 'Viewer')).toHaveCount(0);
    await expect(reviewUpdate(emergency, 'Admin')).toHaveCount(0);
    // The default role gained a high-risk permission.
    await expect(sentence(emergency)).toContainText('It includes high-risk permissions.');
    let policy = await openPolicy(emergency);
    await select(policy.getByRole('combobox', { name: 'Role for new people' }), emergency, 'No role');
    await policy.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(sentence(emergency)).toContainText('New people get no role.');
    expect(sqlite('SELECT default_role_id IS NULL FROM rbac_settings;', true)).toBe('1');
    if (people) {
      const grants = (await session('viewer')).permissions;
      expect(grants).toContain('config:export');
      expect(grants).not.toContain('plugins:read');
    }

    await emergency.setViewportSize({ width: 390, height: 844 });
    policy = await openPolicy(emergency);
    await expect(policy.getByRole('radio', { name: /^Off/ })).toBeEnabled();
    await policy.getByRole('radio', { name: /^Shadow/ }).click();
    await policy.getByRole('button', { name: 'Review and save' }).click();
    const warning = emergency.getByRole('dialog', { name: 'Switch to Shadow?' });
    await expect(warning).toContainText('can use the whole console again, whatever their role.');
    await expect(warning.getByRole('button', { name: 'Back' })).toBeFocused();
    await emergency.screenshot({ animations: 'disabled', path: testInfo.outputPath('loosen-mobile-dark.png') });
    await warning.getByRole('button', { name: 'Switch to Shadow' }).click();
    await expect(emergency.getByRole('dialog')).toHaveCount(0);
    await expect(sentence(emergency)).toContainText('Permissions are checked but not enforced.');
    expect(sqlite('SELECT mode FROM rbac_settings;', true)).toBe('shadow');
    if (people) expect(await api('/audit', { auth: people.viewer })).toBeDefined();
  });
});
