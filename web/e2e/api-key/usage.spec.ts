// The API usage card and its month strip. Reported and failed states exist only
// against api.anthropic.com, so `/usage` and the access snapshot beside it are
// mocked envelopes; the custom-endpoint zero comes from the real server.

import type { Page } from '@playwright/test';
import type {
  ApiKeyAccess,
  Upstream,
  PricingCompleteness,
  UsageBucket,
  UpstreamKeyUsageResponse,
} from '../../src/lib/api';
import { apiKey, expect, openUpstream, test } from './harness';

type RouteEnvelope = (
  path: string | RegExp,
  status: number,
  body: unknown,
  method?: string,
) => Promise<void>;

const NOW = Math.floor(Date.now() / 1000);
const HOUR = 3_600;

const ORG_OK: ApiKeyAccess = {
  verified: true,
  checked_at_unix_secs: NOW - 600,
  key_class: 'org_scoped',
  inference: 'ok',
  workspace: { mode: 'selected', id: 'wrkspc_01Prod00aa', name: 'Production' },
  workspace_list: 'ok',
  usage_report: 'ok',
  key_type: 'service_account',
  last_error: null,
};

function monthStart(): number {
  const d = new Date();
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), 1) / 1000;
}
function monthEnd(): number {
  const d = new Date();
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 1) / 1000;
}

function bucket(start: number, tokens: number) {
  return {
    bucket_start_unix_secs: start,
    request_count: 0,
    input_tokens: tokens,
    output_tokens: 0,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
    error_count: 0,
    virtual_cost_micros: 0,
    latency_ms_sum: 0,
    latency_count: 0,
  };
}

function usage(
  overrides: Partial<UpstreamKeyUsageResponse> = {},
): UpstreamKeyUsageResponse {
  return {
    range: '24h',
    step: 'hour',
    group_by: 'model',
    window_start_unix_secs: NOW - 24 * HOUR,
    window_end_unix_secs: NOW,
    series: [
      { key: 'claude-sonnet-4', buckets: [bucket(NOW - 3 * HOUR, 1_200)] },
      { key: '', buckets: [bucket(NOW - 3 * HOUR, 300)] },
    ],
    observed: true,
    source: 'real',
    attribution: 'api_key',
    attribution_workspace_id: null,
    stale: false,
    last_reported_unix_secs: NOW - 3 * HOUR,
    totals: { cost_usd_micros: 412_300_000, cost_is_estimate: true },
    fix: null,
    month: {
      start_unix_secs: monthStart(),
      end_unix_secs: monthEnd(),
      tokens: 48_213_904,
      cost_usd_micros: 412_300_000,
      billing_stop: null,
    },
    ...overrides,
  };
}

/** FX-PW: Anthropic-host access snapshot plus a `/usage` answer. */
async function serve(
  routeEnvelope: RouteEnvelope,
  upstream: Upstream,
  access: ApiKeyAccess,
  status: number,
  body: unknown,
) {
  const shaped = { ...upstream, base_url: null, api_key_access: access };
  await routeEnvelope(/\/admin\/v1\/upstreams$/, 200, { upstreams: [shaped] }, 'GET');
  await routeEnvelope(
    new RegExp(`/admin/v1/upstreams/${upstream.id}$`),
    200,
    shaped,
    'GET',
  );
  await routeEnvelope(
    new RegExp(`/admin/v1/upstreams/${upstream.id}/usage`),
    status,
    body,
    'GET',
  );
}

function card(page: Page) {
  return page.getByTestId('api-usage-card');
}

const cell = (page: Page, name: 'Tokens' | 'Cost') =>
  page.getByTestId('api-key-credits').locator(`[data-cell="${name}"]`);

