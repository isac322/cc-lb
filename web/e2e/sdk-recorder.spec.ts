import { fileURLToPath } from 'node:url';
import { installFixtures, type FixtureState } from './issue1282Fixture';
import { expect, test, uiSdkFor, type UiSdkObservation } from './ui-sdk';

const recorderPath = fileURLToPath(new URL('../qa/admin-web-browser-recorder.js', import.meta.url));
const registryRoute = '/admin/v1/plugins/registry';
const tabs = { component: 'document-tabs', label: 'Plugin views', state: { value: 'library' } };
const descriptor = {
  source_id: 'sdk-recorder:plugin-retry',
  environment: 'local',
  resource_alias: 'plugins.registry',
  expected_requests: [{ method: 'GET', route_template: registryRoute }],
};
const oracle = {
  oracle_id: 'sdk-recorder:plugin-retry:rendered',
  observer: 'browser_dom_hash',
  visibility: 'visible',
};

type ActionWindow = {
  request_ids: string[];
  sdk_observation?: { status: string; counts?: UiSdkObservation };
};

declare global {
  interface Window {
    __ccLbAdminWebQaRecorder?: {
      beginAction(input: typeof descriptor): string;
      endAction(input: typeof oracle, options: { observe_sdk: boolean }): Promise<ActionWindow>;
      drain(): Promise<{ records: { record_type: string; request_id?: string; request?: { route_template: string } }[] }>;
    };
    __ccLbQaUiSdk?: { observe(): UiSdkObservation };
  }
}

test('browser recorder exports SDK counts without widening the request window', async ({ page }) => {
  const state: FixtureState = { registry: 'error', referencesFail: false };
  await installFixtures(page, 'dark', state);
  await page.addInitScript({ path: recorderPath });
  await page.goto('/plugins');

  const sdk = uiSdkFor(page);
  const retry = { component: 'button', label: 'Retry' };
  await expect(page.getByRole('alert')).toContainText('Could not load the plugin library');
  // The QA module loads asynchronously before React mounts.
  expect(await sdk.available(), 'UI SDK QA bridge was not installed').toBe(true);
  await expect.poll(() => sdk.read(tabs)).toHaveLength(1);
  await expect.poll(() => sdk.read(retry)).toHaveLength(1);
  expect(await page.evaluate(async (url) => (await fetch(url)).status, registryRoute)).toBe(503);

  state.registry = 'populated';
  const actionId = await page.evaluate((input) => {
    const recorder = window.__ccLbAdminWebQaRecorder;
    if (!recorder) throw new Error('Browser recorder was not installed');
    return recorder.beginAction(input);
  }, descriptor);
  expect(await sdk.act({ target: retry, action: 'press' })).toEqual({ ok: true });
  await expect(page.getByRole('row').filter({ hasText: 'First plugin' })).toBeVisible();
  await expect(page.getByRole('alert')).toHaveCount(0);

  const { action, probeStatus, evidence } = await page.evaluate(async ({ oracle, registryRoute }) => {
    const { __ccLbAdminWebQaRecorder: recorder, __ccLbQaUiSdk: bridge } = window;
    if (!recorder) throw new Error('Browser recorder was not installed');
    if (!bridge) throw new Error('UI SDK QA bridge was not installed');
    const observe = bridge.observe;
    const probe: { response?: Promise<Response> } = {};
    bridge.observe = () => {
      // A read started during SDK observation must fall outside the action.
      probe.response ??= fetch(registryRoute);
      return observe.call(bridge);
    };
    try {
      const action = await recorder.endAction(oracle, { observe_sdk: true });
      return { action, probeStatus: (await probe.response)?.status, evidence: await recorder.drain() };
    } finally {
      bridge.observe = observe;
    }
  }, { oracle, registryRoute });

  expect(probeStatus).toBe(200);
  const counts = action.sdk_observation?.counts ?? {};
  expect(action.sdk_observation).toStrictEqual({ status: 'observed', counts });
  expect(counts['document-tabs']).toBe(1);
  for (const [kind, count] of Object.entries(counts)) {
    expect(kind).toMatch(/^[a-z][a-z0-9-]*$/);
    expect(Number.isSafeInteger(count) && count > 0).toBe(true);
  }
  const serialized = JSON.stringify(evidence);
  expect(serialized).not.toContain(tabs.label);
  expect(serialized).not.toContain(JSON.stringify(tabs.state.value));

  expect(evidence.records.filter(({ record_type }) => record_type === 'action_window')).toEqual([
    expect.objectContaining({ action_id: actionId, sdk_observation: action.sdk_observation }),
  ]);
  // The rows also read who uses each plugin; only the library read is probed.
  const libraryReads = evidence.records.filter(
    (record) =>
      record.record_type === 'fetch_observation' &&
      record.request?.route_template === registryRoute,
  );
  expect(action.request_ids).toContain(libraryReads[0]?.request_id);
  expect(libraryReads).toEqual([
    expect.objectContaining({
      action_id: actionId,
      capture_origin: 'ui',
      request: expect.objectContaining({ method: 'GET', route_template: registryRoute }),
      javascript_fetch: expect.objectContaining({
        returned_original_promise: true,
        response_object_replaced: false,
        response_status: { value: 200, reason: null },
      }),
    }),
  ]);
});
