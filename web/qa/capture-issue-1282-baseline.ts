import { existsSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { type Browser, chromium, expect } from '@playwright/test';
import type {
  createServer as CreateViteServer,
  PreviewServer,
  preview as PreviewViteServer,
  ViteDevServer,
} from 'vite';
import { type FixtureState, installFixtures, PRINCIPAL_ID } from '../e2e/issue1282Fixture';
import { UI_SDK_QA_OUT_DIR, uiSdkFor } from './ui-sdk-browser';

// Pairs of names give the layout before the 2026-12 redesign first, then the new
// one: a base branch may still serve either.
const args = process.argv.slice(2);
const legacyBaseline = args.includes('--legacy-baseline');
const [appRoot, outputRoot, sourceSha, portArg = '5175'] = args.filter((arg) => arg !== '--legacy-baseline');
if (!appRoot || !outputRoot || !sourceSha) {
  throw new Error('Usage: bun qa/capture-issue-1282-baseline.ts <web-root> <output-root> <source-sha> [port] [--legacy-baseline]');
}

const port = Number(portArg);
// The base worktree is runtime-selected and must use its own frozen Vite version.
const vite = (await import(
  pathToFileURL(resolve(appRoot, 'node_modules/vite/dist/node/index.js')).href
)) as { createServer: typeof CreateViteServer; preview?: typeof PreviewViteServer };
const outDir = legacyBaseline ? 'dist' : UI_SDK_QA_OUT_DIR;
const hasBundle = existsSync(resolve(appRoot, outDir, 'index.html'));
if (!legacyBaseline && (!hasBundle || typeof vite.preview !== 'function')) {
  throw new Error(`Build the selected web root with VITE_UI_SDK_QA=1 and --outDir ${UI_SDK_QA_OUT_DIR}, or pass --legacy-baseline for a historical capture.`);
}
let server: ViteDevServer | PreviewServer | undefined;
let browser: Browser | undefined;
const deadline = Promise.withResolvers<never>();
const readyTimer = setTimeout(
  () => deadline.reject(new Error('Baseline Vite did not become ready within 30 seconds')),
  30_000,
);

try {
  // Resolve the server's actual listen promise; CLI log styling is not readiness.
  if (typeof vite.preview === 'function' && hasBundle) {
    server = await Promise.race([
      vite.preview({ root: appRoot, build: { outDir }, preview: { host: '127.0.0.1', port, strictPort: true } }),
      deadline.promise,
    ]);
  } else {
    const devServer = await vite.createServer({
      root: appRoot,
      server: { host: '127.0.0.1', port, strictPort: true },
    });
    server = devServer;
    await Promise.race([devServer.listen(), deadline.promise]);
  }
  clearTimeout(readyTimer);
  browser = await chromium.launch();
  const launchedBrowser = browser;
  await mkdir(outputRoot, { recursive: true });
  const tasks: Array<{ viewport: { width: number; height: number }; theme: 'dark' | 'light' }> = [];
  for (const viewport of [
    { width: 390, height: 844 },
    { width: 1440, height: 900 },
  ]) {
    for (const theme of ['dark', 'light'] as const) {
      tasks.push({ viewport, theme });
    }
  }
  const perTaskCaptures = await Promise.all(
    tasks.map(async ({ viewport, theme }) => {
      const localCaptures = [];
      const context = await launchedBrowser.newContext({
        viewport,
        colorScheme: theme,
        reducedMotion: 'reduce',
      });
      try {
        const page = await context.newPage();
        const sdk = legacyBaseline ? undefined : uiSdkFor(page);
        const state: FixtureState = { registry: 'empty', referencesFail: false };
        await installFixtures(page, theme, state);
        const origin = `http://127.0.0.1:${port}`;
        const { width, height } = viewport;
        await page.goto(`${origin}/principals?selectedId=${PRINCIPAL_ID}`);
        await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
        await page.getByTestId('cache-keepalive-card').getByRole('button', { name: 'Settings', exact: true }).click();
        const drawer = page.getByRole('dialog', { name: /Cache keepalive settings/i });
        await expect(drawer).toBeVisible();
        const shortLabel = drawer.getByText(/5m \/ 30m|5m TTL|5- and 30-minute caches/).first();
        const longLabel = drawer.getByText(/1h \/ 12h|1h TTL|1-hour caches/).first();
        await expect(shortLabel).toBeVisible();
        await expect(longLabel).toBeVisible();
        await expect
          .poll(async () => {
            const box = await drawer.boundingBox();
            const opacity = await drawer.evaluate((el) => getComputedStyle(el).opacity);
            return box !== null && box.x < width && box.width > 0 && opacity === '1';
          })
          .toBe(true);
        if (sdk) {
          await expect.poll(() => sdk.read({ component: 'dialog', label: 'Cache keepalive settings', state: { open: true } }), {
            message: 'The SDK should report the keepalive settings drawer as open',
          }).toHaveLength(1);
          await expect.poll(() => sdk.read({ component: 'switch', label: 'Cache keepalive enabled', state: { checked: true } }), {
            message: 'The SDK should report keepalive as enabled for this principal',
          }).toHaveLength(1);
        }
        const keepaliveFile = `keepalive-drawer-${width}-${theme}.png`;
        await page.screenshot({ path: resolve(outputRoot, keepaliveFile) });
        localCaptures.push({
          state: 'keepalive-drawer', width, height, theme, file: keepaliveFile,
          shortLabel: await shortLabel.innerText(), longLabel: await longLabel.innerText(),
        });

        state.registry = 'error';
        state.referencesFail = true;
        await page.goto(`${origin}/plugins`);
        const count = page.getByTestId('plugin-count-slot');
        await expect(
          page
            .getByRole('alert')
            .or(page.getByText('No plugins uploaded.', { exact: true }))
            .first(),
        ).toBeVisible();
        // The new layout has no count line, so a failed read cannot show one.
        let countText: string | null = null;
        if (await count.count() > 0) {
          await expect(count).toHaveText(/^(Unavailable|0 available · 0 not used anywhere)$/);
          countText = await count.innerText();
        }
        if (sdk) {
          await expect.poll(async () => {
            const buttons = await sdk.read({ component: 'button', label: 'Retry' });
            return buttons.filter(({ actions }) => actions.includes('press'));
          }, { message: 'The SDK should expose an actionable retry for the plugin catalog error' }).toHaveLength(1);
        }
        const catalogFile = `plugin-catalog-initial-error-${width}-${theme}.png`;
        await page.screenshot({ path: resolve(outputRoot, catalogFile) });
        localCaptures.push({
          state: 'plugin-catalog-initial-error', width, height, theme, file: catalogFile,
          countText, alertCount: await page.getByRole('alert').count(),
        });

        state.registry = 'populated';
        await page.goto(`${origin}/plugins?plugin=plugin-1`);
        await expect(page.getByRole('heading', { name: /^(Used by|Where it is used)$/ })).toBeVisible();
        await expect(
          page
            .getByTestId('plugin-used-by-slot')
            .getByRole('alert')
            .or(page.getByRole('alert').filter({ hasText: 'Could not load where it is used' }))
            .or(page.getByText('This plugin is uploaded but not used anywhere yet.', { exact: true }))
            .first(),
        ).toBeVisible();
        if (sdk) {
          await expect.poll(async () => {
            const buttons = await sdk.read({ component: 'button', label: 'Retry' });
            return buttons.filter(({ actions }) => actions.includes('press'));
          }, { message: 'The SDK should expose an actionable retry for the plugin usage error' }).toHaveLength(1);
        }
        const detailFile = `plugin-detail-usage-error-${width}-${theme}.png`;
        await page.screenshot({ path: resolve(outputRoot, detailFile) });
        localCaptures.push({ state: 'plugin-detail-usage-error', width, height, theme, file: detailFile });
      } finally {
        await context.close();
      }
      return localCaptures;
    }),
  );
  const captures = perTaskCaptures.flat();
  await writeFile(resolve(outputRoot, 'capture.json'), JSON.stringify({ sourceSha, fixture: 'issue1282Fixture', syntheticAdminApi: true, captures }, null, 2));
  console.log(`Captured baseline keepalive drawer and plugin error states in both viewports and themes for ${sourceSha}`);
} finally {
  clearTimeout(readyTimer);
  try {
    await browser?.close();
  } finally {
    await server?.close();
  }
}
