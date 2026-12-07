import {
  MutationCache,
  onlineManager,
  QueryClient,
  QueryClientProvider,
} from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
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
  toast: Object.assign(vi.fn(), {
    success: vi.fn(),
    error: vi.fn(),
  }),
}));

import { toast } from 'sonner';
import type { DefaultPluginChainEntry, PluginEntry } from '../../lib/queries';
import { useDeletePlugin } from '../../lib/queries';
import {
  DefaultPluginChainsEditor,
  DefaultPluginChainsSummary,
} from './DefaultPluginChainsEditor';
import { PluginDeleteDialog } from './PluginDeleteDialog';
import { PluginDetail } from './PluginDetail';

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
        toast.error(error instanceof Error ? error.message : String(error));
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
let nextShapeGetError: { status: number; body: unknown } | null = null;
let nextRouterGetError: { status: number; body: unknown } | null = null;
let routerGetDeferred: { promise: Promise<void>; resolve: () => void } | null =
  null;
let nextCascadeError: { status: number; body: unknown } | null = null;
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
  nextShapeGetError = null;
  nextRouterGetError = null;
  routerGetDeferred = null;
  nextCascadeError = null;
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
        if (routerGetDeferred) {
          const gate = routerGetDeferred;
          routerGetDeferred = null;
          await gate.promise;
        }
        if (nextRouterGetError) {
          const err = nextRouterGetError;
          nextRouterGetError = null;
          return makeResponse(err.body, err.status);
        }
        return makeResponse({ entries: routerEntries });
      }
      if (
        url === `/admin/v1/plugins/registry/${CACHE_AWARE.id}/references` &&
        method === 'GET'
      ) {
        return makeResponse({
          plugin_id: CACHE_AWARE.id,
          reference_fingerprint: 'fp-cascade',
          references: [
            {
              kind: 'default_principal_plugin_chain',
              chain_entry_id: 'default-r2',
              slot: 'router',
              revision: 0,
            },
          ],
        });
      }
      if (
        url.startsWith('/admin/v1/plugins/registry/') &&
        url.endsWith('?cascade=references') &&
        method === 'DELETE'
      ) {
        if (nextCascadeError) {
          const err = nextCascadeError;
          nextCascadeError = null;
          return makeResponse(err.body, err.status);
        }
        return makeResponse({ references: [] });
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
        if (nextShapeGetError) {
          const err = nextShapeGetError;
          nextShapeGetError = null;
          return makeResponse(err.body, err.status);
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
  fetchSpy.spy?.mockRestore();
  fetchSpy.spy = null;
});

test('renders Router and Shape sections and inserts, reorders, and removes default router entries', async () => {
  const client = makeClient();
  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  await screen.findByText('subscription-preference');
  expect(screen.getByText('Step 1')).toBeTruthy();

  fireEvent.click(screen.getByRole('button', { name: 'Add filter' }));
  const cacheOption = await screen.findByRole('button', {
    name: /cache-aware-router/,
  });
  fireEvent.click(cacheOption);

  await screen.findByText('Step 2');
  const insertCall = recordedCalls.find(
    (c) => c.url === '/admin/v1/plugins/default-chains' && c.method === 'POST',
  );
  expect(insertCall?.body).toEqual({
    slot: 'router',
    wasm_registry_id: CACHE_AWARE.id,
    position: 'last',
  });

  const upButtons = screen.getAllByRole('button', { name: 'Move filter up' });
  const secondUp = upButtons[1];
  expect(secondUp).toBeTruthy();
  if (secondUp) fireEvent.click(secondUp);

  await waitFor(() => {
    const reorderCall = recordedCalls.find(
      (c) => c.url === '/admin/v1/plugins/default-chains/reorder',
    );
    expect(reorderCall).toBeTruthy();
    expect(reorderCall?.body).toEqual({
      entries: [
        { id: 'default-r-2', order: 100, expected_revision: 1 },
        { id: 'default-r1', order: 200, expected_revision: 0 },
      ],
    });
  });

  const removeButtons = screen.getAllByRole('button', {
    name: 'Remove filter',
  });
  const firstRemove = removeButtons[0];
  expect(firstRemove).toBeTruthy();
  if (firstRemove) fireEvent.click(firstRemove);

  await waitFor(() => {
    const deleteCall = recordedCalls.find(
      (c) =>
        c.url.startsWith('/admin/v1/plugins/default-chain-entries/') &&
        c.method === 'DELETE',
    );
    expect(deleteCall).toBeTruthy();
    expect(deleteCall?.ifMatch).not.toBeNull();
  });
});

