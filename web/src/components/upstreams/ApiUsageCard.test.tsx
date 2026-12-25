// Use billed by the provider: the month, a tracked credit grant and the
// models. What each figure covers must be readable without a click.
import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type { ComponentProps } from 'react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import type {
  CreditGrantUsage,
  DashboardUsageResponse,
  KeyBillingStopKind,
  KeyUsageMonth,
  KeyUsageProvenance,
  UsageBucket,
} from '../../lib/api';
import { derivePricingCompleteness } from '../../lib/pricingCompleteness';
import { renderRouted } from '../../lib/test-utils/routed';
import { undoToast } from '../kit/undoToast';
import { ApiUsageCard } from './ApiUsageCard';

vi.mock('../kit/undoToast', () => ({ undoToast: vi.fn() }));

const NOW = Math.floor(Date.now() / 1000);
const HOUR = 3_600;

const MONTH: KeyUsageMonth = {
  start_unix_secs: Date.UTC(2026, 9, 1) / 1000,
  end_unix_secs: Date.UTC(2026, 10, 1) / 1000,
  tokens: 48_200_000,
  cost_usd_micros: 412_300_000,
  billing_stop: null,
};
const REPORTED: KeyUsageProvenance = {
  source: 'reported',
  stale: false,
  stopped: false,
  last_reported_unix_secs: NOW - 600,
  pending_first_report: false,
  attribution: 'api_key',
  workspace: null,
  verified: true,
  key_class: 'org_scoped',
  fix: null,
};
const ESTIMATED: KeyUsageProvenance = {
  ...REPORTED,
  source: 'estimated',
  fix: 'role_insufficient',
};
const GRANT: CreditGrantUsage = {
  total_amount_usd_micros: 200_000_000,
  baseline_spent_usd_micros: 50_000_000,
  observed_spend_usd_micros: 12_500_000,
  estimated_remaining_usd_micros: 137_500_000,
  tracking_start_unix_secs: Date.UTC(2026, 9, 1, 14) / 1000,
  expires_at_unix_secs: Date.UTC(2026, 11, 1, 9) / 1000,
  label: 'Monthly grant',
  superseded_by_billing_stop: false,
  updated_at_unix_secs: NOW,
};

function bucket(
  at: number,
  tokens: number,
  overrides: Partial<UsageBucket> = {},
): UsageBucket {
  return {
    bucket_start_unix_secs: at,
    request_count: 1,
    input_tokens: tokens,
    output_tokens: 0,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
    error_count: 0,
    virtual_cost_micros: 0,
    latency_ms_sum: 0,
    latency_count: 0,
    ...overrides,
  };
}

function usage(
  series: DashboardUsageResponse['series'],
): DashboardUsageResponse {
  const start = NOW - (NOW % HOUR) - 24 * HOUR;
  return {
    range: '24h',
    step: 'hour',
    group_by: 'model',
    window_start_unix_secs: start,
    window_end_unix_secs: start + 24 * HOUR,
    series,
    observed: true,
  };
}

function renderCard(props: Partial<ComponentProps<typeof ApiUsageCard>> = {}) {
  const card = (
    <ApiUsageCard
      provider="anthropic"
      data={usage([])}
      isLoading={false}
      range="24h"
      onRangeChange={() => {}}
      metric="tokens"
      onMetricChange={() => {}}
      provenance={REPORTED}
      month={MONTH}
      onRetry={() => {}}
      {...props}
    />
  );
  renderRouted(card);
  const root = screen.getByTestId('api-usage-card');
  return {
    root,
    cell: (label: string) =>
      root.querySelector<HTMLElement>(`[data-cell="${label}"]`)?.textContent,
  };
}

afterEach(() => {
  cleanup();
  vi.mocked(undoToast).mockClear();
  vi.unstubAllGlobals();
});

