// Connect dialog, API-key path, against the real server (T2). FX-FAKE: the
// key goes to fake-anthropic as a custom endpoint, scripted per key. FX-PW:
// Anthropic-host-only verdicts are `page.route` envelopes on /preflight.
// FX-DEAD: a closed loopback port.

import {
  apiKey,
  currentRailStep,
  e2eState,
  expect,
  keyField,
  liveUpstreams,
  openApiKeyDialog,
  openUpstreams,
  orgNeedsWorkspace,
  orgSelected,
  PRODUCTION_WORKSPACE,
  pasteInto,
  railSteps,
  discardChanges,
  connection,
  preflightWire,
  primaryButtons,
  recordPreflights,
  STATUS_401,
  STATUS_403,
  test,
  useCustomEndpoint,
} from './harness';
import { type Locator, uiSdkFor } from '../ui-sdk';

const PREFLIGHT = '/admin/v1/upstreams/preflight';
const BOUND_ID = 'wrkspc_01BoundWorkspaceZZ9q';

test.describe('kind step and rail', () => {
  test('UI-D-01 / UI-CP-05: choices advance directly; Key has one primary action', async ({
    page,
  }) => {
    await openUpstreams(page);
    await page.getByRole('button', { name: 'Add upstream' }).first().click();
    const dialog = page.getByRole('dialog', { name: 'Add upstream' });
    const back = dialog.getByRole('button', { name: 'Back', exact: true });
    const provider = dialog.getByRole('heading', { name: 'Choose a provider' });
    const anthropic = dialog.getByRole('button', { name: 'Anthropic' });

    await expect(provider).toBeVisible();
    await expect(currentRailStep(dialog)).toContainText('Provider');
    await expect(back).toHaveCount(0);
    await expect(primaryButtons(dialog)).toHaveCount(0);
    await anthropic.click();
    await expect(
      dialog.getByRole('heading', { name: 'Sign in to Anthropic' }),
    ).toBeVisible();
    await expect(currentRailStep(dialog)).toContainText('Method');
    await expect(dialog.getByRole('button', { name: /^Subscription/ })).toBeVisible();
    // This server has no workload identity, so the choice says where to add one.
    await expect(
      dialog.getByRole('link', { name: 'Open workload identities' }),
    ).toBeVisible();
    await expect(primaryButtons(dialog)).toHaveCount(0);

    await back.click();
    await expect(provider).toBeVisible();
    await anthropic.click();
    await dialog.getByRole('button', { name: /^API key/ }).click();
    await expect(keyField(dialog)).toBeFocused();
    await expect(currentRailStep(dialog)).toContainText('Key');
    await expect(railSteps(dialog)).toHaveCount(4);
    const checkKey = dialog.getByRole('button', { name: 'Check key', exact: true });
    await expect(checkKey).toBeDisabled();
    await keyField(dialog).fill(apiKey('cp05'));
    await expect(checkKey).toBeEnabled();
    await expect(primaryButtons(dialog)).toHaveText(['Check key']);
  });

  test('UI-D-05: phones name the current step', async ({ page, routeEnvelope }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('ok'), 'POST');
    const dialog = await openApiKeyDialog(page);
    await expect(dialog.getByText('Step 3 of 4, Key', { exact: true })).toBeVisible();
    await pasteInto(keyField(dialog), apiKey('d05'));
    await expect(
      dialog.getByText('Step 4 of 5, Workspace', { exact: true }),
    ).toBeVisible();
  });
});

