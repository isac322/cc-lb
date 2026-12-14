import { defineConfig } from '@playwright/test';

// Build the SQLite admin server first: cargo build -p cc-lb-admin-server.
// Run from web/: bunx playwright test -c playwright.rbac.config.ts.
export default defineConfig({
  testDir: './e2e/rbac',
  globalSetup: './e2e/rbac/global-setup.ts',
  outputDir: process.env.CCLB_RBAC_E2E_WORKDIR
    ? `${process.env.CCLB_RBAC_E2E_WORKDIR}/browser`
    : './test-results/rbac',
  workers: 1,
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 8_000 },
  reporter: 'line',
  use: { reducedMotion: 'reduce', viewport: { width: 1440, height: 900 } },
});