describe('this month', () => {
  test.each<[string, KeyUsageProvenance, string]>([
    ['estimates', ESTIMATED, 'cc-lb traffic only'],
    ['a report for this key', REPORTED, 'includes traffic outside cc\u2011lb'],
    [
      'an old report',
      { ...REPORTED, source: 'stale', stale: true },
      'includes traffic outside cc\u2011lb',
    ],
    [
      'a report for a workspace',
      { ...REPORTED, attribution: 'workspace', workspace: 'Production' },
      'all of Production, not only this key',
    ],
    [
      'a report for a service account',
      { ...REPORTED, attribution: 'service_account' },
      'whole service account',
    ],
    [
      'an OpenAI report',
      { ...REPORTED, provider: 'openai', attribution: 'workspace' },
      'whole project',
    ],
  ])('%s say what the tokens cover', (_name, provenance, covers) => {
    const { cell } = renderCard({
      provenance,
      provider: provenance.provider ?? 'anthropic',
    });
    expect(cell('Tokens')).toContain('48.2M');
    expect(cell('Tokens')).toContain(covers);
    expect(cell('Cost')).toContain('$412.30');
    expect(cell('Cost')).toContain('at list price');
  });

  test('no traffic reads 0, no answer reads as missing', () => {
    const zero = renderCard({
      month: { ...MONTH, tokens: 0, cost_usd_micros: 0 },
    });
    expect(zero.cell('Tokens')).toMatch(/^Tokens0/);
    expect(zero.cell('Cost')).toContain('$0.00');
    cleanup();
    const missing = renderCard({
      data: undefined,
      month: undefined,
      provenance: undefined,
      monthError: 'Request failed (500)',
    });
    for (const label of ['Tokens', 'Cost']) {
      expect(missing.cell(label)).toContain('No reading');
      expect(missing.cell(label)).not.toMatch(/\d/);
    }
    expect(missing.root.textContent).toContain('Could not load this month');
    expect(missing.root.textContent).toContain('Request failed (500)');
  });

  test('a failed refresh keeps the figures and says they are old', () => {
    const onRetry = vi.fn();
    const { cell, root } = renderCard({ monthError: 'Down', onRetry });
    expect(cell('Tokens')).toContain('48.2M');
    expect(within(root).getByText('Not refreshed')).toBeDefined();
    fireEvent.click(within(root).getByRole('button', { name: 'Retry' }));
    expect(onRetry).toHaveBeenCalledOnce();
  });

  test.each(['Asia/Seoul', 'America/Los_Angeles'])(
    'figures that start late say from when, in UTC (%s)',
    (zone) => {
      vi.stubEnv('TZ', zone);
      try {
        const late = renderCard({
          month: { ...MONTH, start_unix_secs: Date.UTC(2026, 9, 5) / 1000 },
        });
        expect(late.root.textContent).toContain('from Oct 5 (UTC)');
        cleanup();
        expect(renderCard().root.textContent).not.toContain('(UTC)');
      } finally {
        vi.unstubAllEnvs();
      }
    },
  );

  test.each(['Asia/Seoul', 'America/Los_Angeles'])(
    'a grant ends on the UTC day the editor holds (%s)',
    (zone) => {
      vi.stubEnv('TZ', zone);
      try {
        const root = (end: number) =>
          renderCard({
            creditGrant: { ...GRANT, expires_at_unix_secs: end / 1000 },
          }).root.textContent;
        // 00:00 and 23:00 UTC fall on another day west and east of it.
        expect(root(Date.UTC(2027, 1, 3))).toContain(
          'from Oct 1, 2026 to Feb 3, 2027',
        );
        cleanup();
        expect(root(Date.UTC(2026, 11, 5, 23))).toContain(
          'from Oct 1 to Dec 5, 2026',
        );
      } finally {
        vi.unstubAllEnvs();
      }
    },
  );

  test('stopped reports say so with the fix; a passing outage does not', () => {
    const stopped = renderCard({
      provenance: {
        ...REPORTED,
        stale: true,
        stopped: true,
        fix: 'usage_poll_failed',
      },
    });
    expect(stopped.root.textContent).toContain('Usage reports stopped.');
    expect(stopped.root.textContent).toContain('org role to Admin');
    cleanup();
    const outage = renderCard({ provenance: { ...REPORTED, stale: true } });
    expect(within(outage.root).getByText('Last report')).toBeDefined();
    expect(outage.root.textContent).not.toContain('Usage reports stopped');
  });

  test('a first report on its way is announced', () => {
    const { root } = renderCard({
      provenance: { ...ESTIMATED, fix: null, pending_first_report: true },
    });
    expect(root.textContent).toContain('reported figures arrive within 5 min');
  });

  test.each([
    ['legacy counts', [0, 0, 0], 0, 'No reading', 'Price unknown'],
    ['only unpriced', [0, 2, 0], 0, 'No reading', 'List price unavailable'],
    ['some unpriced', [1, 1, 0], 2_500_000, '$2.50', 'Partly priced'],
    ['all priced at zero', [2, 0, 0], 0, '$0.00', 'at list price'],
  ] as const)(
    'an estimated cost with %s is honest',
    (_name, [priced, unpriced, unmetered], cost, figure, caption) => {
      const { cell } = renderCard({
        provenance: ESTIMATED,
        month: {
          ...MONTH,
          cost_usd_micros: cost,
          pricing_completeness: derivePricingCompleteness({
            request_count: 2,
            priced_event_count: priced,
            unpriced_event_count: unpriced,
            unmetered_event_count: unmetered,
            virtual_cost_micros: cost,
          }),
        },
      });
      expect(cell('Cost')).toContain(figure);
      expect(cell('Cost')).toContain(caption);
    },
  );
});