test.describe('key step', () => {
  test('UI-D-06: a clean paste checks itself; typing waits for Check key', async ({
    page,
    fake,
  }) => {
    const preflights = recordPreflights(page);
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    const pasted = apiKey('d06paste');
    await pasteInto(keyField(dialog), pasted);
    await expect(dialog.getByText('Key verified')).toBeVisible();
    expect(preflights).toEqual([{ api_key_value: pasted, base_url: fake.url }]);

    await dialog.getByRole('button', { name: 'Back' }).click();
    const typed = apiKey('d06typed');
    await keyField(dialog).fill(typed);
    expect(preflights).toHaveLength(1);
    await keyField(dialog).press('Enter');
    await expect(dialog.getByText('Key verified')).toBeVisible();
    expect(preflights).toHaveLength(2);

    // Back on the Anthropic host, a gated prefix is refused locally.
    await dialog.getByRole('button', { name: 'Back' }).click();
    await dialog
      .getByRole('button', { name: 'Use the default endpoint' })
      .click();
    await keyField(dialog).fill('');
    await pasteInto(keyField(dialog), 'sk-ant-admin01-gatedNeverSent');
    await expect(dialog.getByRole('alert')).toBeVisible();
    expect(preflights).toHaveLength(2);
  });

  for (const [id, key, fieldError, notice] of [
    [
      'UI-D-07',
      'sk-ant-admin01-adminKeyBody0123456789',
      "This is an Admin key. It manages the organization and can't call models.",
      'Use a standard API key instead.',
    ],
    [
      'UI-D-08',
      'sk-ant-api01-enterpriseKeyBody012345',
      "This is an Enterprise management key. It can't call models.",
      'Use an API key from Console instead.',
    ],
  ] as const) {
    test(`${id}: gated on the Anthropic host with no request`, async ({
      page,
      toasts,
    }) => {
      const preflights = recordPreflights(page);
      const dialog = await openApiKeyDialog(page);
      await pasteInto(keyField(dialog), key);
      await expect(dialog.getByText(fieldError)).toBeVisible();
      await expect(keyField(dialog)).toHaveAttribute('aria-invalid', 'true');
      await expect(keyField(dialog)).toHaveValue(key);
      const alert = dialog.getByRole('alert');
      await expect(alert).toHaveCount(1);
      await expect(alert).toContainText(notice);
      await expect(
        alert.getByRole('button', { name: 'How to create a key' }),
      ).toBeVisible();
      await expect(
        dialog.getByRole('button', { name: 'Check key' }),
      ).toBeDisabled();
      await expect(
        dialog.getByRole('button', { name: "Don't have a key?" }),
      ).toHaveCount(0);
      expect(preflights).toHaveLength(0);
      expect(await toasts.count()).toBe(0);
    });
  }

  test('UI-D-09: an OAuth token swaps the primary to Sign in with Claude', async ({
    page,
  }) => {
    const dialog = await openApiKeyDialog(page);
    await pasteInto(keyField(dialog), 'sk-ant-oat01-oauthTokenBody012345');
    await expect(
      dialog.getByText(
        'That is a sign-in token, not an API key. It expires and cc-lb cannot renew it.',
      ),
    ).toBeVisible();
    await expect(dialog.getByRole('alert')).toContainText(
      'Sign in with Claude instead, so cc-lb can renew it.',
    );
    await expect(primaryButtons(dialog)).toHaveText([
      'Sign in with Claude instead',
    ]);
    await dialog
      .getByRole('button', { name: 'Sign in with Claude instead' })
      .click();
    await expect(currentRailStep(dialog)).toContainText('Sign in');
    await expect(
      dialog.getByRole('link', { name: 'Sign in with Claude' }),
    ).toBeVisible();
  });

  test('UI-D-28: a custom endpoint still gets the server gate, same copy', async ({
    page,
    fake,
  }) => {
    const preflights = recordPreflights(page);
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    await pasteInto(keyField(dialog), 'sk-ant-admin01-adminKeyCustomHost01');
    await expect(
      dialog.getByText(
        "This is an Admin key. It manages the organization and can't call models.",
      ),
    ).toBeVisible();
    await expect(dialog.getByRole('alert')).toContainText(
      'Use a standard API key instead.',
    );
    expect(preflights).toHaveLength(1);
    // The server gate refuses before any probe (zero outbound, GATE-07).
    expect(await fake.requests('/v1/')).toHaveLength(0);

    await keyField(dialog).fill('');
    await pasteInto(keyField(dialog), 'sk-ant-oat01-oauthTokenCustomHost01');
    await expect(primaryButtons(dialog)).toHaveText([
      'Sign in with Claude instead',
    ]);
  });

  test('UI-D-12: a 401 on the Anthropic host', async ({
    page,
    routeEnvelope,
  }) => {
    await routeEnvelope(
      PREFLIGHT,
      200,
      preflightWire({
        verdict: 'rejected',
        inference: 'denied',
        remediation: ['key_invalid'],
      }),
      'POST',
    );
    const dialog = await openApiKeyDialog(page);
    await pasteInto(keyField(dialog), apiKey('d12'));
    await expect(
      dialog.getByText(
        'Anthropic rejected this key. Check for a typo, or whether it expired or was deleted.',
      ),
    ).toBeVisible();
    const alert = dialog.getByRole('alert');
    await expect(alert).toContainText('Paste it again or create a fresh key.');
    await expect(
      alert.getByRole('button', { name: 'How to create a key' }),
    ).toBeVisible();
    await keyField(dialog).fill(apiKey('d12edit'));
    await expect(primaryButtons(dialog)).toHaveText(['Check key']);
  });

  test('UI-D-13: a 401 from a custom endpoint names the endpoint', async ({
    page,
    fake,
  }) => {
    const key = apiKey('d13');
    await fake.setKeyPolicies({ [key]: { models: STATUS_401 } });
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    await pasteInto(keyField(dialog), key);
    await expect(
      dialog.getByText('Your endpoint rejected this key.'),
    ).toBeVisible();
    await expect(dialog.getByRole('alert')).toHaveText(
      'Check the key and the base URL, then check the key again.',
    );
    await expect(
      dialog.getByRole('button', { name: 'How to create a key' }),
    ).toHaveCount(0);
    await expect(
      dialog.getByRole('button', { name: "Don't have a key?" }),
    ).toHaveCount(0);
  });

  test('UI-D-14: count_tokens 403 → Continue without checking → Key not verified', async ({
    page,
    fake,
    toasts,
  }) => {
    const key = apiKey('d14');
    await fake.setKeyPolicies({ [key]: { count_tokens: STATUS_403 } });
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    await pasteInto(keyField(dialog), key);
    await expect(dialog.getByRole('alert')).toHaveText(
      'The key is valid, but your endpoint does not let it count tokens. Continue without checking to add it unverified.',
    );
    await expect(primaryButtons(dialog)).toHaveText(['Check key']);
    await dialog.getByRole('button', { name: 'Continue without checking' }).click();
    await expect(
      dialog.getByRole('heading', { name: 'Key not verified' }),
    ).toBeVisible();
    await expect(
      dialog.getByText(
        'Your endpoint accepted the key but would not count tokens.',
      ),
    ).toBeVisible();
    await dialog.getByRole('button', { name: 'Add upstream' }).click();
    await expect(dialog).toBeHidden();
    await page.getByRole('tab', { name: 'Connection', exact: true }).click();
    await expect(connection(page).getByText('Key not checked')).toBeVisible();
    expect(await toasts.errorCount()).toBe(0);
  });

  test('UI-D-15: an unreachable endpoint → Try again → Continue without checking', async ({
    page,
    toasts,
  }) => {
    const dead = e2eState().deadUrl;
    const preflights = recordPreflights(page);
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, dead);
    await pasteInto(keyField(dialog), apiKey('d15'));
    const alert = dialog.getByRole('alert');
    await expect(alert).toHaveText(
      "Couldn't reach your endpoint. Try again to check the key.",
    );
    await expect(primaryButtons(dialog)).toHaveText(['Try again']);
    await dialog.getByRole('button', { name: 'Try again' }).click();
    await expect.poll(() => preflights.length).toBe(2);
    await expect(alert).toBeVisible();
    await dialog.getByRole('button', { name: 'Continue without checking' }).click();
    await expect(
      dialog.getByRole('heading', { name: 'Key not verified' }),
    ).toBeVisible();
    await dialog.getByRole('button', { name: 'Add upstream' }).click();
    await expect(dialog).toBeHidden();
    // Amended (CRT-08 wins): a skipped check makes zero outbound calls, so
    // the pane reads K2 "Key not checked yet", not K3.
    await page.getByRole('tab', { name: 'Connection', exact: true }).click();
    await expect(connection(page).getByText('Key not checked')).toBeVisible();
    await expect(page.getByText('Last check failed')).toHaveCount(0);
    expect(await toasts.errorCount()).toBe(0);
  });

  test('UI-D-16: cc-lb request failure is one danger alert, no toast', async ({
    page,
    toasts,
  }) => {
    await page.route(
      (url) => url.pathname === PREFLIGHT,
      (route) => route.abort('connectionrefused'),
    );
    const dialog = await openApiKeyDialog(page);
    await pasteInto(keyField(dialog), apiKey('d16'));
    const alert = dialog.getByRole('alert');
    await expect(alert).toHaveCount(1);
    await expect(alert).toContainText("cc-lb couldn't check the key:");
    await expect(
      alert.getByRole('button', { name: 'Try again' }),
    ).toBeVisible();
    expect(await toasts.count()).toBe(0);
  });

  test('UI-D-27 / UI-AY-04: custom endpoint disclosure and focus', async ({
    page,
  }) => {
    const dialog = await openApiKeyDialog(page);
    await expect(dialog.getByRole('textbox', { name: /Base URL/ })).toHaveCount(
      0,
    );
    const opener = dialog.getByRole('button', {
      name: 'Use a custom endpoint',
    });
    await expect(opener).toHaveAttribute('aria-expanded', 'false');
    const controls = await opener.getAttribute('aria-controls');
    await opener.click();
    const field = dialog.getByRole('textbox', { name: /Base URL/ });
    await expect(field).toHaveValue('');
    await expect(field).toBeFocused();
    await expect(field).toHaveAttribute('id', controls ?? '');
    const fold = dialog.getByRole('button', {
      name: 'Use the default endpoint',
    });
    await expect(fold).toHaveAttribute('aria-expanded', 'true');
    await fold.click();
    await expect(
      dialog.getByRole('button', { name: 'Use a custom endpoint' }),
    ).toBeFocused();
  });

  test('UI-D-31: a hidden character inside the key never leaves the browser', async ({
    page,
  }) => {
    const preflights = recordPreflights(page);
    const dialog = await openApiKeyDialog(page);
    for (const hidden of ['\u200B', '\u00A0']) {
      await keyField(dialog).fill('');
      await pasteInto(keyField(dialog), `sk-ant-api03-ab${hidden}cd0123456789`);
      await expect(
        dialog.getByText(
          'Keys contain only letters, digits, - and _. Paste it again.',
        ),
      ).toBeVisible();
      await expect(dialog.getByRole('alert')).toHaveCount(0);
    }
    expect(preflights).toHaveLength(0);
  });

  test('UI-D-32: server invalid_input on the key is the Key field error', async ({
    page,
    routeEnvelope,
    toasts,
  }) => {
    await routeEnvelope(
      PREFLIGHT,
      400,
      {
        error: 'invalid_input',
        field: 'api_key_value',
        reason: 'API keys contain no spaces or line breaks',
      },
      'POST',
    );
    const dialog = await openApiKeyDialog(page);
    await pasteInto(keyField(dialog), apiKey('d32'));
    await expect(
      dialog.getByText('API keys contain no spaces or line breaks'),
    ).toBeVisible();
    await expect(keyField(dialog)).toHaveAttribute('aria-invalid', 'true');
    await expect(dialog.getByRole('alert')).toHaveCount(0);
    await expect(dialog.getByRole('button', { name: 'Try again' })).toHaveCount(
      0,
    );
    expect(await toasts.count()).toBe(0);
  });
});

