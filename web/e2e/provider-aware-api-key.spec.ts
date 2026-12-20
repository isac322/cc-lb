import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { expect, test, uiSdkFor } from './ui-sdk';

test('provider-aware API-key create flow at supported widths', async ({ page }) => {
  const created: Array<Record<string, unknown>> = [];
  const installs: Array<{ path: string; ifMatch?: string; body: unknown }> = [];
  const shells = new Map<string, Record<string, unknown>>();

  await page.addInitScript(() => {
    localStorage.setItem('cc-lb-admin-token', 'qa');
  });
  await page.route('**/admin/**', async (route) => {
    const request = route.request();
    const { pathname } = new URL(request.url());
    const json = (body: unknown, status = 200) =>
      route.fulfill({
        status,
        contentType: 'application/json',
        body: JSON.stringify(body),
      });

    if (pathname === '/admin/v1/auth/session') {
      return json({
        authority: 'qa',
        subject: 'qa',
        kind: 'human',
        provider_id: 'qa',
        email: null,
        display_name: 'QA',
        expires_at_unix_secs: 2_000_000_000,
        auth_mode: 'static_token',
        ...ENROLLED_SESSION_POLICY,
      });
    }
    if (pathname === '/admin/v1/upstreams' && request.method() === 'GET') {
      return json({ upstreams: [] });
    }
    if (pathname === '/admin/v1/status') {
      return json({
        version: 'qa',
        git_sha: 'qa',
        uptime_secs: 1,
        build: { rust_version: 'qa', profile: 'debug', target: 'qa' },
        generation: 1,
        upstreams: [],
      });
    }
    if (pathname === '/admin/v1/upstreams/preflight') {
      return json({
        verdict: 'ok',
        key_hint: 'provider-...-test',
        classification: {
          key_class: 'unknown',
          needs_workspace: false,
          workspace: { mode: 'required' },
          key_type: 'personal',
        },
        workspaces: { state: 'not_applicable', items: [] },
        capabilities: {
          inference: 'ok',
          workspace_list: 'not_applicable',
          usage_report: 'not_applicable',
          api_key_resolution: 'not_applicable',
        },
        remediation: [],
        checked_at: 2_000_000_000,
      });
    }
    if (pathname === '/admin/v1/upstreams' && request.method() === 'POST') {
      const body = JSON.parse(request.postData() ?? '{}') as Record<
        string,
        unknown
      >;
      created.push(body);
      const id = `qa-${created.length}`;
      const shell = {
        id,
        name: body.name,
        kind: body.kind,
        enabled: true,
        spec_revision: 1,
        base_url: null,
        warmup_enabled: false,
        warmup_dialect_plugin: null,
        status: {
          last_apply_error: null,
          last_apply_at_unix_secs: null,
          last_warmup_at_unix_secs: null,
        },
      };
      shells.set(id, shell);
      return json(shell, 201);
    }
    const install = pathname.match(/^\/admin\/v1\/upstreams\/([^/]+)\/api-key$/);
    if (install && request.method() === 'PUT') {
      const shell = shells.get(install[1]!);
      if (!shell) return json({ error: 'upstream_not_found' }, 404);
      installs.push({
        path: pathname,
        ifMatch: request.headers()['if-match'],
        body: request.postDataJSON(),
      });
      return json({
        ...shell,
        base_url: request.postDataJSON().base_url ?? null,
        spec_revision: 2,
      });
    }
    return json({});
  });

  for (const width of [390, 768, 1440]) {
    await page.setViewportSize({ width, height: 900 });
    await page.goto('/upstreams');
    await page.getByRole('button', { name: 'Add upstream' }).first().click();
    const dialog = page.getByRole('dialog', { name: 'New upstream' });
    const sdk = uiSdkFor(page);
    const wizard = {
      component: 'dialog',
      label: 'New upstream',
      state: { open: true },
    };
    const readWizard = () => sdk.read(wizard);
    await expect(
      dialog.getByRole('heading', { name: 'Choose provider' }),
    ).toBeVisible();
    await dialog.getByRole('button', { name: /OpenAI/ }).click();
    await expect(
      dialog.getByRole('heading', { name: 'How to connect' }),
    ).toBeVisible();

    if (width === 1440) {
      // Cancel a draft before entering a credential, then start fresh.
      const controls = await readWizard();
      expect(controls).toMatchObject([{ open: true }]);
      const ref = controls[0]!.ref;
      expect(await sdk.act({
        target: { ...wizard, ref },
        action: 'setOpen',
        args: [false],
      })).toEqual({ ok: true });
      await expect(dialog).toBeHidden();
      await expect.poll(readWizard).toHaveLength(0);
      expect(await sdk.changes()).toContainEqual(expect.objectContaining({
        ref, component: 'dialog', key: 'open', source: 'agent',
      }));
      expect(created).toHaveLength(2);
      expect(installs).toHaveLength(2);
      await page.getByRole('button', { name: 'Add upstream' }).first().click();
      await expect(dialog.getByRole('heading', { name: 'Choose provider' })).toBeVisible();
      await dialog.getByRole('button', { name: /OpenAI/ }).click();
    }
    await dialog.getByRole('button', { name: /API key.*OpenAI Platform/ }).click();
    await expect(dialog).toContainText('https://api.openai.com');
    await dialog
      .getByPlaceholder('Paste the provider key')
      .fill('sk-proj-browser-qa');
    await dialog.getByRole('button', { name: 'Check key' }).click();
    await expect(dialog).toContainText('OpenAI key verified');
    await expect(dialog).not.toContainText('sk-ant-');
    await expect.poll(readWizard).toHaveLength(1);
    if (process.env.PROVIDER_AWARE_SCREENSHOT_DIR) {
      await page.screenshot({
        path: `${process.env.PROVIDER_AWARE_SCREENSHOT_DIR}/provider-aware-${width}.png`,
        fullPage: true,
      });
    }
    await dialog.getByLabel('Project ID').fill('proj-browser');
    await dialog.getByLabel('Upstream name').fill(`OpenAI browser ${width}`);
    await dialog.getByRole('button', { name: 'Add upstream' }).click();
    await expect(dialog).toBeHidden();
    await expect.poll(readWizard).toHaveLength(0);
    await page.reload();
  }

  expect(created).toHaveLength(3);
  expect(
    created.every(
      (body) =>
        body.kind === 'openai_api_key' &&
        body.project_id === 'proj-browser' &&
        !('api_key_value' in body),
    ),
  ).toBe(true);
  expect(installs).toEqual(
    [1, 2, 3].map((id) => ({
      path: `/admin/v1/upstreams/qa-${id}/api-key`,
      ifMatch: 'W/"1"',
      body: { api_key_value: 'sk-proj-browser-qa' },
    })),
  );
});