describe('billing', () => {
  test.each<
    [KeyBillingStopKind, KeyUsageProvenance['provider'], string, string]
  >([
    ['credits_exhausted', 'anthropic', 'Out of credits', 'platform.claude.com'],
    ['tier_spend_cap', 'anthropic', 'before Nov 1', 'platform.claude.com'],
    ['spend_limit', 'anthropic', 'Spend limit reached', 'platform.claude.com'],
    [
      'openai_credit_balance_exhausted',
      'openai',
      'Credit balance exhausted',
      'platform.openai.com',
    ],
    [
      'openai_project_spend_limit_exceeded',
      'openai',
      'Raise the project spend limit',
      'developers.openai.com',
    ],
    [
      'gemini_payment_required',
      'gemini',
      'Add credits or enable auto-reload',
      'ai.google.dev',
    ],
  ])('%s says what to do and links there', (kind, provider, words, host) => {
    const { root, cell } = renderCard({
      provider: provider ?? 'anthropic',
      provenance: { ...REPORTED, provider },
      month: {
        ...MONTH,
        billing_stop: { kind, observed_at_unix_secs: NOW - 180 },
      },
    });
    expect(cell('Billing')).toContain('Stopped');
    expect(root.textContent).toContain(words);
    const link = within(root).getByRole('link');
    expect(new URL(link.getAttribute('href') ?? '').host).toBe(host);
    expect(link.getAttribute('rel')).toContain('noreferrer');
  });

  test('Vertex billing follows the Cloud project, stopped or not', () => {
    const href = 'https://console.cloud.google.com/billing?project=example';
    const props = {
      provider: 'gemini' as const,
      provenance: { ...REPORTED, provider: 'gemini' as const },
      vertexBillingHref: href,
    };
    const idle = renderCard(props);
    expect(
      within(idle.root)
        .getByRole('link', { name: /Billing/ })
        .getAttribute('href'),
    ).toBe(href);
    cleanup();
    const stopped = renderCard({
      ...props,
      month: {
        ...MONTH,
        billing_stop: {
          kind: 'gemini_billing_disabled',
          observed_at_unix_secs: NOW,
        },
      },
    });
    expect(within(stopped.root).getByRole('link').getAttribute('href')).toBe(
      href,
    );
  });

  const probed = {
    ...MONTH,
    billing_stop: {
      kind: 'credits_exhausted' as const,
      observed_at_unix_secs: NOW - HOUR,
      last_probe_at_unix_secs: NOW - 600,
      next_probe_at_unix_secs: NOW + 600,
    },
  };

  test.each([
    ['eligible', 'Next automatic check'],
    ['disabled', 'Automatic checks wait until the upstream is turned on'],
    ['auth_blocked', 'Automatic checks wait until workload identity is fixed'],
  ] as const)(
    'a stopped workload identity (%s) says when billing is checked again',
    (wifBillingRecovery, words) => {
      const { root } = renderCard({ month: probed, wifBillingRecovery });
      expect(root.textContent).toContain(words);
    },
  );

  test('without a fresh answer a stop is only the last known state', () => {
    const { root, cell } = renderCard({
      month: probed,
      wifBillingRecovery: 'eligible',
      monthError: 'Service unavailable',
    });
    expect(cell('Billing')).toContain('Last known: stopped');
    expect(root.textContent).toContain('Next automatic check unknown');
  });

  test('a past rejection is history, not a stop', () => {
    const { root, cell } = renderCard({
      provider: 'openai',
      provenance: { ...ESTIMATED, provider: 'openai' },
      month: {
        ...MONTH,
        last_billing_rejection: {
          kind: 'openai_project_spend_limit_exceeded',
          observed_at_unix_secs: NOW - HOUR,
        },
      },
    });
    expect(root.textContent).toContain('Last billing rejection: Project spend');
    expect(root.textContent).toContain('Not checked since.');
    expect(cell('Billing')).toBeUndefined();
  });
});

