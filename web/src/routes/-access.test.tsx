import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Toaster, toast } from 'sonner';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { AuthSession, RbacMode } from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import {
  type ActorAssignment,
  ADMIN,
  RBAC,
  type RbacRole,
  type ReviewedProposal,
  VIEWER,
} from '../lib/rbac';
import { Route } from './access';

const KEYS = '01a29dc9-0000-7000-8000-0000000keys1';
const EVERYTHING = [
  'usage:read',
  'principal_keys:issue',
  'upstreams:update',
  ...Object.values(RBAC),
];
const STARRED = ['principal_keys:issue', RBAC.escalate];

function role(patch: Partial<RbacRole> & Pick<RbacRole, 'id'>): RbacRole {
  return {
    key: patch.id,
    name: patch.id,
    kind: 'custom',
    etag: 1,
    permissions: ['usage:read'],
    unresolved_permission_count: 0,
    proposal_pending: false,
    ...patch,
  };
}

function person(
  name: string,
  roleIds: string[] = [],
  patch: Partial<ActorAssignment['actor']> = {},
): ActorAssignment {
  const id = name.toLowerCase();
  return {
    actor: {
      id,
      authority: 'https://sso.example.test',
      subject: `user-${id}`,
      kind: 'human',
      email: `${id}@example.test`,
      display_name: name,
      disabled_at_unix_secs: null,
      etag: 7,
      ...patch,
    },
    bindings: roleIds.map((role_id) => ({ id: `${id}-${role_id}`, role_id })),
  };
}

type Write = { method: string; path: string; body: unknown; ifMatch: number };
type Refusal = { status: number; error: string; message?: string };

/**
 * The RBAC API as this page sees it. It keeps state and revisions, so a write
 * on an old revision is refused the way the server refuses it.
 */
class FakeServer {
  roles = [
    role({ id: VIEWER, key: 'viewer', name: 'Viewer', kind: 'builtin' }),
    role({
      id: ADMIN,
      key: 'admin',
      name: 'Admin',
      kind: 'builtin',
      permissions: EVERYTHING,
    }),
    role({
      id: KEYS,
      key: 'key-manager',
      name: 'Key manager',
      permissions: ['usage:read', 'principal_keys:issue'],
    }),
    role({ id: 'auditor', name: 'Auditor' }),
  ];
  actors = [
    person('Ada', [ADMIN]),
    person('Grace', [VIEWER]),
    person('Ben', [KEYS, 'auditor']),
  ];
  settings: { mode: RbacMode; default_role_id: string | null; etag: number } = {
    mode: 'enforce',
    default_role_id: null,
    etag: 3,
  };
  proposals = new Map<string, ReviewedProposal>();
  writes: Write[] = [];
  /** Reads that fail, by the end of their path. */
  broken = new Set<string>();
  /** Runs before the numbered write (from 1) and may refuse it. */
  onWrite: (count: number) => Refusal | undefined = () => undefined;

  record(name: string): ActorAssignment {
    const found = this.actors.find(({ actor }) => actor.display_name === name);
    if (!found) throw new Error(`No ${name}`);
    return found;
  }

  rolesOf(name: string): string[] {
    return this.record(name)
      .bindings.map((binding) => binding.role_id)
      .sort();
  }

  readonly fetch = async (
    input: RequestInfo | URL,
    init: RequestInit = {},
  ): Promise<Response> => {
    const path = new URL(String(input), 'http://test').pathname.replace(
      '/admin/v1/rbac',
      '',
    );
    const method = init.method ?? 'GET';
    if (method === 'GET') return this.read(path);
    const ifMatch = Number(
      /\d+/.exec(new Headers(init.headers).get('If-Match') ?? '')?.[0],
    );
    const body = init.body ? JSON.parse(String(init.body)) : null;
    this.writes.push({ method, path, body, ifMatch });
    const refusal =
      this.onWrite(this.writes.length) ??
      this.write(path, method, body, ifMatch);
    return 'error' in refusal
      ? Response.json(refusal, { status: refusal.status as number })
      : Response.json(refusal);
  };