test.describe('workspace step and Finish', () => {
  test('UI-D-17: a bound key on a custom endpoint', async ({ page, fake }) => {
    const key = apiKey('d17');
    await fake.setKeyPolicies({ [key]: { bound_workspace: BOUND_ID } });
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    await pasteInto(keyField(dialog), key);
    await expect(dialog.getByText('Key verified')).toBeVisible();
    await expect(railSteps(dialog)).toHaveCount(4);
    await expect(dialog.getByText('Accepted by your endpoint')).toBeVisible();
    await expect(dialog.getByText('Fixed by the key')).toBeVisible();
    await expect(dialog.getByText('wrkspc_…ZZ9q')).toBeVisible();
    await expect(dialog.getByText('Estimated', { exact: true })).toBeVisible();
    await expect(
      dialog.getByText(
        'Usage stays estimated: reports need api.anthropic.com.',
      ),
    ).toBeVisible();
  });

  test('UI-D-18: an org key picks a workspace from the list', async ({
    page,
    routeEnvelope,
  }) => {
    const preflights = recordPreflights(page);
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('ok'), 'POST');
    const dialog = await openApiKeyDialog(page);
    const key = apiKey('d18');
    await pasteInto(keyField(dialog), key);
    await expect(
      dialog.getByRole('heading', { name: 'Pick a workspace' }),
    ).toBeVisible();
    await expect(
      dialog.getByText(
        'Choose the workspace requests are billed to.',
      ),
    ).toBeVisible();
    // Nothing is preselected: Continue waits for an explicit choice.
    const continueButton = dialog.getByRole('button', { name: 'Continue' });
    await expect(currentRailStep(dialog)).toContainText(
      'Workspace',
    );
    await expect(continueButton).toBeDisabled();
    const sdk = uiSdkFor(page);
    const workspaceSelect = { component: 'select', label: 'Workspace' };
    await dialog.getByRole('combobox', { name: 'Workspace' }).click();
    const readOpenWorkspace = () =>
      sdk.read({ ...workspaceSelect, state: { open: true } });
    await expect.poll(readOpenWorkspace).toHaveLength(1);
    const controls = await readOpenWorkspace();
    const ref = controls[0]!.ref;
    expect(await sdk.act({
      target: { ...workspaceSelect, ref },
      action: 'setOpen',
      args: [false],
    })).toEqual({ ok: true });
    await expect(page.getByRole('option', { name: /Production/ })).toBeHidden();
    await expect(continueButton).toBeDisabled();
    expect(await sdk.changes()).toContainEqual(expect.objectContaining({
      ref, component: 'select', key: 'open', source: 'agent',
    }));

    expect(await sdk.act({
      target: { ...workspaceSelect, ref },
      action: 'setOpen',
      args: [true],
    })).toEqual({ ok: true });
    await expect.poll(readOpenWorkspace).toHaveLength(1);
    await page.getByRole('option', { name: /Production/ }).click();
    await expect
      .poll(() =>
        sdk.read({
          ...workspaceSelect,
          state: { open: false, value: PRODUCTION_WORKSPACE.id },
        }),
      )
      .toHaveLength(1);
    await expect(primaryButtons(dialog)).toHaveText(['Continue']);
    await routeEnvelope(PREFLIGHT, 200, orgSelected('ok'), 'POST');
    await continueButton.click();
    await expect(dialog.getByText('Key verified')).toBeVisible();
    await expect(currentRailStep(dialog)).toContainText(
      'Name',
    );
    await expect(primaryButtons(dialog)).toHaveText(['Add upstream']);
    expect(preflights.at(-1)).toEqual({
      api_key_value: key,
      workspace_id: PRODUCTION_WORKSPACE.id,
    });
    await expect(dialog.getByText('Production')).toBeVisible();
    await expect(dialog.getByText('Reported by Anthropic')).toBeVisible();
    await expect(dialog.getByText('Service account')).toBeVisible();
  });

  test('UI-D-19: list denied → manual id with Console help', async ({
    page,
    routeEnvelope,
  }) => {
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('denied'), 'POST');
    const dialog = await openApiKeyDialog(page);
    await pasteInto(keyField(dialog), apiKey('d19'));
    await expect(
      dialog.getByText(
        'Paste the ID of the workspace requests are billed to.',
      ),
    ).toBeVisible();
    await expect(dialog.getByPlaceholder('wrkspc_…')).toBeFocused();
    await expect(
      dialog.getByText("This key's account lacks the role to list workspaces."),
    ).toBeVisible();
    const link = dialog.getByRole('link', {
      name: /Open Workspaces in Console/,
    });
    await expect(link).toHaveAttribute(
      'href',
      'https://platform.claude.com/settings/workspaces',
    );
    await expect(link).toHaveAttribute('target', '_blank');
    await expect(link).toHaveAttribute('rel', /noopener/);
    await expect(
      dialog.getByRole('button', { name: 'Re-check' }),
    ).toBeVisible();
  });

  test('UI-D-20: a custom endpoint cannot list workspaces', async ({
    page,
    fake,
  }) => {
    const key = apiKey('d20');
    const workspace = 'wrkspc_01CustomHostWorkspace77';
    await fake.setKeyPolicies({
      [key]: {
        requires_workspace: true,
        workspaces: [{ id: workspace, name: 'Custom' }],
      },
    });
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    await pasteInto(keyField(dialog), key);
    await expect(
      dialog.getByText(
        'Workspace lists need api.anthropic.com. Paste the ID instead.',
      ),
    ).toBeVisible();
    await dialog.getByPlaceholder('wrkspc_…').fill(workspace);
    await dialog.getByRole('button', { name: 'Continue' }).click();
    await expect(dialog.getByText('Key verified')).toBeVisible();
    await expect(
      dialog.getByText(
        'Usage stays estimated: reports need api.anthropic.com.',
      ),
    ).toBeVisible();
  });

  test('UI-D-21: list error → Re-check asks again', async ({
    page,
    routeEnvelope,
  }) => {
    const preflights = recordPreflights(page);
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('error'), 'POST');
    const dialog = await openApiKeyDialog(page);
    await pasteInto(keyField(dialog), apiKey('d21'));
    await expect(
      dialog.getByText(
        "Anthropic didn't return the list. Re-check, or paste the ID.",
      ),
    ).toBeVisible();
    expect(preflights).toHaveLength(1);
    await dialog.getByRole('button', { name: 'Re-check' }).click();
    await expect.poll(() => preflights.length).toBe(2);
  });

  test('UI-D-22: a malformed id never leaves the browser', async ({
    page,
    routeEnvelope,
  }) => {
    const preflights = recordPreflights(page);
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('denied'), 'POST');
    const dialog = await openApiKeyDialog(page);
    await pasteInto(keyField(dialog), apiKey('d22'));
    const input = dialog.getByPlaceholder('wrkspc_…');
    await input.fill('ws_123');
    await dialog.getByRole('button', { name: 'Continue' }).click();
    await expect(
      dialog.getByText('Workspace IDs start with wrkspc_.'),
    ).toBeVisible();
    await expect(input).toHaveValue('ws_123');
    expect(preflights).toHaveLength(1);
  });

  test('UI-D-23: an unknown workspace is one warning alert; the value stays', async ({
    page,
    fake,
  }) => {
    const key = apiKey('d23');
    await fake.setKeyPolicies({
      [key]: {
        requires_workspace: true,
        workspaces: [{ id: 'wrkspc_01KnownWorkspace0000', name: 'Known' }],
      },
    });
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    await pasteInto(keyField(dialog), key);
    const input = dialog.getByPlaceholder('wrkspc_…');
    const unknown = 'wrkspc_01UnknownWorkspace404';
    await input.fill(unknown);
    await dialog.getByRole('button', { name: 'Continue' }).click();
    const alert = dialog.getByRole('alert');
    await expect(alert).toHaveCount(1);
    await expect(alert).toHaveText(
      `This key can't see workspace ${unknown}. Check the ID, or whether the key's account has access.`,
    );
    await expect(input).toHaveValue(unknown);
    await expect(
      dialog.getByRole('button', { name: 'Continue' }),
    ).toBeEnabled();
  });

  test('UI-D-24 / UI-D-25: usage fact and its one fix on Finish', async ({
    page,
    routeEnvelope,
  }) => {
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('ok'), 'POST');
    const dialog = await openApiKeyDialog(page);
    await pasteInto(keyField(dialog), apiKey('d24'));
    // The paste check must be answered before the next envelope replaces it.
    await expect(
      dialog.getByRole('heading', { name: 'Pick a workspace' }),
    ).toBeVisible();
    await dialog.getByRole('combobox', { name: 'Workspace' }).click();
    await page.getByRole('option', { name: /Production/ }).click();
    await routeEnvelope(PREFLIGHT, 200, orgSelected('denied'), 'POST');
    await dialog.getByRole('button', { name: 'Continue' }).click();
    await expect(dialog.getByText('Estimated', { exact: true })).toBeVisible();
    await expect(
      dialog.getByText(
        /org role to Admin/,
      ),
    ).toBeVisible();

    await dialog.getByRole('button', { name: 'Back' }).click();
    await routeEnvelope(PREFLIGHT, 200, orgSelected('error'), 'POST');
    await dialog.getByRole('button', { name: 'Continue' }).click();
    await expect(dialog.getByText('Estimated for now')).toBeVisible();
    await expect(
      dialog.getByText(
        "Anthropic didn't answer the usage check. Re-check it later to get reported usage.",
      ),
    ).toBeVisible();
  });

  test('UI-D-26: Name and add persists the checked access', async ({
    page,
    fake,
    adminApi,
    toasts,
  }) => {
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    const key = apiKey('d26');
    await pasteInto(keyField(dialog), key);
    const name = dialog.getByRole('textbox', { name: /Upstream name/ });
    await expect(name).toHaveValue('Anthropic API key');
    await name.fill('e2e-d26-key');
    const create = page.waitForResponse((response) =>
      new URL(response.url()).pathname === '/admin/v1/upstreams' &&
      response.request().method() === 'POST',
    );
    const install = page.waitForResponse((response) =>
      new URL(response.url()).pathname.endsWith('/api-key') &&
      response.request().method() === 'PUT',
    );
    await dialog.getByRole('button', { name: 'Add upstream' }).click();
    const created = await create;
    expect(created.status()).toBe(201);
    expect(created.request().postDataJSON()).not.toHaveProperty('api_key_value');
    expect(created.request().postDataJSON()).not.toHaveProperty('base_url');
    const shell = await created.json();
    expect(shell.base_url).toBeNull();
    const installed = await install;
    expect(installed.status()).toBe(200);
    expect(new URL(installed.url()).pathname).toBe(`/admin/v1/upstreams/${shell.id}/api-key`);
    expect(installed.request().headers()['if-match']).toBe(`W/"${shell.spec_revision}"`);
    expect(installed.request().postDataJSON()).toMatchObject({
      api_key_value: key,
      base_url: fake.url,
    });
    await expect(dialog).toBeHidden();
    await expect(page).toHaveURL(/selectedId=/);
    await expect
      .poll(() => toasts.texts())
      .toContainEqual(expect.stringContaining('e2e-d26-key added'));
    expect(await toasts.errorCount()).toBe(0);
    await page.getByRole('tab', { name: 'Connection', exact: true }).click();
    await expect(page.getByText('Accepted by your endpoint').first()).toBeVisible();
    const row = (await liveUpstreams(adminApi)).find(
      (u) => u.name === 'e2e-d26-key',
    );
    // The server stores a parsed URL, so a bare origin gains its root path.
    expect(row?.base_url).toBe(new URL(fake.url).href);
    expect(row?.api_key_access?.verified).toBe(true);
    expect(row?.api_key_access?.inference).toBe('ok');
  });

  test('UI-D-29: the Guide step', async ({ page }) => {
    const dialog = await openApiKeyDialog(page);
    await dialog.getByRole('button', { name: "Don't have a key?" }).click();
    await expect(
      dialog.getByRole('heading', { name: 'Create the key' }),
    ).toBeVisible();
    await expect(dialog.getByRole('radio')).toHaveCount(2);
    await expect(
      dialog.locator('label', { hasText: 'Full access' }),
    ).toContainText('Recommended');
    const console = dialog.getByRole('link', {
      name: /Open the API keys page/,
    });
    await expect(console).toHaveAttribute(
      'href',
      'https://platform.claude.com/settings/keys',
    );
    await expect(console).toHaveAttribute('target', '_blank');
    await expect(console).toHaveAttribute('rel', /noopener/);
    await expect(primaryButtons(dialog)).toHaveText([
      'I have the key',
    ]);
    // Entering from a rejection and continuing clears the rejected key.
    await dialog.getByRole('button', { name: 'I have the key' }).click();
    await pasteInto(keyField(dialog), 'sk-ant-admin01-rejectedThenGuide0');
    await dialog.getByRole('button', { name: 'How to create a key' }).click();
    await dialog
      .getByRole('button', { name: 'I have the key' })
      .click();
    await expect(keyField(dialog)).toHaveValue('');
  });

  test('UI-D-30: abandoning at each step creates nothing; focus returns', async ({
    page,
    fake,
    adminApi,
  }) => {
    await openUpstreams(page);
    const trigger = page.getByRole('button', { name: 'Add upstream' }).first();
    const steps: Array<(dialog: Locator) => Promise<void>> = [
      async () => {},
      async (dialog) => {
        await dialog.getByRole('button', { name: /^Anthropic\b/ }).click();
      },
      async (dialog) => {
        await dialog.getByRole('button', { name: /^Anthropic\b/ }).click();
        await dialog.getByRole('button', { name: /^API key\b/ }).click();
      },
      async (dialog) => {
        await dialog.getByRole('button', { name: /^Anthropic\b/ }).click();
        await dialog.getByRole('button', { name: /^API key\b/ }).click();
        await useCustomEndpoint(dialog, fake.url);
        await pasteInto(keyField(dialog), apiKey('d30'));
        await expect(dialog.getByText('Key verified')).toBeVisible();
      },
    ];
    for (const [index, reach] of steps.entries()) {
      await trigger.click();
      const dialog = page.getByRole('dialog');
      await reach(dialog);
      if (index % 2 === 0) {
        await dialog.getByRole('button', { name: 'Cancel' }).click();
      } else {
                await page.keyboard.press('Escape');
      }
      // Only an entered key is worth a question.
      if (index === steps.length - 1) await discardChanges(page);

      await expect(dialog).toBeHidden();
      await expect(trigger).toBeFocused();
    }
    expect(await liveUpstreams(adminApi)).toHaveLength(0);
  });

  test('UI-D-33: a key revoked between Check and Add', async ({
    page,
    fake,
    adminApi,
    toasts,
  }) => {
    const key = apiKey('d33');
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    await pasteInto(keyField(dialog), key);
    await expect(dialog.getByText('Key verified')).toBeVisible();
    await fake.setKeyPolicies({
      [key]: { models: STATUS_401, count_tokens: STATUS_401 },
    });
    await dialog.getByRole('button', { name: 'Add upstream' }).click();
    await expect(
      dialog.getByText('Your endpoint rejected this key.'),
    ).toBeVisible();
    await expect(currentRailStep(dialog)).toContainText('Key');
    await expect(dialog.getByRole('alert')).toHaveCount(1);
    expect(await toasts.count()).toBe(0);
    const shells = await liveUpstreams(adminApi);
    expect(shells).toHaveLength(1);
    expect(shells[0]?.api_key_access).toBeUndefined();

    await fake.clearKeyPolicies();
    await pasteInto(keyField(dialog), key);
    await expect(dialog.getByText('Key verified')).toBeVisible();
    await dialog.getByRole('button', { name: 'Add upstream' }).click();
    await expect(dialog).toBeHidden();
    const installed = await liveUpstreams(adminApi);
    expect(installed).toHaveLength(1);
    expect(installed[0]?.id).toBe(shells[0]?.id);
    expect(installed[0]?.api_key_access?.verified).toBe(true);
  });
});

