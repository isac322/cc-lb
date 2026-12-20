import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { chromium, expect } from '@playwright/test';

// Seed file: [{ provider: 'openai', principal: { id: '<principal UUID>' } }, ...].
// Use isolated synthetic admin data and CC_LB_ADMIN_TOKEN, as in the API-key E2E suite.
const [label, base, seedFile, outputDir] = process.argv.slice(2);
const token = process.env.CC_LB_ADMIN_TOKEN;
if (!label || !base || !seedFile || !outputDir || !token) {
  throw new Error('Usage: CC_LB_ADMIN_TOKEN=... bun qa/capture-subscription-preference.mjs <before|after> <base URL> <seed JSON> <output directory>');
}
// `before` can target a historical bundle without the SDK bridge. For `after`,
// use Bun or Node with native TypeScript stripping (22.18+).
const sdkForPage = label === 'before' ? undefined : (await import('./ui-sdk-browser.ts')).uiSdkFor;
const drawerTitle = 'Routing & shaping policy';
const scopeCopy = "Provider scope only changes which controls are shown. Changing this setting affects this principal's router chain across all providers.";
const seeds = JSON.parse(await readFile(seedFile, 'utf8'));
await mkdir(outputDir, { recursive: true });
const browser = await chromium.launch({ executablePath: process.env.CHROME_EXE });
const results = [];
try {
  const context = await browser.newContext({ viewport: { width: 390, height: 900 }, deviceScaleFactor: 1 });
  await context.addInitScript((value) => {
    localStorage.setItem('cc-lb-admin-token', value);
    localStorage.setItem('cclb.locale', 'en-US');
  }, token);
  const page = await context.newPage();
  const sdk = sdkForPage?.(page);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  for (const seed of seeds) {
    const url = new URL('/principals', base);
    url.searchParams.set('provider', seed.provider);
    url.searchParams.set('selectedId', seed.principal.id);
    await page.setViewportSize({ width: 390, height: 900 });
    await page.goto(url.toString(), { waitUntil: 'domcontentloaded' });
    const drawer = sdk ? page.getByRole('dialog', { name: drawerTitle, exact: true }) : undefined;
    if (drawer) {
      await page.getByTestId('open-policy-drawer').click();
      await expect(drawer).toBeVisible();
      expect(await sdk.available(), 'The after capture requires a VITE_UI_SDK_QA=1 build').toBe(true);
    }
    const surface = drawer ?? page;
    const basic = surface.getByRole('tab', { name: 'Basic', exact: true });
    const router = surface.getByRole('heading', { name: 'Router', exact: true });
    const switchLabel = drawer ? 'Prefer subscription upstreams' : 'Keep prompt cache warm by reusing upstreams';
    const preference = surface.getByRole('switch', { name: switchLabel, exact: true });
    await expect(basic).toBeVisible();
    if (!drawer && (await basic.getAttribute('aria-selected')) !== 'true') await basic.click();
    await page.evaluate(() => document.fonts.ready);

    for (const width of [390, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      await expect(basic).toHaveAttribute('aria-selected', 'true');
      await expect(router).toBeVisible();
      if (drawer || seed.provider === 'anthropic') await expect(preference).toBeChecked();
      if (drawer) {
        await expect(drawer.getByText(scopeCopy, { exact: true })).toBeVisible();
        await expect.poll(() => sdk.read({ component: 'dialog', label: drawerTitle, state: { open: true } }), {
          message: 'The SDK should report the routing policy drawer as open',
        }).toHaveLength(1);
        await expect.poll(() => sdk.read({ component: 'tabs', selectedLabel: 'Basic' }), {
          message: 'The SDK Router tabs should report Basic as selected',
        }).toHaveLength(1);
        await expect.poll(() => sdk.read({ component: 'switch', label: switchLabel, state: { checked: true } }), {
          message: 'The SDK should report subscription preference as enabled',
        }).toHaveLength(1);
        await router.scrollIntoViewIfNeeded();
      }
      const readGeometry = () => basic.evaluate((tab, description) => {
        const section = tab.closest('section');
        const dialog = tab.closest('[role=dialog]');
        // The historical inline section sits under sticky application chrome.
        // The drawer has its own scroller, and hit testing checks clipping.
        const headers = dialog ? [] : [...document.querySelectorAll('*')].filter((node) => {
          const position = getComputedStyle(node).position;
          if (position !== 'sticky' && position !== 'fixed') return false;
          if (node.contains(section) || section.contains(node)) return false;
          const rect = node.getBoundingClientRect();
          return rect.width > 200 && rect.height > 0 && rect.top >= 0 && rect.top < 240 && rect.bottom < 300;
        });
        const headerBottom = Math.max(0, ...headers.map((node) => node.getBoundingClientRect().bottom));
        let scroller = section.parentElement;
        while (scroller && scroller !== document.documentElement) {
          if (/(auto|scroll)/.test(getComputedStyle(scroller).overflowY) && scroller.scrollHeight > scroller.clientHeight) break;
          scroller = scroller.parentElement;
        }
        if (!dialog) {
          const delta = section.getBoundingClientRect().top - headerBottom - 16;
          if (scroller && scroller !== document.documentElement) scroller.scrollTop += delta;
          else window.scrollBy(0, delta);
        }
        const textVisible = (prefix) => {
          const node = [...section.querySelectorAll('*')].find((element) =>
            element.children.length === 0 && element.textContent.trim().replace(/\s+/g, ' ').startsWith(prefix));
          if (!node) return false;
          const rect = node.getBoundingClientRect();
          const hit = document.elementFromPoint(rect.left + Math.min(rect.width / 2, 40), rect.top + rect.height / 2);
          return rect.top >= headerBottom && rect.bottom <= innerHeight
            && (dialog ? node.contains(hit) : hit !== null && !headers.some((header) => header.contains(hit)));
        };
        return {
          heading: textVisible('Router'),
          description: textVisible(description),
          overflow: Math.max(
            document.documentElement.scrollWidth - document.documentElement.clientWidth,
            dialog ? dialog.scrollWidth - dialog.clientWidth : 0,
          ),
        };
      }, drawer ? scopeCopy : 'Pick which upstream serves');
      const expectedGeometry = { heading: true, description: true, overflow: 0 };
      let geometry;
      await expect.poll(async () => {
        geometry = await readGeometry();
        return geometry;
      }, { message: `Router geometry for ${seed.provider} at ${width}px` }).toEqual(expectedGeometry);
      const file = `${label}-${seed.provider}-${width}.png`;
      await page.screenshot({ path: `${outputDir}/${file}` });
      results.push({ provider: seed.provider, width, file, ...geometry });
    }
  }
  expect(errors).toEqual([]);
  await writeFile(`${outputDir}/${label}-captures.json`, JSON.stringify(results, null, 2));
} finally {
  await browser.close();
}
