import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { expect, test, uiSdkFor, type Page } from './ui-sdk';

// Sanitized admin event shapes captured during dashboard QA (2026-11-15).
// Provider/model/status values are independent of the table's layout helpers.
const rows = [
  { event_id: 'captured-openai', principal_id: 'principal-openai', upstream_id: 'upstream-openai', upstream_name: 'dashboard-openai', event_kind: 'openai_responses', model: 'gpt-6.1', status: 200,
    thread_id: 'raw-openai',
    request_kind: 'main',
    harness_identity: {
      detection: 'identified', harness: 'codex', version: '2.1.3',
      session_id: 'shared-id', thread_id: 'child-thread',
      session_role: 'child', kind: 'subagent',
    },
  },
  { event_id: 'captured-gemini', principal_id: 'principal-gemini', upstream_id: 'upstream-gemini', upstream_name: 'dashboard-gemini', event_kind: 'gemini_generate_content', model: 'gemini-3.5-flash', status: 403,
    request_kind: 'unknown',
    harness_identity: { detection: 'ambiguous', api_session_id: 'only-api-id' },
  },
  { event_id: 'anthropic-control', principal_id: 'principal-anthropic', upstream_id: 'upstream-anthropic', upstream_name: 'anthropic-control', event_kind: 'messages', model: 'claude-opus-4-7', status: 200,
    thread_id: 'shared-id',
    request_kind: 'review',
  },
].map((row) => ({ ...row, request_id: row.event_id, ts: 1794683225, ts_ms: 1794683225000, source_kind: 'proxy', duration_ms: 254 }));
const history = [...rows, ...Array.from({ length: 30 }, (_, index) => ({
  ...rows[0], event_id: `history-${index}`, request_id: `history-${index}`,
}))];

const logsFilters = 'event_kind=all&since_unix_secs=1794683200&until_unix_secs=1794683300';

function hasLogsFilters(page: Page, expected: string): boolean {
  const { pathname, searchParams } = new URL(page.url());
  const expectedParams = new URLSearchParams(expected);
  searchParams.sort();
  expectedParams.sort();
  return pathname === '/logs' && searchParams.toString() === expectedParams.toString();
}