  private read(path: string): Response {
    if (this.broken.has(path)) {
      return Response.json({ error: 'rbac_storage_error' }, { status: 500 });
    }
    if (path === '/roles') {
      return Response.json({
        catalog: EVERYTHING.map((name) => ({
          name,
          starred: STARRED.includes(name),
        })),
        roles: this.roles,
      });
    }
    if (path === '/actors') return Response.json({ actors: this.actors });
    if (path === '/settings') return Response.json(this.settings);
    const id = decodeURIComponent(path.split('/')[2] ?? '');
    return Response.json(this.proposals.get(id));
  }

  private write(
    path: string,
    method: string,
    body: Record<string, unknown> | null,
    ifMatch: number,
  ): Record<string, unknown> {
    const stale = {
      status: 409,
      error: 'stale_etag',
      message: 'The target changed. Refresh it before retrying.',
    };
    const [, kind, encoded, action, encodedBinding] = path.split('/');
    const id = decodeURIComponent(encoded ?? '');
    if (kind === 'settings') {
      if (ifMatch !== this.settings.etag) return stale;
      this.settings =
        id === 'mode'
          ? { ...this.settings, mode: body?.to as RbacMode }
          : {
              ...this.settings,
              default_role_id: (body?.role_id as string) ?? null,
            };
      this.settings.etag += 1;
      return this.settings;
    }
    if (kind === 'roles') {
      const review = this.proposals.get(id);
      if (ifMatch !== review?.etag) return stale;
      this.proposals.delete(id);
      this.roles = this.roles.map((item) =>
        item.id === id ? { ...item, proposal_pending: false } : item,
      );
      return {};
    }
    const at = this.actors.findIndex(({ actor }) => actor.id === id);
    const record = this.actors[at];
    if (!record || ifMatch !== record.actor.etag) return stale;
    let { bindings } = record;
    let disabled = record.actor.disabled_at_unix_secs;
    if (action === 'disable') {
      disabled = 1_700_000_000;
      bindings = [];
    } else if (action === 'enable') disabled = null;
    else if (method === 'DELETE') {
      const binding = decodeURIComponent(encodedBinding ?? '');
      bindings = bindings.filter((item) => item.id !== binding);
    } else {
      const roleId = String(body?.role_id);
      const builtin = (candidate: string) => candidate.startsWith('builtin:');
      if (method === 'PUT') {
        bindings = bindings.filter((item) => !builtin(item.role_id));
      } else if (
        builtin(roleId) &&
        bindings.some((item) => builtin(item.role_id))
      ) {
        return { status: 409, error: 'builtin_binding_exists', message: 'x' };
      }
      bindings = [...bindings, { id: `${id}-${roleId}`, role_id: roleId }];
    }
    const etag = record.actor.etag + 1;
    const saved = {
      actor: { ...record.actor, etag, disabled_at_unix_secs: disabled },
      bindings,
    };
    this.actors = this.actors.map((old, index) => (index === at ? saved : old));
    return { actor_id: id, etag };
  }
}

let server: FakeServer;

beforeEach(() => {
  server = new FakeServer();
  vi.stubGlobal('fetch', vi.fn(server.fetch));
  // jsdom has no layout. This width docks the person panel beside the list.
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
    new DOMRect(0, 0, 1400, 600),
  );
});

