import { randomUUID } from 'node:crypto';
import type { Upstream } from '../../src/lib/api';
import type {
  PluginChainEntry,
  PluginEntry,
  Principal,
} from '../../src/lib/queries';
import { type APIRequestContext, expect, type Page, test } from '../ui-sdk';
import { e2eState } from './harness';

const PROVIDERS = ['anthropic', 'openai', 'gemini', 'xai', 'muse'] as const;
type Provider = (typeof PROVIDERS)[number];
const GEMINI_NON_QUOTA_KINDS = [
  'gemini_api_key',
  'vertex_api_key',
  'vertex_credential',
] as const;
const WIDTHS = [390, 768, 1440] as const;

function adminUrl(path: string): string {
  return `${e2eState().adminUrl}/admin/v1${path}`;
}

function authHeaders(): Record<string, string> {
  return { authorization: `Bearer ${e2eState().adminToken}` };
}

async function readJson<T>(
  request: APIRequestContext,
  path: string,
): Promise<T> {
  const response = await request.get(adminUrl(path), {
    headers: authHeaders(),
  });
  expect(response.status(), `GET ${path}`).toBe(200);
  return (await response.json()) as T;
}

async function createJson<T>(
  request: APIRequestContext,
  path: string,
  data: unknown,
): Promise<T> {
  const response = await request.post(adminUrl(path), {
    headers: authHeaders(),
    data,
  });
  expect(response.status(), `POST ${path}`).toBe(201);
  return (await response.json()) as T;
}

async function removeOwned(
  request: APIRequestContext,
  path: string,
  revision: number,
): Promise<void> {
  const response = await request.delete(adminUrl(path), {
    headers: { ...authHeaders(), 'if-match': `W/"${revision}"` },
  });
  expect(response.status(), `DELETE ${path}`).toBe(204);
}

interface Scenario {
  principal: Principal;
  pluginId: string;
  chain: () => Promise<PluginChainEntry[]>;
}

// Unlike the API-key harness fixtures, these tests never clear shared inventory
// or require fake-anthropic. Cleanup is restricted to the records created here.
async function withScenario(
  request: APIRequestContext,
  kind: `${Provider}_oauth` | (typeof GEMINI_NON_QUOTA_KINDS)[number],
  run: (scenario: Scenario) => Promise<void>,
): Promise<void> {
  const tag = `subscription-preference-${kind}-${randomUUID()}`;
  // Visibility depends on the allowed upstream kind, not its connection
  // status. Create only the spec so no provider credentials can be used.
  const upstream = await createJson<Upstream>(request, '/upstreams', {
    name: tag,
    kind,
    warmup_enabled: false,
    ...(kind === 'vertex_api_key' && { express: true }),
    ...(kind === 'vertex_credential' && {
      project_id: 'project-12345',
      location: 'us-central1',
      vertex_credential_type: 'authorized_user',
    }),
  });
  let createdPrincipalId: string | undefined;
  try {
    const created = await createJson<{ id: string }>(request, '/principals', {
      name: tag,
      kind: 'machine',
      allowed_upstreams: [upstream.id],
    });
    createdPrincipalId = created.id;
    const principal = await readJson<Principal>(
      request,
      `/principals/${createdPrincipalId}`,
    );
    expect(principal.allowed_upstreams).toEqual([upstream.id]);
    const registry = await readJson<{ entries: PluginEntry[] }>(
      request,
      '/plugins/registry',
    );
    const plugin = registry.entries.find(
      (entry) => entry.name === 'subscription-preference',
    );
    expect(plugin, 'built-in subscription-preference plugin').toBeDefined();
    const principalId = principal.id;
    const chain = async () =>
      (
        await readJson<{ entries: PluginChainEntry[] }>(
          request,
          `/principals/${principalId}/plugin-chain?slot=router`,
        )
      ).entries;
    // New principals inherit a default router chain. Start the interaction
    // scenario off without touching any other principal's configuration.
    for (const entry of await chain()) {
      const current = await readJson<PluginChainEntry>(
        request,
        `/plugin-chain-entries/${entry.id}`,
      );
      await removeOwned(
        request,
        `/plugin-chain-entries/${entry.id}`,
        current.revision,
      );
    }
    expect(await chain()).toEqual([]);
    await run({ principal, pluginId: plugin!.id, chain });
  } finally {
    try {
      if (createdPrincipalId) {
        const current = await readJson<Principal>(
          request,
          `/principals/${createdPrincipalId}`,
        );
        await removeOwned(
          request,
          `/principals/${createdPrincipalId}`,
          current.revision,
        );
      }
    } finally {
      const current = await readJson<Upstream>(
        request,
        `/upstreams/${upstream.id}`,
      );
      await removeOwned(
        request,
        `/upstreams/${upstream.id}`,
        current.spec_revision,
      );
    }
  }
}

