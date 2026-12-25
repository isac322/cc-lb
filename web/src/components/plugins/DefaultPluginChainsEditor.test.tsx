import {
  MutationCache,
  onlineManager,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query';
import {
  act,
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';

const fetchSpy = vi.hoisted(() => ({
  spy: null as ReturnType<typeof vi.spyOn> | null,
}));

vi.mock('sonner', () => ({
  toast: { custom: vi.fn(), dismiss: vi.fn(), error: vi.fn() },
}));

import { type ReactNode, useState } from 'react';
import { toast } from 'sonner';
import { AuthSessionProvider } from '../../lib/authSession';
import { reportFailure } from '../../lib/errors';
import type { DefaultPluginChainEntry, PluginEntry } from '../../lib/queries';
import { sessionWith } from '../../lib/test-utils/sessionPolicy';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import {
  DefaultPluginChainsEditor,
  DefaultPluginChainsSummary,
} from './DefaultPluginChainsEditor';

const SUB_PREF: PluginEntry = {
  id: '00000000-0000-0000-0000-000000000002',
  sha256_hex: 'a'.repeat(64),
  name: 'subscription-preference',
  original_filename: 'builtin://subscription-preference',
  description: 'Prefer subscription upstreams while quota appears alive.',
  usage: 'Attach to router chain.',
  hook_metadata: {},
  label: 'Built-in subscription preference filter',
  size_bytes: 0,
  refcount: 1,
  revision: 0,
  uploaded_at_unix_secs: 0,
  is_builtin: true,
  metadata: null,
  supported_slots: ['router'],
};

const CACHE_AWARE: PluginEntry = {
  id: '11111111-1111-1111-1111-111111111111',
  sha256_hex: 'b'.repeat(64),
  name: 'cache-aware-router',
  original_filename: 'cache-aware.wasm',
  description: 'Prefer prompt-cache warm upstreams.',
  usage: 'Attach after subscription filter.',
  hook_metadata: {},
  label: null,
  size_bytes: 1024,
  refcount: 0,
  revision: 1,
  uploaded_at_unix_secs: 1_700_000_000,
  is_builtin: false,
  metadata: null,
  supported_slots: ['router'],
};

const MULTI_SLOT: PluginEntry = {
  id: '22222222-2222-2222-2222-222222222222',
  sha256_hex: 'c'.repeat(64),
  name: 'multi-slot-shaper',
  original_filename: 'multi-slot.wasm',
  description: 'Custom request/response shaper.',
  usage: 'Select in shape slot.',
  hook_metadata: {},
  label: null,
  size_bytes: 2048,
  refcount: 0,
  revision: 1,
  uploaded_at_unix_secs: 1_700_000_000,
  is_builtin: false,
  metadata: null,
  supported_slots: ['router', 'shape'],
};

function makeResponse(body: unknown, status = 200): Response {
  return new Response(body === null ? null : JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}

function makeClient() {
  return new QueryClient({
    defaultOptions: {
      queries: { retry: false },
      mutations: { retry: false },
    },
    mutationCache: new MutationCache({
      onError: (error, _vars, _ctx, mutation) => {
        if (mutation.options.meta?.inlineError === true) return;
        if (mutation.options.onError) return;
        reportFailure(String(mutation.options.meta?.failure), error);
      },
    }),
  });
}

let routerEntries: DefaultPluginChainEntry[] = [];
let shapeEntries: DefaultPluginChainEntry[] = [];
let nextUndoError: { status: number; body: unknown } | null = null;
let nextRouterReorderError: { status: number; body: unknown } | null = null;
let nextRouterDeleteError: { status: number; body: unknown } | null = null;
let nextShapeReplaceError: { status: number; body: unknown } | null = null;
let shapeGetDeferred: { promise: Promise<void>; resolve: () => void } | null =
  null;
const recordedCalls: Array<{
  url: string;
  method: string;
  body: unknown;
  ifMatch: string | null;
}> = [];

function headerValue(headers: HeadersInit | undefined, name: string) {
  if (!headers) return null;
  if (headers instanceof Headers) return headers.get(name);
  if (Array.isArray(headers)) {
    const found = headers.find(([k]) => k.toLowerCase() === name.toLowerCase());
    return found ? found[1] : null;
  }
  const key = Object.keys(headers).find(
    (k) => k.toLowerCase() === name.toLowerCase(),
  );
  return key ? (headers[key] ?? null) : null;
}

beforeEach(() => {
  recordedCalls.length = 0;
  nextUndoError = null;
  nextRouterReorderError = null;
  nextRouterDeleteError = null;
  nextShapeReplaceError = null;
  shapeGetDeferred = null;
  vi.clearAllMocks();
  routerEntries = [
    {
      id: 'default-r1',
      slot: 'router',
      order: 0,
      wasm_registry_id: SUB_PREF.id,
      config: {},
      revision: 0,
    },
  ];
  shapeEntries = [];

  fetchSpy.spy = vi
    .spyOn(globalThis, 'fetch')
    .mockImplementation(async (input, init) => {
      const rawUrl =
        typeof input === 'string'
          ? input
          : input instanceof Request
            ? input.url
            : String(input);
      const parsed = new URL(rawUrl, 'http://localhost');
      const url = `${parsed.pathname}${parsed.search}`;
      const method = (init?.method ?? 'GET').toUpperCase();
      const body =
        typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
      recordedCalls.push({
        url,
        method,
        body,
        ifMatch: headerValue(init?.headers, 'If-Match'),
      });

      if (url === '/admin/v1/plugins/registry' && method === 'GET') {
        return makeResponse({ entries: [SUB_PREF, CACHE_AWARE, MULTI_SLOT] });
      }
      if (
        url === '/admin/v1/plugins/default-chains?slot=router' &&
        method === 'GET'
      ) {
        return makeResponse({ entries: routerEntries });
      }
      if (
        url === '/admin/v1/plugins/default-chains?slot=shape' &&
        method === 'GET'
      ) {
        if (shapeGetDeferred) {
          const gate = shapeGetDeferred;
          shapeGetDeferred = null;
          await gate.promise;
        }
        return makeResponse({ entries: shapeEntries });
      }
      if (url === '/admin/v1/plugins/default-chains' && method === 'POST') {
        if (nextUndoError) {
          const err = nextUndoError;
          nextUndoError = null;
          return makeResponse(err.body, err.status);
        }
        const req = body as {
          slot: 'router' | 'shape';
          wasm_registry_id: string;
          position?: 'first' | 'last' | { before: string } | { after: string };
        };
        const created: DefaultPluginChainEntry = {
          id:
            req.slot === 'shape'
              ? `default-s-${Date.now()}`
              : `default-r-${routerEntries.length + 1}`,
          slot: req.slot,
          order: 0,
          wasm_registry_id: req.wasm_registry_id,
          config: {},
          revision: 1,
        };
        if (req.slot === 'router') {
          let nextList = [...routerEntries];
          if (req.position === 'first') {
            created.order = (nextList[0]?.order ?? 1000) - 100;
            nextList.unshift(created);
          } else if (
            req.position &&
            typeof req.position === 'object' &&
            'before' in req.position
          ) {
            const targetId = req.position.before;
            const idx = nextList.findIndex((e) => e.id === targetId);
            if (idx === -1) {
              return makeResponse({ error: 'unknown_before_entry' }, 400);
            }
            created.order = nextList[idx].order - 10;
            nextList.splice(idx, 0, created);
          } else if (
            req.position &&
            typeof req.position === 'object' &&
            'after' in req.position
          ) {
            const targetId = req.position.after;
            const idx = nextList.findIndex((e) => e.id === targetId);
            if (idx === -1) {
              return makeResponse({ error: 'unknown_after_entry' }, 400);
            }
            created.order = nextList[idx].order + 10;
            nextList.splice(idx + 1, 0, created);
          } else {
            created.order = nextList.length * 100;
            nextList = [...nextList, created];
          }
          routerEntries = nextList;
        } else {
          shapeEntries = [created];
        }
        return makeResponse(created, 201);
      }
      if (
        url === '/admin/v1/plugins/default-chains/shape' &&
        method === 'PUT'
      ) {
        if (nextShapeReplaceError) {
          const err = nextShapeReplaceError;
          nextShapeReplaceError = null;
          return makeResponse(err.body, err.status);
        }
        const req = body as {
          expected_entry_id: string | null;
          expected_revision: number | null;
          wasm_registry_id: string | null;
        };
        const current = shapeEntries[0] ?? null;
        if (
          (current?.id ?? null) !== req.expected_entry_id ||
          (current?.revision ?? null) !== req.expected_revision
        ) {
          return makeResponse({ error: 'stale_revision' }, 412);
        }
        if (req.wasm_registry_id === null) {
          shapeEntries = [];
          return makeResponse({ entry: null });
        }
        const created: DefaultPluginChainEntry = {
          id: `default-s-${Date.now()}`,
          slot: 'shape',
          order: 1000,
          wasm_registry_id: req.wasm_registry_id,
          config: {},
          revision: 0,
        };
        shapeEntries = [created];
        return makeResponse({ entry: created });
      }
      if (
        url === '/admin/v1/plugins/default-chains/reorder' &&
        method === 'POST'
      ) {
        if (nextRouterReorderError) {
          const err = nextRouterReorderError;
          nextRouterReorderError = null;
          return makeResponse(err.body, err.status);
        }
        const req = body as {
          entries: Array<{
            id: string;
            order: number;
            expected_revision: number;
          }>;
        };
        routerEntries = req.entries.map((item) => {
          const prev = routerEntries.find((e) => e.id === item.id);
          return {
            id: item.id,
            slot: 'router',
            order: item.order,
            wasm_registry_id: prev?.wasm_registry_id ?? SUB_PREF.id,
            config: prev?.config ?? {},
            revision: item.expected_revision + 1,
          };
        });
        return makeResponse({ entries: routerEntries });
      }
      if (
        url.startsWith('/admin/v1/plugins/default-chain-entries/') &&
        method === 'DELETE'
      ) {
        if (nextRouterDeleteError) {
          const err = nextRouterDeleteError;
          nextRouterDeleteError = null;
          return makeResponse(err.body, err.status);
        }
        const id = url.split('/').pop() ?? '';
        routerEntries = routerEntries.filter((e) => e.id !== id);
        shapeEntries = shapeEntries.filter((e) => e.id !== id);
        return makeResponse(null, 204);
      }
      if (
        url === `/admin/v1/plugins/registry/${SUB_PREF.id}/references` &&
        method === 'GET'
      ) {
        return makeResponse({
          registry: SUB_PREF,
          refcount: 1,
          reference_fingerprint: 'fp-1',
          references: [
            {
              kind: 'default_principal_plugin_chain',
              chain_entry_id: 'default-r1',
              slot: 'router',
              revision: 0,
            },
          ],
        });
      }
      throw new Error(`Unhandled request: ${method} ${url}`);
    });
});

afterEach(() => {
  cleanup();
  onlineManager.setOnline(true);
  fetchSpy.spy?.mockRestore();
  fetchSpy.spy = null;
});

type FetchedCall = (typeof recordedCalls)[number];

function calls(method: string, url: string): FetchedCall[] {
  return recordedCalls.filter(
    (call) => call.method === method && call.url.startsWith(url),
  );
}

const CHAINS = '/admin/v1/plugins/default-chains';
const ENTRIES = '/admin/v1/plugins/default-chain-entries/';

function Providers({ children }: { children: ReactNode }) {
  const [client] = useState(makeClient);
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}

async function renderEditor() {
  const user = createSdkUser();
  render(<DefaultPluginChainsEditor />, { wrapper: Providers });
  await screen.findByRole('radiogroup', { name: 'Shape plugin' });
  return user;
}

/** The filters a new principal gets, first to last. */
function stepNames(): (string | undefined)[] {
  return screen
    .queryAllByRole('button', { name: /^Remove / })
    .map((button) =>
      button.getAttribute('aria-label')?.slice('Remove '.length),
    );
}

/** Presses Undo in the newest toast, as the toaster would show it. */
async function pressUndo(message: string) {
  await waitFor(() => expect(toast.custom).toHaveBeenCalled());
  const show = vi.mocked(toast.custom).mock.lastCall?.[0];
  if (!show) throw new Error('No undo toast');
  const view = render(show('undo'));
  await createSdkUser().click(
    screen.getByRole('button', { name: `Undo: ${message}` }),
  );
  view.unmount();
}

const threeSteps: DefaultPluginChainEntry[] = [
  [SUB_PREF, {}],
  [CACHE_AWARE, { keep_k: 2 }],
  [MULTI_SLOT, {}],
].map(([plugin, config], index) => ({
  id: `default-r${index + 1}`,
  slot: 'router',
  order: (index + 1) * 100,
  wasm_registry_id: (plugin as PluginEntry).id,
  config: config as Record<string, unknown>,
  revision: 0,
}));

test('adds a filter to the end, moves it and removes it', async () => {
  const user = await renderEditor();
  expect(stepNames()).toEqual(['subscription-preference']);

  await user.click(screen.getByRole('button', { name: 'Add a filter' }));
  const menu = await screen.findByRole('dialog', { name: 'Add a filter' });
  expect(
    within(menu)
      .getByRole('button', { name: /subscription-preference/ })
      .hasAttribute('disabled'),
  ).toBe(true);
  expect(calls('POST', CHAINS)).toHaveLength(0);
  await user.click(
    within(menu).getByRole('button', { name: /cache-aware-router/ }),
  );

  await waitFor(() =>
    expect(stepNames()).toEqual([
      'subscription-preference',
      'cache-aware-router',
    ]),
  );
  expect(screen.queryByRole('dialog', { name: 'Add a filter' })).toBeNull();
  expect(calls('POST', CHAINS)[0]?.body).toEqual({
    slot: 'router',
    wasm_registry_id: CACHE_AWARE.id,
    position: 'last',
  });

  await user.click(
    screen.getByRole('button', { name: 'Move cache-aware-router up' }),
  );
  await waitFor(() =>
    expect(stepNames()).toEqual([
      'cache-aware-router',
      'subscription-preference',
    ]),
  );
  expect(calls('POST', `${CHAINS}/reorder`)[0]?.body).toEqual({
    entries: [
      { id: 'default-r-2', order: 100, expected_revision: 1 },
      { id: 'default-r1', order: 200, expected_revision: 0 },
    ],
  });
  // The arrow that was pressed is gone at the top; focus stays on the step.
  expect(document.activeElement).toBe(
    screen.getByRole('button', { name: 'Move cache-aware-router down' }),
  );

  await user.click(
    screen.getByRole('button', { name: 'Remove cache-aware-router' }),
  );
  await waitFor(() => expect(stepNames()).toEqual(['subscription-preference']));
  expect(calls('DELETE', ENTRIES)[0]).toMatchObject({
    url: `${ENTRIES}default-r-2`,
    ifMatch: expect.stringContaining('2'),
  });
});

test('Undo puts a removed filter back in its place with its settings', async () => {
  routerEntries = threeSteps;
  const user = await renderEditor();
  const order = [
    'subscription-preference',
    'cache-aware-router',
    'multi-slot-shaper',
  ];
  expect(stepNames()).toEqual(order);

  await user.click(
    screen.getByRole('button', { name: 'Remove cache-aware-router' }),
  );
  await pressUndo('cache-aware-router removed');

  await waitFor(() => expect(stepNames()).toEqual(order));
  expect(calls('POST', CHAINS).at(-1)?.body).toEqual({
    slot: 'router',
    wasm_registry_id: CACHE_AWARE.id,
    config: { keep_k: 2 },
    position: { before: 'default-r3' },
  });

  // The last filter goes back after its neighbour; a conflict is reported.
  vi.mocked(toast.custom).mockClear();
  await user.click(
    screen.getByRole('button', { name: 'Remove multi-slot-shaper' }),
  );
  await waitFor(() => expect(stepNames()).toHaveLength(2));
  nextUndoError = { status: 400, body: { error: 'unknown_after_entry' } };
  await pressUndo('multi-slot-shaper removed');
  await waitFor(() => expect(toast.error).toHaveBeenCalled());
  expect(calls('POST', CHAINS).at(-1)?.body).toMatchObject({
    position: { after: expect.any(String) },
  });
  expect(stepNames()).toHaveLength(2);
});

test('Undo restores the order after a move', async () => {
  routerEntries = threeSteps;
  const user = await renderEditor();
  await user.click(
    screen.getByRole('button', { name: 'Move subscription-preference down' }),
  );
  await waitFor(() => expect(stepNames()[0]).toBe('cache-aware-router'));

  await pressUndo('subscription-preference is now step 2');

  await waitFor(() =>
    expect(stepNames()).toEqual([
      'subscription-preference',
      'cache-aware-router',
      'multi-slot-shaper',
    ]),
  );
  expect(calls('POST', `${CHAINS}/reorder`).at(-1)?.body).toEqual({
    entries: [
      { id: 'default-r1', order: 100, expected_revision: 1 },
      { id: 'default-r2', order: 200, expected_revision: 1 },
      { id: 'default-r3', order: 300, expected_revision: 1 },
    ],
  });
});

test('chooses and clears the shape in one write, and Undo reverses it', async () => {
  const user = await renderEditor();
  await user.click(screen.getByRole('radio', { name: /multi-slot-shaper/ }));
  await waitFor(() =>
    expect(shapeEntries[0]?.wasm_registry_id).toBe(MULTI_SLOT.id),
  );
  expect(calls('PUT', `${CHAINS}/shape`)[0]?.body).toEqual({
    expected_entry_id: null,
    expected_revision: null,
    wasm_registry_id: MULTI_SLOT.id,
  });
  await waitFor(() =>
    expect(
      screen
        .getByRole('radio', { name: /multi-slot-shaper/ })
        .getAttribute('aria-checked'),
    ).toBe('true'),
  );

  await pressUndo('multi-slot-shaper set as shape');
  await waitFor(() => expect(shapeEntries).toEqual([]));
  expect(calls('DELETE', ENTRIES)).toHaveLength(0);
});

test('a shape changed elsewhere is reloaded before the next choice', async () => {
  const user = await renderEditor();
  const changedElsewhere: DefaultPluginChainEntry = {
    id: 'default-s-concurrent',
    slot: 'shape',
    order: 1000,
    wasm_registry_id: MULTI_SLOT.id,
    config: {},
    revision: 3,
  };
  const reload = Promise.withResolvers<void>();
  shapeGetDeferred = reload;
  nextShapeReplaceError = { status: 412, body: { error: 'stale_revision' } };
  shapeEntries = [changedElsewhere];

  await user.click(screen.getByRole('radio', { name: /multi-slot-shaper/ }));
  await waitFor(() =>
    expect(calls('GET', `${CHAINS}?slot=shape`)).toHaveLength(2),
  );

  // Until the current shape is known, another choice must not be sent.
  const group = screen.getByRole('radiogroup', { name: 'Shape plugin' });
  expect(group.getAttribute('aria-busy')).toBe('true');
  await createSdkUser({ pointerEventsCheck: 0 }).click(
    screen.getByRole('radio', { name: 'None' }),
  );
  expect(calls('PUT', `${CHAINS}/shape`)).toHaveLength(1);

  reload.resolve();
  await waitFor(() => {
    expect(toast.error).toHaveBeenCalledWith(
      'The default shape was not changed',
      expect.anything(),
    );
    expect(group.getAttribute('aria-busy')).toBeNull();
  });

  await user.click(screen.getByRole('radio', { name: 'None' }));
  await waitFor(() => expect(shapeEntries).toEqual([]));
  expect(calls('PUT', `${CHAINS}/shape`).at(-1)?.body).toEqual({
    expected_entry_id: changedElsewhere.id,
    expected_revision: changedElsewhere.revision,
    wasm_registry_id: null,
  });
});

test('a rejected filter change is reported and the current filters load', async () => {
  routerEntries = threeSteps;
  const user = await renderEditor();

  nextRouterReorderError = {
    status: 400,
    body: { error: 'entry_not_in_chain' },
  };
  routerEntries = threeSteps.slice(0, 1);
  await user.click(
    screen.getByRole('button', { name: 'Move cache-aware-router up' }),
  );
  await waitFor(() => expect(stepNames()).toEqual(['subscription-preference']));
  expect(toast.error).toHaveBeenCalledTimes(1);
  expect(toast.error).toHaveBeenCalledWith('Plugin order was not changed', {
    description: undefined,
  });

  nextRouterDeleteError = {
    status: 404,
    body: { error: 'unknown_default_plugin_chain_entry' },
  };
  routerEntries = [];
  await user.click(
    screen.getByRole('button', { name: 'Remove subscription-preference' }),
  );
  await waitFor(() => expect(stepNames()).toEqual([]));
  expect(toast.error).toHaveBeenCalledTimes(2);
  expect(toast.custom).not.toHaveBeenCalled();
});

test('without the permission the defaults are readable but not editable', async () => {
  routerEntries = threeSteps;
  render(
    <AuthSessionProvider
      session={sessionWith(['plugins:read', 'plugin_chains:read'])}
      refreshSession={async () => {}}
    >
      <DefaultPluginChainsEditor />
    </AuthSessionProvider>,
    { wrapper: Providers },
  );
  const remove = await screen.findByRole('button', {
    name: 'Remove subscription-preference',
  });
  const user = createSdkUser({ pointerEventsCheck: 0 });
  await user.click(remove);
  await user.click(
    screen.getByRole('button', { name: 'Move subscription-preference down' }),
  );
  await user.click(screen.getByRole('radio', { name: /multi-slot-shaper/ }));

  expect(screen.queryByRole('button', { name: 'Add a filter' })).toBeNull();
  expect(
    screen.getByText(/You need permission to change plugin chains\./),
  ).toBeDefined();
  expect(recordedCalls.every((call) => call.method === 'GET')).toBe(true);
});

test('a session that cannot read the library still sees the defaults', async () => {
  routerEntries = threeSteps.slice(0, 1);
  render(
    <AuthSessionProvider
      session={sessionWith(['plugin_chains:read'])}
      refreshSession={async () => {}}
    >
      <DefaultPluginChainsEditor />
    </AuthSessionProvider>,
    { wrapper: Providers },
  );
  expect(await screen.findByText(SUB_PREF.id)).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
});

test('an offline load does not claim that there are no defaults', async () => {
  onlineManager.setOnline(false);
  render(
    <>
      <DefaultPluginChainsEditor />
      <DefaultPluginChainsSummary editAction={null} />
    </>,
    { wrapper: Providers },
  );
  expect(
    screen.getByRole('status', { name: 'Loading defaults for new principals' }),
  ).toBeDefined();
  expect(screen.queryByText(/Router filters: none/)).toBeNull();

  act(() => onlineManager.setOnline(true));
  await screen.findByRole('button', { name: 'Remove subscription-preference' });
  expect(screen.getByText(/^Router filters:/).textContent).toBe(
    'Router filters: subscription-preference. Shape: none.',
  );
});
