import { ENROLLED_SESSION_POLICY } from '../src/lib/test-utils/sessionPolicy';
import { quietUpstreamState } from './fixtures/upstreamState';
import { expect, type Page, test } from './ui-sdk';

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
        return json(quietUpstreamState(path) ?? {});
      });
      const requestRow = (id: string) =>
        page.locator(`tr[data-request-id="${id}"]`);
      // The time cell: other cells offer a filter button under the pointer.
      const openRow = (id: string) =>
        requestRow(id).locator('td').first().click();
      const phone = width < 640;

      await page.goto(`/logs?${logsFilters}`);
      await expect(requestRow('captured-gemini')).toBeVisible();
      await page.evaluate(() => document.fonts.ready);
      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= window.innerWidth,
        ),
      ).toBe(true);

      // DOM text alone does not prove that the operator can read it: measure
      // the distinguishing provider and version against every clipping box.
      for (const row of rows) {
        const model = row.model.replace(/^claude-/, '');
        for (const text of [row.upstream_name, model]) {
          const cell = requestRow(row.event_id)
            .getByText(text, { exact: true })
            .first();
          const prefix = text.startsWith('dashboard-') ? text.slice(0, 11) : text;
          const visible = await cell.evaluate((element, prefix) => {
            const node = document
              .createTreeWalker(element, NodeFilter.SHOW_TEXT)
              .nextNode();
            if (!node) return false;
            const range = document.createRange();
            range.setStart(node, 0);
            range.setEnd(node, prefix.length);
            const painted = range.getBoundingClientRect();
            for (
              let ancestor: Element | null = element;
              ancestor && ancestor.tagName !== 'TR';
              ancestor = ancestor.parentElement
            ) {
              const style = getComputedStyle(ancestor);
              if (style.overflowX !== 'hidden' && style.overflowX !== 'clip')
                continue;
              const right =
                ancestor.getBoundingClientRect().right -
                Number.parseFloat(style.paddingRight);
              if (painted.right > right + 1) return false;
            }
            return true;
          }, prefix);
          expect(visible, `${row.event_id}: ${prefix} must be painted`).toBe(
            true,
          );
        }
      }
      await page.screenshot({
        path: testInfo.outputPath(`identifiers-${width}-${theme}.png`),
        fullPage: true,
      });

      // The open request shows its identity in full; closing it leaves the
      // filters as they were.
      await openRow('captured-openai');
      const detail = page
        .getByRole('complementary', { name: 'Request details' })
        .or(page.getByRole('dialog'));
      await detail.getByRole('button', { name: /^Client/ }).first().click();
      await expect(detail.getByText('Codex 2.1.3')).toBeVisible();
      await expect(
        detail.getByRole('button', { name: 'Filter by this thread' }),
      ).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(detail).toHaveCount(0);
      expect(hasLogsFilters(page, logsFilters)).toBe(true);

      // Filter by a harness, then by the session both clients report.
      const requested = (param: string, value: string) =>
        ['recent', 'histogram'].map((endpoint) =>
          page.waitForRequest((request) => {
            const url = new URL(request.url());
            return (
              url.pathname.endsWith(`/events/${endpoint}`) &&
              url.searchParams.get(param) === value
            );
          }),
        );
      if (phone) {
        await page.getByRole('button', { name: /^Filters/ }).click();
        await page.getByRole('button', { name: /^Harness/ }).click();
      } else {
        await page.getByRole('combobox', { name: 'Filter requests' }).click();
        await page.getByRole('option', { name: /^Harness/ }).click();
        await expect(
          page.getByRole('option', { name: /^Muse Code/ }).locator('img'),
        ).toBeVisible();
        const marks = page.getByRole('option').locator('img');
        for (const mark of await marks.all()) {
          await expect
            .poll(() =>
              mark.evaluate((img: HTMLImageElement) => img.naturalWidth),
            )
            .toBeGreaterThan(0);
        }
      }
      const byHarness = requested('harness', 'codex');
      const codex = page
        .getByRole('option', { name: /^Codex/ })
        .or(page.getByRole('button', { name: /^Codex/ }));
      await codex.first().click();
      await Promise.all(byHarness);
      if (phone) {
        await page.getByRole('button', { name: /^Show results/ }).click();
      }
      await expect(requestRow('anthropic-control')).toHaveCount(0);
      await expect
        .poll(() => hasLogsFilters(page, `${logsFilters}&harness=codex`))
        .toBe(true);

      const bySession = requested('harness_session_id', 'shared-id');
      await openRow('captured-openai');
      await detail
        .getByRole('button', { name: 'Filter by this session' })
        .click();
      await Promise.all(bySession);
      expect(new URL(page.url()).searchParams.get('session_id')).toBe(
        'shared-id',
      );
    });
  }
}
