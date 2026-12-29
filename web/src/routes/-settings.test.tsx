// @vitest-environment jsdom

import { readFileSync } from 'node:fs';
import { QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router';
import {
  act,
  createEvent,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type { UserEvent } from '@testing-library/user-event';
import { Toaster, toast } from 'sonner';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { manageOverlayEntries } from '../components/kit/useOverlayHistory';
import {
  currentDraft,
  forgetSettingsDraft,
} from '../components/settings-config/draftState';
import {
  adoptServerVersion,
  editSettings,
  restartFrom,
} from '../components/settings-config/draftStore';
import {
  updateSettingsMarker,
  useSettingsMarker,
} from '../components/settings-config/marker';
import type { ConfigEditorResponse, ConfigValidationReport } from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import {
  type ConfigSchema,
  getConfigValue,
  setConfigValue,
} from '../lib/configEditorModel';
import { queryClient } from '../lib/queryClient';
import { ENROLLED_SESSION_POLICY } from '../lib/test-utils/sessionPolicy';
import { createSdkUser } from '../lib/test-utils/ui-sdk';
import { Route } from './settings';

type Config = Record<string, unknown>;

const HIDDEN_URL = '__CC_LB_STORAGE_URL_UNCHANGED__';
const SCHEMA = JSON.parse(
  readFileSync(`${import.meta.dirname}/../../../config-schema.json`, 'utf-8'),
) as ConfigSchema & { properties: Record<string, { default?: unknown }> };
const DEFAULTS: Config = Object.fromEntries(
  Object.entries(SCHEMA.properties)
    .filter(([, schema]) => schema.default !== undefined)
    .map(([key, schema]) => [key, schema.default]),
);
const FILE: Config = {
  listener: {
    proxy_addr: '0.0.0.0:8080',
    admin_addr: '127.0.0.1:9090',
  },
  body: { messages_cap_bytes: 33_554_432 },
  timeouts: { upstream_total_secs: 600, drain_secs: 30 },
  storage: { kind: 'sqlite', path: '/var/lib/cc-lb/cc-lb.sqlite' },
  admin: {
    auth: {
      providers: [
        { kind: 'static_token', id: 'primary', token_env: 'CC_LB_ADMIN_TOKEN' },
      ],
    },
  },
};

/** The defaults with the file on top: what cc-lb runs with. */
function running(file: Config, base: Config = DEFAULTS): Config {
  const merged: Config = { ...base };
  for (const [key, value] of Object.entries(file)) {
    const under = base[key];
    const isBlock = (side: unknown): side is Config =>
      side !== null && typeof side === 'object' && !Array.isArray(side);
    merged[key] =
      isBlock(value) && isBlock(under) && key !== 'storage'
        ? running(value, under)
        : value;
  }
  return merged;
}

function config(changes: Record<string, unknown> = {}): Config {
  return Object.entries(changes).reduce<unknown>(
    (value, [path, next]) => setConfigValue(value, path, next),
    structuredClone(FILE),
  ) as Config;
}

function report(
  revision: number,
  problems: ConfigValidationReport['file']['issues'] = [],
): ConfigValidationReport {
  const side = { valid: problems.length === 0, issues: problems };
  return {
    revision,
    file: side,
    effective: side,
    filesystem: [],
    overrides: [],
  };
}

const refusal = (status: number, error: string, message: string) =>
  Response.json({ error, message, details: null }, { status });

interface FakeServer {
  editor: ConfigEditorResponse;
  history: {
    revision: number;
    saved_at_unix_secs: number;
    has_config?: boolean;
  }[];
  /** Saved contents by revision; a version without them has none here. */
  versions: Record<number, Config>;
  uptimeSecs: number;
  /** What the check finds. */
  problems: ConfigValidationReport['file']['issues'];
  identities: Config[];
  wifEnabled: boolean;
  upstreams: Config[];
  reportingKeys: Config[];
  /** Answers instead of the normal one, by "METHOD path". */
  answers: Record<string, () => Response | Promise<Response>>;
  calls: { route: string; body: unknown }[];
  setFile: (file: Config) => void;
}

/** The config API with the server's own rules for revisions and drafts. */
function createServer(): FakeServer {
  const editor: ConfigEditorResponse = {
    schema: SCHEMA,
    default_config: DEFAULTS,
    file_config: config(),
    effective_config: running(FILE),
    draft: null,
    revision: 7,
    saved_at_unix_secs: null,
    last_validated_revision: null,
    last_validation: null,
    file: {
      path: '/etc/cc-lb/cc-lb.toml',
      exists: true,
      mode: 'writable',
      reason: null,
      fingerprint: 'sha256:current',
    },
    overrides: [],
  };
  return {
    editor,
    history: [],
    versions: {},
    uptimeSecs: 600,
    problems: [],
    identities: [],
    wifEnabled: true,
    upstreams: [],
    reportingKeys: [],
    answers: {},
    calls: [],
    setFile(file) {
      editor.file_config = file;
      editor.effective_config = running(file);
    },
  };
}

let server: FakeServer;
let stopEntries = () => {};

function writes() {
  return server.calls.filter(({ route }) => !route.startsWith('GET'));
}

async function respond(input: RequestInfo | URL, init?: RequestInit) {
  const { pathname } = new URL(String(input), 'http://localhost');
  const route = `${init?.method ?? 'GET'} ${pathname}`;
  const body = init?.body ? JSON.parse(String(init.body)) : undefined;
  server.calls.push({ route, body });
  const answer = server.answers[route];
  if (answer) return answer();
  const { editor } = server;
  const stale = () =>
    body.expected_revision === editor.revision
      ? null
      : refusal(409, 'stale_revision', 'stale draft revision');
  const revision = /^GET \/admin\/v1\/config\/history\/(\d+)$/.exec(route)?.[1];
  if (revision !== undefined)
    return Response.json({
      revision: Number(revision),
      saved_at_unix_secs: 1_700_000_000,
      config: server.versions[Number(revision)],
    });
  switch (route) {
    case 'GET /admin/v1/config/editor':
      return Response.json(editor);
    case 'GET /admin/v1/config/history':
      return Response.json({ entries: server.history });
    case 'GET /admin/v1/status':
      return Response.json({
        version: 'test',
        uptime_secs: server.uptimeSecs,
        upstreams: [],
      });
    case 'GET /admin/v1/upstreams':
      return Response.json({ upstreams: server.upstreams });
    case 'GET /admin/v1/upstreams/catalog':
      return Response.json({
        wif_runtime: {
          enabled: server.wifEnabled,
          file_roots_configured: false,
          k8s_token_request_enabled: true,
          cloud_metadata_enabled: false,
          spiffe_socket_enabled: false,
          preflight_supported: true,
          identities: server.identities,
        },
        kinds: [],
      });
    case 'GET /admin/v1/openai/organization-credentials':
      return Response.json({ credentials: server.reportingKeys });
    case 'PUT /admin/v1/config/draft':
      return (
        stale() ??
        (() => {
          editor.draft = body.draft;
          editor.revision += 1;
          editor.saved_at_unix_secs = Math.floor(Date.now() / 1_000);
          editor.last_validation = null;
          editor.last_validated_revision = null;
          return Response.json({
            revision: editor.revision,
            saved_at_unix_secs: editor.saved_at_unix_secs,
          });
        })()
      );
    case 'POST /admin/v1/config/draft/validate':
      return (
        stale() ??
        (() => {
          editor.last_validation = report(editor.revision, server.problems);
          editor.last_validated_revision = editor.revision;
          return Response.json(editor.last_validation);
        })()
      );
    case 'POST /admin/v1/config/save':
      return (
        stale() ??
        (() => {
          // The process keeps running with what it started with.
          editor.file_config = editor.draft ?? editor.file_config;
          editor.draft = null;
          const saved = {
            revision: editor.revision,
            saved_at_unix_secs: Math.floor(Date.now() / 1_000),
          };
          server.history.unshift(saved);
          return Response.json({ ...saved, fingerprint: 'sha256:saved' });
        })()
      );
    case 'POST /admin/v1/config/draft/download':
      return (
        stale() ??
        new Response('[listener]\n', {
          headers: {
            'Content-Disposition': 'attachment; filename="cc-lb.toml"',
          },
        })
      );
    case 'GET /admin/v1/export':
      return Response.json({ upstreams: [] });
    default:
      throw new Error(`Unexpected request: ${route}`);
  }
}

function Marker() {
  const { srLabel } = useSettingsMarker();
  return <output aria-label="Settings marker">{srLabel ?? 'none'}</output>;
}

async function openSettings(
  url = '/settings',
  { permissions }: { permissions?: string[] } = {},
) {
  // Waiting between events would only add idle time.
  const user = createSdkUser({ delay: null });
  const root = createRootRoute({
    component: () => (
      <>
        <Marker />
        <Outlet />
        <Toaster />
      </>
    ),
  });
  // File routes receive this metadata from routeTree.gen.ts in the app.
  Object.assign(Route.options, {
    id: '/settings',
    path: '/settings',
    getParentRoute: () => root,
  });
  const other = (path: string) =>
    createRoute({
      getParentRoute: () => root,
      path,
      component: () => <h1>{path}</h1>,
    });
  const router = createRouter({
    routeTree: root.addChildren([
      Route,
      other('/audit'),
      other('/upstreams'),
      other('/federation'),
    ]),
    history: createMemoryHistory({ initialEntries: [url] }),
  });
  await router.load();
  stopEntries = manageOverlayEntries(router);
  const page = (
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  );
  render(
    permissions ? (
      <AuthSessionProvider
        session={{
          ...ENROLLED_SESSION_POLICY,
          authority: 'test',
          subject: 'operator',
          kind: 'human',
          provider_id: 'primary',
          email: null,
          display_name: null,
          expires_at_unix_secs: null,
          auth_mode: 'static_token',
          mode: 'enforce',
          permissions,
        }}
        refreshSession={async () => {}}
      >
        {page}
      </AuthSessionProvider>
    ) : (
      page
    ),
  );
  await screen.findByRole('heading', { level: 2 });
  await waitFor(() => expect(queryClient.isFetching()).toBe(0));
  return { user, router };
}

type User = Pick<UserEvent, 'click' | 'clear' | 'paste' | 'tab'>;

function row(path: string) {
  const element = document.querySelector<HTMLElement>(
    `[data-config-path="${path}"]`,
  );
  if (!element) throw new Error(`No row for ${path}`);
  return element;
}

async function openPlace(user: User, name: string) {
  await user.click(
    within(screen.getByRole('navigation', { name: 'Settings' })).getByRole(
      'link',
      { name: new RegExp(`^${name}`) },
    ),
  );
  await screen.findByRole('heading', { level: 2, name });
}

/** Opens the row, replaces the text of its field and leaves the field. */
async function edit(user: User, name: string, text: string) {
  const button = screen.queryByRole('button', { name: `Edit ${name}` });
  if (button) await user.click(button);
  const field = screen.getByRole('textbox', { name });
  await user.clear(field);
  if (text) await user.paste(text);
  await user.tab();
  return field;
}

async function choose(user: User, name: string, option: string) {
  await user.click(screen.getByRole('combobox', { name }));
  await user.click(await screen.findByRole('option', { name: option }));
}

const saveBar = () => screen.getByRole('region', { name: 'Unsaved settings' });

async function review(user: User) {
  await user.click(
    within(saveBar()).getByRole('button', { name: /^Review and/ }),
  );
  return screen.findByRole('dialog', { name: /^Review/ });
}

async function saveMenu(user: User, item: string) {
  await user.click(screen.getByRole('button', { name: 'More ways to save' }));
  await user.click(
    await screen.findByRole('menuitem', { name: new RegExp(item) }),
  );
}

beforeEach(() => {
  server = createServer();
  vi.stubGlobal('fetch', vi.fn(respond));
  vi.stubGlobal('scrollBy', vi.fn());
  vi.stubGlobal('scrollTo', vi.fn());
  // Wide enough for the save bar to show every action.
  vi.spyOn(Element.prototype, 'clientWidth', 'get').mockReturnValue(1_024);
  HTMLElement.prototype.scrollIntoView = vi.fn();
  URL.createObjectURL = vi.fn(() => 'blob:toml');
  URL.revokeObjectURL = vi.fn();
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
  localStorage.clear();
  // Edits live outside React on purpose, so every test starts them over.
  restartFrom(server.editor);
  updateSettingsMarker({
    unsaved: 0,
    onlyInThisTab: false,
    pendingRestart: null,
    savedAtUnixSecs: 0,
  });
  queryClient.setDefaultOptions({
    queries: { ...queryClient.getDefaultOptions().queries, retry: false },
  });
});

afterEach(() => {
  stopEntries();
  stopEntries = () => {};
  toast.dismiss();
  queryClient.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('editing', () => {
  it('keeps edits of several sections while another page is open', async () => {
    const { user, router } = await openSettings();
    await edit(user, 'Proxy listens on', '0.0.0.0:8181');
    await openPlace(user, 'Storage');
    await edit(user, 'Keep request history for', '30');
    expect(saveBar().textContent).toContain('2 changes');

    await act(() => router.navigate({ to: '/audit' }));
    await screen.findByRole('heading', { name: '/audit' });
    await waitFor(() =>
      expect(screen.getByLabelText('Settings marker').textContent).toBe(
        '2 unsaved changes',
      ),
    );

    await act(() => router.navigate({ to: '/settings' }));
    await screen.findByRole('heading', { level: 2, name: 'Network' });
    expect(row('listener.proxy_addr').textContent).toContain('0.0.0.0:8181');
    expect(saveBar().textContent).toContain('2 changes');
    expect(writes()).toEqual([]);
  });

  it('puts every discarded change back with Undo', async () => {
    const { user } = await openSettings();
    await edit(user, 'Proxy listens on', '0.0.0.0:8181');
    await edit(user, 'Upstream total timeout', '20');
    await user.click(
      within(saveBar()).getByRole('button', { name: 'Discard' }),
    );
    expect(row('listener.proxy_addr').textContent).toContain('0.0.0.0:8080');
    expect(
      screen.queryByRole('region', { name: 'Unsaved settings' }),
    ).toBeNull();

    await user.click(
      await screen.findByRole('button', { name: /^Undo: 2 changes/ }),
    );
    expect(row('listener.proxy_addr').textContent).toContain('0.0.0.0:8181');
    expect(row('timeouts.upstream_total_secs').textContent).toContain(
      '20 minutes',
    );
    expect(saveBar().textContent).toContain('2 changes');
    expect(writes()).toEqual([]);
  });

  it('asks before the browser leaves only while edits exist in this tab', async () => {
    const { user } = await openSettings();
    const leave = () => {
      const event = createEvent(
        'beforeunload',
        window,
        { cancelable: true },
        { EventType: 'Event' },
      );
      fireEvent(window, event);
      return event.defaultPrevented;
    };
    expect(leave()).toBe(false);
    await edit(user, 'Proxy listens on', '0.0.0.0:8181');
    expect(leave()).toBe(true);
    await user.click(
      within(saveBar()).getByRole('button', { name: 'Discard' }),
    );
    expect(leave()).toBe(false);
  });

  it('stores the typed amount in the unit of the config file', async () => {
    const { user } = await openSettings();
    // Key by key: the half-typed amounts must not change the field.
    const total = await edit(user, 'Upstream total timeout', '');
    await user.type(total, '1.5');
    expect(total).toHaveProperty('value', '1.5');
    await choose(user, 'Upstream total timeout, unit', 'hours');
    await edit(user, 'Largest message request', '64');
    await saveMenu(user, 'Save draft only');
    await screen.findByText('Draft saved');
    expect(writes()[0]).toMatchObject({
      route: 'PUT /admin/v1/config/draft',
      body: {
        expected_revision: 7,
        draft: {
          timeouts: { upstream_total_secs: 5_400, drain_secs: 30 },
          body: { messages_cap_bytes: 67_108_864 },
        },
      },
    });
  });

  it('takes a setting out of the file when its default is wanted', async () => {
    const { user } = await openSettings();
    await user.click(
      screen.getByRole('button', {
        name: 'Edit Wait for requests at shutdown',
      }),
    );
    await user.click(
      screen.getByRole('button', {
        name: 'Use default for Wait for requests at shutdown: 1 minute',
      }),
    );
    await saveMenu(user, 'Save draft only');
    await screen.findByText('Draft saved');
    expect(writes()[0]?.body).toMatchObject({
      draft: { timeouts: { upstream_total_secs: 600 } },
    });
    expect(JSON.stringify(writes()[0]?.body)).not.toContain('drain_secs');
  });

  it('puts back the old value with Escape, once asked, and with "Undo change"', async () => {
    const { user } = await openSettings();
    const field = await edit(user, 'Proxy listens on', '0.0.0.0:1');
    await user.click(
      screen.getByRole('button', { name: 'Undo change to Proxy listens on' }),
    );
    expect(field).toHaveProperty('value', '0.0.0.0:8080');
    await user.clear(field);
    await user.type(field, '0.0.0.0:2{Escape}');
    const keep = await screen.findByRole('button', { name: 'Keep editing' });
    await user.click(keep);
    await waitFor(() => expect(document.activeElement).toBe(field));
    expect(field).toHaveProperty('value', '0.0.0.0:2');
    await user.keyboard('{Escape}');
    await user.click(
      await screen.findByRole('button', { name: 'Discard changes' }),
    );
    expect(
      screen.queryByRole('textbox', { name: 'Proxy listens on' }),
    ).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole('button', { name: 'Edit Proxy listens on' }),
      ),
    );
    expect(row('listener.proxy_addr').textContent).toContain('0.0.0.0:8080');
  });

  it.each([
    ['data', 'Database', 'combobox', 'Database'],
    ['routing', 'Requests per upstream at the same time', 'button', /^Done/],
    ['identity', 'sign-in provider primary', 'combobox', 'primary, type'],
  ])(
    'closes an untouched row of %s with Escape from any control',
    async (place, name, role, control) => {
      const { user } = await openSettings(`/settings?category=${place}`);
      await user.click(screen.getByRole('button', { name: `Edit ${name}` }));
      act(() => screen.getByRole(role, { name: control }).focus());
      await user.keyboard('{Escape}');
      const edit = await screen.findByRole('button', { name: `Edit ${name}` });
      await waitFor(() => expect(document.activeElement).toBe(edit));
      expect(screen.queryByRole('alertdialog')).toBeNull();
    },
  );

  it('keeps edits made after a discard when the discard is undone', async () => {
    const { user } = await openSettings();
    await edit(user, 'Proxy listens on', '0.0.0.0:8181');
    await edit(user, 'Upstream total timeout', '20');
    await user.click(
      within(saveBar()).getByRole('button', { name: 'Discard' }),
    );
    await edit(user, 'Upstream total timeout', '15');
    await edit(user, 'Wait for requests at shutdown', '44');
    await user.click(
      await screen.findByRole('button', { name: /^Undo: 2 changes/ }),
    );
    expect(currentDraft()?.value).toMatchObject({
      listener: { proxy_addr: '0.0.0.0:8181' },
      timeouts: { upstream_total_secs: 900, drain_secs: 44 },
    });
    expect(saveBar().textContent).toContain('3 changes');
  });

  it('does not bring an undone or defaulted value back with Escape', async () => {
    const { user } = await openSettings();
    const name = 'Wait for requests at shutdown';
    await edit(user, name, '44');
    await user.click(screen.getByRole('button', { name: `Done with ${name}` }));
    for (const [press, stored] of [
      [`Undo change to ${name}`, 30],
      [`Use default for ${name}: 1 minute`, undefined],
    ] as const) {
      await user.click(screen.getByRole('button', { name: `Edit ${name}` }));
      await user.click(screen.getByRole('button', { name: press }));
      await user.keyboard('{Escape}');
      expect(screen.queryByRole('alertdialog')).toBeNull();
      expect(screen.queryByRole('textbox', { name })).toBeNull();
      expect(currentDraft()?.value).toHaveProperty(
        'timeouts',
        stored === undefined
          ? { upstream_total_secs: 600 }
          : { upstream_total_secs: 600, drain_secs: stored },
      );
    }
    // What is typed after that is asked about as ever.
    const field = await edit(user, name, '50');
    await user.click(
      screen.getByRole('button', { name: `Undo change to ${name}` }),
    );
    await user.clear(field);
    await user.type(field, '7{Escape}');
    expect(await screen.findByRole('alertdialog')).toBeDefined();
  });

  it('keeps editing a row when Back answers its question', async () => {
    const { user, router } = await openSettings('/settings?category=runtime');
    await openPlace(user, 'Network');
    const field = await edit(user, 'Upstream total timeout', '20');
    act(() => field.focus());
    await user.keyboard('{Escape}');
    await screen.findByRole('alertdialog');
    await waitFor(() =>
      expect(router.history.location.state.overlayEntry).toBeDefined(),
    );
    await act(async () => router.history.back());
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(router.state.location.search).toMatchObject({ category: 'network' });
    await waitFor(() => expect(document.activeElement).toBe(field));
    expect(field).toHaveProperty('value', '20');
  });

  it('leaves a saved row with Escape as it was saved', async () => {
    const { user } = await openSettings();
    const name = 'Wait for requests at shutdown';
    await edit(user, name, '44');
    const dialog = await review(user);
    await user.click(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    );
    expect(
      await screen.findByText('1 change saved. Restart cc-lb to apply it.'),
    ).toBeDefined();
    await user.click(screen.getByRole('textbox', { name }));
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(row('timeouts.drain_secs').textContent).toContain('44 seconds');
    expect(
      screen.queryByRole('region', { name: 'Unsaved settings' }),
    ).toBeNull();
  });

  it('keeps toasts off the field and the buttons of an opened row', async () => {
    const { user } = await openSettings();
    await user.click(
      screen.getByRole('button', { name: 'Edit Upstream total timeout' }),
    );
    for (const control of [
      screen.getByRole('textbox', { name: 'Upstream total timeout' }),
      screen.getByRole('button', { name: 'Done with Upstream total timeout' }),
    ])
      expect(control.closest('[data-toast-clear]')).not.toBeNull();
  });

  it('takes pasted spaces and the number format of the page', async () => {
    const { user } = await openSettings();
    await edit(user, 'Public proxy URL', ' https://proxy.example.com ');
    await edit(user, 'Largest message request', '1,000');
    expect(currentDraft()?.value).toMatchObject({
      listener: { public_proxy_url: 'https://proxy.example.com' },
      body: { messages_cap_bytes: 1_000 * 1_024 ** 2 },
    });
    expect(
      within(saveBar()).queryByRole('button', { name: /error/ }),
    ).toBeNull();
  });

  it('refuses values cc-lb cannot start with, and no others', async () => {
    const { user } = await openSettings('/settings?category=scheduling');
    await user.click(
      screen.getByRole('button', { name: /^Database connections for jobs/ }),
    );
    await edit(user, 'Wait for a connection', '0');
    expect(await screen.findByText('Enter 1 second or more.')).toBeDefined();
    // Unwise, but cc-lb runs with these.
    await edit(user, 'Maintenance jobs at the same time', '0');
    await user.click(
      screen.getByRole('button', { name: 'Edit Summarize usage' }),
    );
    const every = screen.getByRole('textbox', {
      name: 'Summarize usage, every',
    });
    await user.clear(every);
    await user.type(every, '0');
    await user.tab();
    expect(within(saveBar()).getByText(/^1 error/)).toBeDefined();
    await openPlace(user, 'Storage');
    const path = await edit(user, 'Database file', '');
    expect(path.getAttribute('aria-invalid')).toBe('true');
    expect(within(saveBar()).getByText(/^2 errors/)).toBeDefined();
  });

  it('checks a trace address and a callback the way cc-lb uses them', async () => {
    server.setFile(config({ 'oauth.anthropic': { client_id: 'x' } }));
    restartFrom(server.editor);
    const { user } = await openSettings('/settings?category=runtime');
    await edit(user, 'OpenTelemetry address', 'https://otel:4317');
    expect(
      await screen.findByText('Enter a URL starting with http://.'),
    ).toBeDefined();
    await edit(user, 'OpenTelemetry address', 'http://otel:4317');
    expect(
      within(saveBar()).queryByRole('button', { name: /error/ }),
    ).toBeNull();
    act(() =>
      editSettings(
        setConfigValue(
          currentDraft()?.value,
          'oauth.anthropic.redirect_uri',
          'com.example.app:/callback',
        ) as Config,
      ),
    );
    await waitFor(() =>
      expect(within(saveBar()).getByText('2 changes')).toBeDefined(),
    );
    expect(
      within(saveBar()).queryByRole('button', { name: /error/ }),
    ).toBeNull();
  });

  it('keeps empty list items out of the file and moves focus to a new one', async () => {
    server.setFile(
      config({ 'oauth.anthropic': { client_id: 'x', scopes: ['one', 'two'] } }),
    );
    restartFrom(server.editor);
    const { user } = await openSettings(
      '/settings?field=oauth.anthropic.scopes',
    );
    await user.click(
      screen.getByRole('button', { name: 'Add item to Anthropic scopes' }),
    );
    const added = screen.getByRole('textbox', {
      name: 'Anthropic scopes, item 3',
    });
    expect(document.activeElement).toBe(added);
    expect(
      screen.queryByRole('region', { name: 'Unsaved settings' }),
    ).toBeNull();
    await user.click(
      screen.getByRole('button', { name: 'Move Anthropic scopes, item 2 up' }),
    );
    expect(document.activeElement?.getAttribute('aria-label')).toBe(
      'Move Anthropic scopes, item 1 down',
    );
    expect(currentDraft()?.value).toMatchObject({
      oauth: { anthropic: { scopes: ['two', 'one'] } },
    });
  });

  it('names a bad value under its field and keeps the row open', async () => {
    const { user } = await openSettings();
    const field = await edit(user, 'Admin listens on', 'nowhere');
    const error = await within(row('listener.admin_addr')).findByText(
      /^Enter an IP address and port/,
    );
    expect(field.getAttribute('aria-invalid')).toBe('true');
    expect(
      error.closest(`[id="${field.getAttribute('aria-describedby')}"]`),
    ).not.toBeNull();
    await user.click(
      screen.getByRole('button', { name: 'Done with Admin listens on' }),
    );
    expect(document.activeElement).toBe(field);

    await openPlace(user, 'Routing');
    await user.click(
      within(saveBar()).getByRole('button', { name: /^1 error/ }),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole('textbox', { name: 'Admin listens on' }),
      ),
    );

    await edit(user, 'Admin listens on', '127.0.0.1:9191');
    expect(screen.queryByText(/^Enter an IP address and port/)).toBeNull();
  });

  it('catches a wrong URL on Done, at its field', async () => {
    const { user } = await openSettings();
    const field = await edit(user, 'Public proxy URL', 'not a url');
    await user.click(
      screen.getByRole('button', { name: 'Done with Public proxy URL' }),
    );
    expect(document.activeElement).toBe(field);
    expect(
      within(row('listener.public_proxy_url')).getAllByText(
        /^Enter a full URL/,
      ),
    ).toHaveLength(1);
    await edit(user, 'Public proxy URL', 'https://user:pw@proxy.example.com');
    expect(
      await screen.findByText('Leave out the user name and password.'),
    ).toBeDefined();
    await edit(user, 'Public proxy URL', 'https://proxy.example.com/cc');
    await user.click(
      screen.getByRole('button', { name: 'Done with Public proxy URL' }),
    );
    expect(
      screen.queryByRole('textbox', { name: 'Public proxy URL' }),
    ).toBeNull();
  });

  it('names limits in the units they are typed in', async () => {
    const { user } = await openSettings('/settings?category=data');
    await edit(user, 'Keep request history for', '-1');
    const history = row('request_event_retention_days');
    expect(
      await within(history).findByText('Enter 0 days or more.'),
    ).toBeDefined();
    expect(within(history).getByText('0 days or more')).toBeDefined();
    await edit(user, 'Keep request history for', '0');
    await user.click(
      screen.getByRole('button', {
        name: 'Done with Keep request history for',
      }),
    );
    expect(within(history).getByText('Forever')).toBeDefined();
  });

  it('offers the log levels and takes a module filter as text', async () => {
    const { user } = await openSettings('/settings?category=runtime');
    await user.click(screen.getByRole('button', { name: 'Edit Log level' }));
    const level = row('observability.tracing_level');
    await choose(user, 'Log level', 'Debug');
    expect(
      within(level).queryByText(
        'A wrong filter can hide all logs or stop cc-lb from starting.',
      ),
    ).toBeNull();
    await choose(user, 'Log level', 'Filter by module');
    await edit(user, 'Log level, filter by module', 'info,cc_lb_engine=debug');
    expect(
      within(level).getByText(
        'A wrong filter can hide all logs or stop cc-lb from starting.',
      ),
    ).toBeDefined();
    await user.click(
      screen.getByRole('button', { name: 'Done with Log level' }),
    );
    expect(within(level).getByText('info,cc_lb_engine=debug')).toBeDefined();
    await saveMenu(user, 'Save draft only');
    await screen.findByText('Draft saved');
    expect(writes()[0]?.body).toMatchObject({
      draft: { observability: { tracing_level: 'info,cc_lb_engine=debug' } },
    });
  });

  it('shows the switch of an inverted key the way it reads', async () => {
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Edit Accept proxy keys' }),
    );
    const accept = screen.getByRole('switch', { name: 'Accept proxy keys' });
    expect(accept).toHaveProperty('checked', true);
    await user.click(accept);
    const dialog = await review(user);
    const risky = within(dialog).getByRole('region', {
      name: 'Check these first',
    });
    expect(risky.textContent).toContain('Accept proxy keys');
    expect(risky.textContent).toMatch(/From On.*to Off/);
    expect(writes()[0]?.body).toMatchObject({
      draft: { proxy_keys: { disabled: true } },
    });
  });

  it('turns an optional block on with its settings, and off again', async () => {
    const { user } = await openSettings();
    await user.click(
      screen.getByRole('button', { name: 'Edit Serve over TLS' }),
    );
    const tls = screen.getByRole('switch', { name: 'Serve over TLS' });
    expect(
      document.querySelector('[data-config-path="listener.tls.cert_path"]'),
    ).toBeNull();
    await user.click(tls);
    expect(row('listener.tls.cert_path')).toBeDefined();
    await user.click(tls);
    expect(
      document.querySelector('[data-config-path="listener.tls.cert_path"]'),
    ).toBeNull();
    expect(
      screen.queryByRole('region', { name: 'Unsaved settings' }),
    ).toBeNull();
  });
});