test('selects, replaces, and clears default shape plugin atomically via PUT', async () => {
  const client = makeClient();
  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  const shapeHeading = await screen.findByRole('heading', { name: 'Shape' });
  const shapeSection = shapeHeading.closest('section');
  expect(shapeSection).toBeTruthy();
  if (!shapeSection) return;

  const multiRadio = await within(shapeSection).findByText('multi-slot-shaper');
  fireEvent.click(multiRadio);

  await waitFor(() => {
    const putCall = recordedCalls.find(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains/shape' &&
        c.method === 'PUT',
    );
    expect(putCall?.body).toEqual({
      expected_entry_id: null,
      expected_revision: null,
      wasm_registry_id: MULTI_SLOT.id,
    });
  });

  await waitFor(() => {
    expect(shapeEntries).toHaveLength(1);
  });

  expect(
    recordedCalls.some(
      (c) =>
        c.url.startsWith('/admin/v1/plugins/default-chain-entries/') &&
        c.method === 'DELETE',
    ),
  ).toBe(false);

  // Simulate concurrent update on server that rejects stale click and invalidates/refetches current state.
  const serverUpdatedEntry: DefaultPluginChainEntry = {
    id: 'default-s-concurrent',
    slot: 'shape',
    order: 1000,
    wasm_registry_id: CACHE_AWARE.id,
    config: {},
    revision: 3,
  };
  let resolveDeferred!: () => void;
  shapeGetDeferred = {
    promise: new Promise<void>((resolve) => {
      resolveDeferred = resolve;
    }),
    resolve: () => resolveDeferred(),
  };
  nextShapeReplaceError = { status: 412, body: { error: 'stale_revision' } };
  shapeEntries = [serverUpdatedEntry];
  const shapeGetCountBefore = recordedCalls.filter(
    (c) =>
      c.url === '/admin/v1/plugins/default-chains?slot=shape' &&
      c.method === 'GET',
  ).length;
  const noneRadio = within(shapeSection).getByText('None');
  fireEvent.click(noneRadio);

  await waitFor(() => {
    const shapeGetCountAfter = recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains?slot=shape' &&
        c.method === 'GET',
    ).length;
    expect(shapeGetCountAfter).toBeGreaterThan(shapeGetCountBefore);
  });
  // While the recovery GET is still in flight, Shape controls stay disabled and ignore clicks.
  const putCountBefore = recordedCalls.filter(
    (c) =>
      c.url === '/admin/v1/plugins/default-chains/shape' && c.method === 'PUT',
  ).length;
  const radioGroup = within(shapeSection).getByRole('radiogroup');
  expect(radioGroup.getAttribute('aria-busy')).toBe('true');
  for (const radio of within(shapeSection).getAllByRole('radio')) {
    expect(radio.hasAttribute('data-disabled')).toBe(true);
  }
  fireEvent.click(noneRadio);
  expect(
    recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains/shape' &&
        c.method === 'PUT',
    ).length,
  ).toBe(putCountBefore);

  resolveDeferred();
  await waitFor(() => {
    expect(toast.error).toHaveBeenCalled();
    expect(radioGroup.getAttribute('aria-busy')).toBeNull();
    for (const radio of within(shapeSection).getAllByRole('radio')) {
      expect(radio.hasAttribute('data-disabled')).toBe(false);
    }
  });
  expect(shapeEntries).toHaveLength(1);

  // Next click uses the refreshed server entry's precondition and clears cleanly without DELETE.
  fireEvent.click(noneRadio);

  await waitFor(() => {
    const putCalls = recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains/shape' &&
        c.method === 'PUT',
    );
    expect(putCalls.at(-1)?.body).toEqual({
      expected_entry_id: serverUpdatedEntry.id,
      expected_revision: serverUpdatedEntry.revision,
      wasm_registry_id: null,
    });
    expect(shapeEntries).toHaveLength(0);
  });
});

