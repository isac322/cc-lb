import {
  onlineManager,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query';
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { AuthSession } from '../../lib/api';
import { AuthSessionProvider } from '../../lib/authSession';
import { type PluginEntry, type PluginReference, qk } from '../../lib/queries';
import { sessionWith } from '../../lib/test-utils/sessionPolicy';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { PluginDetail } from './PluginDetail';

vi.mock('@tanstack/react-router', async () => ({
  ...(await vi.importActual<object>('@tanstack/react-router')),
  ...(await import('../../lib/test-utils/router')),
}));

const clients: QueryClient[] = [];
const UNUSED = 'Not used anywhere.';
const REGISTRY = '/admin/v1/plugins/registry/plugin-1';
const plugin: PluginEntry = {
  id: 'plugin-1',
  name: 'First plugin',
  original_filename: 'plugin-1.wasm',
  description: 'First plugin description',
  usage: 'First plugin usage',
  hook_metadata: {},
  sha256_hex: 'a'.repeat(64),
  label: null,
  metadata: null,
  size_bytes: 1024,
  refcount: 1,
  revision: 3,
  uploaded_at_unix_secs: 1_700_000_000,
  supported_slots: ['router'],
};
const references: PluginReference[] = [
  {
    kind: 'plugin_chain',
    chain_entry_id: 'chain-1',
    principal_id: 'principal-1',
    principal_name: 'Production principal',
    slot: 'router',
    revision: 1,
  },
];

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

const failure = () => json({ message: 'Usage unavailable' }, 503);

function usageResponse(rows = references): Response {
  return json({
    registry: plugin,
    refcount: rows.length,
    reference_fingerprint: 'references-v1',
    references: rows,
  });
}

let writes: { url: string; method: string; headers: Headers; body: unknown }[];
let write: () => Promise<Response>;
let upstreams: object[];

function stubApi(referenceRequest: () => Promise<Response>) {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = input.toString();
      const method = init?.method ?? 'GET';
      if (method !== 'GET') {
        writes.push({
          url,
          method,
          headers: new Headers(init?.headers),
          body: init?.body ? JSON.parse(String(init.body)) : undefined,
        });
        return write();
      }
      if (url === `${REGISTRY}/references`) return referenceRequest();
      if (url === '/admin/v1/upstreams') return json({ upstreams });
      if (url.startsWith('/admin/v1/plugins/default-chains?')) {
        return json({ entries: [] });
      }
      throw new Error(`Unexpected request: ${url}`);
    }),
  );
}

function renderDetail(
  overrides: Partial<PluginEntry> = {},
  session?: AuthSession,
) {
  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false, gcTime: Number.POSITIVE_INFINITY },
      mutations: { retry: false },
    },
  });
  clients.push(client);
  const onDeleted = vi.fn();
  const detail = (
    <PluginDetail plugin={{ ...plugin, ...overrides }} onDeleted={onDeleted} />
  );
  render(
    <QueryClientProvider client={client}>
      {session ? (
        <AuthSessionProvider session={session} refreshSession={async () => {}}>
          {detail}
        </AuthSessionProvider>
      ) : (
        detail
      )}
    </QueryClientProvider>,
  );
  return { client, onDeleted };
}

const user = () => screen.queryByRole('link', { name: 'Production principal' });

async function openMenu() {
  await createSdkUser().click(
    screen.getByRole('button', { name: 'More actions for First plugin' }),
  );
  return screen.findByRole('menu');
}

async function openDeleteDialog() {
  const menu = await openMenu();
  await createSdkUser().click(
    within(menu).getByRole('menuitem', { name: 'Delete' }),
  );
  return screen.findByRole('alertdialog', { name: 'Delete First plugin?' });
}

beforeEach(() => {
  writes = [];
  upstreams = [];
  write = async () => json({});
});