afterEach(() => {
  // Toasts outlive the page they were shown on.
  toast.dismiss();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function openAccess({
  url = '/access',
  ...patch
}: Partial<AuthSession> & { url?: string } = {}) {
  const session: AuthSession = {
    authority: 'static-token',
    subject: 'local',
    kind: 'break_glass',
    provider_id: 'local',
    email: null,
    display_name: 'Shared admin token',
    expires_at_unix_secs: null,
    auth_mode: 'static_token',
    permissions: EVERYTHING,
    catalog_epoch: 1,
    mode: server.settings.mode,
    actor_id: null,
    actor_etag: null,
    settings_etag: 0,
    ...patch,
  };
  const setViewAsRole = vi.fn(async () => {});
  const refreshSession = vi.fn(async () => {});
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const root = createRootRoute({ component: Outlet });
  const access = createRoute({
    getParentRoute: () => root,
    path: '/access',
    component: Route.options.component,
    validateSearch: Route.options.validateSearch,
  });
  Object.assign(Route, { useSearch: access.useSearch.bind(access) });
  const router = createRouter({
    routeTree: root.addChildren([
      access,
      createRoute({ getParentRoute: () => root, path: '/audit' }),
    ]),
    history: createMemoryHistory({ initialEntries: [url] }),
  });
  await router.load();
  render(
    <QueryClientProvider client={queryClient}>
      <AuthSessionProvider
        session={session}
        refreshSession={refreshSession}
        setViewAsRole={setViewAsRole}
      >
        <RouterProvider router={router} />
        <Toaster />
      </AuthSessionProvider>
    </QueryClientProvider>,
  );
  const user = userEvent.setup();
  return {
    user,
    router,
    queryClient,
    setViewAsRole,
    refreshSession,
    openPerson: async (name: string) => {
      await user.click(
        await screen.findByRole('button', {
          name: new RegExp(`^(Edit roles|Details) of ${name}$`),
        }),
      );
      return screen.findByRole('complementary', { name: 'Person details' });
    },
    openPolicy: async () => {
      await user.click(
        await screen.findByRole('button', { name: 'Change access policy' }),
      );
      return screen.findByRole('dialog', { name: 'Change access policy' });
    },
  };
}

const checkbox = (panel: HTMLElement, name: string) =>
  within(panel).getByRole<HTMLInputElement>('checkbox', { name });
const press = (inside: HTMLElement, name: string | RegExp) =>
  within(inside).getByRole<HTMLButtonElement>('button', { name });
/** The Undo of a finished save; the page has settled once it is offered. */
const undoOf = (change: string) =>
  screen.findByRole('button', { name: `Undo: ${change}` });
const policy = async () =>
  within(await screen.findByRole('region', { name: 'Access policy' }));

describe('editing roles', () => {
  test('saves several changes on successive revisions and undoes them', async () => {
    server.record('Grace').bindings.push({ id: 'g-aud', role_id: 'auditor' });
    server.roles.push(role({ id: 'reader', name: 'Reader' }));
    const { user, openPerson, refreshSession } = await openAccess();
    const panel = await openPerson('Grace');
    await user.click(checkbox(panel, 'Auditor'));
    await user.click(checkbox(panel, 'Reader'));
    expect(server.writes).toEqual([]);

    await user.click(press(panel, 'Save roles'));
    const undo = await undoOf('Grace gets Reader and loses Auditor');
    expect(server.rolesOf('Grace')).toEqual([VIEWER, 'reader'].sort());
    expect(server.writes.map(({ ifMatch }) => ifMatch)).toEqual([7, 8]);
    expect(refreshSession).toHaveBeenCalled();

    await user.click(undo);
    await screen.findByText('The roles of Grace are back as before.');
    expect(server.rolesOf('Grace')).toEqual([VIEWER, 'auditor'].sort());
  });

  test('asks before it gives someone control of console access', async () => {
    const { user, openPerson } = await openAccess();
    const panel = await openPerson('Grace');
    await user.click(checkbox(panel, 'Admin'));
    // Admin and Viewer exclude each other.
    expect(checkbox(panel, 'Viewer').checked).toBe(false);
    await user.click(press(panel, 'Review and save'));

    const dialog = await screen.findByRole('alertdialog', {
      name: 'Let Grace manage console access?',
    });
    expect(press(dialog, 'Cancel')).toBe(document.activeElement);
    await user.click(press(dialog, 'Cancel'));
    expect(server.writes).toEqual([]);

    await user.click(press(panel, 'Review and save'));
    await user.click(
      press(
        await screen.findByRole('alertdialog'),
        'Change the roles of Grace',
      ),
    );
    await undoOf('Grace gets Admin and loses Viewer');
    expect(server.rolesOf('Grace')).toEqual([ADMIN]);
    // One atomic replacement: Grace is never without a role in between.
    expect(server.writes).toEqual([
      {
        method: 'PUT',
        path: '/actors/grace/bindings/builtin',
        body: { role_id: ADMIN, role_etag: 1 },
        ifMatch: 7,
      },
    ]);
  });

  test('removes a role the editor could not give back only after a warning', async () => {
    const { user, openPerson } = await openAccess({
      permissions: [
        'usage:read',
        RBAC.rolesRead,
        RBAC.bindingsRead,
        RBAC.bindingsWrite,
      ],
    });
    const panel = await openPerson('Ben');
    expect(checkbox(panel, 'Admin').disabled).toBe(true);
    expect(checkbox(panel, 'Viewer').disabled).toBe(false);
    await user.click(checkbox(panel, 'Key manager'));
    await user.click(press(panel, 'Review and save'));
    const dialog = await screen.findByRole('alertdialog');
    expect(
      within(dialog).getByText(/^You cannot give Key manager back/),
    ).toBeDefined();
    await user.click(press(dialog, 'Change the roles of Ben'));
    await screen.findByText('Ben loses Key manager');
    expect(server.rolesOf('Ben')).toEqual(['auditor']);
    // Undo would need the permission that is missing.
    expect(screen.queryByRole('button', { name: /^Undo/ })).toBeNull();
  });

  test('keeps the edits when someone else saved first', async () => {
    const { user, openPerson } = await openAccess();
    const panel = await openPerson('Grace');
    await user.click(checkbox(panel, 'Auditor'));
    const { actor } = server.record('Grace');
    server.actors = server.actors.map((record) =>
      record.actor.id === 'grace'
        ? {
            actor: { ...actor, etag: 20 },
            bindings: [{ id: 'new', role_id: KEYS }],
          }
        : record,
    );
    await user.click(press(panel, 'Save roles'));

    await within(panel).findByText('Grace changed while you were editing');
    expect(
      within(panel).getByText('Saved roles are now: Key manager.'),
    ).toBeDefined();
    expect(server.rolesOf('Grace')).toEqual([KEYS]);
    await user.click(press(panel, 'Load latest and keep my changes'));
    expect(checkbox(panel, 'Key manager').checked).toBe(true);
    expect(checkbox(panel, 'Auditor').checked).toBe(true);
    await user.click(press(panel, 'Save roles'));
    await undoOf('Grace gets Auditor');
    expect(server.rolesOf('Grace')).toEqual([KEYS, 'auditor'].sort());
  });

  test('says so when a refused save left nothing to change', async () => {
    server.actors = [person('Grace', [ADMIN])];
    const { user, openPerson } = await openAccess();
    const panel = await openPerson('Grace');
    await user.click(checkbox(panel, 'Admin'));
    await user.click(press(panel, 'Review and save'));
    const question = await screen.findByRole('alertdialog');
    const { actor } = server.record('Grace');
    server.actors = [
      { ...person('Grace', [VIEWER]), actor: { ...actor, etag: 20 } },
    ];
    await user.click(press(question, 'Change the roles of Grace'));

    await within(panel).findByText(/^Access changed before this update\./);
    expect(server.rolesOf('Grace')).toEqual([VIEWER]);
    // The next edit starts over; it does not reopen the old question.
    await user.click(checkbox(panel, 'Admin'));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(press(panel, 'Review and save').disabled).toBe(false);
  });

  test('says how much was saved when a later step fails', async () => {
    server.onWrite = (count) =>
      count === 2
        ? { status: 409, error: 'last_standing_manager', message: 'raw text' }
        : undefined;
    server.roles.push(role({ id: 'reader', name: 'Reader' }));
    const { user, openPerson } = await openAccess();
    const panel = await openPerson('Grace');
    await user.click(checkbox(panel, 'Auditor'));
    await user.click(checkbox(panel, 'Reader'));
    await user.click(press(panel, 'Save roles'));
    await within(panel).findByText(
      'Only 1 of 2 changes were saved. This would leave nobody who can manage console access. Give another person the Admin role first.',
    );
    expect(server.rolesOf('Grace')).toHaveLength(2);
  });

  test('does not undo over a newer change', async () => {
    const { user, openPerson } = await openAccess();
    const panel = await openPerson('Grace');
    await user.click(checkbox(panel, 'Auditor'));
    await user.click(press(panel, 'Save roles'));
    const undo = await undoOf('Grace gets Auditor');
    server.actors = server.actors.map((record) =>
      record.actor.id === 'grace' ? person('Grace', [KEYS]) : record,
    );
    await user.click(undo);
    await screen.findByText(
      'The roles of Grace changed again, so nothing was undone.',
    );
    expect(server.rolesOf('Grace')).toEqual([KEYS]);
  });

  test('asks before unsaved roles are lost to another person', async () => {
    const { user, openPerson, router } = await openAccess();
    const panel = await openPerson('Grace');
    await user.click(checkbox(panel, 'Auditor'));
    await user.click(screen.getByRole('button', { name: 'Edit roles of Ben' }));
    const question = await screen.findByRole('alertdialog', {
      name: 'Discard changes to the roles of Grace?',
    });
    await user.click(press(question, 'Keep editing'));
    expect(router.state.location.search).toMatchObject({ person: 'grace' });
    expect(checkbox(panel, 'Auditor').checked).toBe(true);
    expect(server.writes).toEqual([]);
  });

  test('tells two roles with one name apart', async () => {
    server.roles.push(role({ id: 'ops', key: 'ops-admin', name: 'Admin' }));
    const { openPerson } = await openAccess();
    const panel = await openPerson('Grace');
    expect(checkbox(panel, 'Admin (admin)')).toBeDefined();
    expect(checkbox(panel, 'Admin (ops-admin)')).toBeDefined();
  });
});

describe('sign-in switch', () => {
  test('names the roles that are lost before it turns someone off', async () => {
    const { user } = await openAccess();
    const toggle = await screen.findByRole<HTMLInputElement>('switch', {
      name: 'Ben can sign in',
    });
    await user.click(toggle);
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Turn off sign-in for Ben?',
    });
    expect(server.writes).toEqual([]);
    expect(
      within(dialog).getByText(
        '2 roles: Auditor and Key manager. Turning sign-in back on does not restore them.',
      ),
    ).toBeDefined();
    await user.click(press(dialog, 'Turn off sign-in for Ben'));
    await screen.findByText('Ben can no longer sign in');
    expect(toggle.checked).toBe(false);
    expect(server.rolesOf('Ben')).toEqual([]);
    expect(server.writes).toMatchObject([
      { path: '/actors/ben/disable', ifMatch: 7 },
    ]);
  });

  test('gives the remedy when nobody else could manage access', async () => {
    server.onWrite = () => ({
      status: 409,
      error: 'last_standing_manager',
      message: 'raw text',
    });
    const { user } = await openAccess({ kind: 'human', actor_id: 'ada' });
    await user.click(
      await screen.findByRole('switch', { name: 'Ada can sign in' }),
    );
    const dialog = await screen.findByRole('alertdialog');
    expect(within(dialog).getByText(/^This is you\./)).toBeDefined();
    expect(
      within(dialog).getByText(/^No other person manages console access/),
    ).toBeDefined();
    await user.click(press(dialog, 'Turn off sign-in for Ada'));
    expect(
      await within(dialog).findByText(/Give another person the Admin role/),
    ).toBeDefined();
    expect(server.rolesOf('Ada')).toEqual([ADMIN]);
  });
});