test('keeps Shape writes disabled when conflict refresh GET fails until Retry succeeds', async () => {
  shapeEntries = [
    {
      id: 'default-s1',
      slot: 'shape',
      order: 0,
      wasm_registry_id: MULTI_SLOT.id,
      config: {},
      revision: 0,
    },
  ];
  const client = makeClient();
  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  const shapeHeading = await screen.findByRole('heading', { name: 'Shape' });
  const shapeSection = shapeHeading.closest('section');
  expect(shapeSection).toBeTruthy();
  if (!shapeSection) return;
  await within(shapeSection).findAllByText('multi-slot-shaper');

  const serverUpdatedEntry: DefaultPluginChainEntry = {
    id: 'default-s2',
    slot: 'shape',
    order: 0,
    wasm_registry_id: MULTI_SLOT.id,
    config: {},
    revision: 4,
  };
  nextShapeReplaceError = { status: 412, body: { error: 'stale_revision' } };
  nextShapeGetError = { status: 500, body: { error: 'upstream_timeout' } };
  shapeEntries = [serverUpdatedEntry];

  const noneRadio = within(shapeSection).getByText('None');
  fireEvent.click(noneRadio);

  await within(shapeSection).findByText(
    'Could not refresh default shape plugin',
  );
  const retryButton = within(shapeSection).getByRole('button', {
    name: 'Retry',
  });

  const putCountWhileBlocked = recordedCalls.filter(
    (c) =>
      c.url === '/admin/v1/plugins/default-chains/shape' && c.method === 'PUT',
  ).length;
  for (const radio of within(shapeSection).getAllByRole('radio')) {
    expect(radio.hasAttribute('data-disabled')).toBe(true);
  }
  fireEvent.click(noneRadio);
  expect(
    recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains/shape' &&
        c.method === 'PUT',
    ).length,
  ).toBe(putCountWhileBlocked);

  fireEvent.click(retryButton);
  await waitFor(() => {
    expect(
      within(shapeSection).queryByText(
        'Could not refresh default shape plugin',
      ),
    ).toBeNull();
    for (const radio of within(shapeSection).getAllByRole('radio')) {
      expect(radio.hasAttribute('data-disabled')).toBe(false);
    }
  });

  fireEvent.click(noneRadio);
  await waitFor(() => {
    const putCalls = recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains/shape' &&
        c.method === 'PUT',
    );
    expect(putCalls.at(-1)?.body).toEqual({
      expected_entry_id: serverUpdatedEntry.id,
      expected_revision: serverUpdatedEntry.revision,
      wasm_registry_id: null,
    });
    expect(shapeEntries).toHaveLength(0);
  });
});

function clickLatestToastUndo() {
  const calls = vi.mocked(toast.success).mock.calls;
  const lastCall = calls.at(-1);
  const action = lastCall?.[1]?.action;
  if (!action || typeof action !== 'object' || !('onClick' in action)) {
    throw new Error('Expected toast.success action with onClick handler');
  }
  const { onClick } = action;
  const undoRender = render(
    <button type="button" onClick={(e) => onClick(e)}>
      Invoke Undo
    </button>,
  );
  fireEvent.click(undoRender.getByRole('button', { name: 'Invoke Undo' }));
  undoRender.unmount();
}

