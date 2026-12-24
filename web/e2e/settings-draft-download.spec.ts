import { readFile } from 'node:fs/promises';
import type { AuthSession, ConfigEditorResponse, ConfigValidationReport } from '../src/lib/api';
import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { expect, type Page, test, uiSdkFor } from './ui-sdk';

const DOWNLOAD_PATH = '/admin/v1/config/draft/download';
const SAVED_AT = 1_790_000_000;
const INITIAL_CONFIG = { timeouts: { upstream_total_secs: 600 } };
const DRAFT = { timeouts: { upstream_total_secs: 601 } };
const TOML = '[timeouts]\nupstream_total_secs = 601\n';

async function mockSettingsApi(page: Page) {
  let revision = 1;
  let draft: ConfigEditorResponse['draft'] = null;
  let validation: ConfigValidationReport | null = null;

  await page.addInitScript(() => {
    localStorage.setItem('cc-lb-admin-token', 'mock-token');
  });
  await page.route('**/admin/**', (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    const json = (value: unknown) => route.fulfill({ json: value });

    switch (`${request.method()} ${path}`) {
      case 'GET /admin/v1/auth/session':
        return json({
          ...ENROLLED_SESSION_POLICY,
          authority: 'e2e',
          subject: 'test',
          kind: 'human',
          provider_id: 'static',
          email: null,
          display_name: 'Test operator',
          expires_at_unix_secs: null,
          auth_mode: 'static_token',
        } satisfies AuthSession);
      case 'GET /admin/health':
        return json({ status: 'ok', version: 'e2e' });
      case 'GET /admin/v1/status':
        return json({ status: 'ok', version: 'e2e', uptime_secs: 1, upstreams: [] });
      case 'GET /admin/v1/upstreams':
      case 'GET /admin/v1/subscription-quotas/latest':
        return json({ upstreams: [] });
      case 'GET /admin/v1/principals':
        return json({ principals: [] });
      case 'GET /admin/v1/config/history':
        return json({ entries: [] });
      case 'GET /admin/v1/config/editor':
        return json({
          schema: {
            type: 'object',
            properties: {
              timeouts: {
                type: 'object',
                properties: { upstream_total_secs: { type: 'integer', minimum: 1 } },
              },
            },
          },
          default_config: INITIAL_CONFIG,
          file_config: INITIAL_CONFIG,
          effective_config: INITIAL_CONFIG,
          draft,
          revision,
          saved_at_unix_secs: draft ? SAVED_AT : null,
          last_validated_revision: validation?.revision ?? null,
          last_validation: validation,
          file: {
            path: '/etc/cc-lb/config.toml',
            mode: 'writable',
            exists: true,
            fingerprint: 'fixture',
            reason: null,
          },
          overrides: [],
        } satisfies ConfigEditorResponse);
      case 'PUT /admin/v1/config/draft':
        expect(request.postDataJSON()).toEqual({ draft: DRAFT, expected_revision: revision });
        draft = DRAFT;
        return json({ revision: ++revision, saved_at_unix_secs: SAVED_AT });
      case 'POST /admin/v1/config/draft/validate': {
        expect(draft).not.toBeNull();
        expect(request.postDataJSON()).toEqual({ expected_revision: revision });
        const valid = { valid: true, issues: [] };
        validation = { revision, file: valid, effective: valid, filesystem: [], overrides: [] };
        return json(validation);
      }
      case `POST ${DOWNLOAD_PATH}`:
        expect(validation?.revision).toBe(revision);
        return route.fulfill({
          contentType: 'application/toml',
          headers: { 'Content-Disposition': 'attachment; filename="cc-lb.toml"' },
          body: TOML,
        });
      default:
        return route.fulfill({ status: 404 });
    }
  });
}

for (const activation of ['first mouse click', 'keyboard activation', 'SDK activation'] as const) {
  test(`Settings checks and downloads the stored draft on ${activation}`, async ({ page }) => {
    await mockSettingsApi(page);
    await page.goto('/settings?field=timeouts.upstream_total_secs');
    await page.getByRole('textbox', { name: 'Upstream total timeout' }).fill('601');
    await page.getByRole('combobox', { name: 'Upstream total timeout, unit' }).click();
    await page.getByRole('option', { name: 'seconds' }).click();
    await page.getByRole('button', { name: 'More ways to save' }).click();
    await page.getByRole('menuitem', { name: /^Save draft only/ }).click();
    await expect(page.getByText('Draft saved')).toBeVisible();

    await page.getByRole('link', { name: 'History and backup' }).click();
    const download = page.getByRole('button', { name: 'Download TOML' });
    await expect(download).toBeEnabled();
    const sdk = uiSdkFor(page);
    const downloadButton = { component: 'button', label: 'Download TOML' };
    await expect.poll(async () =>
      (await sdk.read(downloadButton)).map(({ actions }) => actions.includes('press')),
    ).toEqual([true]);

    await download.scrollIntoViewIfNeeded();
    const box = await download.boundingBox();
    if (!box) throw new Error('Download TOML button has no bounding box');

    // Don't hover or focus the action before the first pointer press. That
    // would engage the Hint before the gesture and hide the regression.
    const [request, file] = await Promise.all([
      page.waitForRequest((req) => new URL(req.url()).pathname === DOWNLOAD_PATH, { timeout: 5_000 }),
      page.waitForEvent('download', { timeout: 5_000 }),
      activation === 'SDK activation'
        ? sdk.act({ target: downloadButton, action: 'press' }).then(result => expect(result).toEqual({ ok: true }))
        : activation === 'first mouse click'
          ? page.mouse.click(box.x + box.width / 2, box.y + box.height / 2)
          : download.press('Enter'),
    ]);
    expect(request.method()).toBe('POST');
    expect(request.postDataJSON()).toEqual({ expected_revision: 2 });
    expect(file.suggestedFilename()).toBe('cc-lb.toml');
    expect(await readFile(await file.path(), 'utf8')).toBe(TOML);
  });
}
