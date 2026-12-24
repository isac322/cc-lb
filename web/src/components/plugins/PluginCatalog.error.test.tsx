import {
  onlineManager,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query';
import {
  act,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type { ReactNode } from 'react';
import { toast } from 'sonner';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import {
  type PluginEntry,
  type PluginReference,
  qk,
  usePluginRegistry,
} from '../../lib/queries';
import { queryClient } from '../../lib/queryClient';
import { PluginCatalog } from './PluginCatalog';
import { PluginsPage } from './PluginsPage';

let selectedPluginId: string | undefined;
const clients: QueryClient[] = [];
const navigate = vi.fn();

vi.mock('@tanstack/react-router', async () => ({
  ...(await vi.importActual<object>('@tanstack/react-router')),
  Link: (await import('../../lib/test-utils/router')).Link,
  useNavigate: () => navigate,
}));

vi.mock('../../routes/plugins', () => ({
  Route: {
    id: '/plugins',
    useSearch: () => ({ plugin: selectedPluginId }),
  },
}));

const pluginEntry = (
  id: string,
  name: string,
  overrides: Partial<PluginEntry> = {},
): PluginEntry => ({
  id,
  sha256_hex: 'a'.repeat(64),
  name,
  original_filename: `${id}.wasm`,
  description: `${name} description`,
  usage: `${name} usage`,
  hook_metadata: {},
  label: null,
  size_bytes: 1024,
  refcount: 1,
  revision: 1,
  uploaded_at_unix_secs: 1_700_000_000,
  is_builtin: false,
  version: '1.0.0',
  metadata: null,
  supported_slots: ['router'],
  ...overrides,
});

const entries = [
  pluginEntry('plugin-1', 'First plugin'),
  pluginEntry('plugin-2', 'Second plugin', { refcount: 0 }),
];

let references: PluginReference[];

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function unavailable(): Response {
  return json({ message: 'Plugin service unavailable' }, 503);
}

function stubApi(registry: () => Promise<Response>, referencesFail = false) {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const path = typeof input === 'string' ? input : input.toString();
      if (path === '/admin/v1/plugins/registry') return registry();
      if (path.startsWith('/admin/v1/plugins/default-chains?')) {
        return json({ entries: [] });
      }
      if (path === '/admin/v1/plugins/registry/plugin-1/references') {
        return referencesFail
          ? unavailable()
          : json({
              registry: entries[0],
              refcount: references.length,
              reference_fingerprint: 'fingerprint',
              references,
            });
      }
      throw new Error(`Unexpected request: ${path}`);
    }),
  );
}

function createClient() {
  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false, gcTime: Number.POSITIVE_INFINITY },
      mutations: { retry: false },
    },
  });
  clients.push(client);
  return client;
}

function renderWith(ui: ReactNode, client = createClient()) {
  render(<QueryClientProvider client={client}>{ui}</QueryClientProvider>);
  return client;
}

const renderCatalog = () =>
  renderWith(<PluginCatalog onSelectPlugin={vi.fn()} />);

const loading = () =>
  screen.queryByRole('status', { name: 'Loading the plugin library' });

function expectLoadedRows() {
  expect(screen.getByRole('row', { name: /First plugin/ })).toBeDefined();
  expect(screen.getByRole('row', { name: /Second plugin/ })).toBeDefined();
}

function pressRetry() {
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
}

beforeEach(() => {
  selectedPluginId = undefined;
  navigate.mockReset();
  references = [
    { kind: 'plugin_chain', principal_id: 'p1', slot: 'router', revision: 1 },
    { kind: 'plugin_chain', principal_id: 'p1', slot: 'shape', revision: 1 },
    { kind: 'plugin_chain', principal_id: 'p2', slot: 'router', revision: 1 },
    { kind: 'default_principal_plugin_chain', slot: 'router', revision: 1 },
  ];
});