test('restores removed router filter at original neighbor position on Undo and reports conflict', async () => {
  routerEntries = [
    {
      id: 'default-r1',
      slot: 'router',
      order: 100,
      wasm_registry_id: SUB_PREF.id,
      config: {},
      revision: 0,
    },
    {
      id: 'default-r2',
      slot: 'router',
      order: 200,
      wasm_registry_id: CACHE_AWARE.id,
      config: {},
      revision: 0,
    },
    {
      id: 'default-r3',
      slot: 'router',
      order: 300,
      wasm_registry_id: MULTI_SLOT.id,
      config: {},
      revision: 0,
    },
  ];
  const client = makeClient();
  const { unmount } = render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  await screen.findByText('subscription-preference');
  const removeButtons = screen.getAllByRole('button', {
    name: 'Remove filter',
  });
  // Remove the first entry (`subscription-preference`).
  const firstBtn = removeButtons[0];
  expect(firstBtn).toBeTruthy();
  if (firstBtn) fireEvent.click(firstBtn);

  await waitFor(() => {
    expect(vi.mocked(toast.success).mock.calls.length).toBeGreaterThan(0);
  });
  clickLatestToastUndo();

  await waitFor(() => {
    const restoreCall = recordedCalls.find(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains' && c.method === 'POST',
    );
    expect(restoreCall?.body).toEqual({
      slot: 'router',
      wasm_registry_id: SUB_PREF.id,
      config: {},
      position: { before: 'default-r2' },
    });
  });

  await waitFor(() => {
    expect(routerEntries.map((e) => e.wasm_registry_id)).toEqual([
      SUB_PREF.id,
      CACHE_AWARE.id,
      MULTI_SLOT.id,
    ]);
  });

  // Remove the last entry and simulate concurrent conflict when Undo runs.
  const latestRemoves = screen.getAllByRole('button', {
    name: 'Remove filter',
  });
  const lastBtn = latestRemoves[2];
  expect(lastBtn).toBeTruthy();
  const prevUndoCount = vi.mocked(toast.success).mock.calls.length;
  if (lastBtn) fireEvent.click(lastBtn);

  await waitFor(() => {
    expect(vi.mocked(toast.success).mock.calls.length).toBeGreaterThan(
      prevUndoCount,
    );
  });
  nextUndoError = { status: 400, body: { error: 'unknown_after_entry' } };
  // Simulate switching tabs away from Default chains before invoking the global Undo toast.
  unmount();
  clickLatestToastUndo();

  await waitFor(() => {
    expect(toast.error).toHaveBeenCalledTimes(1);
    expect(vi.mocked(toast.error).mock.calls[0]?.[0]).toContain(
      'Could not restore',
    );
  });
});

test('renders DefaultPluginChainsSummary and PluginDetail default template reference', async () => {
  const client = makeClient();
  shapeEntries = [
    {
      id: 'default-s1',
      slot: 'shape',
      order: 0,
      wasm_registry_id: MULTI_SLOT.id,
      config: {},
      revision: 0,
    },
  ];

  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsSummary
        editAction={<a href="/plugins?tab=defaults">Edit defaults</a>}
      />
      <PluginDetail plugin={SUB_PREF} onBack={() => {}} />
    </QueryClientProvider>,
  );

  await screen.findByText('multi-slot-shaper');
  expect(screen.getAllByText('subscription-preference').length).toBeGreaterThan(
    0,
  );

  const templateLink = await screen.findByRole('link', {
    name: 'New principal defaults',
  });
  expect(templateLink.getAttribute('href')).toBe('/plugins?tab=defaults');
});

