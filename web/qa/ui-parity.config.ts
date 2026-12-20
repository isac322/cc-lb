import { realpathSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from '@playwright/test';

const qaDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = realpathSync(path.resolve(qaDir, '../..'));
const snapshotPath = process.env.UI_SNAPSHOT_DIR;
if (!snapshotPath || !path.isAbsolute(snapshotPath)) {
  throw new Error(
    'UI_SNAPSHOT_DIR must be an absolute path to an existing directory outside the repository.',
  );
}
const snapshotDir = realpathSync(snapshotPath);
const relative = path.relative(repoRoot, snapshotDir);
if (
  !statSync(snapshotDir).isDirectory() ||
  !(relative === '..' || relative.startsWith(`..${path.sep}`))
) {
  throw new Error('UI_SNAPSHOT_DIR must be a directory outside the repository.');
}

const outputDir = path.join(snapshotDir, 'playwright-output');

// From web/, record a golden baseline before comparing separate runs:
// UI_PARITY_MODE=record bun run e2e --config qa/ui-parity.config.ts --update-snapshots=all
// bun run e2e --config qa/ui-parity.config.ts
// Or compare two concurrently seeded builds without writing golden snapshots:
// UI_PARITY_MODE=paired bun run e2e --config qa/ui-parity.config.ts --workers=4
export default defineConfig({
  testDir: qaDir,
  testMatch: 'ui-parity.spec.ts',
  snapshotPathTemplate: path.join(snapshotDir, '{arg}{ext}'),
  outputDir,
  updateSnapshots: 'none',
  fullyParallel: true,
  forbidOnly: true,
  retries: 0,
  workers: 1,
  reporter: 'line',
  timeout: 90_000,
  expect: { timeout: 20_000 },
  use: {
    browserName: 'chromium',
    launchOptions: {
      args: [
        // Use the same software rasterizer for antialiased edges on every host.
        '--disable-gpu',
        '--disable-gpu-compositing',
        '--disable-gpu-rasterization',
        '--disable-partial-raster',
        '--disable-skia-runtime-opts',
        '--run-all-compositor-stages-before-draw',
        '--dns-prefetch-disable',
        '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost',
      ],
    },
    trace: 'off',
    screenshot: 'off',
    video: 'off',
  },
});
