import { defineConfig } from '@playwright/test';
import { UI_SDK_QA_OUT_DIR } from './qa/ui-sdk-browser';

const port = 5177;
const baseURL = `http://127.0.0.1:${port}`;
const build = `VITE_UI_SDK_QA=1 bunx --bun vite build --outDir ${UI_SDK_QA_OUT_DIR}`;
const preview = `bunx --bun vite preview --outDir ${UI_SDK_QA_OUT_DIR} --host 127.0.0.1 --port ${port} --strictPort`;

// Mocked-network specs: every spec routes `/admin/**` itself, so no backend
// runs. The real-server API-key and RBAC suites have separate configs.
export default defineConfig({
  testDir: './e2e',
  testIgnore: ['api-key/**', 'rbac/**', 'csp.spec.ts'],
  fullyParallel: process.env.PW_FULLY_PARALLEL === '1' || Boolean(process.env.CI),
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 2 : 0,
  workers: process.env.PW_WORKERS ? Number(process.env.PW_WORKERS) : (process.env.CI ? 4 : 1),
  reporter: 'line',
  use: {
    baseURL,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  webServer: {
    command: process.env.PW_UI_SDK_QA_PREBUILT === '1' ? preview : `${build} && ${preview}`,
    port,
    reuseExistingServer: false,
    timeout: 120_000,
  },
});