test('surfaces global errors on Router write failure and refreshes on concurrent removal', async () => {
  routerEntries = [
    {
      id: 'default-r1',
      slot: 'router',
      order: 100,
      wasm_registry_id: SUB_PREF.id,
      config: {},
      revision: 0,
    },
    {
      id: 'default-r2',
      slot: 'router',
      order: 200,
      wasm_registry_id: CACHE_AWARE.id,
      config: {},
      revision: 0,
    },
  ];
  const client = makeClient();
  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  await screen.findByText('cache-aware-router');

  // Reorder rejected with 400 entry_not_in_chain: surfaces toast.error AND refetches router list.
  const getsBeforeReorder = recordedCalls.filter(
    (c) =>
      c.url === '/admin/v1/plugins/default-chains?slot=router' &&
      c.method === 'GET',
  ).length;
  nextRouterReorderError = {
    status: 400,
    body: { error: 'entry_not_in_chain' },
  };
  routerEntries = routerEntries.slice(0, 1);

  const upButtons = screen.getAllByRole('button', { name: 'Move filter up' });
  const secondUp = upButtons[1];
  expect(secondUp).toBeTruthy();
  if (secondUp) fireEvent.click(secondUp);

  await waitFor(() => {
    expect(toast.error).toHaveBeenCalled();
    const getsAfterReorder = recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains?slot=router' &&
        c.method === 'GET',
    ).length;
    expect(getsAfterReorder).toBeGreaterThan(getsBeforeReorder);
  });
  await waitFor(() => {
    expect(screen.queryByText('cache-aware-router')).toBeNull();
  });

  // Delete rejected with 404 unknown_default_plugin_chain_entry: surfaces toast.error AND refetches.
  const getsBeforeDelete = recordedCalls.filter(
    (c) =>
      c.url === '/admin/v1/plugins/default-chains?slot=router' &&
      c.method === 'GET',
  ).length;
  nextRouterDeleteError = {
    status: 404,
    body: { error: 'unknown_default_plugin_chain_entry' },
  };
  routerEntries = [];

  const removeBtn = screen.getByRole('button', { name: 'Remove filter' });
  fireEvent.click(removeBtn);

  await waitFor(() => {
    expect(vi.mocked(toast.error).mock.calls.length).toBeGreaterThanOrEqual(2);
    const getsAfterDelete = recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains?slot=router' &&
        c.method === 'GET',
    ).length;
    expect(getsAfterDelete).toBeGreaterThan(getsBeforeDelete);
  });
  await waitFor(() => {
    expect(screen.queryByText('subscription-preference')).toBeNull();
  });
});

test('refreshes default chains and keeps error toast on 500 audit_write_failed', async () => {
  shapeEntries = [
    {
      id: 'default-s1',
      slot: 'shape',
      order: 0,
      wasm_registry_id: MULTI_SLOT.id,
      config: {},
      revision: 0,
    },
  ];
  const client = makeClient();
  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  const shapeHeading = await screen.findByRole('heading', { name: 'Shape' });
  const shapeSection = shapeHeading.closest('section');
  expect(shapeSection).toBeTruthy();
  if (!shapeSection) return;
  await within(shapeSection).findAllByText('multi-slot-shaper');

  // Committed shape clear returns 500 audit_write_failed: keep error toast and refresh GET.
  const shapeGetsBefore = recordedCalls.filter(
    (c) =>
      c.url === '/admin/v1/plugins/default-chains?slot=shape' &&
      c.method === 'GET',
  ).length;
  nextShapeReplaceError = {
    status: 500,
    body: { error: 'audit_write_failed' },
  };
  shapeEntries = [];

  fireEvent.click(within(shapeSection).getByText('None'));

  await waitFor(() => {
    expect(toast.error).toHaveBeenCalledTimes(1);
    const shapeGetsAfter = recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains?slot=shape' &&
        c.method === 'GET',
    ).length;
    expect(shapeGetsAfter).toBeGreaterThan(shapeGetsBefore);
  });
  await waitFor(() => {
    expect(within(shapeSection).getByText('Active default:')).toBeTruthy();
    expect(
      within(shapeSection)
        .getAllByRole('radio')[0]
        ?.getAttribute('aria-checked'),
    ).toBe('true');
  });

  // Committed Router delete returning 500 audit_write_failed keeps global error toast and refetches.
  const routerGetsBefore = recordedCalls.filter(
    (c) =>
      c.url === '/admin/v1/plugins/default-chains?slot=router' &&
      c.method === 'GET',
  ).length;
  nextRouterDeleteError = {
    status: 500,
    body: { error: 'audit_write_failed' },
  };
  routerEntries = [];

  fireEvent.click(screen.getByRole('button', { name: 'Remove filter' }));

  await waitFor(() => {
    expect(toast.error).toHaveBeenCalledTimes(2);
    const routerGetsAfter = recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains?slot=router' &&
        c.method === 'GET',
    ).length;
    expect(routerGetsAfter).toBeGreaterThan(routerGetsBefore);
  });
});

