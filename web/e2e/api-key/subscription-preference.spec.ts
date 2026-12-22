import { randomUUID } from 'node:crypto';
import type { Upstream } from '../../src/lib/api';
import type {
  PluginChainEntry,
  PluginEntry,
  Principal,
} from '../../src/lib/queries';
import { type APIRequestContext, expect, type Page, test, uiSdkFor } from '../ui-sdk';
import { e2eState } from './harness';

const PROVIDERS = ['anthropic', 'openai', 'gemini', 'xai', 'muse'] as const;
type Provider = (typeof PROVIDERS)[number];
const GEMINI_NON_QUOTA_KINDS = [
  'gemini_api_key',
  'vertex_api_key',
  'vertex_credential',
] as const;
const WIDTHS = [390, 768, 1440] as const;
const SWITCH_NAME = 'Prefer subscription upstreams';
const GEMINI_SWITCH_NAME = 'Prefer Gemini cache reuse';
const PREFERENCE_SWITCH = { component: 'switch', label: SWITCH_NAME };
const PRINCIPAL_WIDE_COPY =
  "Provider scope only changes which controls are shown. Changing this setting affects this principal's router chain across all providers.";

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

async function openPrincipal(
  page: Page,
  principalId: string,
  provider: Provider,
  switchName = SWITCH_NAME,
): Promise<void> {
  await page.addInitScript((token) => {
    localStorage.setItem('cc-lb-admin-token', token);
    localStorage.setItem('cclb.locale', 'en-US');
  }, e2eState().adminToken);
  const url = new URL('/principals', e2eState().webUrl);
  url.searchParams.set('provider', provider);
  url.searchParams.set('selectedId', principalId);
  await page.goto(url.toString());
  await page.getByTestId('open-policy-drawer').click();
  await expect(
    page.getByRole('tab', { name: 'Basic', exact: true }),
  ).toHaveAttribute('aria-selected', 'true');
  const control = page.getByRole('switch', { name: switchName, exact: true });
  await expect(control).toBeVisible();
  await expect(control).toHaveAccessibleName(switchName);
  await expect(control).toBeEnabled();
  await expect(
    page.getByText(PRINCIPAL_WIDE_COPY, { exact: true }),
  ).toBeVisible();
}

function undoFor(page: Page, message: string) {
  return page
    .locator('[data-sonner-toast]')
    .filter({ hasText: message })
    .getByRole('button', { name: 'Undo', exact: true });
}

async function setPreference(page: Page, checked: boolean): Promise<void> {
  await expect(page.getByRole('switch', { name: SWITCH_NAME, exact: true })).toBeEnabled();
  const sdk = uiSdkFor(page);
  const switches = await sdk.read(PREFERENCE_SWITCH);
  expect(switches).toMatchObject([{ checked: !checked }]);
  const ref = switches[0]!.ref;
  const agentChecks = async () => (await sdk.changes()).filter(
    (change) => change.ref === ref && change.key === 'checked' && change.source === 'agent',
  ).length;
  const before = await agentChecks();
  expect(await sdk.act({
    target: { ...PREFERENCE_SWITCH, ref },
    action: 'setChecked',
    args: [checked],
  })).toMatchObject({ ok: true });
  await expect.poll(agentChecks).toBeGreaterThan(before);
}

async function expectPersisted(
  page: Page,
  scenario: Scenario,
  enabled: boolean,
  switchName = SWITCH_NAME,
): Promise<void> {
  await expect(
    page.getByRole('switch', { name: switchName, exact: true }),
  ).toBeChecked({ checked: enabled });
  await expect.poll(() => uiSdkFor(page).read({ ...PREFERENCE_SWITCH, label: switchName })).toEqual([
    expect.objectContaining({ checked: enabled }),
  ]);
  const entries = await scenario.chain();
  if (enabled) {
    expect(entries).toHaveLength(1);
    expect(entries[0]).toMatchObject({
      principal_id: scenario.principal.id,
      slot: 'router',
      wasm_registry_id: scenario.pluginId,
    });
  } else {
    expect(entries).toEqual([]);
  }
}

async function expectNoHorizontalOverflow(page: Page): Promise<void> {
  const overflow = await page.evaluate(
    () =>
      document.documentElement.scrollWidth -
      document.documentElement.clientWidth,
  );
  expect(overflow, 'page has no horizontal overflow').toBeLessThanOrEqual(1);
}