test.describe('accessibility, toasts, layout', () => {
  test('UI-AY-01: focus lands on each step’s input and returns to the trigger', async ({
    page,
    routeEnvelope,
  }) => {
    await openUpstreams(page);
    const trigger = page.getByRole('button', { name: 'Add upstream' }).first();
    await trigger.click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: /^Anthropic\b/ }).click();
    await dialog.getByRole('button', { name: /^API key\b/ }).click();
    await expect(keyField(dialog)).toBeFocused();
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('denied'), 'POST');
    await pasteInto(keyField(dialog), apiKey('ay01'));
    await expect(dialog.getByPlaceholder('wrkspc_…')).toBeFocused();
    await routeEnvelope(PREFLIGHT, 200, orgSelected('ok'), 'POST');
    await dialog.getByPlaceholder('wrkspc_…').fill(PRODUCTION_WORKSPACE.id);
    await dialog.getByRole('button', { name: 'Continue' }).click();
    await expect(
      dialog.getByRole('textbox', { name: /Upstream name/ }),
    ).toBeFocused();
    await page.keyboard.press('Escape');
    await discardChanges(page);
    await expect(dialog).toBeHidden();
    await expect(trigger).toBeFocused();
  });

  test('UI-AY-02: keyboard-only add', async ({ page, fake, adminApi }) => {
    await openUpstreams(page);
    const trigger = page.getByRole('button', { name: 'Add upstream' }).first();
    await trigger.focus();
    await page.keyboard.press('Enter');
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: /^Anthropic\b/ }).press('Enter');
    await dialog.getByRole('button', { name: /^Subscription\b/ }).focus();
    await page.keyboard.press('Tab');
    await expect(
      dialog.getByRole('button', { name: /^API key\b/ }),
    ).toBeFocused();
    await page.keyboard.press('Space');
    await expect(keyField(dialog)).toBeFocused();
    // Reach the disclosure by keyboard: it is the last row of the step.
    await dialog.getByRole('button', { name: 'Use a custom endpoint' }).focus();
    await page.keyboard.press('Enter');
    await page.keyboard.type(fake.url);
    // Base URL → "Don't have a key?" → the key field.
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('Shift+Tab');
    await expect(keyField(dialog)).toBeFocused();
    await pasteInto(keyField(dialog), apiKey('ay02'));
    const name = dialog.getByRole('textbox', { name: /Upstream name/ });
    await expect(name).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(dialog).toBeHidden();
    expect(await liveUpstreams(adminApi)).toHaveLength(1);
  });

  test('UI-TS-01: happy paths raise zero error toasts', async ({
    page,
    fake,
    toasts,
  }) => {
    const dialog = await openApiKeyDialog(page);
    await useCustomEndpoint(dialog, fake.url);
    await pasteInto(keyField(dialog), apiKey('ts01'));
    await dialog
      .getByRole('textbox', { name: /Upstream name/ })
      .fill('e2e-ts01');
    await dialog.getByRole('button', { name: 'Add upstream' }).click();
    await expect(dialog).toBeHidden();
    await page.getByRole('tab', { name: 'Connection', exact: true }).click();
    await page.getByRole('button', { name: 'Replace key' }).first().click();
    const replace = page.getByRole('dialog');
    await pasteInto(keyField(replace), apiKey('ts01b'));
    await replace.getByRole('button', { name: 'Save key' }).click();
    await expect(replace).toBeHidden();
    await page.getByRole('button', { name: 'Re-check' }).first().click();
    await expect(page.getByText('Accepted by your endpoint').first()).toBeVisible();
    for (const range of ['7d', '30d', '24h']) {
      const option = page.getByRole('radio', { name: range });
      if ((await option.count()) > 0) await option.first().click();
    }
    const texts = await toasts.texts();
    expect(texts).toContainEqual(expect.stringContaining('e2e-ts01 added'));
    expect(texts).toContainEqual(
      expect.stringContaining('Key replaced on e2e-ts01'),
    );
    expect(await toasts.errorCount()).toBe(0);
  });

  test('UI-TS-02: expected refusals are inline only', async ({
    page,
    fake,
    routeEnvelope,
    toasts,
  }) => {
    const dialog = await openApiKeyDialog(page);
    for (const key of [
      'sk-ant-admin01-refusalAdmin0000000',
      'sk-ant-api01-refusalEnterprise0000',
      'sk-ant-oat01-refusalOauth00000000',
    ]) {
      await keyField(dialog).fill('');
      await pasteInto(keyField(dialog), key);
      await expect(dialog.getByRole('alert')).toBeVisible();
    }
    await keyField(dialog).fill('');
    await routeEnvelope(
      PREFLIGHT,
      200,
      preflightWire({
        verdict: 'rejected',
        inference: 'denied',
        remediation: ['key_invalid'],
      }),
      'POST',
    );
    await pasteInto(keyField(dialog), apiKey('ts02a'));
    await expect(dialog.getByRole('alert')).toBeVisible();
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('denied'), 'POST');
    await keyField(dialog).fill('');
    await pasteInto(keyField(dialog), apiKey('ts02b'));
    // The paste check must be answered before the next envelope replaces it.
    await expect(dialog.getByPlaceholder('wrkspc_…')).toBeVisible();
    await routeEnvelope(
      PREFLIGHT,
      200,
      preflightWire({
        verdict: 'needs_workspace',
        keyClass: 'org_scoped',
        workspaceList: 'denied',
        remediation: ['workspace_not_found'],
      }),
      'POST',
    );
    await dialog
      .getByPlaceholder('wrkspc_…')
      .fill('wrkspc_01Missing0000000000');
    await dialog.getByRole('button', { name: 'Continue' }).click();
    await expect(dialog.getByRole('alert')).toBeVisible();
    await dialog.getByRole('button', { name: 'Cancel' }).click();
    // The dialog's history entry goes too; a load started before is aborted.
    await expect.poll(() => page.evaluate(() => window.history.state?.overlayEntry)).toBeUndefined();

    // Unreachable (FX-DEAD) and a save-time rejection (UI-D-33).
    await page.unrouteAll({ behavior: 'wait' });
    const second = await openApiKeyDialog(page);
    await useCustomEndpoint(second, e2eState().deadUrl);
    await pasteInto(keyField(second), apiKey('ts02c'));
    await expect(second.getByRole('alert')).toBeVisible();
    await second.getByRole('textbox', { name: /Base URL/ }).fill(fake.url);
    const revoked = apiKey('ts02d');
    await keyField(second).fill('');
    await pasteInto(keyField(second), revoked);
    await expect(second.getByText('Key verified')).toBeVisible();
    await fake.setKeyPolicies({
      [revoked]: { models: STATUS_401, count_tokens: STATUS_401 },
    });
    await second.getByRole('button', { name: 'Add upstream' }).click();
    await expect(second.getByRole('alert')).toBeVisible();
    expect(await toasts.count()).toBe(0);
  });

  test('UI-MB-01: no horizontal overflow at 390 on any step', async ({
    page,
    routeEnvelope,
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const fits = async () =>
      expect(
        await page.evaluate(() => document.documentElement.scrollWidth),
      ).toBeLessThanOrEqual(390);
    await openUpstreams(page);
    await page.getByRole('button', { name: 'Add upstream' }).first().click();
    const dialog = page.getByRole('dialog');
    await fits();
    await dialog.getByRole('button', { name: /^Anthropic\b/ }).click();
    await fits();
    await dialog.getByRole('button', { name: /^API key\b/ }).click();
    await fits();
    await dialog.getByRole('button', { name: "Don't have a key?" }).click();
    await fits();
    await dialog.getByRole('button', { name: 'I have the key' }).click();
    await useCustomEndpoint(
      dialog,
      'https://a-very-long-proxy-hostname.internal.example.com/some/deep/path',
    );
    await fits();
    await dialog
      .getByRole('button', { name: 'Use the default endpoint' })
      .click();
    await routeEnvelope(PREFLIGHT, 200, orgNeedsWorkspace('denied'), 'POST');
    await pasteInto(keyField(dialog), apiKey('mb01'));
    await expect(dialog.getByPlaceholder('wrkspc_…')).toBeVisible();
    await fits();
    await routeEnvelope(PREFLIGHT, 200, orgSelected('denied'), 'POST');
    await dialog.getByPlaceholder('wrkspc_…').fill(PRODUCTION_WORKSPACE.id);
    await dialog.getByRole('button', { name: 'Continue' }).click();
    await expect(dialog.getByText('Key verified')).toBeVisible();
    await fits();
  });
});
