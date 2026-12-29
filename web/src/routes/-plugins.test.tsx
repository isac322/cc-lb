import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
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
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { toast } from 'sonner';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { subscriptionPreference } from '../../e2e/issue1297Fixture';
import { OpenSearchContext } from '../components/layout/RouteStates';
import type { AuthSession } from '../lib/api';
import { AuthSessionProvider } from '../lib/authSession';
import type { PluginEntry, PluginReference } from '../lib/queries';
import { sessionWith } from '../lib/test-utils/sessionPolicy';
import { createSdkUser } from '../lib/test-utils/ui-sdk';
import { Route } from './plugins';

interface SearchState {
  plugin?: string;
  action?: 'upload';
  tab?: 'defaults';
}
vi.mock('sonner', () => ({
  toast: {
    custom: vi.fn(),
    dismiss: vi.fn(),
    error: vi.fn(),
    success: vi.fn(),
  },
}));

const rootRoute = createRootRoute({ component: Outlet });
const pluginsRoute = Route.update({
  id: '/plugins',
  path: '/plugins',
  getParentRoute: () => rootRoute,
} as never);
const elsewhere = ['/principals', '/upstreams', '/audit'].map((path) =>
  createRoute({ getParentRoute: () => rootRoute, path }),
);

function createPage(search: SearchState) {
  return createRouter({
    routeTree: rootRoute.addChildren([pluginsRoute as never, ...elsewhere]),
    history: createMemoryHistory({
      initialEntries: [
        `/plugins?${new URLSearchParams(Object.entries(search))}`,
      ],
    }),
  });
}

let router: ReturnType<typeof createPage>;
const address = () => router.state.location.search as SearchState;

const pluginEntry: PluginEntry = {
  id: 'plugin-1',
  name: 'My Plugin',
  original_filename: 'my-plugin.wasm',
  label: null,
  metadata: null,
  description: 'Mock description',
  usage: 'Mock usage',
  hook_metadata: {},
  sha256_hex: 'abcd',
  size_bytes: 100,
  refcount: 2,
  revision: 1,
  uploaded_at_unix_secs: 0,
  supported_slots: ['router'],
};

const references: PluginReference[] = [
  {
    kind: 'plugin_chain',
    principal_id: 'p-1',
    principal_name: 'principal-1',
    slot: 'router',
    revision: 1,
  },
  {
    kind: 'upstream_warmup_dialect',
    upstream_id: 'u-1',
    upstream_name: 'upstream-1',
    revision: 2,
  },
];

let entries: PluginEntry[];
let writes: {
  url: string;
  body: BodyInit | null | undefined;
  ifMatch: string | null;
}[];
/** Answers to the writes, in order. */
let answers: Array<Response | Promise<Response>>;

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

const uploaded = (id: string, filename: string, action = 'created') =>
  json({
    id,
    sha256_hex: 'abcd',
    size_bytes: 1,
    original_filename: filename,
    revision: 0,
    idempotent: false,
    action,
  });

/** A plugin file as the SDK writes it: a header, then its metadata section. */
function wasm(name: string, metadata?: { name: string; version: string }) {
  const bytes = [0, 0x61, 0x73, 0x6d, 1, 0, 0, 0];
  if (metadata) {
    const encoder = new TextEncoder();
    const section = encoder.encode('cc_lb.plugin.v2');
    const data = encoder.encode(JSON.stringify(metadata));
    const payload = [section.length, ...section, ...data];
    // Two bytes of LEB128 hold any length used here.
    const length = payload.length;
    bytes.push(0, (length & 0x7f) | 0x80, length >> 7, ...payload);
  }
  return new File([new Uint8Array(bytes)], name, { type: 'application/wasm' });
}

const form = (index: number) => writes[index]?.body as FormData;

