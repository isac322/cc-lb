import { defineConfig } from '@playwright/test';

// Run against a disposable, seeded SQLite instance serving the embedded UI.
// Candidate (default): UI_CANDIDATE_URL, or UI_BASE_URL if only one server is supplied.
// Original binary: UI_STATE_MODE=baseline UI_BASE_URL=http://127.0.0.1:<port>.
// Supply UI_ADMIN_TOKEN through the environment; do not enable trace/debug artifacts.
// route.fetch runs in Playwright's Node transport, independently of Chromium's proxy flags.
process.env.NO_PROXY = '*';
process.env.no_proxy = '*';

export default defineConfig({
  testDir: '.',
  testMatch: 'ui-state.spec.ts',
  forbidOnly: true,
  retries: 0,
  workers: 1,
  reporter: 'line',
  timeout: 60_000,
  expect: { timeout: 10_000 },
  use: {
    browserName: 'chromium',
    viewport: { width: 1440, height: 900 },
    reducedMotion: 'reduce',
    locale: 'en-US',
    serviceWorkers: 'block',
    acceptDownloads: false,
    launchOptions: { args: ['--dns-prefetch-disable', '--no-proxy-server'] },
    trace: 'off',
    screenshot: 'off',
    video: 'off',
  },
});