describe('people list', () => {
  test('filters by text and role in the address, and clears', async () => {
    const { user, router } = await openAccess({ url: `/access?role=${KEYS}` });
    const rows = () =>
      screen
        .queryAllByRole('switch')
        .map((item) => item.getAttribute('aria-label'));
    await screen.findByRole('table');
    expect(rows()).toEqual(['Ben can sign in']);
    await user.type(
      screen.getByRole('searchbox', { name: 'Filter people' }),
      'grace',
    );
    await screen.findByText(/^No people match/);
    expect(router.state.location.search).toMatchObject({ q: 'grace' });
    await user.click(screen.getByRole('button', { name: 'Clear filters' }));
    await waitFor(() => expect(rows()).toHaveLength(3));
  });

  test('Back never reopens people who were closed', async () => {
    const { user, router, openPerson } = await openAccess();
    const steps = () => router.history.location.state.__TSR_index;
    const before = steps();
    await openPerson('Ben');
    await openPerson('Grace');
    expect(steps()).toBe(before + 1);
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({ person: 'grace' }),
    );
    await user.click(
      screen.getByRole('button', { name: 'Close person details' }),
    );
    await waitFor(() => expect(steps()).toBe(before));
    expect(router.state.location.search).not.toHaveProperty('person', 'grace');
  });

  test('each person has an address of their own', async () => {
    await openAccess();
    expect(
      (await screen.findByRole('link', { name: 'Grace' })).getAttribute('href'),
    ).toBe('/access?person=grace');
  });

  test('opens nobody for a link to someone who is gone', async () => {
    await openAccess({ url: '/access?person=nobody' });
    await screen.findByText('This person no longer exists');
    expect(screen.queryByRole('complementary')).toBeNull();
  });

  test('says who is missing when nobody has signed in', async () => {
    server.actors = [];
    await openAccess();
    await screen.findByText('Nobody has signed in yet');
  });

  test('retries a failed load', async () => {
    server.broken.add('/actors');
    const { user } = await openAccess();
    const alert = (await screen.findByText('Could not load people')).closest(
      '[role=alert]',
    ) as HTMLElement;
    server.broken.clear();
    await user.click(press(alert, 'Retry'));
    await screen.findByRole('switch', { name: 'Ada can sign in' });
  });
});