describe('saving', () => {
  it('stores, checks and reviews before it writes, then asks for a restart', async () => {
    const { user, router } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    await edit(user, 'Proxy listens on', '0.0.0.0:8181');
    const dialog = await review(user);
    expect(writes().map(({ route }) => route)).toEqual([
      'PUT /admin/v1/config/draft',
      'POST /admin/v1/config/draft/validate',
    ]);

    const text = dialog.textContent ?? '';
    // What can cut clients off comes first.
    expect(text.indexOf('Proxy listens on')).toBeLessThan(
      text.indexOf('Upstream total timeout'),
    );
    expect(text).toMatch(/From 10 minutes.*to 20 minutes/);
    expect(text).toContain('Comments and formatting in the file are lost.');

    await user.click(
      within(dialog).getByRole('button', { name: 'Save 2 changes' }),
    );
    expect(
      await screen.findByText('Restart cc-lb to apply 2 changes'),
    ).toBeDefined();
    expect(writes().at(-1)).toEqual({
      route: 'POST /admin/v1/config/save',
      body: {
        expected_revision: 8,
        expected_fingerprint: 'sha256:current',
      },
    });
    expect(
      screen.queryByRole('region', { name: 'Unsaved settings' }),
    ).toBeNull();
    await act(() => router.navigate({ to: '/audit' }));
    await waitFor(() =>
      expect(screen.getByLabelText('Settings marker').textContent).toBe(
        'Restart cc-lb to apply saved settings',
      ),
    );
  });

  it('does not ask for a restart after a draft, or after one has happened', async () => {
    server.history = [
      { revision: 6, saved_at_unix_secs: Math.floor(Date.now() / 1_000) - 900 },
    ];
    server.uptimeSecs = 600;
    const { user } = await openSettings();
    expect(screen.queryByText(/^Restart cc-lb/)).toBeNull();
    await edit(user, 'Upstream total timeout', '20');
    await saveMenu(user, 'Save draft only');
    await screen.findByText('Draft saved');
    expect(screen.queryByText(/^Restart cc-lb/)).toBeNull();
    expect(saveBar().textContent).toContain('draft, not in the config file');
  });

  it('asks for a restart when the file was saved after the start', async () => {
    server.history = [
      { revision: 7, saved_at_unix_secs: Math.floor(Date.now() / 1_000) - 60 },
    ];
    server.editor.effective_config = running(
      config({ 'timeouts.drain_secs': 5 }),
    );
    await openSettings();
    expect(screen.getByText('Restart cc-lb to apply 1 change')).toBeDefined();
    expect(row('timeouts.drain_secs').textContent).toContain(
      'running 5 seconds until restart',
    );
  });

  it('sends nothing while a value is known to be wrong', async () => {
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '-5');
    const dialog = await review(user);
    expect(within(dialog).getByText('1 error to fix')).toBeDefined();
    expect(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    ).toHaveProperty('disabled', true);
    expect(writes()).toEqual([]);
    await user.click(
      within(dialog).getByRole('button', { name: /Upstream total timeout/ }),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole('textbox', { name: 'Upstream total timeout' }),
      ),
    );
  });

  it('leads from a problem the server found to its setting', async () => {
    server.problems = [
      {
        path: 'observability.otlp_endpoint',
        code: 'invalid_value',
        message: 'The collector address is not a URL.',
        severity: 'error',
      },
    ];
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    const dialog = await review(user);
    expect(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    ).toHaveProperty('disabled', true);
    await user.click(
      within(dialog).getByRole('button', { name: /OpenTelemetry address/ }),
    );
    await screen.findByRole('heading', { level: 2, name: 'Runtime' });
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole('textbox', { name: 'OpenTelemetry address' }),
      ),
    );
    expect(row('observability.otlp_endpoint').textContent).toContain(
      'The collector address is not a URL.',
    );
  });

  it('says a problem once at its setting, without its code', async () => {
    const message = 'public proxy URL must be reachable';
    // The file and the running settings each report it.
    server.problems = [
      {
        path: 'listener.public_proxy_url',
        code: 'validation_failed',
        message,
        severity: 'error',
      },
    ];
    const { user } = await openSettings();
    await edit(user, 'Public proxy URL', 'https://proxy.example.com');
    const dialog = await review(user);
    expect(within(dialog).getAllByText(message)).toHaveLength(1);
    expect(screen.queryByText('validation_failed')).toBeNull();
    expect(
      within(row('listener.public_proxy_url')).getAllByText(message),
    ).toHaveLength(1);
  });

  it('puts size limits of zero among the changes to check first', async () => {
    const { user } = await openSettings();
    await edit(user, 'Largest message request', '0');
    const dialog = await review(user);
    expect(
      within(dialog).getByRole('region', { name: 'Check these first' })
        .textContent,
    ).toContain('0 refuses every request that has a body.');
  });

  it('keeps the changes and says why when the file could not be written', async () => {
    server.answers['POST /admin/v1/config/save'] = () =>
      refusal(500, 'io_error', 'No space left on device');
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    const dialog = await review(user);
    const save = within(dialog).getByRole('button', { name: 'Save 1 change' });
    await user.click(save);
    expect(
      await within(dialog).findByText('The config file could not be saved'),
    ).toBeDefined();
    expect(dialog.textContent).toContain('No space left on device');
    delete server.answers['POST /admin/v1/config/save'];
    await user.click(save);
    expect(
      await screen.findByText('Restart cc-lb to apply 1 change'),
    ).toBeDefined();
  });

  it.each([
    ['listener.admin_addr', 'Admin listens on (listener.admin_addr)'],
    ['storage.url', 'Database URL (storage.url)'],
    ['admin.auth', 'Admin sign-in providers (admin.auth)'],
    ['upstream_wif', 'Workload identity (upstream_wif)'],
  ])(
    'names the setting %s that only the deployment can change',
    async (field, name) => {
      server.answers['POST /admin/v1/config/save'] = () =>
        Response.json(
          { error: 'deployment_owned_config', field },
          { status: 409 },
        );
      const { user } = await openSettings();
      await edit(user, 'Upstream total timeout', '20');
      const dialog = await review(user);
      await user.click(
        within(dialog).getByRole('button', { name: 'Save 1 change' }),
      );
      expect(
        await within(dialog).findByText('The config file could not be saved'),
      ).toBeDefined();
      expect(dialog.textContent).toContain(`${name} cannot be changed here.`);
      expect(dialog.textContent).toContain('Your changes are kept.');
      expect(document.body.textContent).not.toContain(
        'deployment_owned_config',
      );
    },
  );

  it('does not show a bare code when the file could not be written', async () => {
    server.answers['POST /admin/v1/config/save'] = () =>
      Response.json({ error: 'storage_error' }, { status: 500 });
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    const dialog = await review(user);
    await user.click(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    );
    expect(
      await within(dialog).findByText('Your changes are kept.'),
    ).toBeDefined();
    expect(document.body.textContent).not.toContain('storage_error');
  });

  it('says which step failed when the draft could not be saved or checked', async () => {
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    server.answers['PUT /admin/v1/config/draft'] = () =>
      refusal(500, 'storage', 'database is locked');
    const start = within(saveBar()).getByRole('button', {
      name: 'Review and save',
    });
    await user.click(start);
    expect(
      await screen.findByText(
        /The draft could not be saved\. database is locked/,
      ),
    ).toBeDefined();
    server.answers = {
      'POST /admin/v1/config/draft/validate': () =>
        refusal(500, 'internal', 'worker gone'),
    };
    await user.click(start);
    expect(
      await screen.findByText(/the check did not run\. worker gone/),
    ).toBeDefined();
    expect(saveBar().textContent).toContain('1 change');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('writes a file once however often the button is pressed', async () => {
    const written = Promise.withResolvers<Response>();
    server.answers['POST /admin/v1/config/save'] = () => written.promise;
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    const dialog = await review(user);
    const save = within(dialog).getByRole('button', { name: 'Save 1 change' });
    fireEvent.click(save);
    fireEvent.click(save);
    await user.click(save);
    expect(
      writes().filter(({ route }) => route.endsWith('/config/save')),
    ).toHaveLength(1);
    written.resolve(refusal(500, 'io_error', 'disk full'));
    await within(dialog).findByText('The config file could not be saved');
  });

  it('puts changes on top of a version someone else saved', async () => {
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    await edit(user, 'Proxy listens on', '0.0.0.0:8181');
    server.setFile(
      config({
        'timeouts.upstream_total_secs': 900,
        'timeouts.drain_secs': 45,
      }),
    );
    server.editor.revision = 12;
    await user.click(
      within(saveBar()).getByRole('button', { name: 'Review and save' }),
    );
    await user.click(
      await screen.findByRole('button', {
        name: 'Load latest and keep my changes',
      }),
    );
    // Theirs where I changed nothing, mine where I did, and the clash named.
    expect(row('timeouts.drain_secs').textContent).toContain('45 seconds');
    const clash = screen
      .getByText('Changed by you and by someone else')
      .closest('[role]') as HTMLElement;
    expect(clash.textContent).toContain('Upstream total timeout');
    expect(clash.textContent).not.toContain('Proxy listens on');

    const dialog = await review(user);
    expect(dialog.textContent).toMatch(/From 15 minutes.*to 20 minutes/);
    expect(writes().at(-2)?.body).toMatchObject({
      expected_revision: 12,
      draft: {
        listener: { proxy_addr: '0.0.0.0:8181' },
        timeouts: { upstream_total_secs: 1_200, drain_secs: 45 },
      },
    });
  });

  it('counts only my changes while someone else saved a newer version', async () => {
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    server.setFile(config({ 'timeouts.drain_secs': 45 }));
    server.editor.revision = 12;
    const start = within(saveBar()).getByRole('button', {
      name: 'Review and save',
    });
    await user.click(start);
    await within(saveBar()).findByText('someone saved a newer version');
    expect(saveBar().textContent).toMatch(/^1 change /);
    expect(row('timeouts.drain_secs').textContent).not.toContain('was');
    // The way on takes the place of the pressed button and keeps the focus.
    expect(start.textContent).toBe('Load latest and keep my changes');
    expect(document.activeElement).toBe(start);

    await user.click(
      within(saveBar()).getByRole('button', { name: 'Discard' }),
    );
    expect(
      screen.queryByRole('region', { name: 'Unsaved settings' }),
    ).toBeNull();
    expect(row('timeouts.drain_secs').textContent).toContain('45 seconds');

    await user.click(
      await screen.findByRole('button', { name: /^Undo: 1 change/ }),
    );
    expect(saveBar().textContent).toMatch(/^1 change not saved yet/);
    expect(currentDraft()?.value).toMatchObject({
      timeouts: { upstream_total_secs: 1_200, drain_secs: 45 },
    });
  });

  it('checks again when a value changed during the check', async () => {
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    const first = Promise.withResolvers<Response>();
    server.answers['POST /admin/v1/config/draft/validate'] = () =>
      first.promise;
    await user.click(
      within(saveBar()).getByRole('button', { name: 'Review and save' }),
    );
    await screen.findByText('Checking the settings…');
    await edit(user, 'Upstream total timeout', '25');
    server.answers = {};
    first.resolve(Response.json(report(8)));
    const dialog = await screen.findByRole('dialog', { name: /^Review/ });
    expect(dialog.textContent).toMatch(/to 25 minutes/);
    expect(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    ).toHaveProperty('disabled', false);
    expect(
      writes().filter(({ route }) => /validate$/.test(route)),
    ).toHaveLength(2);
  });

  it('returns the keyboard to the bar, and to the title after a save', async () => {
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    let dialog = await review(user);
    await user.click(
      within(dialog).getByRole('button', { name: 'Keep editing' }),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(saveBar()).getByRole('button', { name: 'Review and save' }),
      ),
    );
    dialog = await review(user);
    await user.click(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole('heading', { level: 2, name: 'Network' }),
      ),
    );
  });

  it('closes the review with Back, but not while it saves', async () => {
    const { user, router } = await openSettings('/settings?category=runtime');
    await openPlace(user, 'Network');
    await edit(user, 'Upstream total timeout', '20');
    const back = () => act(async () => router.history.back());
    // Its history entry follows once the review is on screen.
    const entry = () =>
      waitFor(() =>
        expect(router.history.location.state.overlayEntry).toBeDefined(),
      );
    await review(user);
    await entry();
    await back();
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(router.state.location.search).toMatchObject({ category: 'network' });
    expect(saveBar().textContent).toContain('1 change');

    const written = Promise.withResolvers<Response>();
    server.answers['POST /admin/v1/config/save'] = () => written.promise;
    const dialog = await review(user);
    await entry();
    await user.click(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    );
    await back();
    await entry();
    expect(screen.getByRole('dialog')).toBe(dialog);
    expect(router.state.location.search).toMatchObject({ category: 'network' });
    written.resolve(refusal(500, 'io_error', 'disk full'));
    await within(dialog).findByText('The config file could not be saved');
    await back();
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

    // Nothing of the reviews is left in the way out.
    await waitFor(() =>
      expect(router.history.location.state.overlayEntry).toBeUndefined(),
    );
    await back();
    await screen.findByRole('heading', { level: 2, name: 'Runtime' });
  });

  it('says in the review that an override wins, in plain words', async () => {
    server.editor.overrides = [
      {
        path: 'timeouts.upstream_total_secs',
        source: 'env',
        name: 'CC_LB_TOTAL',
        sensitive: false,
        effective_value: 5,
      },
    ];
    server.answers['POST /admin/v1/config/draft/validate'] = () =>
      Response.json({
        ...report(8),
        overrides: [
          {
            path: 'timeouts.upstream_total_secs',
            code: 'active_override',
            message: 'effective value is supplied by env CC_LB_TOTAL',
            severity: 'warning',
          },
        ],
      });
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    const dialog = await review(user);
    expect(dialog.textContent).toContain(
      'No effect while set by the CC_LB_TOTAL variable',
    );
    expect(dialog.textContent).not.toContain('is supplied by');
  });

  it('does not list the settings of the database that is left', async () => {
    const { user } = await openSettings('/settings?category=data');
    await user.click(screen.getByRole('button', { name: 'Edit Database' }));
    await choose(user, 'Database', 'PostgreSQL');
    const dialog = await review(user);
    expect(dialog.textContent).not.toContain('Database file');
    expect(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    ).toBeDefined();
  });

  it('takes the draft back on the server when it is discarded', async () => {
    server.editor.draft = config({ 'timeouts.upstream_total_secs': 1_200 });
    restartFrom(server.editor);
    const { user } = await openSettings();
    expect(saveBar().textContent).toContain('1 change');
    await user.click(
      within(saveBar()).getByRole('button', { name: 'Discard' }),
    );
    await waitFor(() =>
      expect(server.editor.draft).toEqual(server.editor.file_config),
    );
  });
});