async function seedEnabled(
  request: APIRequestContext,
  scenario: Scenario,
): Promise<PluginChainEntry[]> {
  await createJson<PluginChainEntry>(
    request,
    `/principals/${scenario.principal.id}/plugin-chain`,
    { slot: 'router', wasm_registry_id: scenario.pluginId, order: 0 },
  );
  return scenario.chain();
}

for (const provider of PROVIDERS) {
  for (const width of WIDTHS) {
    test(`${provider} OAuth subscription preference persists and supports both Undo actions at ${width}px`, async ({
      page,
      request,
    }, testInfo) => {
      await page.setViewportSize({ width, height: 1000 });
      await withScenario(request, `${provider}_oauth`, async (scenario) => {
        await openPrincipal(page, scenario.principal.id, provider);
        const control = page.getByRole('switch', {
          name: SWITCH_NAME,
          exact: true,
        });
        await expectPersisted(page, scenario, false);
        await expectNoHorizontalOverflow(page);
        await control.scrollIntoViewIfNeeded();
        await page.screenshot({
          path: testInfo.outputPath('subscription-off.png'),
        });

        await expect(control).toBeEnabled();
        await control.press('Space');
        await expectPersisted(page, scenario, true);
        await undoFor(page, 'Subscription preference turned on').click();
        await expectPersisted(page, scenario, false);

        await setPreference(page, true);
        await expectPersisted(page, scenario, true);
        await setPreference(page, false);
        await expectPersisted(page, scenario, false);
        await undoFor(page, 'Subscription preference turned off').click();
        await expectPersisted(page, scenario, true);
        const persisted = await scenario.chain();

        await page.reload();
        await page.getByTestId('open-policy-drawer').click();
        await expectPersisted(page, scenario, true);
        expect(await scenario.chain()).toEqual(persisted);
        await expectNoHorizontalOverflow(page);
        await control.scrollIntoViewIfNeeded();
        await page.screenshot({
          path: testInfo.outputPath('subscription-restored.png'),
        });
      });
    });
  }
}

for (const kind of GEMINI_NON_QUOTA_KINDS) {
  for (const width of WIDTHS) {
    test(`${kind} alone exposes the cache-aware router filter at ${width}px`, async ({
      page,
      request,
    }, testInfo) => {
      await page.setViewportSize({ width, height: 1000 });
      await withScenario(request, kind, async (scenario) => {
        await openPrincipal(
          page,
          scenario.principal.id,
          'gemini',
          GEMINI_SWITCH_NAME,
        );
        const control = page.getByRole('switch', { name: GEMINI_SWITCH_NAME });
        await expectPersisted(page, scenario, false, GEMINI_SWITCH_NAME);
        await control.scrollIntoViewIfNeeded();
        await page.screenshot({
          path: testInfo.outputPath(`gemini-router-filter-off-${width}.png`),
        });
        await control.press('Space');
        await expectPersisted(page, scenario, true, GEMINI_SWITCH_NAME);
        await page.reload();
        await page.getByTestId('open-policy-drawer').click();
        await expectPersisted(page, scenario, true, GEMINI_SWITCH_NAME);
        await control.press('Space');
        await expectPersisted(page, scenario, false, GEMINI_SWITCH_NAME);
        await undoFor(page, 'Gemini cache preference turned off').click();
        await expectPersisted(page, scenario, true, GEMINI_SWITCH_NAME);
        await expectNoHorizontalOverflow(page);

        const info = page.getByRole('button', {
          name: `${GEMINI_SWITCH_NAME} info`,
        });
        await info.click();
        const tooltip = page.getByRole('tooltip');
        await expect(tooltip).toContainText('reuse a matching prompt prefix');
        await expect(tooltip).toContainText('uses the terminal strategy');
        await expect(tooltip).toContainText('stays bound to its owner');
        await expectNoHorizontalOverflow(page);
        const drawerOverflow = await page
          .getByTestId('principal-policy-drawer')
          .evaluate((drawer) => drawer.scrollWidth - drawer.clientWidth);
        expect(
          drawerOverflow,
          'policy drawer has no horizontal overflow',
        ).toBeLessThanOrEqual(1);
        const { left, right } = await tooltip.evaluate((element) => {
          const bounds = element.getBoundingClientRect();
          return { left: bounds.left, right: bounds.right };
        });
        expect(left, 'help starts within the viewport').toBeGreaterThanOrEqual(0);
        expect(right, 'help ends within the viewport').toBeLessThanOrEqual(width);
        await page.screenshot({
          path: testInfo.outputPath(`gemini-router-filter-help-${width}.png`),
        });
      });
    });
  }
}