describe('what a session may see and do', () => {
  test('asks nothing of the server without permission', async () => {
    await openAccess({ permissions: ['usage:read'] });
    await screen.findByText('Permission required');
    expect(fetch).not.toHaveBeenCalled();
  });

  test('offers no change to a reader', async () => {
    const { openPerson } = await openAccess({
      kind: 'human',
      permissions: [RBAC.rolesRead, RBAC.bindingsRead],
    });
    const panel = await openPerson('Ben');
    expect(within(panel).queryAllByRole('checkbox')).toEqual([]);
    expect(screen.queryAllByRole('switch')).toEqual([]);
    expect(within(panel).getByText('Auditor, Key manager')).toBeDefined();
    expect(
      screen.queryByRole('button', { name: 'Change access policy' }),
    ).toBeNull();
  });

  test('names a role it may not read without its raw ID', async () => {
    const { openPerson } = await openAccess({
      permissions: [RBAC.bindingsRead, RBAC.bindingsWrite],
    });
    const panel = await openPerson('Ben');
    expect(within(panel).getByText(/Custom role\s…0keys1/)).toBeDefined();
    expect(document.body.textContent).not.toContain(KEYS);
    expect(within(panel).queryAllByRole('checkbox')).toEqual([]);
    expect(
      within(panel).getByText('You need permission to see roles.'),
    ).toBeDefined();
  });
});

