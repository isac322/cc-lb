import { expect, test as playwright } from '@playwright/test';
import { installUiSdkBrowser, uiSdkFor } from '../qa/ui-sdk-browser';

export * from '@playwright/test';
export {
  installUiSdkBrowser,
  type UiSdkAction,
  type UiSdkActionResult,
  type UiSdkControl,
  uiSdkFor,
  type UiSdkObservation,
  type UiSdkTarget,
} from '../qa/ui-sdk-browser';

export const test = playwright.extend<{ sdkObservation: boolean }>({
  sdkObservation: [true, { option: true }],
  context: async ({ context, sdkObservation }, use, testInfo) => {
    if (!sdkObservation) {
      await use(context);
      return;
    }

    const observations = await installUiSdkBrowser(context);
    await use(context);

    // Include pages that navigate or close during the scenario. For remaining
    // app pages, fail if the bridge was absent or could not read a real control.
    try {
      if (testInfo.status === 'passed') {
        for (const page of context.pages()) {
          if (!(await page.evaluate(() => Boolean(document.getElementById('root')?.firstElementChild)))) {
            continue;
          }
          const sdk = uiSdkFor(page);
          let counts = {};
          await expect.poll(async () => {
            counts = await sdk.observe();
            return Object.keys(counts).length;
          }, {
            message: 'Expected real SDK controls on the rendered admin page (VITE_UI_SDK_QA=1)',
            timeout: 3_000,
          }).toBeGreaterThan(0);
          if (!observations.has(page)) observations.set(page, [counts]);
        }
      }
    } finally {
      if (observations.size > 0) {
        await testInfo.attach('ui-sdk-controls', {
          contentType: 'application/json',
          body: JSON.stringify([...observations.values()]),
        });
      }
    }
  },
});