afterEach(() => {
  for (const client of clients) client.clear();
  clients.length = 0;
  queryClient.clear();
  onlineManager.setOnline(true);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

test('a failed load is not an empty library, and Retry recovers', async () => {
  const failedRetry = Promise.withResolvers<Response>();
  const successfulRetry = Promise.withResolvers<Response>();
  const registry = vi
    .fn<() => Promise<Response>>()
    .mockResolvedValueOnce(unavailable())
    .mockReturnValueOnce(failedRetry.promise)
    .mockReturnValueOnce(successfulRetry.promise);
  stubApi(registry);
  renderCatalog();

  const alert = await screen.findByRole('alert');
  expect(alert.textContent).toContain('Could not load the plugin library');
  expect(alert.textContent).toContain('Plugins in use keep working.');
  expect(screen.queryByText('No plugins yet')).toBeNull();

  pressRetry();
  await waitFor(() => expect(loading()).not.toBeNull());
  expect(screen.queryByRole('alert')).toBeNull();
  await act(async () => failedRetry.resolve(unavailable()));
  await screen.findByRole('alert');

  pressRetry();
  await act(async () => successfulRetry.resolve(json({ entries })));
  await waitFor(expectLoadedRows);
  expect(screen.queryByRole('alert')).toBeNull();
  expect(registry).toHaveBeenCalledTimes(3);
});

test('an offline Retry keeps loading until the connection is back', async () => {
  stubApi(
    vi
      .fn<() => Promise<Response>>()
      .mockResolvedValueOnce(unavailable())
      .mockResolvedValueOnce(json({ entries })),
  );
  renderCatalog();
  await screen.findByRole('alert');

  act(() => onlineManager.setOnline(false));
  pressRetry();
  await waitFor(() => expect(loading()).not.toBeNull());
  expect(screen.queryByText('No plugins yet')).toBeNull();

  act(() => onlineManager.setOnline(true));
  await waitFor(expectLoadedRows);
});

test('a failed refresh keeps the last list and says so', async () => {
  const recovery = Promise.withResolvers<Response>();
  const registry = vi
    .fn<() => Promise<Response>>()
    .mockResolvedValueOnce(json({ entries }))
    .mockResolvedValueOnce(unavailable())
    .mockReturnValueOnce(recovery.promise);
  stubApi(registry);
  const client = renderCatalog();
  await waitFor(expectLoadedRows);

  await act(async () => {
    await client.refetchQueries({ queryKey: qk.pluginRegistry });
  });
  await screen.findByText('Could not refresh the plugin library');
  expectLoadedRows();

  pressRetry();
  await waitFor(() => {
    const retry = screen.getByRole('button', { name: 'Retry' });
    expect(retry.getAttribute('aria-busy')).toBe('true');
  });
  pressRetry();
  expectLoadedRows();

  await act(async () => recovery.resolve(json({ entries })));
  await waitFor(() =>
    expect(
      screen.queryByText('Could not refresh the plugin library'),
    ).toBeNull(),
  );
  expectLoadedRows();
  expect(registry).toHaveBeenCalledTimes(3);
});

test('an empty library says so and offers the upload only when allowed', async () => {
  stubApi(async () => json({ entries: [] }));
  const onUpload = vi.fn();
  const client = createClient();
  const view = render(
    <QueryClientProvider client={client}>
      <PluginCatalog onSelectPlugin={vi.fn()} onUpload={onUpload} />
    </QueryClientProvider>,
  );
  expect(await screen.findByText('No plugins yet')).toBeDefined();
  fireEvent.click(screen.getByRole('button', { name: 'Upload plugin' }));
  expect(onUpload).toHaveBeenCalledTimes(1);

  view.rerender(
    <QueryClientProvider client={client}>
      <PluginCatalog onSelectPlugin={vi.fn()} />
    </QueryClientProvider>,
  );
  expect(screen.queryByRole('button', { name: 'Upload plugin' })).toBeNull();
});

test('each row says who uses the plugin, counting a principal once', async () => {
  stubApi(async () => json({ entries }));
  renderCatalog();
  const used = await screen.findByRole('row', { name: /First plugin/ });
  await waitFor(() =>
    expect(within(used).getAllByRole('cell')[1]?.textContent).toBe(
      '2 principals and the defaults',
    ),
  );
  const unused = screen.getByRole('row', { name: /Second plugin/ });
  expect(within(unused).getAllByRole('cell')[1]?.textContent).toBe('Nothing');
  expect(screen.getByTestId('plugin-count-slot').textContent).toBe('1 unused');
});

test('when the uses cannot be read the row still shows their number', async () => {
  stubApi(
    async () =>
      json({
        entries: [pluginEntry('plugin-1', 'First plugin', { refcount: 4 })],
      }),
    true,
  );
  renderCatalog();
  const row = await screen.findByRole('row', { name: /First plugin/ });
  await waitFor(() =>
    expect(within(row).getAllByRole('cell')[1]?.textContent).toBe('4 uses'),
  );
});

test('a plugin that cc-lb cannot classify is still listed', async () => {
  stubApi(async () =>
    json({
      entries: [
        ...entries,
        pluginEntry('plugin-3', 'Mystery plugin', { supported_slots: [] }),
      ],
    }),
  );
  renderCatalog();
  const unknown = await screen.findByRole('table', { name: 'Purpose unknown' });
  expect(
    within(unknown).getByRole('row', { name: /Mystery plugin/ }),
  ).toBeDefined();
});

test('a linked plugin opens once the library loads, also after a failure', async () => {
  selectedPluginId = 'plugin-1';
  const recovery = Promise.withResolvers<Response>();
  stubApi(
    vi
      .fn<() => Promise<Response>>()
      .mockResolvedValueOnce(unavailable())
      .mockReturnValueOnce(recovery.promise),
  );
  renderWith(<PluginsPage />);
  expect((await screen.findByRole('alert')).textContent).toContain(
    'Could not load the plugin library',
  );
  expect(screen.queryByText('This plugin no longer exists')).toBeNull();

  act(() => onlineManager.setOnline(false));
  pressRetry();
  await screen.findByRole('status', { name: 'Loading plugin details' });
  expect(screen.getByRole('button', { name: 'Back to plugins' })).toBeDefined();

  act(() => onlineManager.setOnline(true));
  await act(async () => recovery.resolve(json({ entries })));
  expect(
    await screen.findByRole('heading', { name: 'First plugin' }),
  ).toBeDefined();
  expect(
    screen.queryByRole('status', { name: 'Loading plugin details' }),
  ).toBeNull();
});

test('a linked plugin that was deleted is reported, not shown as loading', async () => {
  selectedPluginId = 'gone';
  stubApi(async () => json({ entries }));
  renderWith(<PluginsPage />);
  expect(await screen.findByText('This plugin no longer exists')).toBeDefined();
  fireEvent.click(screen.getByRole('button', { name: 'Show all plugins' }));
  expect(navigate.mock.lastCall?.[0].search({ plugin: 'gone' })).toEqual({
    plugin: undefined,
  });
});

test('other readers of the library still report its failure in a toast', async () => {
  stubApi(async () => unavailable());
  const toastError = vi.spyOn(toast, 'error').mockImplementation(() => 'toast');
  const { result } = renderHook(() => usePluginRegistry(), {
    wrapper: ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
    ),
  });
  await waitFor(() => expect(result.current.isError).toBe(true), {
    timeout: 3_000,
  });
  expect(toastError).toHaveBeenCalled();
});