describe('sign-in changes', () => {
  it('needs a confirmation before a provider change is written', async () => {
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Edit sign-in provider primary' }),
    );
    await edit(user, 'primary, token variable', 'OTHER_TOKEN');
    const dialog = await review(user);
    const save = within(dialog).getByRole('button', {
      name: 'Save and accept lockout risk',
    });
    expect(save).toHaveProperty('disabled', true);
    await user.click(
      within(dialog).getByRole('checkbox', {
        name: 'I confirmed another valid admin access path exists',
      }),
    );
    await user.click(save);
    await waitFor(() =>
      expect(writes().at(-1)).toEqual({
        route: 'POST /admin/v1/config/save',
        body: {
          expected_revision: 8,
          expected_fingerprint: 'sha256:current',
        },
      }),
    );
  });

  it('asks for the confirmation again in every review', async () => {
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Edit sign-in provider primary' }),
    );
    await edit(user, 'primary, token variable', 'OTHER_TOKEN');
    let dialog = await review(user);
    await user.click(within(dialog).getByRole('checkbox'));
    await user.click(
      within(dialog).getByRole('button', { name: 'Keep editing' }),
    );
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await edit(user, 'primary, token variable', 'WRONG_TOKEN');
    dialog = await review(user);
    expect(within(dialog).getByRole('checkbox')).toHaveProperty(
      'checked',
      false,
    );
    expect(
      within(dialog).getByRole('button', {
        name: 'Save and accept lockout risk',
      }),
    ).toHaveProperty('disabled', true);
  });

  it('checks a provider by the rules of the server', async () => {
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Add sign-in provider' }),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute('aria-label')).toBe(
        'Provider 2, name',
      ),
    );
    await user.paste('primary');
    await choose(user, 'primary, type', 'Cloudflare Access');
    const domain = screen.getByRole('textbox', {
      name: 'primary, team domain',
    });
    await user.click(domain);
    await user.paste('acme.cloudflareaccess.com');
    const dialog = await review(user);
    expect(dialog.textContent).toContain('Another provider has this name.');
    expect(dialog.textContent).toContain(
      'Enter https:// and the domain, without a path.',
    );
    expect(writes()).toEqual([]);
  });

  it('keeps the fields of the other type, and the default of an emptied one', async () => {
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Edit sign-in provider primary' }),
    );
    await choose(user, 'primary, type', 'Cloudflare Access');
    await choose(user, 'primary, type', 'Shared token');
    const variable = screen.getByRole('textbox', {
      name: 'primary, token variable',
    });
    expect(variable).toHaveProperty('value', 'CC_LB_ADMIN_TOKEN');
    await user.clear(variable);
    expect(variable).toHaveProperty('value', '');
    expect(currentDraft()?.value).toMatchObject({
      admin: { auth: { providers: [{ kind: 'static_token', id: 'primary' }] } },
    });
    expect(JSON.stringify(currentDraft()?.value)).not.toContain('token_env');
  });

  it('keeps the keyboard with a moved provider and off the page body', async () => {
    server.setFile(
      config({
        'admin.auth.providers': ['first', 'second', 'third'].map((id) => ({
          kind: 'static_token',
          id,
        })),
      }),
    );
    restartFrom(server.editor);
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Edit sign-in provider third' }),
    );
    await user.click(screen.getByRole('button', { name: 'Move third up' }));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute('aria-label')).toBe(
        'Move third up',
      ),
    );
    await user.click(screen.getByRole('button', { name: 'Remove third' }));
    await waitFor(() =>
      expect(document.activeElement?.getAttribute('aria-label')).toBe(
        'Edit sign-in provider second',
      ),
    );
    await user.click(
      screen.getByRole('button', { name: 'Undo changes to this list' }),
    );
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('Add sign-in provider'),
    );
  });

  it('closes the providers whose list is put back', async () => {
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Edit sign-in provider primary' }),
    );
    await edit(user, 'primary, token variable', 'OTHER_TOKEN');
    await user.click(
      screen.getByRole('button', { name: 'Undo changes to this list' }),
    );
    expect(
      screen.queryByRole('textbox', { name: 'primary, token variable' }),
    ).toBeNull();
    await user.click(
      screen.getByRole('button', { name: 'Edit sign-in provider primary' }),
    );
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(JSON.stringify(currentDraft()?.value)).not.toContain('OTHER_TOKEN');
  });

  it('takes an added provider away with Escape', async () => {
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Add sign-in provider' }),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute('aria-label')).toBe(
        'Provider 2, name',
      ),
    );
    await user.keyboard('{Escape}');
    expect(
      screen.queryByRole('region', { name: 'Unsaved settings' }),
    ).toBeNull();
    await waitFor(() =>
      expect(document.activeElement?.textContent).toBe('Add sign-in provider'),
    );
  });

  it('does not save a new provider without its required fields', async () => {
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Add sign-in provider' }),
    );
    // Not an error while the new form is being filled in.
    expect(screen.queryByText('Name: Enter a value.')).toBeNull();
    const dialog = await review(user);
    expect(dialog.textContent).toContain('Provider 2 needs a value');
    expect(writes()).toEqual([]);
  });

  it('keeps the order in which providers are tried', async () => {
    server.setFile(
      config({
        'admin.auth.providers': [
          { kind: 'static_token', id: 'first' },
          { kind: 'static_token', id: 'second' },
        ],
      }),
    );
    restartFrom(server.editor);
    const { user } = await openSettings('/settings?category=identity');
    await user.click(
      screen.getByRole('button', { name: 'Edit sign-in provider second' }),
    );
    await user.click(screen.getByRole('button', { name: 'Move second up' }));
    await saveMenu(user, 'Save draft only');
    await screen.findByText('Draft saved');
    expect(writes()[0]?.body).toMatchObject({
      draft: {
        admin: { auth: { providers: [{ id: 'second' }, { id: 'first' }] } },
      },
    });
  });
});