describe('credit grant', () => {
  test('shows what is left and used, and hides behind a billing stop', () => {
    const { root } = renderCard({ creditGrant: GRANT });
    expect(root.textContent).toContain('$137.50left of $200.00');
    expect(root.textContent).toContain('$62.50 used');
    expect(root.textContent).toContain('from Oct 1');
    cleanup();
    const stopped = renderCard({
      creditGrant: { ...GRANT, superseded_by_billing_stop: true },
    });
    expect(stopped.root.textContent).not.toContain('$137.50');
  });

  test('editing keeps untouched fields; removing asks again', async () => {
    const calls: { method: string; url: string; body: unknown }[] = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        const method = init?.method ?? 'GET';
        calls.push({
          method,
          url,
          body: init?.body ? JSON.parse(String(init.body)) : undefined,
        });
        return method === 'DELETE'
          ? new Response(null, { status: 204 })
          : new Response(JSON.stringify(GRANT), {
              headers: { 'Content-Type': 'application/json' },
            });
      }),
    );
    renderCard({
      creditGrant: GRANT,
      upstream: { id: 'u1', name: 'openai-main' },
      canEditBudget: true,
    });
    fireEvent.click(screen.getByTestId('edit-credit-budget-btn'));
    fireEvent.change(screen.getByLabelText('Grant total (USD)'), {
      target: { value: '300' },
    });
    // Two clicks at once are one save.
    fireEvent.click(screen.getByRole('button', { name: 'Save grant' }));
    fireEvent.click(screen.getByRole('button', { name: 'Save grant' }));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0]).toEqual({
      method: 'PUT',
      url: '/admin/v1/upstreams/u1/credit-grant',
      body: {
        total_amount_usd_micros: 300_000_000,
        baseline_spent_usd_micros: GRANT.baseline_spent_usd_micros,
        label: GRANT.label,
        tracking_start_unix_secs: GRANT.tracking_start_unix_secs,
        expires_at_unix_secs: GRANT.expires_at_unix_secs,
      },
    });
    fireEvent.click(await screen.findByTestId('edit-credit-budget-btn'));
    fireEvent.click(screen.getByRole('button', { name: 'Remove grant' }));
    await waitFor(() =>
      expect(calls.filter(({ method }) => method === 'DELETE')).toHaveLength(1),
    );
    // Undo puts the removed grant back exactly.
    await waitFor(() => expect(undoToast).toHaveBeenCalledTimes(2));
    vi.mocked(undoToast).mock.lastCall?.[0].onUndo();
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(calls[2]?.body).toEqual({
      total_amount_usd_micros: GRANT.total_amount_usd_micros,
      baseline_spent_usd_micros: GRANT.baseline_spent_usd_micros,
      label: GRANT.label,
      tracking_start_unix_secs: GRANT.tracking_start_unix_secs,
      expires_at_unix_secs: GRANT.expires_at_unix_secs,
    });
  });

  test('refuses impossible amounts and dates at their fields', async () => {
    const fetchMock = vi.fn();
    vi.stubGlobal('fetch', fetchMock);
    renderCard({
      upstream: { id: 'u1', name: 'openai-main' },
      canEditBudget: true,
    });
    fireEvent.click(screen.getByTestId('edit-credit-budget-btn'));
    const type = (label: string, value: string) =>
      fireEvent.change(screen.getByLabelText(label), { target: { value } });
    type('Grant total (USD)', '100');
    type('Already spent (USD)', '900');
    type('Tracking start (UTC)', '2027-06-01');
    type('Expires (UTC)', '2020-01-01');
    fireEvent.click(screen.getByRole('button', { name: 'Save grant' }));
    expect(screen.getByText('Cannot be above the total.')).toBeDefined();
    expect(screen.getByText('Must be after the start.')).toBeDefined();
    expect(document.activeElement).toBe(
      screen.getByLabelText('Already spent (USD)'),
    );
    expect(fetchMock).not.toHaveBeenCalled();
  });

  test.each([
    [
      'credit_spent_above_total',
      'Already spent (USD)',
      'Cannot be above the total.',
    ],
    [
      'credit_expiry_not_after_start',
      'Expires (UTC)',
      'Must be after the start.',
    ],
  ])('a server refusal %s stands at its field', async (error, label, words) => {
    const fetchMock = vi.fn(async () =>
      Response.json(
        { error, detail: 'In the words of the server.' },
        { status: 400 },
      ),
    );
    vi.stubGlobal('fetch', fetchMock);
    renderCard({
      creditGrant: GRANT,
      upstream: { id: 'u1', name: 'openai-main' },
      canEditBudget: true,
    });
    fireEvent.click(screen.getByTestId('edit-credit-budget-btn'));
    const total = screen.getByLabelText('Grant total (USD)');
    fireEvent.change(total, { target: { value: '300' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save grant' }));

    await screen.findByText(words);
    expect(document.activeElement).toBe(screen.getByLabelText(label));
    expect(screen.queryByText(/In the words of the server/)).toBeNull();

    // It goes with the next change, and saving can be tried again.
    fireEvent.change(total, { target: { value: '400' } });
    expect(screen.queryByText(words)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Save grant' }));
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
  });

  test('Cancel gives focus back to Edit', async () => {
    renderCard({
      creditGrant: GRANT,
      upstream: { id: 'u1', name: 'openai-main' },
      canEditBudget: true,
    });
    fireEvent.click(screen.getByTestId('edit-credit-budget-btn'));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(document.activeElement).toBe(
      screen.getByTestId('edit-credit-budget-btn'),
    );
  });

  test('a role that may not edit gets no way to', () => {
    renderCard({
      creditGrant: GRANT,
      upstream: { id: 'u1', name: 'openai-main' },
      canEditBudget: false,
    });
    expect(screen.queryByTestId('edit-credit-budget-btn')).toBeNull();
    cleanup();
    renderCard({
      upstream: { id: 'u1', name: 'openai-main' },
      canEditBudget: false,
    });
    expect(screen.queryByText('Track credit grant')).toBeNull();
  });
});

describe('usage by model', () => {
  const at = NOW - (NOW % HOUR) - HOUR;
  const priced = (count: number, unpriced: number, cost: number) => ({
    request_count: count + unpriced,
    priced_event_count: count,
    unpriced_event_count: unpriced,
    unmetered_event_count: 0,
    virtual_cost_micros: cost,
  });
  const row = (name: string) =>
    screen.getByText(name).closest('tr')?.textContent;

  test('lists exact totals, the largest first, and names unnamed use', () => {
    const { root } = renderCard({
      data: usage([
        { key: '', buckets: [bucket(at, 5)] },
        {
          key: 'claude-sonnet-5',
          buckets: [bucket(at - HOUR, 1_234_567), bucket(at, 10)],
        },
      ]),
    });
    const rows = within(root)
      .getAllByRole('row')
      .slice(1)
      .map((node) => node.textContent);
    expect(rows).toEqual([
      expect.stringContaining('claude-sonnet-51,234,57710'),
      expect.stringContaining('Other55'),
      expect.stringContaining('Total1,234,58215'),
    ]);
  });

  test('a quiet latest hour reads 0, not the last busy one', () => {
    renderCard({
      data: usage([
        { key: 'claude-sonnet-5', buckets: [bucket(at - 5 * HOUR, 700)] },
      ]),
    });
    expect(row('claude-sonnet-5')).toBe('claude-sonnet-57000');
  });

  test('an unpriced model never reads as free', () => {
    renderCard({
      metric: 'cost',
      provenance: ESTIMATED,
      data: usage([
        { key: 'priced', buckets: [bucket(at, 1, priced(1, 0, 2_500_000))] },
        { key: 'unpriced', buckets: [bucket(at, 1, priced(0, 3, 0))] },
        { key: 'mixed', buckets: [bucket(at, 1, priced(1, 1, 1_000_000))] },
      ]),
    });
    expect(row('priced')).toContain('$2.50');
    expect(row('unpriced')).toContain('Price unknown');
    expect(row('unpriced')).not.toContain('$0');
    expect(row('mixed')).toContain('$1.00');
    expect(row('mixed')).toMatch(/unpriced|Partly priced/);
    expect(screen.getAllByRole('row').at(-1)?.textContent).toContain(
      'at least $3.50',
    );
  });

  test('nothing priced means no sum and no scale, not zero', () => {
    const unpriced = [bucket(at, 1, priced(0, 1, 0))];
    const { root } = renderCard({
      metric: 'cost',
      provenance: ESTIMATED,
      data: usage([
        { key: 'one', buckets: unpriced },
        { key: 'two', buckets: unpriced },
      ]),
    });
    const sum = screen.getAllByRole('row').at(-1)?.textContent;
    expect(sum).toContain('Price unknown');
    expect(sum).not.toMatch(/at least|\$/);
    expect(root.querySelector('.recharts-responsive-container')).toBeNull();
  });

  test('reported costs are the provider’s own and carry no doubt', () => {
    renderCard({
      metric: 'cost',
      data: usage([
        { key: 'mixed', buckets: [bucket(at, 1, priced(1, 1, 1_000_000))] },
      ]),
    });
    expect(row('mixed')).not.toMatch(/unpriced|Partly|unknown/);
  });

  test('no use says so', () => {
    const { root } = renderCard();
    expect(root.textContent).toContain('No usage in the last 24 hours.');
  });
});
