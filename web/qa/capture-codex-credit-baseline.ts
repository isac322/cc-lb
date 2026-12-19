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
import { ID, installFixtures, scenarios } from '../e2e/codexCreditsFixture';
import { UI_SDK_QA_OUT_DIR, uiSdkFor } from './ui-sdk-browser';

const args = process.argv.slice(2);
const legacyBaseline = args.includes('--legacy-baseline');
const [appRoot, outputRoot, sourceSha, portArg = '5174'] = args.filter((arg) => arg !== '--legacy-baseline');
if (!appRoot || !outputRoot || !sourceSha) {
  throw new Error('Usage: bun qa/capture-codex-credit-baseline.ts <web-root> <output-root> <source-sha> [port] [--legacy-baseline]');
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
  const widths = [390, 768, 1440] as const;
  const captures = await Promise.all(
    widths.map(async (width) => {
      const context = await launchedBrowser.newContext({ viewport: { width, height: 900 }, colorScheme: 'light' });
      try {
        const page = await context.newPage();
        await installFixtures(page, scenarios[0].observations);
        await page.goto(`http://127.0.0.1:${port}/`);
        const overview = page.getByTestId('upstream-usage-row');
        await expect(overview).toHaveCount(1);
        await expect(overview.getByRole('meter', { name: '5h window used', exact: true })).toHaveAttribute('aria-valuenow', '25');
        await expect(overview.getByRole('meter', { name: '7d window used', exact: true })).toHaveAttribute('aria-valuenow', '50');
        const sdk = legacyBaseline ? undefined : uiSdkFor(page);
        if (sdk) {
          await expect.poll(() => sdk.read({ component: 'radio', label: 'Usage range', selectedLabel: '7d' }), {
            message: 'The SDK Usage range should show the default 7d period',
          }).toHaveLength(1);
        }
        await page.screenshot({ path: resolve(outputRoot, `${width}-overview.png`), fullPage: true });
        const overviewCredits = await page.getByTestId('codex-credit-facts').count();
        await overview.click();
        await expect(page).toHaveURL(
          (url) => url.pathname === '/upstreams' && url.searchParams.get('selectedId') === ID,
        );
        const detail = page.getByTestId('quota-snapshot-grid');
        await expect(detail).toBeVisible();
        await expect(detail.getByRole('meter', { name: '5h', exact: true })).toHaveAttribute('aria-valuenow', '25');
        await expect(detail.getByRole('meter', { name: '7d', exact: true })).toHaveAttribute('aria-valuenow', '50');
        if (sdk) {
          await expect.poll(() => sdk.read({ component: 'switch', label: 'Enabled', state: { checked: true } }), {
            message: 'The SDK should report the selected Codex upstream as enabled',
          }).toHaveLength(1);
        }
        await page.screenshot({ path: resolve(outputRoot, `${width}-detail.png`), fullPage: true });
        return { width, overviewCreditSummaries: overviewCredits, detailCreditSummaries: await page.getByTestId('codex-credit-facts').count() };
      } finally {
        await context.close();
      }
    }),
  );
  await writeFile(resolve(outputRoot, 'capture.json'), JSON.stringify({ sourceSha, fixture: 'codexCreditsFixture', syntheticAdminApi: true, captures }, null, 2));
  console.log(`Captured baseline Overview/detail at all three widths for ${sourceSha}`);
} finally {
  clearTimeout(readyTimer);
  try {
    await browser?.close();
  } finally {
    await server?.close();
  }
}