describe('access policy', () => {
  test('gives new people a harmless role at once and takes it back with Undo', async () => {
    const { user, openPolicy } = await openAccess();
    const dialog = await openPolicy();
    await user.click(
      within(dialog).getByRole('combobox', { name: 'Role for new people' }),
    );
    await user.click(await screen.findByRole('option', { name: 'Viewer' }));
    await user.click(press(dialog, 'Save'));
    const undo = await undoOf('New people now get the Viewer role');
    expect(
      (await policy()).getByText(/New people get the Viewer role\./),
    ).toBeDefined();
    expect(server.writes).toMatchObject([
      {
        method: 'PUT',
        path: '/settings/default',
        body: { role_id: VIEWER, role_etag: 1 },
        ifMatch: 3,
      },
    ]);
    await user.click(undo);
    await screen.findByText('The role for new people is back as before.');
    expect(server.settings.default_role_id).toBeNull();
  });

  test('asks before every new person would manage access', async () => {
    const { user, router, openPolicy } = await openAccess();
    const dialog = await openPolicy();
    await user.click(
      within(dialog).getByRole('combobox', { name: 'Role for new people' }),
    );
    await user.click(await screen.findByRole('option', { name: 'Admin' }));
    await user.click(press(dialog, 'Review and save'));
    // One dialog: the question takes the place of the form.
    const review = await screen.findByRole('dialog', {
      name: 'Give new people Admin?',
    });
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(within(review).getByText('Change who has which role')).toBeDefined();
    expect(document.activeElement).toBe(press(review, 'Back'));
    await user.click(press(review, 'Back'));
    expect(server.writes).toEqual([]);
    expect(document.activeElement).toBe(press(dialog, 'Review and save'));
    // Escape and Back also go one step back and lose nothing.
    for (const leave of [
      () => user.keyboard('{Escape}'),
      () => act(async () => router.history.back()),
    ]) {
      await user.click(press(dialog, 'Review and save'));
      await leave();
      expect(await screen.findByRole('dialog')).toBe(dialog);
      await waitFor(() =>
        expect(document.activeElement).toBe(press(dialog, 'Review and save')),
      );
      expect(screen.queryByRole('alertdialog')).toBeNull();
    }
    await user.click(press(dialog, 'Review and save'));
    await user.click(press(review, 'Give new people Admin'));
    await screen.findByText('It lets every new person manage console access.');
    expect(server.settings.default_role_id).toBe(ADMIN);
  });

  const modes = (dialog: HTMLElement) =>
    Object.fromEntries(
      ['Enforce', 'Shadow', 'Off'].map((name) => [
        name,
        within(dialog)
          .getByRole('radio', { name: new RegExp(`^${name}`) })
          .matches(':not(:disabled, [aria-disabled=true], [data-disabled])'),
      ]),
    );

  test('lets a person move one step forward, never back', async () => {
    server.settings.mode = 'off';
    const { user, openPolicy } = await openAccess({ kind: 'human' });
    const dialog = await openPolicy();
    expect(modes(dialog)).toEqual({ Enforce: false, Shadow: true, Off: true });
    await user.click(within(dialog).getByRole('radio', { name: /^Shadow/ }));
    await user.click(press(dialog, 'Review and save'));
    expect(server.writes).toEqual([]);
    await user.click(press(dialog, 'Switch to Shadow'));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(
      (await policy()).getByText('Permissions are checked but not enforced.'),
    ).toBeDefined();
    expect(server.writes).toMatchObject([
      {
        path: '/settings/mode',
        body: { from: 'off', to: 'shadow' },
        ifMatch: 3,
      },
    ]);
  });

  test('keeps a person from loosening an enforced policy', async () => {
    const { openPolicy } = await openAccess({ kind: 'human' });
    expect(modes(await openPolicy())).toEqual({
      Enforce: true,
      Shadow: false,
      Off: false,
    });
  });

  test('lets the shared token loosen it after a warning', async () => {
    const { user, openPolicy } = await openAccess();
    const dialog = await openPolicy();
    await user.click(within(dialog).getByRole('radio', { name: /^Off/ }));
    await user.click(press(dialog, 'Review and save'));
    const review = await screen.findByRole('dialog', {
      name: 'Turn off permission checks?',
    });
    expect(
      within(review).getByText(
        '3 people can use the whole console again, whatever their role.',
      ),
    ).toBeDefined();
    await user.click(press(review, 'Turn off permission checks'));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(server.settings.mode).toBe('off');
  });

  test('says so when someone else already made the change', async () => {
    const { user, openPolicy } = await openAccess();
    const dialog = await openPolicy();
    await user.click(within(dialog).getByRole('radio', { name: /^Shadow/ }));
    await user.click(press(dialog, 'Review and save'));
    server.settings = { ...server.settings, mode: 'shadow', etag: 9 };
    await user.click(press(dialog, 'Switch to Shadow'));

    await within(dialog).findByText(/^Access changed before this update\./);
    await user.click(within(dialog).getByRole('radio', { name: /^Off/ }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(
      within(dialog).queryByText('The policy changed while you were editing'),
    ).toBeNull();
    expect(press(dialog, 'Review and save').disabled).toBe(false);
  });

  test('changes nothing while another role is previewed', async () => {
    server.settings.mode = 'shadow';
    await openAccess({
      permissions: [RBAC.rolesRead, RBAC.bindingsRead],
      view_as: { role_id: VIEWER, role_name: 'Viewer', role_kind: 'builtin' },
    });
    await screen.findByRole('button', { name: 'Details of access policy' });
    expect(
      screen.queryByRole('button', { name: 'Change access policy' }),
    ).toBeNull();
  });
});

describe('roles tab', () => {
  const proposal = (patch: Partial<ReviewedProposal['proposal']> = {}) => {
    server.roles[0] = { ...server.roles[0]!, proposal_pending: true, etag: 2 };
    server.proposals.set(VIEWER, {
      role_id: VIEWER,
      etag: 2,
      proposal: {
        release: '3.0.0',
        epoch: 10,
        additions: ['plugins:upload'],
        removals: ['usage:read'],
        requires_clear_default: false,
        release_notes: 'Admit a new plugin provider.',
        ...patch,
      },
    });
  };
  const review = { name: 'Review update of the Viewer role' };

  test('applies a reviewed update with its own revision and epoch', async () => {
    proposal();
    const { user } = await openAccess({ url: '/access?tab=roles' });
    await user.click(await screen.findByRole('button', review));
    const dialog = await screen.findByRole('alertdialog');
    for (const text of [
      'plugins:upload',
      'usage:read',
      'Admit a new plugin provider.',
    ]) {
      expect(within(dialog).getByText(text)).toBeDefined();
    }
    expect(server.writes).toEqual([]);
    await user.click(press(dialog, 'Apply to 1 person'));
    await screen.findByText('The Viewer role is updated to 3.0.0');
    expect(screen.queryByRole('button', review)).toBeNull();
    expect(server.writes).toEqual([
      {
        method: 'POST',
        path: `/roles/${encodeURIComponent(VIEWER)}/apply`,
        body: { epoch: 10, release: '3.0.0' },
        ifMatch: 2,
      },
    ]);
  });

  test.each([
    [
      'to someone without the permissions it adds',
      {},
      [RBAC.rolesRead, RBAC.rolesWrite, RBAC.bindingsWrite],
      /^To apply it you need permission/,
    ],
    [
      'while it is the role for new people',
      { requires_clear_default: true },
      EVERYTHING,
      /^Set the role for new people to No role/,
    ],
  ])(
    'shows but does not offer an update %s',
    async (_case, patch, permissions, reason) => {
      proposal(patch);
      const { user, router } = await openAccess({
        url: '/access',
        permissions,
      });
      await act(() =>
        router.navigate({ to: '/access', search: { tab: 'roles' } }),
      );
      const opener = await screen.findByRole('button', review);
      await user.click(opener);
      const dialog = await screen.findByRole('dialog');
      expect(within(dialog).getByText(reason)).toBeDefined();
      expect(within(dialog).getByText('plugins:upload')).toBeDefined();
      expect(
        within(dialog).queryByRole('button', { name: /^(Apply|Update)/ }),
      ).toBeNull();
      // The dialog adds its own entry just after it opens.
      await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
      await act(async () => router.history.back());
      await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
      expect(router.state.location.search).toMatchObject({ tab: 'roles' });
      await waitFor(() => expect(document.activeElement).toBe(opener));
    },
  );

  test('previews a role and marks the one being previewed', async () => {
    const { user, setViewAsRole } = await openAccess({
      url: '/access?tab=roles',
      view_as: { role_id: VIEWER, role_name: 'Viewer', role_kind: 'builtin' },
    });
    await user.click(
      await screen.findByRole('button', { name: 'View as Key manager' }),
    );
    expect(setViewAsRole).toHaveBeenCalledWith(KEYS);
    expect(screen.queryByRole('button', { name: 'View as Viewer' })).toBeNull();
  });

  test('leads from a role to the people who have it', async () => {
    const { user, router } = await openAccess({ url: '/access?tab=roles' });
    await user.click(
      await screen.findByRole('button', { name: /^Show who has Key manager/ }),
    );
    await screen.findByRole('switch', { name: 'Ben can sign in' });
    expect(router.state.location.search).toEqual({ role: KEYS });
    expect(screen.getAllByRole('switch')).toHaveLength(1);
  });

  test('lists what a role allows, with high-risk permissions marked', async () => {
    const { user } = await openAccess({ url: '/access?tab=roles' });
    const row = await screen.findByRole('listitem', { name: 'Key manager' });
    const toggle = press(row, /permissions of Key manager$/);
    act(() => toggle.focus());
    await user.keyboard('{Enter}');
    const issue = within(row).getByText('principal_keys:issue').closest('li')!;
    expect(within(issue).getByText('High risk')).toBeDefined();
    const usage = within(row).getByText('usage:read').closest('li')!;
    expect(within(usage).queryByText('High risk')).toBeNull();
  });
});