afterEach(() => {
  for (const client of clients) client.clear();
  clients.length = 0;
  onlineManager.setOnline(true);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

test('a plugin with no hook this version can run asks for a rebuild', () => {
  stubApi(async () => usageResponse());
  renderDetail({
    supported_providers: [],
    hook_metadata: {
      shape: {
        wire_version: 1,
        description: 'Shapes requests',
        usage: 'Attach to shape',
        mode: 'active',
      },
    },
  });
  screen.getByText(
    'None in this cc-lb version. Rebuild the plugin for it and upload it again.',
  );
});

test('a failed usage load is not "unused", and Retry loads the uses', async () => {
  const usage = vi
    .fn<() => Promise<Response>>()
    .mockResolvedValueOnce(failure())
    .mockResolvedValueOnce(usageResponse());
  stubApi(usage);
  renderDetail();

  const alert = await screen.findByRole('alert');
  expect(alert.textContent).toContain('Could not load where it is used');
  expect(screen.queryByText(UNUSED)).toBeNull();

  // Offline, the retry waits instead of reporting an empty list.
  act(() => onlineManager.setOnline(false));
  fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));
  await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
  expect(
    screen.getByRole('heading', { name: 'Where it is used' }),
  ).toBeDefined();
  expect(screen.queryByText(UNUSED)).toBeNull();
  expect(usage).toHaveBeenCalledTimes(1);

  act(() => onlineManager.setOnline(true));
  await waitFor(() =>
    expect(user()?.getAttribute('href')).toBe(
      '/principals?selectedId=principal-1',
    ),
  );
});

test('a failed usage refresh keeps the last list and retries once', async () => {
  const recovery = Promise.withResolvers<Response>();
  const usage = vi
    .fn<() => Promise<Response>>()
    .mockResolvedValueOnce(usageResponse())
    .mockResolvedValueOnce(failure())
    .mockReturnValueOnce(recovery.promise);
  stubApi(usage);
  const { client } = renderDetail();
  await waitFor(() => expect(user()).not.toBeNull());

  await act(async () => {
    await client.refetchQueries({ queryKey: qk.pluginReferences(plugin.id) });
  });
  await screen.findByText('Could not refresh where it is used');
  expect(user()).not.toBeNull();

  const retry = () => screen.getByRole('button', { name: 'Retry' });
  fireEvent.click(retry());
  await waitFor(() => expect(retry().getAttribute('aria-busy')).toBe('true'));
  fireEvent.click(retry());
  expect(user()).not.toBeNull();
  expect(usage).toHaveBeenCalledTimes(3);

  // The library's count is older than this answer: nothing uses it now.
  await act(async () => recovery.resolve(usageResponse([])));
  expect(await screen.findByText(UNUSED)).toBeDefined();
  expect(screen.queryByText('Could not refresh where it is used')).toBeNull();
  expect(user()).toBeNull();
});

test('every use links to the place that holds it', async () => {
  stubApi(async () =>
    usageResponse([
      ...references,
      { kind: 'default_principal_plugin_chain', slot: 'router', revision: 1 },
      {
        kind: 'upstream_warmup_dialect',
        upstream_id: 'upstream-1',
        upstream_name: 'claude-max',
        revision: 1,
      },
    ]),
  );
  renderDetail();
  const defaults = await screen.findByRole('link', {
    name: 'Defaults for new principals',
  });
  expect(defaults.getAttribute('href')).toBe('/plugins?tab=defaults');
  expect(
    screen.getByRole('link', { name: 'claude-max' }).getAttribute('href'),
  ).toBe('/upstreams?selectedId=upstream-1&view=setup');
});

test('Add to defaults appends the plugin', async () => {
  stubApi(async () => usageResponse());
  renderDetail();
  await createSdkUser().click(
    await screen.findByRole('button', { name: 'Add to defaults' }),
  );
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({
    url: '/admin/v1/plugins/default-chains',
    body: { slot: 'router', wasm_registry_id: 'plugin-1', position: 'last' },
  });
});

