import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type React from 'react';
import { useState } from 'react';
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
interface NavigateArgs {
  replace?: boolean;
  search: (previous: SearchState) => SearchState;
}

const navigateMock = vi.fn<(args: NavigateArgs) => void>();
let currentSearch: SearchState = {};

vi.mock('sonner', () => ({
  toast: { custom: vi.fn(), error: vi.fn(), success: vi.fn() },
}));

vi.mock('@tanstack/react-router', async () => ({
  ...(await vi.importActual<object>('@tanstack/react-router')),
  Link: (await import('../lib/test-utils/router')).Link,
  useNavigate: () => navigateMock,
}));

const Component = Route.options.component as React.ComponentType;

function Page() {
  const [search, setSearch] = useState(currentSearch);
  currentSearch = search;
  navigateMock.mockImplementation((args) => setSearch(args.search));
  Object.assign(Route, { useSearch: () => search });
  return <Component />;
}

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
let writes: { url: string; body: BodyInit | null | undefined }[];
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

const wasm = (name: string) =>
  new File([name], name, { type: 'application/wasm' });

const form = (index: number) => writes[index]?.body as FormData;

beforeEach(() => {
  vi.clearAllMocks();
  currentSearch = {};
  entries = [pluginEntry];
  writes = [];
  answers = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = input.toString();
      if ((init?.method ?? 'GET') !== 'GET') {
        writes.push({ url, body: init?.body });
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
      throw new Error(`Unexpected read: ${url}`);
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

function renderPage(search: SearchState = {}, session?: AuthSession) {
  currentSearch = search;
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  render(
    <QueryClientProvider client={client}>
      {session ? (
        <AuthSessionProvider session={session} refreshSession={async () => {}}>
          <Page />
        </AuthSessionProvider>
      ) : (
        <Page />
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
  expect(currentSearch).toEqual({ plugin: 'plugin-1', action: undefined });
  expect(navigateMock).toHaveBeenCalledTimes(1);
  expect(navigateMock.mock.lastCall?.[0]).toMatchObject({ replace: true });
  expect(writes).toHaveLength(0);

  fireEvent.click(within(dialog).getByRole('button', { name: 'Close dialog' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(navigateMock).toHaveBeenCalledTimes(1);
});

test('without the upload permission the link opens no dialog', async () => {
  renderPage({ action: 'upload' }, sessionWith(['plugins:read']));
  await screen.findByRole('row', { name: /My Plugin/ });
  expect(currentSearch.action).toBeUndefined();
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
  expect(close.hasAttribute('disabled')).toBe(true);
  choose(input, wasm('duplicate.wasm'));
  fireEvent.drop(
    within(dialog).getByRole('button', { name: 'Uploading plugin' }),
    { dataTransfer: { files: [wasm('dropped.wasm')] } },
  );
  fireEvent.click(close);
  expect(dialog.isConnected).toBe(true);
  expect(writes).toHaveLength(1);

  entries = [{ ...pluginEntry, id: 'uploaded-plugin', name: 'First' }];
  await act(async () =>
    request.resolve(uploaded('uploaded-plugin', 'first.wasm')),
  );
  expect(await screen.findByRole('heading', { name: 'First' })).toBeDefined();
  expect(currentSearch.plugin).toBe('uploaded-plugin');
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(toast.success).toHaveBeenCalledWith('Uploaded first.wasm');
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
  await waitFor(() => expect(currentSearch.plugin).toBe('plugin-1'));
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
  await waitFor(() => expect(currentSearch.plugin).toBe('plugin-1'));
  expect(Object.fromEntries(form(1))).toMatchObject({
    original_filename: 'replacement.wasm',
    confirm_replacement: 'true',
    replace_registry_id: 'plugin-1',
    expected_revision: '7',
  });
  expect(toast.success).toHaveBeenCalledWith('Replaced My Plugin');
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
  expect(currentSearch.plugin).toBeUndefined();
  expect(toast.success).toHaveBeenCalledWith('Deleted My Plugin');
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
  expect(await within(dialog).findByText('storage is busy')).toBeDefined();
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

  fireEvent.click(screen.getByRole('button', { name: 'Back to plugins' }));
  expect(document.activeElement).toBe(
    await screen.findByRole('row', { name: /subscription-preference/ }),
  );
});

test('a principal for a plugin is chosen in search, not for the operator', async () => {
  const openSearch = vi.fn();
  currentSearch = { plugin: pluginEntry.id };
  entries = [pluginEntry];
  render(
    <QueryClientProvider client={new QueryClient()}>
      <OpenSearchContext value={openSearch}>
        <Page />
      </OpenSearchContext>
    </QueryClientProvider>,
  );
  fireEvent.click(
    await screen.findByRole('button', { name: 'Choose a principal' }),
  );
  expect(openSearch).toHaveBeenCalledExactlyOnceWith('Edit routing of ');
});