test('keeps Router writes disabled across remount after failed refresh and refreshes default chains on cascade audit error', async () => {
  const client = makeClient();
  const { unmount } = render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  await screen.findByText('subscription-preference');

  // Reorder fails post-commit with 500 audit_metadata_read_failed, AND recovery GET fails.
  routerEntries = [
    {
      id: 'default-r1',
      slot: 'router',
      order: 100,
      wasm_registry_id: SUB_PREF.id,
      config: {},
      revision: 1,
    },
    {
      id: 'default-r2',
      slot: 'router',
      order: 200,
      wasm_registry_id: CACHE_AWARE.id,
      config: {},
      revision: 0,
    },
  ];
  nextRouterDeleteError = {
    status: 500,
    body: { error: 'audit_metadata_read_failed' },
  };
  nextRouterGetError = { status: 500, body: { error: 'upstream_timeout' } };

  fireEvent.click(screen.getByRole('button', { name: 'Remove filter' }));

  await screen.findByText('Could not refresh default router chain');
  expect(
    screen
      .getByRole('button', { name: /add filter/i })
      .hasAttribute('disabled'),
  ).toBe(true);

  // Remounting preserves the blocked state because chain.isError is stored in query state
  // (keep refetchOnMount failing once to verify the banner & Retry survive tab switches).
  nextRouterGetError = { status: 500, body: { error: 'upstream_timeout' } };
  unmount();
  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  await screen.findByText('Could not refresh default router chain');
  const retryButton = await screen.findByRole('button', { name: 'Retry' });
  expect(
    screen
      .getByRole('button', { name: /add filter/i })
      .hasAttribute('disabled'),
  ).toBe(true);

  // Retry succeeds and clears the blocked banner.
  fireEvent.click(retryButton);
  await waitFor(() => {
    expect(
      screen.queryByText('Could not refresh default router chain'),
    ).toBeNull();
    expect(
      screen
        .getByRole('button', { name: /add filter/i })
        .hasAttribute('disabled'),
    ).toBe(false);
  });
  await screen.findByText('cache-aware-router');

  // Cascade registry delete returning 500 audit_write_failed keeps toast error and refreshes default chains.
  const getsBeforeCascade = recordedCalls.filter(
    (c) =>
      c.url === '/admin/v1/plugins/default-chains?slot=router' &&
      c.method === 'GET',
  ).length;
  nextCascadeError = { status: 500, body: { error: 'audit_write_failed' } };
  routerEntries = routerEntries.filter(
    (e) => e.wasm_registry_id !== CACHE_AWARE.id,
  );

  function CascadeProbe() {
    const delPlugin = useDeletePlugin();
    return (
      <button
        type="button"
        onClick={() =>
          void delPlugin
            .mutateAsync({
              id: CACHE_AWARE.id,
              revision: 1,
              cascade: true,
              referenceFingerprint: 'fp-1',
            })
            .catch(() => {})
        }
      >
        Trigger cascade delete
      </button>
    );
  }
  render(
    <QueryClientProvider client={client}>
      <CascadeProbe />
    </QueryClientProvider>,
  );

  fireEvent.click(
    screen.getByRole('button', { name: 'Trigger cascade delete' }),
  );

  await waitFor(() => {
    const getsAfterCascade = recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains?slot=router' &&
        c.method === 'GET',
    ).length;
    expect(getsAfterCascade).toBeGreaterThan(getsBeforeCascade);
    expect(screen.queryByText('cache-aware-router')).toBeNull();
  });
});