test('a double click adds it to the defaults once', async () => {
  stubApi(async () => usageResponse());
  renderDetail();
  const add = await screen.findByRole('button', { name: 'Add to defaults' });
  act(() => {
    add.click();
    add.click();
  });
  await waitFor(() => expect(writes).toHaveLength(1));
  await act(async () => {});
  expect(writes).toHaveLength(1);
});

test('offers for warm-up only upstreams that the plugin can serve', async () => {
  upstreams = [
    { id: 'u-claude', name: 'claude-max', kind: 'anthropic_oauth' },
    { id: 'u-codex', name: 'codex-team', kind: 'openai_oauth' },
  ];
  stubApi(async () => usageResponse([]));
  renderDetail({
    supported_slots: ['shape'],
    hook_metadata: {
      shape_openai: { wire_version: 2, description: '', usage: '' },
    },
  } as Partial<PluginEntry>);
  await createSdkUser().click(
    await screen.findByRole('button', { name: 'Choose an upstream' }),
  );
  const menu = await screen.findByRole('menu');
  expect(
    within(menu)
      .getAllByRole('menuitem')
      .map((item) => item.textContent),
  ).toEqual(['codex-team']);
});

test('the label draft survives a failed save and cannot be sent twice', async () => {
  stubApi(async () => usageResponse());
  const saving = Promise.withResolvers<Response>();
  write = () => saving.promise;
  renderDetail();
  const sdkUser = createSdkUser();
  await sdkUser.click(screen.getByRole('button', { name: /Edit label/ }));
  const input = screen.getByRole<HTMLInputElement>('textbox', {
    name: 'Plugin label',
  });
  const save = screen.getByRole('button', { name: 'Save' });
  expect(save.hasAttribute('disabled')).toBe(true);
  await sdkUser.type(input, '  release candidate ');
  await sdkUser.click(save);

  await waitFor(() => expect(input.disabled).toBe(true));
  await createSdkUser({ pointerEventsCheck: 0 }).click(save);
  expect(writes).toHaveLength(1);
  expect(writes[0]).toMatchObject({
    url: REGISTRY,
    method: 'PATCH',
    body: { label: 'release candidate' },
  });
  expect(writes[0]?.headers.get('If-Match')).toContain('3');

  await act(async () => saving.resolve(failure()));
  await waitFor(() => expect(input.disabled).toBe(false));
  expect(input.value).toBe('  release candidate ');
});

test('delete waits for the list of uses, then removes exactly those', async () => {
  const usage = Promise.withResolvers<Response>();
  stubApi(() => usage.promise);
  const deletion = Promise.withResolvers<Response>();
  write = () => deletion.promise;
  const { onDeleted } = renderDetail();
  const dialog = await openDeleteDialog();
  const confirm = within(dialog).getByRole('button', {
    name: 'Delete First plugin',
  });
  fireEvent.click(confirm);
  expect(writes).toHaveLength(0);

  await act(async () => usage.resolve(usageResponse()));
  expect(
    await within(dialog).findByText(
      'Production principal loses this router filter',
    ),
  ).toBeDefined();
  fireEvent.click(confirm);
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]?.url).toBe(`${REGISTRY}/delete-with-references`);
  expect(writes[0]?.headers.get('X-Reference-Fingerprint')).toBe(
    'references-v1',
  );
  expect(writes[0]?.headers.get('If-Match')).toContain('3');

  // While it runs the dialog can be neither confirmed again nor left.
  fireEvent.click(confirm);
  fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' });
  expect(dialog.isConnected).toBe(true);
  expect(writes).toHaveLength(1);
  expect(onDeleted).not.toHaveBeenCalled();

  await act(async () => deletion.resolve(new Response(null, { status: 204 })));
  await waitFor(() => expect(onDeleted).toHaveBeenCalledTimes(1));
});