// What each provider answer reads as is covered by ApiUsageCard.test.tsx.
// Here: the whole page around it, its layout, and the real server.
test.describe('API usage card', () => {
  for (const width of [390, 768, 1440]) {
    for (const theme of ['dark', 'light'] as const) {
      for (const [name, state, micros, figure, caption] of [
        ['unknown', 'unknown', 0, 'No reading', 'Price unknown'],
        ['partial', 'partial', 2_500_000, '$2.50', 'Partly priced'],
        ['unmetered', 'unmetered', 0, '$0.00', 'No billable usage'],
      ] satisfies readonly [
        string,
        PricingCompleteness,
        number,
        string,
        string,
      ][]) {
        test(`${name} prices fit and never read as free at ${width}px in ${theme}`, async ({
          page,
          seedApiKeyUpstream,
          routeEnvelope,
        }) => {
          await page.setViewportSize({
            width,
            height: width === 390 ? 844 : 900,
          });
          await page.emulateMedia({
            colorScheme: theme,
            reducedMotion: 'reduce',
          });
          await page.addInitScript((value) => {
            localStorage.setItem('cclb.theme', value);
          }, theme);
          const upstream = await seedApiKeyUpstream({
            key: apiKey(`${name}-${width}-${theme}`),
          });
          const pricing = {
            pricing_completeness: state,
            priced_request_count: state === 'partial' ? 1 : 0,
            unpriced_request_count: state === 'unmetered' ? 0 : 1,
            unmetered_request_count: state === 'unmetered' ? 1 : 0,
          };
          const point: UsageBucket = {
            ...bucket(NOW - HOUR, 100),
            request_count: 2,
            virtual_cost_micros: micros,
            ...pricing,
          };
          await serve(
            routeEnvelope,
            upstream,
            ORG_OK,
            200,
            usage({
              source: 'estimated',
              series: [{ key: 'claude-sonnet-4', buckets: [point] }],
              month: {
                ...usage().month,
                tokens: 100,
                cost_usd_micros: micros,
                ...pricing,
              },
            }),
          );
          await openUpstream(page, upstream.id, 'usage');
          await expect(cell(page, 'Cost')).toContainText(figure);
          await expect(cell(page, 'Cost')).toContainText(caption);
          await card(page).getByRole('radio', { name: 'Cost' }).click();
          const model = card(page).getByRole('row', { name: /claude-sonnet-4/ });
          await expect(model).toBeVisible();
          if (state === 'unknown') {
            await expect(model.getByRole('cell').nth(1)).not.toContainText('$');
          }
          expect(
            await page.evaluate(() =>
              [
                document.documentElement,
                ...document.querySelectorAll('[data-detail-pane]'),
              ].every((element) => element.scrollWidth <= element.clientWidth),
            ),
          ).toBe(true);
        });
      }
    }
  }

  test('reported use names its models and links to billing in a new tab', async ({
    page,
    seedApiKeyUpstream,
    routeEnvelope,
    toasts,
  }) => {
    const upstream = await seedApiKeyUpstream({ key: apiKey('reported') });
    await serve(routeEnvelope, upstream, ORG_OK, 200, usage());
    await openUpstream(page, upstream.id, 'usage');
    await expect(cell(page, 'Tokens')).toContainText('48.2');
    await expect(cell(page, 'Tokens')).toContainText(
      /includes traffic outside cc.lb/,
    );
    await expect(cell(page, 'Cost')).toContainText('$412.30');
    await expect(
      page.getByTestId('api-key-credits').getByRole('link', { name: /Billing/ }),
    ).toHaveAttribute('target', '_blank');
    await expect(
      card(page).getByRole('row', { name: /claude-sonnet-4/ }),
    ).toBeVisible();
    expect(await toasts.errorCount()).toBe(0);
  });

  test('a failed load is told in place, without zeros or a toast', async ({
    page,
    seedApiKeyUpstream,
    routeEnvelope,
    toasts,
  }) => {
    const upstream = await seedApiKeyUpstream({ key: apiKey('load-fail') });
    await serve(routeEnvelope, upstream, ORG_OK, 500, {
      error: 'storage_unavailable',
    });
    await openUpstream(page, upstream.id, 'usage');
    await expect(
      card(page).getByText('This month could not be loaded'),
    ).toBeVisible();
    await expect(cell(page, 'Tokens')).not.toContainText('0');
    expect(await toasts.errorCount()).toBe(0);
  });

  // The real server on a custom endpoint, no traffic yet.
  test('custom endpoint: cc-lb traffic only, a real zero', async ({
    page,
    seedApiKeyUpstream,
    toasts,
  }) => {
    const upstream = await seedApiKeyUpstream({ key: apiKey('custom-zero') });
    await openUpstream(page, upstream.id, 'usage');
    await expect(cell(page, 'Tokens')).toContainText('0');
    await expect(cell(page, 'Tokens')).toContainText('cc-lb traffic only');
    await expect(cell(page, 'Cost')).toContainText('$0.00');
    await expect(card(page)).toContainText('No usage in the last 7 days');
    expect(await toasts.errorCount()).toBe(0);
  });
});