test('keeps Router writes blocked across unmount and remount while recovery GET is pending after audit_write_failed', async () => {
  const client = makeClient();
  const { unmount } = render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  await screen.findByText('subscription-preference');

  let resolveDeferred!: () => void;
  routerGetDeferred = {
    promise: new Promise<void>((resolve) => {
      resolveDeferred = resolve;
    }),
    resolve: () => resolveDeferred(),
  };
  nextUndoError = { status: 500, body: { error: 'audit_write_failed' } };
  routerEntries = [
    ...routerEntries,
    {
      id: 'default-r2',
      slot: 'router',
      order: 100,
      wasm_registry_id: CACHE_AWARE.id,
      config: {},
      revision: 0,
    },
  ];

  fireEvent.click(screen.getByRole('button', { name: /add filter/i }));
  fireEvent.click(await screen.findByText('cache-aware-router'));

  await waitFor(() => {
    expect(
      recordedCalls.some(
        (c) =>
          c.url === '/admin/v1/plugins/default-chains?slot=router' &&
          c.method === 'GET',
      ),
    ).toBe(true);
    expect(toast.error).toHaveBeenCalled();
  });

  // Switch away and back while the recovery GET is still in flight.
  unmount();
  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  const addButtonAfterRemount = await screen.findByRole('button', {
    name: /add filter/i,
  });
  expect(addButtonAfterRemount.hasAttribute('disabled')).toBe(true);

  resolveDeferred();

  await screen.findByText('cache-aware-router');
  await waitFor(() => {
    expect(
      screen
        .getByRole('button', { name: /add filter/i })
        .hasAttribute('disabled'),
    ).toBe(false);
  });
});

test('closes PluginDeleteDialog after committed cascade audit error and stays open on 409 references_changed', async () => {
  const onClose = vi.fn();
  const onDeleted = vi.fn();
  const client = makeClient();
  render(
    <QueryClientProvider client={client}>
      <PluginDeleteDialog
        pendingDelete={{
          id: CACHE_AWARE.id,
          revision: 1,
          name: CACHE_AWARE.name,
          refcount: 1,
        }}
        onClose={onClose}
        onDeleted={onDeleted}
      />
    </QueryClientProvider>,
  );

  const confirmBtn = await screen.findByRole('button', {
    name: 'Delete and remove uses',
  });
  await waitFor(() => {
    expect(confirmBtn.hasAttribute('disabled')).toBe(false);
  });

  // Non-committed conflict keeps dialog open.
  nextCascadeError = { status: 409, body: { error: 'references_changed' } };
  fireEvent.click(confirmBtn);
  await waitFor(() => {
    expect(toast.error).toHaveBeenCalledTimes(1);
  });
  expect(onClose).not.toHaveBeenCalled();
  expect(onDeleted).not.toHaveBeenCalled();

  // Committed 500 audit_write_failed closes the dialog while preserving the error toast.
  nextCascadeError = { status: 500, body: { error: 'audit_write_failed' } };
  fireEvent.click(confirmBtn);
  await waitFor(() => {
    expect(toast.error).toHaveBeenCalledTimes(2);
    expect(onDeleted).toHaveBeenCalledTimes(1);
  });
});