test('a failed delete stays open with the reason', async () => {
  stubApi(async () => usageResponse());
  write = async () => json({ message: 'The database is busy' }, 503);
  const { onDeleted } = renderDetail();
  const dialog = await openDeleteDialog();
  await within(dialog).findByText(/loses this router filter/);
  fireEvent.click(
    within(dialog).getByRole('button', { name: 'Delete First plugin' }),
  );
  expect(await within(dialog).findByText('The database is busy')).toBeDefined();
  expect(onDeleted).not.toHaveBeenCalled();
});

test('when the uses changed meanwhile, delete lists them again and then works', async () => {
  let changed = false;
  stubApi(async () =>
    changed
      ? json({
          registry: { ...plugin, revision: 4 },
          refcount: 1,
          reference_fingerprint: 'references-v2',
          references: [{ ...references[0], principal_name: 'Other principal' }],
        })
      : usageResponse(),
  );
  write = async () => json({ error: 'references_changed' }, 409);
  const { onDeleted } = renderDetail();
  const dialog = await openDeleteDialog();
  await within(dialog).findByText(/^Production principal loses/);
  changed = true;
  const confirm = within(dialog).getByRole('button', {
    name: 'Delete First plugin',
  });
  fireEvent.click(confirm);
  await within(dialog).findByText('Its uses changed. Check the list.');
  await within(dialog).findByText(/^Other principal loses/);
  expect(within(dialog).queryByText(/references_changed/)).toBeNull();

  write = async () => json({});
  fireEvent.click(confirm);
  await waitFor(() => expect(onDeleted).toHaveBeenCalledTimes(1));
  expect(writes[1]?.headers.get('X-Reference-Fingerprint')).toBe(
    'references-v2',
  );
});

test('a plugin whose uses cannot be read is not deletable until they are', async () => {
  const usage = vi
    .fn<() => Promise<Response>>()
    .mockResolvedValueOnce(failure())
    // Opening the dialog asks again.
    .mockResolvedValueOnce(failure())
    .mockResolvedValueOnce(usageResponse());
  stubApi(usage);
  renderDetail();
  await screen.findByRole('alert');
  const dialog = await openDeleteDialog();
  const confirm = within(dialog).getByRole('button', {
    name: 'Delete First plugin',
  });
  fireEvent.click(confirm);
  expect(writes).toHaveLength(0);

  fireEvent.click(await within(dialog).findByRole('button', { name: 'Retry' }));
  await within(dialog).findByText(/loses this router filter/);
  fireEvent.click(confirm);
  await waitFor(() => expect(writes).toHaveLength(1));
});

test('a built-in plugin says why it cannot be deleted', async () => {
  stubApi(async () => usageResponse());
  renderDetail({ is_builtin: true });
  const menu = await openMenu();
  const item = within(menu).getByRole('menuitem', { name: /Delete/ });
  expect(item.textContent).toContain('Built-in plugins cannot be deleted.');
  fireEvent.click(item);
  expect(screen.queryByRole('alertdialog')).toBeNull();
});

test.each([
  // Deleting a plugin in use also edits the chains that hold it.
  { refcount: 1, grants: ['plugins:delete'], offered: false },
  { refcount: 1, grants: ['plugin_chains:update'], offered: true },
  { refcount: 0, grants: ['plugins:delete'], offered: true },
  { refcount: 0, grants: ['plugin_chains:update'], offered: false },
])(
  'with $grants and $refcount uses, Delete is offered: $offered',
  async ({ refcount, grants, offered }) => {
    stubApi(async () => usageResponse(references.slice(0, refcount)));
    renderDetail(
      { refcount },
      sessionWith(['plugins:read', 'plugin_chains:read', ...grants]),
    );
    const menu = await openMenu();
    expect(
      within(menu).queryByRole('menuitem', { name: 'Delete' }) !== null,
    ).toBe(offered);
  },
);