for (const theme of ['light', 'dark']) {
  for (const width of [390, 768, 1440]) {
    test(`request identifiers remain distinguishable at ${width}px ${theme}`, async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 900 });
      await page.addInitScript((theme) => {
        localStorage.setItem('cc-lb-admin-token', 'synthetic-qa');
        localStorage.setItem('cclb.theme', theme);
        localStorage.setItem('cclb.locale', 'en-US');
      }, theme);
      await page.route('**/admin/**', async (route) => {
        const path = new URL(route.request().url()).pathname;
        const json = (body: unknown) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
        if (path === '/admin/v1/auth/session') return json({ ...ENROLLED_SESSION_POLICY, authority: 'e2e', subject: 'operator', kind: 'human', provider_id: 'static', email: null, display_name: 'QA', expires_at_unix_secs: null, auth_mode: 'static_token' });
        if (path === '/admin/v1/events/recent') return json({ events: history, observed: true, count: history.length, limit: 200 });
        if (path === '/admin/v1/events/detail') return json(rows.find((row) => row.event_id === new URL(route.request().url()).searchParams.get('id')));
        if (path === '/admin/v1/events/histogram') return json({ buckets: [], bucket_ms: 60000, bucket_count: 0 });
        if (path === '/admin/v1/principals') return json({ principals: rows.map((row) => ({ id: row.principal_id, name: row.upstream_name })) });
        if (path === '/admin/v1/upstreams') return json({ upstreams: rows.map((row, index) => ({ id: row.upstream_id, name: row.upstream_name, kind: ['openai_oauth', 'gemini_oauth', 'anthropic_oauth'][index], enabled: true, spec_revision: 1, base_url: null, warmup_enabled: false, warmup_dialect_plugin: null, status: { last_apply_error: null, last_apply_at_unix_secs: null, last_warmup_at_unix_secs: null } })) });
        if (path === '/admin/health') return json({ status: 'ok', version: 'fixture', git_sha: 'fixture', uptime_secs: 1 });
        if (path === '/admin/v1/upstreams/oauth/status') return json({ upstreams: [] });
        return json({});
      });
      await page.goto(`/logs?${logsFilters}`);
      await expect(page.getByRole('row', { name: 'View request captured-gemini', exact: true })).toBeVisible();
      await page.evaluate(() => document.fonts.ready);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
      const codexRow = page.getByRole('row', { name: 'View request captured-openai', exact: true });
      await expect(codexRow.getByText(/^(Codex|2\.1\.3|sub|child)$/)).toHaveCount(0);
      await expect(codexRow.getByText('main', { exact: true })).toBeVisible();
      await expect(codexRow.locator('[title="shared-id"]')).toBeVisible();
      await expect(codexRow.locator('[title="raw-openai"]')).toHaveCount(0);
      const geminiRow = page.getByRole('row', { name: 'View request captured-gemini', exact: true });
      await expect(geminiRow.getByText('Ambiguous', { exact: true })).toHaveCount(0);
      await expect(geminiRow.locator('[title="only-api-id"]')).toBeVisible();
      const legacyRow = page.getByRole('row', { name: 'View request anthropic-control', exact: true });
      await expect(legacyRow.getByText('review', { exact: true })).toBeVisible();
      await expect(legacyRow.locator('[title="shared-id"]')).toBeVisible();
      await expect(page.getByRole('columnheader', { name: 'Harness' })).toHaveCount(0);
      for (const row of rows) {
        const rendered = page.getByRole('row', { name: `View request ${row.event_id}`, exact: true });
        if (width === 390) {
          // Phones retain their existing card arrangement and full facts in
          // the drawer; the readable-column regression targets tablet tables.
          await expect(rendered.locator(`[title="${row.model}"]`)).toBeVisible();
          await rendered.click();
          const drawer = page.getByRole('dialog', { name: 'Request detail' });
          await expect(drawer).toBeVisible();
          await expect(drawer.getByText(row.model, { exact: true })).toBeVisible();
          await expect(drawer.getByText(row.upstream_name, { exact: true }).first()).toBeVisible();
          await page.keyboard.press('Escape');
          await expect(drawer).toHaveCount(0);
          if (!hasLogsFilters(page, logsFilters)) {
            throw new Error('Closing Request detail changed Logs filters');
          }
          continue;
        }
        // DOM text and title alone do not prove that the operator can read it.
        // Measure the text range through the distinguishing provider/version.
        for (const [title, prefix] of [
          [row.upstream_name, row.upstream_name.startsWith('dashboard-') ? row.upstream_name.slice(0, 11) : 'anthropic'],
          [row.model, row.model.replace(/^claude-/, '').slice(0, 11)],
        ]) {
          const cells = rendered.locator(`[title="${title}"]`);
          for (const cell of await cells.all()) {
            const visible = await cell.evaluate((element, prefix) => {
              const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
              let node = walker.nextNode();
              while (node && !node.textContent?.includes(prefix)) node = walker.nextNode();
              if (!node) return false;
              const range = document.createRange();
              const start = node.textContent!.indexOf(prefix);
              range.setStart(node, start);
              range.setEnd(node, start + prefix.length);
              const text = range.getBoundingClientRect();
              for (let ancestor: Element | null = element; ancestor && ancestor.tagName !== 'TR'; ancestor = ancestor.parentElement) {
                const style = getComputedStyle(ancestor);
                if (style.overflowX === 'hidden' || style.overflowX === 'clip') {
                  const bounds = ancestor.getBoundingClientRect();
                  const right = bounds.right - parseFloat(style.paddingRight);
                  if (text.right > right + 1) return false;
                }
              }
              return true;
            }, prefix);
            expect(visible, `${width}px ${row.event_id}: ${prefix} must be painted`).toBe(true);
          }
          expect(await cells.count()).toBeGreaterThan(0);
        }
      }
      if (width >= 768) {
        const header = page.locator('thead');
        const before = await header.boundingBox();
        expect(before).not.toBeNull();
        await page.locator('table').evaluate((table) => {
          let viewport = table.parentElement;
          while (viewport && !(viewport.scrollHeight > viewport.clientHeight &&
            ['auto', 'scroll'].includes(getComputedStyle(viewport).overflowY))) {
            viewport = viewport.parentElement;
          }
          if (!viewport) throw new Error('Expected a vertically scrollable request viewport');
          viewport.scrollTop = 120;
        });
        await expect.poll(async () => (await header.boundingBox())?.y).toBe(before!.y);
      }
      await page.screenshot({ path: testInfo.outputPath(`identifiers-${width}-${theme}.png`), fullPage: true });
      await page.getByRole('button', { name: /^Filters/ }).click();
      await expect(page.getByRole('combobox', { name: /Logical session|Raw thread|Request kind|Missing identity|Endpoint kind/ })).toHaveCount(0);
      await page.getByRole('combobox', { name: 'Harness', exact: true }).click();
      const names = ['Claude Code', 'Codex', 'OMP', 'OpenCode', 'Hermes', 'Aside', 'Senpi', 'Muse Code'];
      for (const name of names) {
        const option = page.getByRole('option', { name, exact: true });
        const mark = option.locator('img');
        await expect(mark).toBeVisible();
        await expect.poll(() => mark.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);
      }
      const sdk = uiSdkFor(page);
      await expect.poll(() => sdk.read({
        component: 'select',
        label: 'Harness',
        state: { open: true },
      })).toHaveLength(1);
      const codex = page.getByRole('option', { name: 'Codex', exact: true });
      const src = await codex.locator('img').getAttribute('src');
      await Promise.all([
        ...['recent', 'histogram'].map((endpoint) => page.waitForRequest((request) => {
          const url = new URL(request.url());
          return url.pathname.endsWith(`/events/${endpoint}`) && url.searchParams.get('harness') === 'codex';
        })),
        codex.click(),
      ]);
      await expect(legacyRow).toHaveCount(0);
      await expect.poll(() => sdk.read({
        component: 'select',
        label: 'Harness',
        state: { open: false, value: 'codex' },
      })).toHaveLength(1);
      await codexRow.click();
      const detail = page.getByRole('dialog', { name: 'Request detail' });
      await expect(detail.getByText('Codex', { exact: true })).toBeVisible();
      await expect(detail.locator(`img[src="${src}"]`)).toBeVisible();
      await expect(detail.getByText('2.1.3', { exact: true })).toBeVisible();
      const openDetail = () => sdk.read({
        component: 'dialog',
        label: 'Request detail',
        state: { open: true },
      });
      await expect.poll(openDetail).toHaveLength(1);
      await page.keyboard.press('Escape');
      await expect.poll(openDetail).toHaveLength(0);
      if (!hasLogsFilters(page, `${logsFilters}&harness=codex`)) {
        throw new Error('Closing Request detail changed Logs filters with Harness selected');
      }
      await page.getByRole('button', { name: 'Remove harness filter' }).click();
      await expect(legacyRow).toBeVisible();
      if (width === 1440 && theme === 'dark') {
        const harness = { component: 'select', label: 'Harness' };
        expect(await sdk.act({ target: harness, action: 'setValue', args: ['codex'] })).toEqual({ ok: true });
        await expect(legacyRow).toHaveCount(0);
        await expect(codexRow).toBeVisible();
        await expect.poll(() => hasLogsFilters(page, `${logsFilters}&harness=codex`)).toBe(true);
        await page.getByRole('button', { name: 'Remove harness filter' }).click();
        await expect(legacyRow).toBeVisible();
        await page.getByRole('combobox', { name: 'Session', exact: true }).click();
        await Promise.all([
          page.waitForRequest((request) => {
            const url = new URL(request.url());
            return url.pathname.endsWith('/events/recent') &&
              url.searchParams.get('thread_id') === 'shared-id' &&
              !url.searchParams.has('harness_session_id');
          }),
          page.getByRole('option').filter({ has: page.locator('[title="shared-id"]') }).click(),
        ]);
        await expect(legacyRow).toBeVisible();
        await expect(codexRow).toHaveCount(0);
      }
    });
  }
}