test('keeps Router and Shape writes blocked while recovery refresh is paused offline and re-enables online', async () => {
  const client = makeClient();
  const { unmount } = render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  await screen.findByText('subscription-preference');

  try {
    // Unmount and invalidate while offline before returning to the editor:
    // TanStack Query pauses recovery GETs (`fetchStatus === 'paused'`) and retains stale data.
    unmount();
    onlineManager.setOnline(false);
    routerEntries = [
      ...routerEntries,
      {
        id: 'default-r2',
        slot: 'router',
        order: 100,
        wasm_registry_id: CACHE_AWARE.id,
        config: {},
        revision: 0,
      },
    ];
    shapeEntries = [
      {
        id: 'default-s1',
        slot: 'shape',
        order: 0,
        wasm_registry_id: MULTI_SLOT.id,
        config: {},
        revision: 0,
      },
    ];
    await client.invalidateQueries({ queryKey: ['default-plugin-chain'] });

    render(
      <QueryClientProvider client={client}>
        <DefaultPluginChainsEditor />
      </QueryClientProvider>,
    );

    await screen.findByText(
      'Waiting for connection to refresh default chain...',
    );
    expect(
      screen
        .getByRole('button', { name: /add filter/i })
        .hasAttribute('disabled'),
    ).toBe(true);
    const remountedShapeHeading = await screen.findByRole('heading', {
      name: 'Shape',
    });
    const remountedShapeSection = remountedShapeHeading.closest('section');
    expect(remountedShapeSection).toBeTruthy();
    if (remountedShapeSection) {
      for (const radio of within(remountedShapeSection).getAllByRole('radio')) {
        expect(radio.hasAttribute('data-disabled')).toBe(true);
      }
    }

    // Reconnecting completes paused refreshes and unlocks controls with server state.
    onlineManager.setOnline(true);
    await screen.findByText('cache-aware-router');
    await waitFor(() => {
      expect(
        screen
          .getByRole('button', { name: /add filter/i })
          .hasAttribute('disabled'),
      ).toBe(false);
    });
    if (remountedShapeSection) {
      await waitFor(() => {
        for (const radio of within(remountedShapeSection).getAllByRole(
          'radio',
        )) {
          expect(radio.hasAttribute('data-disabled')).toBe(false);
        }
      });
    }
  } finally {
    onlineManager.setOnline(true);
  }
});

test('prevents Router Undo from duplicating a custom filter that was already re-added', async () => {
  routerEntries = [
    {
      id: 'default-r1',
      slot: 'router',
      order: 100,
      wasm_registry_id: SUB_PREF.id,
      config: {},
      revision: 0,
    },
    {
      id: 'default-r2',
      slot: 'router',
      order: 200,
      wasm_registry_id: CACHE_AWARE.id,
      config: {},
      revision: 0,
    },
  ];
  const client = makeClient();
  render(
    <QueryClientProvider client={client}>
      <DefaultPluginChainsEditor />
    </QueryClientProvider>,
  );

  await screen.findByText('cache-aware-router');

  const removeButtons = screen.getAllByRole('button', {
    name: 'Remove filter',
  });
  const secondRemove = removeButtons[1];
  expect(secondRemove).toBeTruthy();
  if (secondRemove) fireEvent.click(secondRemove);

  await waitFor(() => {
    expect(toast.success).toHaveBeenCalledTimes(1);
    expect(screen.queryByText('cache-aware-router')).toBeNull();
  });

  // Re-add cache-aware-router through the picker while the earlier Undo toast stays active.
  fireEvent.click(screen.getByRole('button', { name: /add filter/i }));
  fireEvent.click(await screen.findByText('cache-aware-router'));
  await waitFor(() => {
    expect(toast.success).toHaveBeenCalledTimes(2);
  });

  const postsBeforeUndo = recordedCalls.filter(
    (c) => c.url === '/admin/v1/plugins/default-chains' && c.method === 'POST',
  ).length;

  // Clicking the first (stale) Undo toast must not post a duplicate filter.
  const firstUndoAction = vi.mocked(toast.success).mock.calls[0]?.[1]?.action;
  if (
    !firstUndoAction ||
    typeof firstUndoAction !== 'object' ||
    !('onClick' in firstUndoAction)
  ) {
    throw new Error('Expected first Undo action');
  }
  const undoBtn = render(
    <button type="button" onClick={(e) => firstUndoAction.onClick(e)}>
      Invoke Stale Undo
    </button>,
  );
  fireEvent.click(undoBtn.getByRole('button', { name: 'Invoke Stale Undo' }));
  undoBtn.unmount();

  expect(toast.error).toHaveBeenCalledWith(
    'cache-aware-router is already in the default router chain',
  );
  expect(
    recordedCalls.filter(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains' && c.method === 'POST',
    ).length,
  ).toBe(postsBeforeUndo);
});