test('a pending DELETE keeps the real chain checked and disables the switch until it completes', async ({
  page,
  request,
}, testInfo) => {
  await withScenario(request, 'openai_oauth', async (scenario) => {
    const original = await seedEnabled(request, scenario);
    await openPrincipal(page, scenario.principal.id, 'openai');
    await expectPersisted(page, scenario, true);
    const { promise: gate, resolve: release } = Promise.withResolvers<void>();
    const entryPath = `/admin/v1/plugin-chain-entries/${original[0]!.id}`;
    await page.route(`**${entryPath}`, async (route) => {
      if (route.request().method() === 'DELETE') await gate;
      await route.continue();
    });
    const pending = page.waitForRequest(
      (outgoing) =>
        new URL(outgoing.url()).pathname === entryPath &&
        outgoing.method() === 'DELETE',
    );
    const completed = page.waitForResponse(
      (response) =>
        new URL(response.url()).pathname === entryPath &&
        response.request().method() === 'DELETE',
    );
    const control = page.getByRole('switch', {
      name: SWITCH_NAME,
      exact: true,
    });
    try {
      await control.press('Space');
      await pending;
      await expect(control).toBeDisabled();
      await expect.poll(() => uiSdkFor(page).read(PREFERENCE_SWITCH)).toEqual([
        expect.objectContaining({ checked: true, disabled: true }),
      ]);
      await expect(control).toHaveAttribute('aria-busy', 'true');
      await expectPersisted(page, scenario, true);
      expect(await scenario.chain()).toEqual(original);
      await expect(
        page.getByRole('status').filter({ hasText: 'Turning off...' }),
      ).toBeVisible();
      await page.screenshot({
        path: testInfo.outputPath('subscription-delete-pending.png'),
      });
    } finally {
      release();
    }
    expect((await completed).status()).toBe(204);
    await expectPersisted(page, scenario, false);
    await expect(control).toBeEnabled();
    await expect(control).not.toHaveAttribute('aria-busy', 'true');
  });
});

for (const failure of [
  {
    status: 409,
    code: 'stale_revision',
    message: 'Concurrent update detected — please retry',
  },
  {
    status: 500,
    code: 'storage_error',
    // The delete endpoint sends only the code, which the client prefers
    // to the HTTP reason phrase (absent on HTTP/2).
    message: 'storage_error',
  },
] as const) {
  test(`a ${failure.code} DELETE failure preserves the checked state and real chain without success Undo`, async ({
    page,
    request,
  }, testInfo) => {
    await withScenario(request, 'gemini_oauth', async (scenario) => {
      const original = await seedEnabled(request, scenario);
      await openPrincipal(page, scenario.principal.id, 'gemini');
      await expectPersisted(page, scenario, true);
      const entryPath = `/admin/v1/plugin-chain-entries/${original[0]!.id}`;
      // Explicit fault injection only: all reads, fixture writes, and successful
      // mutations elsewhere in this file still go through the real backend.
      await page.route(`**${entryPath}`, async (route) => {
        if (route.request().method() !== 'DELETE') {
          await route.continue();
          return;
        }
        await route.fulfill({
          status: failure.status,
          contentType: 'application/json',
          body: JSON.stringify({
            error: failure.code,
            ...(failure.status === 409
              ? { current_revision: original[0]!.revision + 1 }
              : {}),
          }),
        });
      });
      const failed = page.waitForResponse(
        (response) =>
          new URL(response.url()).pathname === entryPath &&
          response.request().method() === 'DELETE',
      );
      const control = page.getByRole('switch', {
        name: SWITCH_NAME,
        exact: true,
      });
      await control.press('Space');
      expect((await failed).status()).toBe(failure.status);
      await expect(
        page.getByText(failure.message, { exact: true }),
      ).toBeVisible();
      await expectPersisted(page, scenario, true);
      expect(await scenario.chain()).toEqual(original);
      await expect(control).toBeEnabled();
      await expect(
        page.getByRole('button', { name: 'Undo', exact: true }),
      ).toHaveCount(0);
      await expect(
        page.locator('[data-sonner-toast][data-type="success"]'),
      ).toHaveCount(0);
      await page.screenshot({
        path: testInfo.outputPath(`subscription-delete-${failure.code}.png`),
      });
    });
  });
}