describe('secrets', () => {
  const NEW_URL = 'postgres://app:hunter2@db/cc_lb';

  beforeEach(() => {
    server.setFile(config({ storage: { kind: 'postgres', url: HIDDEN_URL } }));
    restartFrom(server.editor);
  });

  it('sends a new database URL only with the check and the save', async () => {
    const { user } = await openSettings('/settings?category=data');
    expect(document.body.textContent).not.toContain(HIDDEN_URL);
    expect(row('storage.url').textContent).toContain('Stored, not shown');
    await user.click(screen.getByRole('button', { name: 'Edit Database URL' }));
    const field = screen.getByLabelText('New Database URL');
    expect(field.getAttribute('type')).toBe('password');
    await user.click(field);
    await user.paste(NEW_URL);

    const dialog = await review(user);
    expect(dialog.textContent).toContain('New value, not shown');
    expect(document.body.textContent).not.toContain('hunter2');
    await user.click(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    );
    await waitFor(() => expect(writes()).toHaveLength(3));
    const [stored, checked, saved] = writes();
    expect(JSON.stringify(stored?.body)).not.toContain('hunter2');
    expect(stored?.body).toMatchObject({
      draft: { storage: { url: HIDDEN_URL } },
    });
    for (const call of [checked, saved])
      expect(call?.body).toMatchObject({ storage_url_replacement: NEW_URL });
    expect(
      JSON.stringify(localStorage) + JSON.stringify(sessionStorage),
    ).not.toContain('hunter2');
  });

  it('keeps a typed URL when its row is opened again and left with Escape', async () => {
    const { user } = await openSettings('/settings?category=data');
    await user.click(screen.getByRole('button', { name: 'Edit Database URL' }));
    await user.click(screen.getByLabelText('New Database URL'));
    await user.paste(NEW_URL);
    await user.keyboard('{Enter}');
    await user.click(screen.getByRole('button', { name: 'Edit Database URL' }));
    await user.keyboard('{Escape}');
    expect(row('storage.url').textContent).toContain(
      'New URL typed, not shown',
    );
    expect(currentDraft()?.replacements['storage.url']).toBe(NEW_URL);
  });

  it('names a wrong database URL at its field without showing it', async () => {
    const { user } = await openSettings('/settings?category=data');
    await user.click(screen.getByRole('button', { name: 'Edit Database URL' }));
    const field = screen.getByLabelText('New Database URL');
    await user.click(field);
    await user.paste('db.internal:5432/hunter2');
    await user.click(
      screen.getByRole('button', { name: 'Done with Database URL' }),
    );
    expect(document.activeElement).toBe(field);
    expect(
      await screen.findByText('Enter a full URL, starting with postgres://.'),
    ).toBeDefined();
    const dialog = await review(user);
    expect(
      within(dialog).getByRole('button', { name: 'Save 1 change' }),
    ).toHaveProperty('disabled', true);
    expect(document.body.textContent).not.toContain('hunter2');
    expect(writes()).toEqual([]);
  });

  it('stops a running save when its session ends', async () => {
    const { user } = await openSettings('/settings?category=data');
    await user.click(screen.getByRole('button', { name: 'Edit Database URL' }));
    await user.click(screen.getByLabelText('New Database URL'));
    await user.paste(NEW_URL);
    let answer = (_: Response) => {};
    server.answers['PUT /admin/v1/config/draft'] = () =>
      new Promise((resolve) => {
        answer = resolve;
      });
    await user.click(
      within(saveBar()).getByRole('button', { name: /^Review and/ }),
    );
    await waitFor(() => expect(writes()).toHaveLength(1));

    // Someone else signs in and gets the server's version.
    const theirs = { ...server.editor, revision: 20 };
    act(() => {
      forgetSettingsDraft();
      adoptServerVersion(theirs);
    });
    const draft = currentDraft();
    await act(async () => {
      answer(Response.json({ revision: 8, saved_at_unix_secs: 1 }));
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    // No check goes out under their name, and their draft is untouched.
    expect(writes()).toHaveLength(1);
    expect(currentDraft()).toBe(draft);
    expect(screen.queryByRole('dialog', { name: /^Review/ })).toBeNull();
  });

  it('forgets a typed URL when another database is chosen', async () => {
    const { user } = await openSettings('/settings?category=data');
    await user.click(screen.getByRole('button', { name: 'Edit Database URL' }));
    await user.click(screen.getByLabelText('New Database URL'));
    await user.paste(NEW_URL);
    await user.click(screen.getByRole('button', { name: 'Edit Database' }));
    await choose(user, 'Database', 'SQLite');
    expect(row('storage.path')).toBeDefined();
    const dialog = await review(user);
    expect(
      within(dialog).getByRole('region', { name: 'Check these first' })
        .textContent,
    ).toContain('Data is not moved to the new database.');
    expect(writes()[0]?.body).toMatchObject({
      draft: { storage: { kind: 'sqlite' } },
    });
    expect(JSON.stringify(writes())).not.toContain('hunter2');
    expect(JSON.stringify(writes()[0])).not.toContain(HIDDEN_URL);
  });

  it('removes a stored URL without ever showing it', async () => {
    const { user } = await openSettings('/settings?category=data');
    await user.click(screen.getByRole('button', { name: 'Edit Database URL' }));
    await user.click(
      screen.getByRole('button', { name: 'Remove Database URL from file' }),
    );
    await saveMenu(user, 'Save draft only');
    await screen.findByText('Draft saved');
    expect(writes()[0]?.body).toMatchObject({
      draft: { storage: { kind: 'postgres' } },
    });
    expect(JSON.stringify(writes()[0])).not.toContain('"url"');
  });
});

describe('a file managed elsewhere, and downloads', () => {
  it('downloads the checked TOML instead of writing a read-only file', async () => {
    server.editor.file = {
      ...server.editor.file,
      mode: 'read_only',
      reason: 'Bind mount is read-only.',
    };
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    expect(saveBar().textContent).toContain(
      'This file is managed outside cc-lb. Apply the downloaded TOML there.',
    );
    const dialog = await review(user);
    await user.click(
      within(dialog).getByRole('button', { name: 'Download TOML' }),
    );
    await screen.findByText('TOML downloaded');
    expect(writes().map(({ route }) => route)).toEqual([
      'PUT /admin/v1/config/draft',
      'POST /admin/v1/config/draft/validate',
      'POST /admin/v1/config/draft/validate',
      'POST /admin/v1/config/draft/download',
    ]);
    expect(HTMLAnchorElement.prototype.click).toHaveBeenCalledTimes(1);

    await openPlace(user, 'History and backup');
    expect(screen.getByText('Bind mount is read-only.')).toBeDefined();
  });

  it('downloads edits only after they were stored and checked', async () => {
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    server.answers['POST /admin/v1/config/draft/download'] = () =>
      refusal(500, 'internal', 'render failed');
    await saveMenu(user, 'Download TOML');
    expect(
      await screen.findByText(/the TOML was not downloaded\. render failed/),
    ).toBeDefined();
    server.answers = {};
    await saveMenu(user, 'Download TOML');
    await screen.findByText('TOML downloaded');
    expect(writes().at(-1)).toEqual({
      route: 'POST /admin/v1/config/draft/download',
      body: { expected_revision: 8 },
    });
  });

  it('shows why a TOML with errors is not downloaded', async () => {
    server.problems = [
      {
        path: 'listener.tls.cert_path',
        code: 'missing_required_file',
        message: 'TLS certificate file does not exist.',
        severity: 'error',
      },
    ];
    const { user } = await openSettings('/settings?category=history');
    await user.click(screen.getByRole('button', { name: 'Download TOML' }));
    expect(
      await within(
        await screen.findByRole('dialog', { name: /^Review/ }),
      ).findByText(/TLS certificate file does not exist\./),
    ).toBeDefined();
    expect(HTMLAnchorElement.prototype.click).not.toHaveBeenCalled();
  });

  it('exports the setup once however often the button is pressed', async () => {
    const exported = Promise.withResolvers<Response>();
    server.answers['GET /admin/v1/export'] = () => exported.promise;
    await openSettings('/settings?category=history');
    const button = screen.getByRole('button', { name: 'Export as JSON' });
    fireEvent.click(button);
    fireEvent.click(button);
    expect(
      server.calls.filter(({ route }) => route === 'GET /admin/v1/export'),
    ).toHaveLength(1);
    exported.resolve(Response.json({}));
    await screen.findByText('Configuration exported');
  });
});

describe('saved versions', () => {
  const save = (revision: number, contents?: Config) => {
    server.history.push({
      revision,
      saved_at_unix_secs: 1_700_000_000 + revision,
      has_config: contents !== undefined,
    });
    if (contents) server.versions[revision] = contents;
  };
  const versionRow = (revision: number) =>
    within(screen.getByTestId('config-history')).getByRole('row', {
      name: new RegExp(`\\b${revision}$`),
    });
  async function openVersion(user: User, revision: number) {
    await user.click(versionRow(revision));
    const dialog = await screen.findByRole('dialog', {
      name: `Revision ${revision}`,
    });
    await waitFor(() =>
      expect(dialog.querySelector('[aria-busy="true"]')).toBeNull(),
    );
    return dialog;
  }
  const HISTORY = '/settings?category=history';

  it('shows what a version changes and restores it through the review', async () => {
    save(6, config({ 'timeouts.drain_secs': 45 }));
    const { user } = await openSettings(HISTORY);
    const dialog = await openVersion(user, 6);
    const difference = within(dialog)
      .getByText('Wait for requests at shutdown')
      .closest('li');
    expect(difference?.textContent).toMatch(/30 seconds.*45 seconds/);
    expect(within(dialog).getAllByRole('listitem')).toHaveLength(1);

    await user.click(within(dialog).getByRole('button', { name: 'Restore' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(writes()).toEqual([]);
    expect(within(saveBar()).getByText('1 change')).toBeDefined();

    const reviewed = await review(user);
    expect(writes().map(({ route }) => route)).toEqual([
      'PUT /admin/v1/config/draft',
      'POST /admin/v1/config/draft/validate',
    ]);
    await user.click(
      within(reviewed).getByRole('button', { name: 'Save 1 change' }),
    );
    await waitFor(() =>
      expect(server.editor.file_config).toMatchObject({
        timeouts: { drain_secs: 45 },
      }),
    );
  });

  it('asks before it replaces a draft', async () => {
    save(6, config({ 'timeouts.drain_secs': 45 }));
    const { user } = await openSettings();
    await edit(user, 'Upstream total timeout', '20');
    const edited = currentDraft()?.value;
    await openPlace(user, 'History and backup');
    const dialog = await openVersion(user, 6);
    const restore = within(dialog).getByRole('button', { name: 'Restore' });
    await user.click(restore);
    await user.click(
      await screen.findByRole('button', { name: 'Keep editing' }),
    );
    expect(currentDraft()?.value).toBe(edited);

    await user.click(restore);
    await user.click(
      await screen.findByRole('button', { name: 'Discard changes' }),
    );
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(currentDraft()?.value).toMatchObject({
      timeouts: { upstream_total_secs: 600, drain_secs: 45 },
    });
    expect(writes()).toEqual([]);
  });

  it('closes a version with Back and leaves the draft alone', async () => {
    save(6, config({ 'timeouts.drain_secs': 45 }));
    const { user, router } = await openSettings(HISTORY);
    await openVersion(user, 6);
    await waitFor(() =>
      expect(router.history.location.state.overlayEntry).toBeDefined(),
    );
    await act(async () => router.history.back());
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(router.state.location.search).toMatchObject({ category: 'history' });
    expect(
      screen.queryByRole('region', { name: 'Unsaved settings' }),
    ).toBeNull();
  });

  it('lists a version without contents, but does not open it', async () => {
    save(5);
    save(6, config());
    const { user } = await openSettings(HISTORY);
    await user.click(versionRow(5));
    expect(versionRow(5).getAttribute('tabindex')).toBeNull();
    expect(screen.queryByRole('dialog')).toBeNull();
    const dialog = await openVersion(user, 6);
    expect(within(dialog).getByText('Same as the config file')).toBeDefined();
    expect(
      within(dialog).queryByRole('button', { name: 'Restore' }),
    ).toBeNull();
  });

  it('says when a version cannot be loaded', async () => {
    save(6, config());
    const path = 'GET /admin/v1/config/history/6';
    server.answers[path] = () => refusal(500, 'internal', 'unreadable');
    const { user } = await openSettings(HISTORY);
    await user.click(versionRow(6));
    expect(
      await screen.findByText('Could not load this version'),
    ).toBeDefined();
    server.answers = {};
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('Same as the config file')).toBeDefined();
  });

  it('keeps what only the deployment may change', async () => {
    const pool = (listener: string | undefined, connections: number) => ({
      max_connections: connections,
      ...(listener ? { listener_url: listener } : {}),
    });
    server.setFile(
      config({
        storage: {
          kind: 'postgres',
          url: HIDDEN_URL,
          pool: pool(undefined, 4),
        },
      }),
    );
    restartFrom(server.editor);
    const file = server.editor.file_config;
    save(6, {
      listener: { proxy_addr: '0.0.0.0:8080', admin_addr: '127.0.0.1:9999' },
      timeouts: { upstream_total_secs: 600, drain_secs: 30 },
      body: { messages_cap_bytes: 33_554_432 },
      storage: {
        kind: 'postgres',
        url: HIDDEN_URL,
        pool: pool(HIDDEN_URL, 9),
      },
      upstream_wif: { enabled: true },
      admin: {
        auth: {
          providers: [
            { kind: 'static_token', id: 'old', token_env: 'CC_LB_ADMIN_TOKEN' },
          ],
        },
      },
    });
    const { user } = await openSettings(HISTORY);
    const dialog = await openVersion(user, 6);
    const kept = within(dialog).getByRole('region', { name: 'Not restored' });
    expect(within(kept).getByText('Admin listens on')).toBeDefined();
    expect(within(kept).queryByText('Most open connections')).toBeNull();
    await user.click(within(dialog).getByRole('button', { name: 'Restore' }));
    await waitFor(() => expect(currentDraft()?.value).not.toEqual(file));
    expect(currentDraft()?.value).toEqual({
      ...file,
      storage: { kind: 'postgres', url: HIDDEN_URL, pool: pool(undefined, 9) },
    });
  });

  it('keeps the storage of another kind of database as it is', async () => {
    save(6, {
      ...config({ 'timeouts.drain_secs': 45 }),
      storage: {
        kind: 'postgres',
        url: HIDDEN_URL,
        pool: { max_connections: 9 },
      },
    });
    const { user } = await openSettings(HISTORY);
    const dialog = await openVersion(user, 6);
    await user.click(within(dialog).getByRole('button', { name: 'Restore' }));
    await waitFor(() =>
      expect(currentDraft()?.value).toEqual(
        config({ 'timeouts.drain_secs': 45 }),
      ),
    );
  });

  it('keeps a stored secret and asks for one that is gone', async () => {
    const antigravity = { client_id: 'old', client_secret: HIDDEN_URL };
    save(6, config({ 'oauth.antigravity': antigravity }));
    const secret = 'oauth.antigravity.client_secret';
    server.setFile(
      config({ 'oauth.antigravity': { ...antigravity, client_id: 'new' } }),
    );
    restartFrom(server.editor);
    const { user } = await openSettings(HISTORY);
    let dialog = await openVersion(user, 6);
    expect(dialog.querySelectorAll('li')).toHaveLength(1);
    await user.click(within(dialog).getByRole('button', { name: 'Close' }));

    // The stored secret is removed in the meantime.
    act(() => {
      server.setFile(config());
      restartFrom(server.editor);
      queryClient.setQueryData(['config', 'editor'], { ...server.editor });
    });
    dialog = await openVersion(user, 6);
    expect(within(dialog).getByText('Needs a value')).toBeDefined();
    await user.click(within(dialog).getByRole('button', { name: 'Restore' }));
    await waitFor(() =>
      expect(within(saveBar()).getByText(/^1 error/)).toBeDefined(),
    );
    await user.click(
      within(saveBar()).getByRole('button', { name: /^1 error/ }),
    );
    await waitFor(() =>
      expect(row(secret).textContent).toContain('Enter a value.'),
    );
    expect(writes()).toEqual([]);
    const field = row(secret).querySelector('input');
    if (!field) throw new Error('no field for the secret');
    await user.click(field);
    await user.paste('typed-secret');
    await user.tab();
    expect(
      within(saveBar()).queryByRole('button', { name: /error/ }),
    ).toBeNull();
  });

  it.each<[string, Config]>([
    ['has no Antigravity sign-in', {}],
    ['has no secret', { 'oauth.antigravity': { client_id: 'old' } }],
    [
      'has an empty secret',
      { 'oauth.antigravity': { client_id: 'old', client_secret: '' } },
    ],
  ])('never drops a stored secret when the version %s', async (_, old) => {
    save(6, config({ ...old, 'timeouts.drain_secs': 45 }));
    server.setFile(
      config({
        'oauth.antigravity': { client_id: 'new', client_secret: HIDDEN_URL },
      }),
    );
    restartFrom(server.editor);
    const { user } = await openSettings(HISTORY);
    const dialog = await openVersion(user, 6);
    const secret = 'oauth.antigravity.client_secret';
    const kept = within(dialog).getByRole('region', { name: 'Not restored' });
    expect(within(kept).getByText(secret)).toBeDefined();
    expect(within(dialog).getAllByText(secret)).toHaveLength(1);

    await user.click(within(dialog).getByRole('button', { name: 'Restore' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    const reviewed = await review(user);
    expect(within(reviewed).queryByText(secret)).toBeNull();
    // The server puts the secret back only where it finds this marker.
    expect(writes()[0]?.body).toMatchObject({
      draft: {
        oauth: { antigravity: { client_secret: HIDDEN_URL } },
        timeouts: { drain_secs: 45 },
      },
    });
    expect(
      within(reviewed).getByRole('button', { name: /^Save \d changes$/ }),
    ).toHaveProperty('disabled', false);
  });

  describe('with a hidden URL', () => {
    const HIDDEN = '__CC_LB_HIDDEN_URL__';
    const SIGNED = 'https://prices.example.com/list.json?signature=dummy';
    const issuer = (id: string, more: Config = {}) => ({
      id,
      name: id,
      issuer_url: `https://${id}.example.com`,
      audiences: ['cc-lb'],
      ...more,
    });
    const restore = async (user: User, dialog: HTMLElement) => {
      await user.click(within(dialog).getByRole('button', { name: 'Restore' }));
      await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    };

    it('keeps the current one and says so', async () => {
      save(
        6,
        config({ 'price_catalog.url': HIDDEN, 'timeouts.drain_secs': 45 }),
      );
      server.setFile(config({ 'price_catalog.url': SIGNED }));
      restartFrom(server.editor);
      const { user } = await openSettings(HISTORY);
      const dialog = await openVersion(user, 6);
      const kept = within(dialog).getByRole('region', { name: 'Not restored' });
      expect(within(kept).getByText('price_catalog.url')).toBeDefined();
      expect(within(kept).getByText('Not shown')).toBeDefined();
      expect(within(dialog).getAllByRole('listitem')).toHaveLength(2);
      expect(dialog.textContent).not.toContain(HIDDEN);
      await restore(user, dialog);
      expect(currentDraft()?.value).toEqual(
        config({ 'price_catalog.url': SIGNED, 'timeouts.drain_secs': 45 }),
      );
    });

    it('asks for one the current file does not have', async () => {
      save(6, config({ 'price_catalog.url': HIDDEN }));
      const { user } = await openSettings(HISTORY);
      const dialog = await openVersion(user, 6);
      expect(within(dialog).getByText('Needs a value')).toBeDefined();
      await restore(user, dialog);
      await user.click(
        await within(saveBar()).findByRole('button', { name: /^1 error/ }),
      );
      const field = await screen.findByRole('textbox', {
        name: 'Price list URL',
      });
      expect(field).toHaveProperty('value', '');
      expect(row('price_catalog.url').textContent).toContain('Enter a value.');
      expect(row('price_catalog.url').textContent).not.toContain(HIDDEN);
      await review(user);
      expect(writes()).toEqual([]);
      await user.click(screen.getByRole('button', { name: 'Keep editing' }));

      await user.click(field);
      await user.paste(SIGNED);
      await user.tab();
      expect(
        within(saveBar()).queryByRole('button', { name: /error/ }),
      ).toBeNull();
      expect(currentDraft()?.value).toMatchObject({
        price_catalog: { url: SIGNED },
      });
    });

    it('finds its place in a list by id or name', async () => {
      const keys = (id: string) => `https://${id}.example.com/jwks?key=dummy`;
      save(
        6,
        config({
          'federation.issuers': [
            issuer('gone', { jwks_uri: HIDDEN }),
            issuer('by-id', { jwks_uri: HIDDEN }),
            { ...issuer('by-name', { jwks_uri: HIDDEN }), id: undefined },
            issuer('list', { audiences: ['cc-lb', HIDDEN] }),
          ],
        }),
      );
      const audiences = ['https://cc-lb.example.com/?key=dummy'];
      server.setFile(
        config({
          'federation.issuers': [
            issuer('list', { audiences }),
            issuer('by-name', { jwks_uri: keys('by-name') }),
            issuer('by-id', { name: 'renamed', jwks_uri: keys('by-id') }),
          ],
        }),
      );
      restartFrom(server.editor);
      const { user } = await openSettings(HISTORY);
      const dialog = await openVersion(user, 6);
      const kept = within(dialog).getByRole('region', { name: 'Not restored' });
      expect(
        within(kept)
          .getAllByText(/^federation/)
          .map((key) => key.textContent),
      ).toEqual([
        'federation.issuers[1].jwks_uri',
        'federation.issuers[2].jwks_uri',
        'federation.issuers[3].audiences',
      ]);
      expect(within(dialog).getByText('Needs a value')).toBeDefined();
      await restore(user, dialog);
      const issuers = () =>
        getConfigValue(currentDraft()?.value, 'federation.issuers') as Config[];
      expect(issuers()).toMatchObject([
        { id: 'gone', jwks_uri: HIDDEN },
        { id: 'by-id', name: 'by-id', jwks_uri: keys('by-id') },
        { name: 'by-name', jwks_uri: keys('by-name') },
        { id: 'list', audiences },
      ]);

      await user.click(
        await within(saveBar()).findByRole('button', { name: /^1 error/ }),
      );
      const field = await screen.findByRole('textbox', {
        name: 'federation.issuers[0].jwks_uri',
      });
      expect(field).toHaveProperty('value', '');
      expect(row('federation.issuers').textContent).toContain('Enter a value.');
      await user.click(field);
      await user.paste(keys('gone'));
      expect(issuers()[0]).toMatchObject({ jwks_uri: keys('gone') });
      expect(
        within(saveBar()).queryByRole('button', { name: /error/ }),
      ).toBeNull();
      expect(document.activeElement).toBe(field);
      await user.click(
        screen.getByRole('button', {
          name: 'Done with Identity providers in the file',
        }),
      );
      expect(field.isConnected).toBe(false);
    });
  });

  it('shows a version to a role that may only read', async () => {
    save(6, config({ 'timeouts.drain_secs': 45 }));
    const { user } = await openSettings(HISTORY, {
      permissions: ['config:read'],
    });
    const dialog = await openVersion(user, 6);
    expect(within(dialog).getByText('45 seconds')).toBeDefined();
    expect(
      within(dialog).queryByRole('button', { name: 'Restore' }),
    ).toBeNull();
  });
});

describe('permissions', () => {
  it('shows values without any way to change them', async () => {
    server.editor.draft = config({ 'timeouts.upstream_total_secs': 1_200 });
    restartFrom(server.editor);
    const { router } = await openSettings('/settings', {
      permissions: ['config:read', 'status:read'],
    });
    expect(
      screen.getByText('You need permission to change these settings.'),
    ).toBeDefined();
    expect(row('listener.proxy_addr').textContent).toContain('0.0.0.0:8080');
    expect(screen.queryByRole('button', { name: /^Edit / })).toBeNull();
    expect(screen.queryByRole('button', { name: /^Review/ })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Discard' })).toBeNull();
    // Another person's draft is not this person's unsaved work.
    await act(() => router.navigate({ to: '/audit' }));
    await screen.findByRole('heading', { name: '/audit' });
    // While Settings is open the marker is always empty; let it close first.
    await act(async () => {});
    expect(screen.getByLabelText('Settings marker').textContent).toBe('none');
  });

  it('asks for nothing it may not read and links what is left', async () => {
    await openSettings('/settings', { permissions: ['upstreams:read'] });
    expect(screen.getByText('Permission required')).toBeDefined();
    expect(
      server.calls.filter(({ route }) => route.includes('/config/')),
    ).toEqual([]);
    expect(
      screen.queryByRole('combobox', { name: 'Search settings' }),
    ).toBeNull();
    expect(
      within(screen.getByRole('navigation', { name: 'Settings you can open' }))
        .getAllByRole('link')
        .map((link) => link.textContent),
    ).toEqual(['Provider credentials', 'Display']);
  });

  it('lets an export role download a draft that was checked, as it stands', async () => {
    server.editor.draft = config({ 'timeouts.upstream_total_secs': 1_200 });
    server.editor.last_validation = report(7);
    server.editor.last_validated_revision = 7;
    restartFrom(server.editor);
    const { user } = await openSettings('/settings?category=history', {
      permissions: ['config:read', 'config:export'],
    });
    expect(screen.queryByRole('button', { name: 'Validate' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Download TOML' }));
    await screen.findByText('TOML downloaded');
    expect(writes()).toEqual([
      {
        route: 'POST /admin/v1/config/draft/download',
        body: { expected_revision: 7 },
      },
    ]);
  });

  it('tells an export role why an unchecked draft cannot be downloaded', async () => {
    server.editor.draft = config({ 'timeouts.upstream_total_secs': 1_200 });
    restartFrom(server.editor);
    await openSettings('/settings?category=history', {
      permissions: ['config:read', 'config:export'],
    });
    expect(
      screen.getByRole('button', {
        name: 'Download TOML',
        description: 'An administrator has to validate this draft first.',
      }),
    ).toHaveProperty('disabled', true);
    expect(screen.queryByRole('button', { name: 'Export as JSON' })).toBeNull();
  });
});

describe('where a value comes from', () => {
  it('shows the running value of an override and still edits the file', async () => {
    server.editor.overrides = [
      {
        path: 'listener.proxy_addr',
        source: 'env',
        name: 'CC_LB_LISTENER__PROXY_ADDR',
        sensitive: false,
        effective_value: '127.0.0.1:8181',
      },
    ];
    server.editor.effective_config = running(
      config({ 'listener.proxy_addr': '127.0.0.1:8181' }),
    );
    const { user } = await openSettings();
    const proxy = row('listener.proxy_addr');
    expect(proxy.textContent).toContain('127.0.0.1:8181');
    expect(proxy.textContent).toContain('CC_LB_LISTENER__PROXY_ADDR');
    await user.click(
      screen.getByRole('button', { name: 'Edit Proxy listens on' }),
    );
    expect(
      screen.getByRole('textbox', { name: 'Proxy listens on' }),
    ).toHaveProperty('value', '0.0.0.0:8080');
    expect(proxy.textContent).toContain(
      'The value here applies only after you remove that.',
    );
  });

  it('never shows the value of a sensitive override', async () => {
    server.editor.overrides = [
      {
        path: 'timeouts.drain_secs',
        source: 'env',
        name: 'CC_LB_TIMEOUTS__DRAIN_SECS',
        sensitive: true,
        effective_value: null,
      },
    ];
    const { user } = await openSettings();
    await user.click(
      screen.getByRole('button', {
        name: 'Edit Wait for requests at shutdown',
      }),
    );
    expect(row('timeouts.drain_secs').textContent).toContain(
      'cc-lb runs with a hidden value',
    );
  });

  it('flags keys and jobs cc-lb does not know, and can remove them', async () => {
    server.setFile(
      config({
        'timeouts.legacy_secs': 5,
        'scheduler.recurring_jobs': {
          usage_rollup: { enabled: true, interval_secs: 60, jitter_secs: 1 },
          custom_job: { enabled: false, interval_secs: 600, jitter_secs: 10 },
        },
      }),
    );
    restartFrom(server.editor);
    const { user } = await openSettings('/settings?category=scheduling');
    const jobs = 'scheduler.recurring_jobs';
    expect(row(`${jobs}.custom_job`).textContent).toContain('unknown key');
    expect(row(`${jobs}.usage_rollup`).textContent).not.toContain(
      'unknown key',
    );
    await user.click(screen.getByRole('button', { name: 'Edit Custom job' }));
    await user.click(
      screen.getByRole('button', { name: 'Remove Custom job from file' }),
    );
    await openPlace(user, 'Network');
    const legacy = row('timeouts.legacy_secs');
    expect(legacy.textContent).toContain('unknown key');
    await user.click(within(legacy).getByRole('button', { name: /^Edit / }));
    await user.click(
      within(legacy).getByRole('button', { name: /from file$/ }),
    );
    await saveMenu(user, 'Save draft only');
    await screen.findByText('Draft saved');
    const sent = JSON.stringify(writes()[0]?.body);
    expect(sent).not.toContain('legacy_secs');
    expect(sent).not.toContain('custom_job');
    expect(sent).toContain('usage_rollup');
  });
});

describe('finding a setting', () => {
  it('opens and focuses the field of a link, also in a closed group', async () => {
    await openSettings('/settings?field=runtime.wasmtime.memory_max_pages');
    expect(
      screen.getByRole('heading', { level: 2, name: 'Runtime' }),
    ).toBeDefined();
    expect(document.activeElement).toBe(
      screen.getByRole('textbox', { name: 'Memory pages per plugin' }),
    );
  });

  it('shows the switch of a block that is off for a link inside it', async () => {
    await openSettings('/settings?field=listener.tls.cert_path');
    expect(document.activeElement).toBe(
      screen.getByRole('switch', { name: 'Serve over TLS' }),
    );
  });

  it('finds a setting by its config key and opens it from the keyboard', async () => {
    const { user, router } = await openSettings();
    const search = screen.getByRole('combobox', { name: 'Search settings' });
    await user.type(search, 'tracing_level');
    const option = await screen.findByRole('option', { name: /Log level/ });
    expect(option.textContent).toContain('observability.tracing_level');
    await user.keyboard('{ArrowDown}{Enter}');
    await screen.findByRole('heading', { level: 2, name: 'Runtime' });
    await waitFor(() =>
      expect(
        row('observability.tracing_level').contains(document.activeElement),
      ).toBe(true),
    );
    expect(router.state.location.search).toMatchObject({
      field: 'observability.tracing_level',
    });
  });

  it.each([
    ['jitter', /random delay/, 'Scheduling, Background jobs'],
    ['Random delay up to', /random delay/, 'Scheduling, Background jobs'],
    ['jwks_uri', /Identity providers in the file/, 'Sign-in, Client sign-in'],
    ['token_env', /variable/, 'Sign-in, Admin sign-in'],
    ['OpenAI sign-in URL', /OpenAI sign-in URL/, 'Sign-in, Provider sign-in'],
    ['authorize_url', /Antigravity sign-in URL/, 'Sign-in, Provider sign-in'],
  ])('finds %s inside the row that holds it', async (query, name, place) => {
    const { user } = await openSettings();
    await user.type(
      screen.getByRole('combobox', { name: 'Search settings' }),
      query,
    );
    const [option] = await screen.findAllByRole('option', { name });
    expect(option?.textContent).toContain(place);
  });

  it('opens the job of a field and focuses the field', async () => {
    const { user, router } = await openSettings();
    await user.type(
      screen.getByRole('combobox', { name: 'Search settings' }),
      'jitter',
    );
    await user.keyboard('{ArrowDown}{Enter}');
    await screen.findByRole('heading', { level: 2, name: 'Scheduling' });
    await waitFor(() =>
      expect(document.activeElement?.getAttribute('data-field-path')).toMatch(
        /^scheduler\.recurring_jobs\..+\.jitter_secs$/,
      ),
    );
    expect(router.state.location.search).toMatchObject({
      field: document.activeElement?.getAttribute('data-field-path'),
    });
  });

  it('lists a row once when its own name matches', async () => {
    const { user } = await openSettings();
    await user.type(
      screen.getByRole('combobox', { name: 'Search settings' }),
      'recurring_jobs',
    );
    const options = await screen.findAllByRole('option');
    expect(
      options.filter((option) => /random delay/.test(option.textContent ?? '')),
    ).toEqual([]);
  });

  it('names the settings behind a switch that is off', async () => {
    await openSettings('/settings?field=oauth.antigravity.authorize_url');
    expect(row('oauth.antigravity').textContent).toContain(
      'Antigravity sign-in URL',
    );
  });

  it('opens the first result with Enter', async () => {
    const { user, router } = await openSettings();
    await user.type(
      screen.getByRole('combobox', { name: 'Search settings' }),
      'log level{Enter}',
    );
    await waitFor(() =>
      expect(router.state.location.search).toMatchObject({
        field: 'observability.tracing_level',
      }),
    );
  });

  it('closes the results with Escape, then clears a used query', async () => {
    const { user, router } = await openSettings('/settings?q=timeout');
    const search = screen.getByRole('combobox', { name: 'Search settings' });
    await user.click(search);
    await user.keyboard('{Escape}');
    expect(search).toHaveProperty('value', 'timeout');
    expect(screen.queryByRole('option')).toBeNull();
    await user.keyboard('{Escape}');
    expect(search).toHaveProperty('value', '');
    await waitFor(() =>
      expect(router.state.location.search).not.toHaveProperty('q', 'timeout'),
    );
  });

  it('finds a setting whose place changed by its old link', async () => {
    await openSettings(
      '/settings?category=quota&field=subscription_quota.writer_flush_ms',
    );
    expect(
      screen.getByRole('heading', { level: 2, name: 'Routing' }),
    ).toBeDefined();
  });

  it('chooses a time zone by its city, and UTC', async () => {
    const { user } = await openSettings('/settings?category=display');
    const zone = screen.getByRole<HTMLInputElement>('combobox', {
      name: 'Time zone',
    });
    for (const [typed, name, stored] of [
      ['new york', 'America/New York', 'America/New_York'],
      ['utc', 'UTC', 'UTC'],
    ] as const) {
      // The field keeps the focus after a choice; typing starts over.
      await user.click(zone);
      await waitFor(() =>
        expect(zone.selectionEnd).not.toBe(zone.selectionStart),
      );
      await user.keyboard(typed);
      await user.click(await screen.findByRole('option', { name }));
      expect(JSON.stringify(localStorage)).toContain(stored);
    }
  });

  it('closes the time zone list with Back and stays on the page', async () => {
    const { user, router } = await openSettings('/settings?category=network');
    await act(() =>
      router.navigate({ to: '/settings', search: { category: 'display' } }),
    );
    const place = () => router.history.location.state.__TSR_index;
    const base = place();
    const zone = await screen.findByRole<HTMLInputElement>('combobox', {
      name: 'Time zone',
    });
    const name = zone.value;
    const stored = JSON.stringify(localStorage);
    await user.click(zone);
    await user.keyboard('new york');
    await screen.findByRole('option', { name: 'America/New York' });
    await waitFor(() => expect(place()).toBe(base + 1));
    await act(async () => router.history.back());
    await waitFor(() => expect(screen.queryByRole('listbox')).toBeNull());
    expect(place()).toBe(base);
    expect(router.state.location.search).toMatchObject({ category: 'display' });
    expect(document.activeElement).toBe(zone);
    // Nothing was chosen, so the field shows the current zone again.
    await waitFor(() => expect(zone.value).toBe(name));
    expect(JSON.stringify(localStorage)).toBe(stored);

    // Closed any other way, the list leaves no entry behind.
    await user.keyboard('new york');
    await screen.findByRole('option', { name: 'America/New York' });
    await waitFor(() => expect(place()).toBe(base + 1));
    await user.click(screen.getByRole('option', { name: 'America/New York' }));
    await waitFor(() => expect(place()).toBe(base));
    expect(zone.value).toBe('America/New York');
  });

  it('keeps a letter typed before the next frame', async () => {
    const { user } = await openSettings('/settings?category=display');
    const zone = screen.getByRole<HTMLInputElement>('combobox', {
      name: 'Time zone',
    });
    const frames: FrameRequestCallback[] = [];
    const later = vi
      .spyOn(window, 'requestAnimationFrame')
      .mockImplementation((frame) => frames.push(frame));
    await user.click(zone);
    await user.keyboard('s');
    later.mockRestore();
    for (const frame of frames) act(() => frame(0));
    expect(zone.value).toBe('s');
    expect(zone.selectionStart).toBe(zone.selectionEnd);
  });

  it('says when nothing matches', async () => {
    const { user } = await openSettings();
    await user.type(
      screen.getByRole('combobox', { name: 'Search settings' }),
      'zzz',
    );
    expect(
      (await screen.findAllByText('No settings match this search.')).length,
    ).toBeGreaterThan(0);
  });

  it('opens Provider credentials for the old workload identities link', async () => {
    await openSettings('/settings#workload-identities');
    expect(
      screen.getByRole('heading', { level: 2, name: 'Provider credentials' }),
    ).toBeDefined();
  });
});

describe('failed reads', () => {
  it('offers a retry when the settings cannot be loaded', async () => {
    server.answers['GET /admin/v1/config/editor'] = () =>
      refusal(500, 'internal', 'unreadable');
    const { user } = await openSettings();
    const notice = await screen.findByText('Could not load the settings');
    server.answers = {};
    await user.click(
      within(notice.closest('[role]') as HTMLElement).getByRole('button', {
        name: 'Retry',
      }),
    );
    await waitFor(() =>
      expect(row('listener.proxy_addr').textContent).toContain('0.0.0.0:8080'),
    );
  });

  it('says in search and in History that the settings are missing', async () => {
    server.answers['GET /admin/v1/config/editor'] = () =>
      refusal(500, 'internal', 'unreadable');
    const { user } = await openSettings('/settings?category=history');
    expect(screen.getByText('Could not load the settings')).toBeDefined();
    await user.type(
      screen.getByRole('combobox', { name: 'Search settings' }),
      'proxy_addr',
    );
    expect(screen.queryByText('No settings match this search.')).toBeNull();
    server.answers = {};
    await user.click(
      within(screen.getByRole('alert')).getByRole('button', { name: 'Retry' }),
    );
    expect(await screen.findByText('/etc/cc-lb/cc-lb.toml')).toBeDefined();
  });

  it('keeps an unreadable history apart from an empty one', async () => {
    server.answers['GET /admin/v1/config/history'] = () =>
      refusal(500, 'internal', 'unreadable');
    const { user } = await openSettings();
    expect(screen.getByText('cc-lb may need a restart')).toBeDefined();
    await openPlace(user, 'History and backup');
    expect(screen.getByText('Could not load the saved versions')).toBeDefined();
    expect(
      screen.queryByText('Nothing saved from this console yet.'),
    ).toBeNull();
    server.answers = {};
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(
      await screen.findByText('Nothing saved from this console yet.'),
    ).toBeDefined();
  });
});

describe('provider credentials', () => {
  const identity = (id: string, more: Config = {}) => ({
    id,
    label: null,
    kind: 'k8s_token_request',
    target_summary: 'ns: cc-lb',
    available: true,
    restriction_reason: null,
    allowed_providers: [],
    compatible_providers: ['gemini', 'vertex'],
    supports_google_direct: false,
    fixed_audience: null,
    issuer_url: null,
    jwks_public_hint: null,
    upstream_count: 0,
    ...more,
  });

  it('starts an upstream from an identity and counts those using it', async () => {
    server.identities = [
      identity('aws-ec2'),
      identity('blocked', {
        available: false,
        restriction_reason: 'Token file is outside the allowed roots.',
        upstream_count: 2,
      }),
    ];
    const { user, router } = await openSettings(
      '/settings?category=credentials',
    );
    expect(
      screen.getByText('Token file is outside the allowed roots.', {
        exact: false,
      }),
    ).toBeDefined();
    expect(screen.getByTestId('wif-add-upstream-blocked')).toHaveProperty(
      'disabled',
      true,
    );
    expect(
      screen.getByRole('link', { name: '2 upstreams' }).getAttribute('href'),
    ).toContain('q=blocked');
    await user.click(
      screen.getByRole('link', { name: 'Add upstream with aws-ec2' }),
    );
    expect(router.state.location.pathname).toBe('/upstreams');
    expect(router.state.location.search).toMatchObject({
      action: 'new',
      wifIdentity: 'aws-ec2',
      wifProvider: 'gemini',
    });
  });

  it('says how to turn workload identities on', async () => {
    server.wifEnabled = false;
    await openSettings('/settings?category=credentials');
    expect(screen.getByText(/^Turned off in this deployment\./)).toBeDefined();
  });

  it('confirms before a reporting key is removed and names one that fails', async () => {
    server.reportingKeys = [
      {
        organization_id: 'org-prod',
        label: 'Production',
        redacted_hint: '...4f2a',
        status: 'denied',
      },
    ];
    const path = 'DELETE /admin/v1/openai/organization-credentials/org-prod';
    server.answers[path] = () => {
      server.reportingKeys = [];
      return new Response(null, { status: 204 });
    };
    const { user } = await openSettings('/settings?category=credentials');
    expect(screen.getByText('Refused by OpenAI')).toBeDefined();
    await user.click(
      screen.getByRole('button', { name: 'More actions for org-prod' }),
    );
    await user.click(
      await screen.findByRole('menuitem', { name: 'Remove reporting key' }),
    );
    const dialog = await screen.findByRole('alertdialog');
    expect(writes()).toEqual([]);
    await user.click(
      within(dialog).getByRole('button', { name: 'Remove reporting key' }),
    );
    expect(await screen.findByText('No reporting keys yet.')).toBeDefined();
    expect(writes().map(({ route }) => route)).toEqual([path]);
  });

  it('asks before another key replaces a half-filled form', async () => {
    server.reportingKeys = [
      {
        organization_id: 'org-prod',
        label: 'Production',
        redacted_hint: '...4f2a',
        status: 'configured',
      },
    ];
    const { user } = await openSettings('/settings?category=credentials');
    await user.click(screen.getByRole('button', { name: 'Add reporting key' }));
    await user.click(screen.getByLabelText(/^Organization ID/));
    await user.paste('org-new');
    const replace = screen.getByRole('button', {
      name: 'Replace the key of org-prod',
    });
    await user.click(replace);
    await user.click(
      await screen.findByRole('button', { name: 'Keep editing' }),
    );
    expect(screen.getByLabelText(/^Organization ID/)).toHaveProperty(
      'value',
      'org-new',
    );
    await user.click(replace);
    await user.click(
      await screen.findByRole('button', { name: 'Discard changes' }),
    );
    await waitFor(() =>
      expect(screen.getByLabelText(/^Organization ID/)).toHaveProperty(
        'value',
        'org-prod',
      ),
    );
  });

  it('does not replace the key of a known organization by adding one', async () => {
    server.reportingKeys = [
      {
        organization_id: 'org-prod',
        label: 'Production',
        redacted_hint: '...4f2a',
        status: 'configured',
      },
    ];
    const path = 'PUT /admin/v1/openai/organization-credentials/org-prod';
    server.answers[path] = () => Response.json({});
    const { user } = await openSettings('/settings?category=credentials');
    await user.click(screen.getByRole('button', { name: 'Add reporting key' }));
    await user.click(screen.getByLabelText(/^Organization ID/));
    await user.paste('org-prod');
    await user.click(screen.getByLabelText(/^Admin API key/));
    await user.paste('sk-admin-1');
    await user.click(screen.getByRole('button', { name: 'Save key' }));
    expect(
      screen.getByText('This organization already has a key'),
    ).toBeDefined();
    expect(writes()).toEqual([]);

    await user.click(screen.getByRole('button', { name: 'Replace its key' }));
    await user.click(screen.getByRole('button', { name: 'Replace key' }));
    await waitFor(() =>
      expect(writes()).toEqual([
        {
          route: path,
          body: { administrator_key: 'sk-admin-1', label: 'Production' },
        },
      ]),
    );
  });

  it('keeps a typed reporting key when saving it fails', async () => {
    const path = 'PUT /admin/v1/openai/organization-credentials/org-new';
    server.answers[path] = () =>
      refusal(400, 'invalid_key', 'The key has no usage scope.');
    const { user } = await openSettings('/settings?category=credentials');
    await user.click(screen.getByRole('button', { name: 'Add reporting key' }));
    const save = screen.getByRole('button', { name: 'Save key' });
    await user.click(save);
    expect(writes()).toEqual([]);
    await user.click(screen.getByLabelText(/^Organization ID/));
    await user.paste('org-new');
    const key = screen.getByLabelText(/^Admin API key/);
    await user.click(key);
    await user.paste('sk-admin-1');
    await user.click(save);
    expect(
      await screen.findByText('The key has no usage scope.'),
    ).toBeDefined();
    expect(key).toHaveProperty('value', 'sk-admin-1');
  });
});
