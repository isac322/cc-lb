import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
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

import type { DefaultPluginChainEntry, PluginEntry } from '../../lib/queries';
import {
  DefaultPluginChainsEditor,
  DefaultPluginChainsSummary,
} from './DefaultPluginChainsEditor';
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
  });
}

let routerEntries: DefaultPluginChainEntry[] = [];
let shapeEntries: DefaultPluginChainEntry[] = [];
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
        return makeResponse({ entries: shapeEntries });
      }
      if (url === '/admin/v1/plugins/default-chains' && method === 'POST') {
        const req = body as {
          slot: 'router' | 'shape';
          wasm_registry_id: string;
        };
        const created: DefaultPluginChainEntry = {
          id:
            req.slot === 'shape'
              ? `default-s-${Date.now()}`
              : `default-r-${routerEntries.length + 1}`,
          slot: req.slot,
          order: req.slot === 'router' ? routerEntries.length * 100 : 0,
          wasm_registry_id: req.wasm_registry_id,
          config: {},
          revision: 1,
        };
        if (req.slot === 'router') {
          routerEntries = [...routerEntries, created];
        } else {
          shapeEntries = [created];
        }
        return makeResponse(created, 201);
      }
      if (
        url === '/admin/v1/plugins/default-chains/reorder' &&
        method === 'POST'
      ) {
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

test('selects and clears default shape plugin', async () => {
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
    const insertShapeCall = recordedCalls.find(
      (c) =>
        c.url === '/admin/v1/plugins/default-chains' &&
        c.method === 'POST' &&
        (c.body as { slot?: string })?.slot === 'shape',
    );
    expect(insertShapeCall?.body).toEqual({
      slot: 'shape',
      wasm_registry_id: MULTI_SLOT.id,
      position: 'last',
    });
  });

  await waitFor(() => {
    expect(shapeEntries).toHaveLength(1);
  });

  const noneRadio = within(shapeSection).getByText('None');
  fireEvent.click(noneRadio);

  await waitFor(() => {
    const deleteShapeCall = recordedCalls.find(
      (c) =>
        c.url.startsWith('/admin/v1/plugins/default-chain-entries/') &&
        c.method === 'DELETE',
    );
    expect(deleteShapeCall).toBeTruthy();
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
