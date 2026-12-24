import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import type { Locator } from '@playwright/test';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

type PluginChainEntry = {
  id: string;
  principal_id: string;
  slot: 'router' | 'shape';
  wasm_registry_id: string;
  order: number;
  config: Record<string, unknown>;
  revision: number;
};

type PluginRegistryItem = {
  id: string;
  sha256_hex: string;
  name: string;
  original_filename: string;
  size_bytes: number;
  refcount: number;
  revision: number;
  uploaded_at_unix_secs: number;
  supported_slots: Array<'router' | 'shape'>;
  hook_metadata: Record<string, unknown>;
  metadata: {
    purpose: string;
    keeps: string;
    drops: string;
    empty_behavior: string;
    examples: string[];
  };
};

function parseIfMatchRevision(header: string | undefined): number | null {
  if (!header) return null;
  const trimmed = header.trim();
  const inner =
    trimmed.startsWith('W/"') && trimmed.endsWith('"')
      ? trimmed.slice(3, -1)
      : trimmed.startsWith('"') && trimmed.endsWith('"')
        ? trimmed.slice(1, -1)
        : trimmed;
  if (!/^\d+$/.test(inner)) return null;
  return Number.parseInt(inner, 10);
}

async function installRouterPipelineFixtures(
  page: Page,
  options?: { adminTerminalStrategy?: 'first-pick' | 'random' },
) {
  const plugins: PluginRegistryItem[] = [
    {
      id: 'subscription-preference',
      sha256_hex: '1'.repeat(64),
      name: 'subscription-preference',
      original_filename: 'subscription-preference.wasm',
      size_bytes: 2048,
      refcount: 2,
      revision: 1,
      uploaded_at_unix_secs: 1_718_380_800,
      supported_slots: ['router'],
      hook_metadata: { router: { wire_version: 1 } },
      metadata: {
        purpose: 'Prefer subscription upstreams before falling back to API keys.',
        keeps: 'Subscription upstreams with remaining quota.',
        drops: 'None unless all subscription upstreams are excluded.',
        empty_behavior: 'Passes all candidate upstreams through unchanged.',
        examples: ['Prefer OAuth pool before metered keys'],
      },
    },
    {
      id: 'canary-router',
      sha256_hex: '2'.repeat(64),
      name: 'canary-router',
      original_filename: 'canary-router.wasm',
      size_bytes: 2048,
      refcount: 1,
      revision: 1,
      uploaded_at_unix_secs: 1_718_380_800,
      supported_slots: ['router'],
      hook_metadata: { router: { wire_version: 1 } },
      metadata: {
        purpose: 'Route canary requests to designated staging upstreams.',
        keeps: 'Upstreams matching the canary header.',
        drops: 'Non-canary upstreams when canary header is set.',
        empty_behavior: 'Falls back to default candidate pool.',
        examples: ['Send canary cohort to test upstream'],
      },
    },
    {
      id: 'cost-router',
      sha256_hex: '3'.repeat(64),
      name: 'cost-router',
      original_filename: 'cost-router.wasm',
      size_bytes: 2048,
      refcount: 1,
      revision: 1,
      uploaded_at_unix_secs: 1_718_380_800,
      supported_slots: ['router'],
      hook_metadata: { router: { wire_version: 1 } },
      metadata: {
        purpose: 'Prefer lower-cost upstreams when quota permits.',
        keeps: 'Upstreams below the configured cost ceiling.',
        drops: 'Upstreams exceeding the cost ceiling.',
        empty_behavior: 'Passes all candidate upstreams through unchanged.',
        examples: ['Cap per-request cost'],
      },
    },
  ];

  const principals = [
    {
      id: 'principal-admin',
      name: 'admin',
      kind: 'human' as const,
      enabled: true,
      allowed_models: [],
      allowed_upstreams: [],
      default_limits: [],
      revision: 1,
      metadata: {},
    },
    {
      id: 'principal-engineering-shared',
      name: 'engineering-shared',
      kind: 'service' as const,
      enabled: true,
      allowed_models: [],
      allowed_upstreams: [],
      default_limits: [],
      revision: 1,
      metadata: {},
    },
  ];

  const chains = new Map<string, PluginChainEntry[]>([
    [
      'principal-admin',
      [
        {
          id: 'entry-admin-1',
          principal_id: 'principal-admin',
          slot: 'router',
          wasm_registry_id: 'subscription-preference',
          order: 0,
          config: {},
          revision: 1,
        },
      ],
    ],
    [
      'principal-engineering-shared',
      [
        {
          id: 'entry-eng-1',
          principal_id: 'principal-engineering-shared',
          slot: 'router',
          wasm_registry_id: 'subscription-preference',
          order: 0,
          config: {},
          revision: 1,
        },
        {
          id: 'entry-eng-2',
          principal_id: 'principal-engineering-shared',
          slot: 'router',
          wasm_registry_id: 'cost-router',
          order: 1,
          config: {},
          revision: 2,
        },
      ],
    ],
  ]);

  const terminalStrategies = new Map<
    string,
    { strategy: 'first-pick' | 'random'; revision: number }
  >([
    [
      'principal-admin',
      { strategy: options?.adminTerminalStrategy ?? 'first-pick', revision: 1 },
    ],
    ['principal-engineering-shared', { strategy: 'first-pick', revision: 1 }],
  ]);

  let nextEntrySeq = 10;

  await page.addInitScript(() => {
    window.localStorage.setItem('cc-lb-admin-token', 'mock-token');
  });

  await page.route('**/admin/**', async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const { pathname } = url;
    const method = request.method();

    const json = (status: number, body: unknown) =>
      route.fulfill({
        status,
        contentType: 'application/json',
        body: JSON.stringify(body),
      });

    if (method === 'GET' && pathname === '/admin/health') {
      return json(200, {
        status: 'ok',
        version: 'test',
        git_sha: 'test',
        uptime_secs: 1,
      });
    }
    if (method === 'GET' && pathname === '/admin/v1/auth/session') {
      return json(200, {
        authority: 'e2e',
        subject: 'e2e-operator',
        kind: 'human',
        provider_id: 'static',
        email: null,
        display_name: 'E2E Operator',
        expires_at_unix_secs: null,
        auth_mode: 'static_token',
        ...ENROLLED_SESSION_POLICY,
      });
    }
    if (method === 'GET' && pathname === '/admin/v1/principals') {
      return json(200, { principals });
    }
    if (method === 'GET' && pathname === '/admin/v1/upstreams') {
      return json(200, { upstreams: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/upstreams/limit-resets') {
      return json(200, { upstreams: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/plugins/registry') {
      return json(200, { entries: plugins });
    }
    if (method === 'GET' && pathname === '/admin/v1/dashboard/usage') {
      return json(200, {
        range: url.searchParams.get('range') ?? '7d',
        step: url.searchParams.get('step') ?? 'hour',
        group_by: url.searchParams.get('group_by') ?? 'principal',
        window_start_unix_secs: 1_799_395_200,
        window_end_unix_secs: 1_800_000_000,
        observed: true,
        series: [],
      });
    }
    if (method === 'GET' && pathname === '/admin/v1/events/recent') {
      return json(200, { events: [], observed: true, count: 0, limit: 500 });
    }

    const chainMatch = pathname.match(
      /^\/admin\/v1\/principals\/([^/]+)\/plugin-chain$/,
    );
    if (chainMatch) {
      const pid = chainMatch[1];
      if (method === 'GET') {
        const slot = url.searchParams.get('slot');
        const entries = (chains.get(pid) ?? []).filter(
          (entry) => !slot || entry.slot === slot,
        );
        return json(200, { entries });
      }
      if (method === 'POST') {
        const body = request.postDataJSON() as {
          slot: 'router' | 'shape';
          wasm_registry_id: string;
          order?: number;
          config?: Record<string, unknown>;
        };
        const current = [...(chains.get(pid) ?? [])];
        const created: PluginChainEntry = {
          id: `entry-created-${++nextEntrySeq}`,
          principal_id: pid,
          slot: body.slot,
          wasm_registry_id: body.wasm_registry_id,
          order: body.order ?? current.length,
          config: body.config ?? {},
          revision: 1,
        };
        current.push(created);
        chains.set(pid, current);
        return json(200, created);
      }
    }

    const reorderMatch = pathname.match(
      /^\/admin\/v1\/principals\/([^/]+)\/plugin-chain\/reorder$/,
    );
    if (method === 'POST' && reorderMatch) {
      const pid = reorderMatch[1];
      const body = request.postDataJSON() as {
        entries: Array<{ id: string; order: number; expected_revision: number }>;
      };
      const current = [...(chains.get(pid) ?? [])];
      const byId = new Map(current.map((entry) => [entry.id, entry]));
      const updated = current.map((entry) => {
        const spec = body.entries.find((item) => item.id === entry.id);
        return spec
          ? { ...entry, order: spec.order, revision: entry.revision + 1 }
          : entry;
      });
      updated.sort((a, b) => a.order - b.order);
      chains.set(pid, updated);
      return json(200, {
        entries: updated.filter((entry) => byId.has(entry.id)),
      });
    }

    const entryMatch = pathname.match(
      /^\/admin\/v1\/plugin-chain-entries\/([^/]+)$/,
    );
    if (method === 'DELETE' && entryMatch) {
      const entryId = entryMatch[1];
      for (const [pid, entries] of chains.entries()) {
        if (entries.some((entry) => entry.id === entryId)) {
          chains.set(
            pid,
            entries
              .filter((entry) => entry.id !== entryId)
              .map((entry, idx) => ({ ...entry, order: idx })),
          );
          return json(200, { deleted: true });
        }
      }
    }

    const terminalMatch = pathname.match(
      /^\/admin\/v1\/principals\/([^/]+)\/router-terminal$/,
    );
    if (terminalMatch) {
      const pid = terminalMatch[1];
      const current = terminalStrategies.get(pid) ?? {
        strategy: 'first-pick' as const,
        revision: 1,
      };
      if (method === 'GET') {
        return route.fulfill({
          status: 200,
          contentType: 'application/json',
          headers: { etag: `W/"${current.revision}"` },
          body: JSON.stringify(current),
        });
      }
      if (method === 'PUT') {
        const expectedRevision = parseIfMatchRevision(
          request.headers()['if-match'],
        );
        if (expectedRevision === null) {
          return json(428, { error: 'if_match_required' });
        }
        if (expectedRevision !== current.revision) {
          return json(409, {
            error: 'stale_revision',
            current_revision: current.revision,
          });
        }
        let rawBody: unknown;
        try {
          rawBody = request.postDataJSON();
        } catch {
          return json(400, { error: 'invalid_json' });
        }
        if (
          typeof rawBody !== 'object' ||
          rawBody === null ||
          Array.isArray(rawBody) ||
          typeof (rawBody as { strategy?: unknown }).strategy !== 'string'
        ) {
          return json(422, { error: 'missing_strategy' });
        }
        const strategy = (rawBody as { strategy: string }).strategy;
        if (strategy !== 'first-pick' && strategy !== 'random') {
          return json(400, {
            error: 'invalid_router_terminal_strategy',
            allowed: ['first-pick', 'random'],
          });
        }
        const updated = {
          strategy,
          revision: current.revision + 1,
        } as const;
        terminalStrategies.set(pid, updated);
        return route.fulfill({
          status: 200,
          contentType: 'application/json',
          headers: { etag: `W/"${updated.revision}"` },
          body: JSON.stringify(updated),
        });
      }
    }

    if (method === 'GET' && pathname === '/admin/v1/federation/issuers') {
      return json(200, { issuers: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/federation/rules') {
      return json(200, { rules: [] });
    }
    if (method === 'GET' && pathname === '/admin/v1/federation/identities') {
      return json(200, { identities: [] });
    }
    if (
      method === 'GET' &&
      /^\/admin\/v1\/principals\/[^/]+\/keys$/.test(pathname)
    ) {
      return json(200, { keys: [] });
    }
    if (
      method === 'GET' &&
      /^\/admin\/v1\/principals\/[^/]+\/cache-keepalive$/.test(pathname)
    ) {
      return json(200, {
        summary: {
          renewing_now: 0,
          sessions_last_5m: 0,
          retained_successful_hits: 0,
          cost_saved: 0,
          total_spent: 0,
          total_avoided: 0,
          unlisted_sessions: 0,
          unlisted_renewals: 0,
          unlisted_spent: 0,
          unlisted_net: 0,
          evidence_status: 'none',
          unknown_cycles: 0,
          not_needed_cycles: 0,
          retained_from_ms: null,
        },
        groups: null,
        rows: [],
        next_cursor: null,
      });
    }

    return json(404, { error: `Unexpected route: ${method} ${pathname}` });
  });
}

async function openRouting(page: Page, principalId: string) {
  await page.goto(`/principals?selectedId=${principalId}&view=routing`);
  await page.getByRole('button', { name: 'Edit how it picks an upstream' }).click();
  const drawer = page.getByRole('dialog', { name: 'Routing', exact: true });
  await expect(drawer.getByRole('button', { name: /^Remove / }).first()).toBeVisible();
  return drawer;
}

function steps(drawer: Locator) {
  return drawer.getByRole('button', { name: /^Remove / });
}

test.describe('Router Pipeline', () => {
  test('adds, reorders and saves filters as one draft', async ({ page }, testInfo) => {
    await installRouterPipelineFixtures(page);
    const writes: string[] = [];
    page.on('request', (request) => {
      if (request.method() !== 'GET') writes.push(request.url());
    });
    const drawer = await openRouting(page, 'principal-admin');

    await drawer.getByRole('button', { name: 'Add a filter' }).click();
    const picker = page.getByRole('dialog', { name: 'Add a filter' });
    await expect.poll(() => uiSdkFor(page).read({
      component: 'popover',
      label: 'Add a filter',
      state: { open: true },
    })).toHaveLength(1);
    await expect(picker.getByRole('button', { name: /^subscription-preference/ })).toBeDisabled();
    await picker.getByRole('button', { name: /^canary-router/ }).click();
    await expect(steps(drawer)).toHaveCount(2);

    const moveUp = drawer.getByRole('button', { name: 'Move canary-router up' });
    await moveUp.click();
    await expect(steps(drawer).first()).toHaveAccessibleName('Remove canary-router');
    await expect(drawer.getByRole('button', { name: 'Move canary-router down' })).toBeFocused();
    await page.screenshot({ path: testInfo.outputPath('routing-draft.png') });
    expect(writes).toEqual([]);

    await drawer.getByRole('button', { name: 'Save changes' }).click();
    await expect(drawer).not.toBeVisible();
    const reopened = await openRouting(page, 'principal-admin');
    await expect(steps(reopened)).toHaveCount(2);
    await expect(steps(reopened).first()).toHaveAccessibleName('Remove canary-router');
  });

  test('explains a filter without leaving the draft', async ({ page }) => {
    await installRouterPipelineFixtures(page);
    const routing = await openRouting(page, 'principal-engineering-shared');
    await expect(steps(routing)).toHaveCount(2);
    await routing.getByRole('button', { name: 'subscription-preference', exact: true }).click();
    const detail = page.getByRole('dialog', { name: 'subscription-preference' });
    for (const part of ['purpose', 'keeps', 'drops', 'empty-behavior', 'examples']) {
      await expect(detail.getByTestId(`plugin-${part}`)).toBeVisible();
    }
    const openDetail = () => uiSdkFor(page).read({
      component: 'dialog',
      label: 'subscription-preference',
      state: { open: true },
    });
    await expect.poll(openDetail).toHaveLength(1);
    await detail.getByRole('button', { name: 'Close' }).click();
    await expect(detail).not.toBeVisible();
    await expect.poll(openDetail).toHaveLength(0);
    await expect(routing).toBeVisible();
  });

  test('saves the final choice and shows it after a reload', async ({ page }) => {
    await installRouterPipelineFixtures(page, { adminTerminalStrategy: 'random' });
    let drawer = await openRouting(page, 'principal-admin');
    const label = 'If several upstreams are left, pick';
    const sdk = uiSdkFor(page);
    const selected = (value: string) => sdk.read({ component: 'radio', label, state: { value } });
    await expect.poll(() => selected('random')).toHaveLength(1);

    const saved = () => page.waitForResponse((response) =>
      response.url().endsWith('/admin/v1/principals/principal-admin/router-terminal') &&
      response.request().method() === 'PUT',
    );
    await drawer.getByRole('radio', { name: 'First available' }).click();
    let response = saved();
    await drawer.getByRole('button', { name: 'Save changes' }).click();
    expect(await (await response).json()).toEqual({ strategy: 'first-pick', revision: 2 });

    drawer = await openRouting(page, 'principal-admin');
    await expect(drawer.getByRole('radio', { name: 'First available' })).toBeChecked();
    const [control] = await selected('first-pick');
    expect(await sdk.act({
      target: { component: 'radio', label },
      action: 'setValue',
      args: ['random'],
    })).toEqual({ ok: true });
    await expect(drawer.getByRole('radio', { name: 'Random' })).toBeChecked();
    await expect.poll(() => sdk.changes()).toEqual(expect.arrayContaining([
      expect.objectContaining({
        ref: control.ref,
        component: 'radio',
        key: 'value',
        source: 'agent',
      }),
    ]));
    response = saved();
    await drawer.getByRole('button', { name: 'Save changes' }).click();
    expect(await (await response).json()).toEqual({ strategy: 'random', revision: 3 });
  });
});