async function openRouting(page: Page, principalId: string, provider: Provider) {
  const url = new URL('/principals', e2eState().webUrl);
  url.searchParams.set('provider', provider);
  url.searchParams.set('selectedId', principalId);
  await page.goto(url.toString());
  await page.getByRole('tab', { name: 'Routing' }).click();
  await page
    .getByRole('button', { name: 'Edit how it picks an upstream' })
    .click();
  const drawer = page.getByRole('dialog', { name: 'Routing' });
  await expect(drawer).toBeVisible();
  return drawer;
}

async function expectNoHorizontalOverflow(page: Page): Promise<void> {
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
  expect(overflow, 'page has no horizontal overflow').toBeLessThanOrEqual(1);
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript((token) => {
    localStorage.setItem('cc-lb-admin-token', token);
    localStorage.setItem('cclb.locale', 'en-US');
  }, e2eState().adminToken);
});

const CASES = [
  ...PROVIDERS.map((provider) => ({
    provider,
    kind: `${provider}_oauth` as const,
    action: 'Use subscriptions first',
    phrase: /subscriptions first/i,
    help: 'Ranks subscriptions by quota and cache cost',
  })),
  ...GEMINI_NON_QUOTA_KINDS.map((kind) => ({
    provider: 'gemini' as const,
    kind,
    action: 'Reuse Gemini cache first',
    phrase: /Gemini cache reuse first/,
    help: 'likely to reuse a matching prompt prefix',
  })),
];

for (const { provider, kind, action, phrase, help } of CASES) {
  for (const width of WIDTHS) {
    test(`${kind}: the router preference is saved, kept and removed at ${width}px`, async ({
      page,
      request,
    }, testInfo) => {
      await page.setViewportSize({ width, height: 1000 });
      await withScenario(request, kind, async ({ principal, pluginId, chain }) => {
        let drawer = await openRouting(page, principal.id, provider);
        await expectNoHorizontalOverflow(page);

        await drawer.getByRole('button', { name: `${action} info` }).click();
        const tooltip = page.getByRole('tooltip');
        await expect(tooltip).toContainText(help);
        await expect(tooltip).toContainText('only the final choice below decides');
        await expect(tooltip).toContainText('stays with its owner');
        await expectNoHorizontalOverflow(page);
        const drawerOverflow = await page
          .getByTestId('principal-policy-drawer')
          .evaluate((element) => element.scrollWidth - element.clientWidth);
        expect(drawerOverflow, 'drawer has no horizontal overflow').toBeLessThanOrEqual(1);
        const { left, right } = await tooltip.evaluate((element) => {
          const bounds = element.getBoundingClientRect();
          return { left: bounds.left, right: bounds.right };
        });
        expect(left, 'help starts within the viewport').toBeGreaterThanOrEqual(0);
        expect(right, 'help ends within the viewport').toBeLessThanOrEqual(width);
        await page.screenshot({
          path: testInfo.outputPath(`router-preference-help-${width}.png`),
        });

        await drawer.getByRole('button', { name: action, exact: true }).click();
        // A draft writes nothing until Save.
        expect(await chain()).toEqual([]);
        await drawer.getByRole('button', { name: /^Save/ }).click();
        await expect(drawer).toBeHidden();
        const saved = await chain();
        expect(saved).toHaveLength(1);
        expect(saved[0]).toMatchObject({
          principal_id: principal.id,
          slot: 'router',
          wasm_registry_id: pluginId,
        });

        await page.reload();
        await expect(
          page.getByRole('main').getByText(phrase).first(),
        ).toBeVisible();
        drawer = await openRouting(page, principal.id, provider);
        await expect(
          drawer.getByRole('button', { name: action, exact: true }),
        ).toHaveCount(0);
        await drawer
          .getByRole('button', { name: 'Remove subscription-preference' })
          .click();
        await drawer.getByRole('button', { name: /^Save/ }).click();
        await expect(drawer).toBeHidden();
        expect(await chain()).toEqual([]);
      });
    });
  }
}

test('a failed save keeps the stored chain and says so', async ({
  page,
  request,
}) => {
  await withScenario(request, 'gemini_oauth', async (scenario) => {
    await createJson<PluginChainEntry>(
      request,
      `/principals/${scenario.principal.id}/plugin-chain`,
      { slot: 'router', wasm_registry_id: scenario.pluginId, order: 0 },
    );
    const original = await scenario.chain();
    const entryPath = `/admin/v1/plugin-chain-entries/${original[0]!.id}`;
    // Only the write fails: every read still goes through the real backend.
    await page.route(`**${entryPath}`, async (route) => {
      if (route.request().method() !== 'DELETE') return route.continue();
      await route.fulfill({
        status: 500,
        contentType: 'application/json',
        body: JSON.stringify({ error: 'storage_error' }),
      });
    });
    const drawer = await openRouting(page, scenario.principal.id, 'gemini');
    await drawer
      .getByRole('button', { name: 'Remove subscription-preference' })
      .click();
    await drawer.getByRole('button', { name: /^Save/ }).click();
    await expect(drawer.getByText('Routing was not saved')).toBeVisible();
    expect(await scenario.chain()).toEqual(original);
  });
});