beforeEach(() => {
  vi.clearAllMocks();
  entries = [pluginEntry];
  writes = [];
  answers = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = input.toString();
      if ((init?.method ?? 'GET') !== 'GET') {
        writes.push({
          url,
          body: init?.body,
          ifMatch: new Headers(init?.headers).get('If-Match'),
        });
        const answer = answers.shift();
        if (!answer) throw new Error(`Unexpected write: ${url}`);
        return answer;
      }
      if (url === '/admin/v1/plugins/registry') return json({ entries });
      if (url.endsWith('/references')) {
        return json({
          registry: pluginEntry,
          refcount: references.length,
          reference_fingerprint: 'fingerprint-123',
          references,
        });
      }
      if (url.startsWith('/admin/v1/plugins/default-chains?')) {
        return json({ entries: [] });
      }
      if (url === '/admin/v1/upstreams') return json({ upstreams: [] });
      throw new Error(`Unexpected read: ${url}`);
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

function renderPage(
  search: SearchState = {},
  session?: AuthSession,
  openSearch?: (query?: string) => void,
) {
  router = createPage(search);
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const page = (
    <OpenSearchContext value={openSearch ?? null}>
      <RouterProvider router={router as never} />
    </OpenSearchContext>
  );
  render(
    <QueryClientProvider client={client}>
      {session ? (
        <AuthSessionProvider session={session} refreshSession={async () => {}}>
          {page}
        </AuthSessionProvider>
      ) : (
        page
      )}
    </QueryClientProvider>,
  );
}

async function openUpload(search: SearchState = {}) {
  renderPage({ ...search, action: 'upload' });
  const dialog = await screen.findByRole('dialog', { name: 'Upload plugin' });
  const input = within(dialog).getByLabelText<HTMLInputElement>('Plugin file');
  return { dialog, input };
}

const choose = (input: HTMLInputElement, file: File) =>
  fireEvent.change(input, { target: { files: [file] } });

test('?action=upload opens the dialog once and keeps the open plugin', async () => {
  const { dialog } = await openUpload({ plugin: 'plugin-1' });
  await waitFor(() =>
    expect(dialog.contains(document.activeElement)).toBe(true),
  );
  await waitFor(() => expect(address()).toEqual({ plugin: 'plugin-1' }));
  expect(writes).toHaveLength(0);

  fireEvent.click(within(dialog).getByRole('button', { name: 'Close dialog' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(address()).toEqual({ plugin: 'plugin-1' });
});

test('without the upload permission the link opens no dialog', async () => {
  renderPage({ action: 'upload' }, sessionWith(['plugins:read']));
  await screen.findByRole('row', { name: /My Plugin/ });
  await waitFor(() => expect(address().action).toBeUndefined());
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(screen.queryByRole('button', { name: 'Upload plugin' })).toBeNull();
  expect(
    screen.queryByRole('button', { name: 'More plugin actions' }),
  ).toBeNull();
});

test('a running upload blocks a second one and then opens the plugin', async () => {
  const request = Promise.withResolvers<Response>();
  answers = [request.promise];
  const { dialog, input } = await openUpload();
  choose(input, wasm('first.wasm'));

  await waitFor(() => expect(input.disabled).toBe(true));
  const close = within(dialog).getByRole('button', { name: 'Close dialog' });
  expect(close.matches(':disabled, [aria-disabled=true]')).toBe(true);
  choose(input, wasm('duplicate.wasm'));
  fireEvent.drop(
    within(dialog).getByRole('button', { name: 'Uploading and checking' }),
    { dataTransfer: { files: [wasm('dropped.wasm')] } },
  );
  fireEvent.click(close);
  expect(dialog.isConnected).toBe(true);
  await waitFor(() => expect(writes).toHaveLength(1));

  entries = [{ ...pluginEntry, id: 'uploaded-plugin', name: 'First' }];
  await act(async () =>
    request.resolve(uploaded('uploaded-plugin', 'first.wasm')),
  );
  expect(await screen.findByRole('heading', { name: 'First' })).toBeDefined();
  expect(address().plugin).toBe('uploaded-plugin');
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(toast.success).toHaveBeenCalledWith('first.wasm uploaded');
});

test('a failed upload says why in the dialog and takes the same file again', async () => {
  answers = [
    json({ message: 'not a plugin' }, 400),
    uploaded('plugin-1', 'retry.wasm'),
  ];
  const { dialog, input } = await openUpload();
  const user = createSdkUser();
  const file = wasm('retry.wasm');
  await user.upload(input, file);
  expect((await within(dialog).findByRole('alert')).textContent).toContain(
    'not a plugin',
  );
  expect(input.disabled).toBe(false);

  await user.upload(input, file);
  await waitFor(() => expect(address().plugin).toBe('plugin-1'));
  expect(form(1).get('bytes')).toEqual(form(0).get('bytes'));
});

test('replacing a plugin needs a second confirmation of what is replaced', async () => {
  answers = [
    json(
      {
        error: 'replacement_confirmation_required',
        name: 'My Plugin',
        replace_registry_id: 'plugin-1',
        expected_revision: 7,
        current_version: '1.0.0',
        incoming_version: '1.1.0',
        current_sha256_hex: 'aaaa',
        incoming_sha256_hex: 'bbbb',
      },
      409,
    ),
    uploaded('plugin-1', 'replacement.wasm', 'replaced'),
  ];
  const { input } = await openUpload();
  choose(input, wasm('replacement.wasm'));

  const dialog = await screen.findByRole('dialog', {
    name: 'Replace My Plugin?',
  });
  expect(dialog.textContent).toContain('It is in use 2 times.');
  expect(dialog.textContent).toMatch(/Version 1\.0\.0.*Version 1\.1\.0/);
  expect(form(0).has('confirm_replacement')).toBe(false);
  expect(writes).toHaveLength(1);

  fireEvent.click(
    within(dialog).getByRole('button', { name: 'Replace My Plugin' }),
  );
  await waitFor(() => expect(address().plugin).toBe('plugin-1'));
  expect(Object.fromEntries(form(1))).toMatchObject({
    original_filename: 'replacement.wasm',
    confirm_replacement: 'true',
    replace_registry_id: 'plugin-1',
    expected_revision: '7',
  });
  expect(toast.success).toHaveBeenCalledWith('My Plugin replaced');
});

test('a refused replacement keeps the reason the server gave', async () => {
  const reason =
    'cannot remove slot `shape`: principals still use this plugin there; upload a build that keeps it, or detach the plugin first';
  answers = [
    json(
      {
        error: 'replacement_confirmation_required',
        name: 'My Plugin',
        replace_registry_id: 'plugin-1',
        expected_revision: 7,
        current_version: '1.0.0',
        incoming_version: '1.1.0',
        current_sha256_hex: 'aaaa',
        incoming_sha256_hex: 'bbbb',
      },
      409,
    ),
    json({ error: 'wasm_upload_conflict', reason }, 409),
  ];
  const { input } = await openUpload();
  choose(input, wasm('replacement.wasm'));
  const dialog = await screen.findByRole('dialog', {
    name: 'Replace My Plugin?',
  });
  fireEvent.click(
    within(dialog).getByRole('button', { name: 'Replace My Plugin' }),
  );
  expect((await screen.findByRole('alert')).textContent).toContain(reason);
});

test('deleting an open plugin names what stops and returns to the library', async () => {
  answers = [json({})];
  renderPage({ plugin: 'plugin-1' });
  const user = createSdkUser();
  await user.click(
    await screen.findByRole('button', { name: 'More actions for My Plugin' }),
  );
  await user.click(await screen.findByRole('menuitem', { name: 'Delete' }));
  const dialog = await screen.findByRole('alertdialog', {
    name: 'Delete My Plugin?',
  });
  await within(dialog).findByText('principal-1 loses this router filter');
  within(dialog).getByText(
    'Warm-up requests for upstream-1 are sent unchanged',
  );

  entries = [];
  fireEvent.click(
    within(dialog).getByRole('button', { name: 'Delete My Plugin' }),
  );
  expect(await screen.findByText('No plugins yet')).toBeDefined();
  expect(address().plugin).toBeUndefined();
  expect(toast.success).toHaveBeenCalledWith('My Plugin deleted');
});

test('clean-up asks first, and a failure stays in the dialog', async () => {
  answers = [
    json({ message: 'storage is busy' }, 503),
    json({ removed: ['a', 'b'], count: 2 }),
  ];
  renderPage();
  const user = createSdkUser();
  const open = async () => {
    await user.click(
      await screen.findByRole('button', { name: 'More plugin actions' }),
    );
    await user.click(
      await screen.findByRole('menuitem', { name: 'Clean up old uploads' }),
    );
    return screen.findByRole('alertdialog', { name: 'Clean up old uploads?' });
  };

  let dialog = await open();
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(writes).toHaveLength(0);

  dialog = await open();
  const confirm = within(dialog).getByRole('button', {
    name: 'Clean up old uploads',
  });
  await user.click(confirm);
  expect(
    await within(dialog).findByText(
      'The old uploads were not deleted. storage is busy',
    ),
  ).toBeDefined();
  await user.click(confirm);
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(writes.map((write) => write.url)).toEqual([
    '/admin/v1/plugins/wasm/gc',
    '/admin/v1/plugins/wasm/gc',
  ]);
  expect(toast.success).toHaveBeenCalledWith('Deleted 2 old uploads');
});

test('a row opens the full explanation of its plugin', async () => {
  entries = [subscriptionPreference];
  renderPage();
  const row = await screen.findByRole('row', {
    name: /subscription-preference/,
  });
  // The built-in filter is explained in plain words, not in its own terms.
  expect(row.textContent).toContain(
    'API keys only when no subscription has quota left.',
  );
  fireEvent.click(row);

  expect(
    await screen.findByRole('heading', { name: 'subscription-preference' }),
  ).toBeDefined();
  const { metadata } = subscriptionPreference;
  for (const text of [
    metadata.purpose,
    metadata.keeps,
    metadata.drops,
    metadata.empty_behavior,
    ...metadata.examples,
  ]) {
    expect(screen.getByText(text)).toBeDefined();
  }

  // It is part of cc-lb, so its hash says nothing about a file.
  expect(screen.queryByText('SHA-256')).toBeNull();

  fireEvent.click(screen.getByRole('link', { name: 'All plugins' }));
  const back = await screen.findByRole('row', {
    name: /subscription-preference/,
  });
  await waitFor(() => expect(document.activeElement).toBe(back));
});

test('a principal for a plugin is chosen in search, not for the operator', async () => {
  const openSearch = vi.fn();
  renderPage({ plugin: pluginEntry.id }, undefined, openSearch);
  fireEvent.click(
    await screen.findByRole('button', { name: 'Choose a principal' }),
  );
  expect(openSearch).toHaveBeenCalledExactlyOnceWith('Edit routing of ');
});

test('a newer version of a plugin in use is not replaced without asking', async () => {
  entries = [{ ...pluginEntry, version: '0.1.0', revision: 7 }];
  answers = [uploaded('plugin-1', 'my-plugin.wasm', 'replaced')];
  const { input } = await openUpload();
  choose(input, wasm('any-name.wasm', { name: 'My Plugin', version: '0.2.0' }));

  const dialog = await screen.findByRole('dialog', {
    name: 'Replace My Plugin?',
  });
  expect(writes).toHaveLength(0);
  expect(dialog.textContent).toContain('It is in use 2 times.');
  expect(dialog.textContent).toMatch(/Version 0\.1\.0.*Version 0\.2\.0/);

  // Escape and Back leave the question, not the upload.
  const next = { name: 'My Plugin', version: '0.2.0' };
  for (const leave of [
    async () => fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' }),
    () => act(async () => router.history.back()),
  ]) {
    await leave();
    await screen.findByRole('dialog', { name: 'Upload plugin' });
    choose(
      within(dialog).getByLabelText<HTMLInputElement>('Plugin file'),
      wasm('any-name.wasm', next),
    );
    await screen.findByRole('dialog', { name: 'Replace My Plugin?' });
  }
  expect(writes).toHaveLength(0);

  fireEvent.click(
    within(dialog).getByRole('button', { name: 'Replace My Plugin' }),
  );
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(Object.fromEntries(form(0))).toMatchObject({
    confirm_replacement: 'true',
    replace_registry_id: 'plugin-1',
    expected_revision: '7',
  });
});

test('a new plugin, or one that nothing uses, uploads at once', async () => {
  entries = [{ ...pluginEntry, version: '0.1.0', refcount: 0 }];
  answers = [uploaded('plugin-1', 'my-plugin.wasm', 'replaced')];
  const { input } = await openUpload();
  choose(
    input,
    wasm('my-plugin.wasm', { name: 'My Plugin', version: '0.2.0' }),
  );
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(form(0).has('confirm_replacement')).toBe(false);
  await waitFor(() =>
    expect(toast.success).toHaveBeenCalledWith('My Plugin replaced'),
  );
});

test('a file dropped beside the dialog is taken, and one that is no plugin refused', async () => {
  const { dialog } = await openUpload();
  // The browser would open the file as a page unless the drop is taken.
  expect(
    fireEvent.drop(document.body, {
      dataTransfer: { files: [new File(['hello'], 'notes.txt')] },
    }),
  ).toBe(false);
  expect(
    await within(dialog).findByText('This is not a WebAssembly file.'),
  ).toBeDefined();
  expect(writes).toHaveLength(0);
});

test('a changed label is not lost without asking, and saves after a conflict', async () => {
  renderPage({ plugin: 'plugin-1' });
  const user = createSdkUser();
  await user.click(await screen.findByRole('button', { name: /Edit label/ }));
  const input = () =>
    screen.getByRole<HTMLInputElement>('textbox', { name: 'Plugin label' });
  await user.type(input(), 'canary');

  await user.keyboard('{Escape}');
  // The key that opened the question must not answer it as well.
  await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
  await user.click(screen.getByRole('button', { name: 'Keep editing' }));
  await user.click(screen.getByRole('link', { name: 'All plugins' }));
  await user.click(await screen.findByRole('button', { name: 'Keep editing' }));
  expect(address().plugin).toBe('plugin-1');
  expect(input().value).toBe('canary');

  entries = [{ ...pluginEntry, revision: 5 }];
  answers = [json({ error: 'stale_revision' }, 409), json(entries[0])];
  const save = () => user.click(screen.getByRole('button', { name: 'Save' }));
  await save();
  await screen.findByText('5');
  expect(input().value).toBe('canary');
  await save();
  await waitFor(() =>
    expect(toast.success).toHaveBeenCalledWith('Label saved'),
  );
  expect(writes[1]?.ifMatch).toContain('5');
});

test('the way back names the list it goes to', async () => {
  renderPage({ plugin: 'plugin-1', tab: 'defaults' });
  fireEvent.click(
    await screen.findByRole('link', { name: 'Defaults for new principals' }),
  );
  await waitFor(() => expect(address()).toEqual({ tab: 'defaults' }));
});

test('leaving the delete question returns to the menu it came from', async () => {
  renderPage();
  const user = createSdkUser();
  const menu = await screen.findByRole('button', {
    name: 'More actions for My Plugin',
  });
  for (const leave of [
    () => user.keyboard('{Escape}'),
    () => act(async () => router.history.back()),
  ]) {
    await user.click(menu);
    await user.click(await screen.findByRole('menuitem', { name: 'Delete' }));
    await screen.findByRole('alertdialog', { name: 'Delete My Plugin?' });
    // The question adds its own entry just after it opens.
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    await leave();
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(menu));
    expect(router.state.location.pathname).toBe('/plugins');
  }
  expect(writes).toHaveLength(0);
});
