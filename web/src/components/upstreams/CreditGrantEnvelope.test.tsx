import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import type { CreditGrantUsage, KeyUsageMonth } from '../../lib/api';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
import { ApiUsageCard } from './ApiUsageCard';
import { CreditStrip } from './CreditStrip';

const SAMPLE_MONTH: KeyUsageMonth = {
  start_unix_secs: 1_790_812_800,
  end_unix_secs: 1_793_491_200,
  tokens: 120_000,
  cost_usd_micros: 12_500_000,
  billing_stop: null,
};

const SAMPLE_GRANT: CreditGrantUsage = {
  total_amount_usd_micros: 200_000_000,
  baseline_spent_usd_micros: 50_000_000,
  observed_spend_usd_micros: 12_500_000,
  estimated_remaining_usd_micros: 137_500_000,
  tracking_start_unix_secs: 1_790_812_800 + 3_600 * 14,
  expires_at_unix_secs: 1_796_083_200 + 3_600 * 9,
  label: 'Monthly grant',
  superseded_by_billing_stop: false,
  updated_at_unix_secs: 1_792_065_600,
};

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test('CreditStrip shows est. remaining without % left when creditGrant is set and billing stop overrides it', () => {
  const { rerender } = render(
    <CreditStrip
      provider="anthropic"
      month={SAMPLE_MONTH}
      provenance={{
        source: 'reported',
        stale: false,
        stopped: false,
        last_reported_unix_secs: 1_792_065_000,
        pending_first_report: false,
        attribution: 'workspace',
        workspace: 'prod',
        verified: true,
        key_class: 'org_scoped',
        fix: null,
      }}
      creditGrant={SAMPLE_GRANT}
      isLoading={false}
    />,
  );
  const rem = screen.getByTestId('credit-grant-remaining');
  expect(rem.textContent).toContain('$137.50 est. remaining');
  expect(rem.textContent).not.toContain('%');

  rerender(
    <CreditStrip
      provider="anthropic"
      month={{
        ...SAMPLE_MONTH,
        billing_stop: {
          kind: 'credits_exhausted',
          observed_at_unix_secs: 1_792_065_000,
        },
      }}
      provenance={{
        source: 'reported',
        stale: false,
        stopped: false,
        last_reported_unix_secs: 1_792_065_000,
        pending_first_report: false,
        attribution: 'workspace',
        workspace: 'prod',
        verified: true,
        key_class: 'org_scoped',
        fix: null,
      }}
      creditGrant={SAMPLE_GRANT}
      isLoading={false}
    />,
  );
  expect(screen.queryByTestId('credit-grant-remaining')).toBeNull();
  expect(screen.getByText('Out of credits')).toBeTruthy();
});

test('ApiUsageCard renders Vertex Est. remaining and inline credit budget editor (PUT/DELETE)', async () => {
  const agent = createSdkTestAgent();
  const calls: Array<{ method: string; url: string; body?: unknown }> = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? 'GET';
      const body =
        typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
      calls.push({ method, url, body });
      if (method === 'PUT' && url.endsWith('/credit-grant')) {
        return new Response(JSON.stringify(SAMPLE_GRANT), {
          status: 200,
          headers: { 'Content-Type': 'application/json' },
        });
      }
      if (method === 'DELETE' && url.endsWith('/credit-grant')) {
        return new Response(null, { status: 204 });
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  render(
    <QueryClientProvider client={qc}>
      <ApiUsageCard
        provider="gemini"
        data={undefined}
        isLoading={false}
        range="24h"
        onRangeChange={() => {}}
        metric="cost"
        onMetricChange={() => {}}
        month={SAMPLE_MONTH}
        creditGrant={SAMPLE_GRANT}
        upstreamId="u-vertex-1"
        canEditBudget
        vertexBillingHref="https://console.cloud.google.com/billing"
      />
    </QueryClientProvider>,
  );

  expect(screen.getByTestId('credit-grant-remaining').textContent).toContain(
    '$137.50 est. remaining',
  );
  expect(
    screen.getByTestId('credit-grant-remaining').textContent,
  ).not.toContain('%');
  expect(
    screen.getByRole('link', { name: 'Billing' }).getAttribute('href'),
  ).toBe('https://console.cloud.google.com/billing');

  fireEvent.click(screen.getByTestId('edit-credit-budget-btn'));
  expect(screen.getAllByLabelText('Credit grant label')).toHaveLength(1);
  fireEvent.change(screen.getByLabelText('Grant total (USD)'), {
    target: { value: '300' },
  });
  fireEvent.click(screen.getByTestId('save-credit-budget-btn'));

  await vi.waitFor(() => {
    const put = calls.find(
      (c) =>
        c.method === 'PUT' &&
        c.url.endsWith('/admin/v1/upstreams/u-vertex-1/credit-grant'),
    );
    expect(put).toBeTruthy();
    expect(put?.body).toEqual({
      total_amount_usd_micros: 300_000_000,
      baseline_spent_usd_micros: 50_000_000,
      label: 'Monthly grant',
      tracking_start_unix_secs: SAMPLE_GRANT.tracking_start_unix_secs,
      expires_at_unix_secs: SAMPLE_GRANT.expires_at_unix_secs,
    });
  });
  expect(screen.getByTestId('credit-grant-meter')).toBeTruthy();

  fireEvent.click(await screen.findByTestId('edit-credit-budget-btn'));
  fireEvent.change(screen.getByLabelText('Already spent (USD)'), {
    target: { value: '50.25' },
  });
  fireEvent.change(screen.getByLabelText('Tracking start (UTC)'), {
    target: { value: '2026-10-02' },
  });
  fireEvent.change(screen.getByLabelText('Expires (UTC)'), {
    target: { value: '' },
  });
  fireEvent.click(screen.getByTestId('save-credit-budget-btn'));
  await vi.waitFor(() => {
    const puts = calls.filter(
      (c) =>
        c.method === 'PUT' &&
        c.url.endsWith('/admin/v1/upstreams/u-vertex-1/credit-grant'),
    );
    expect(puts.length).toBe(2);
    expect(puts[1]?.body).toEqual(
      expect.objectContaining({
        baseline_spent_usd_micros: 50_250_000,
        tracking_start_unix_secs: Date.UTC(2026, 9, 2) / 1000,
        expires_at_unix_secs: null,
      }),
    );
  });

  await screen.findByTestId('edit-credit-budget-btn');
  await agent.act([{ ref: 'Edit', action: 'press' }]);
  fireEvent.change(screen.getByLabelText('Expires (UTC)'), {
    target: { value: '' },
  });
  // Explicit Remove budget + confirm replaces ambiguous Clear.
  await agent.act([{ ref: 'Remove budget', action: 'press' }]);
  await agent.act([{ ref: 'Confirm remove', action: 'press' }]);
  await screen.findByTestId('edit-credit-budget-btn');
  expect(screen.queryByTestId('credit-budget-editor')).toBeNull();
  expect(calls.filter((c) => c.method === 'DELETE')).toEqual([
    expect.objectContaining({
      url: expect.stringMatching(
        /\/admin\/v1\/upstreams\/u-vertex-1\/credit-grant$/,
      ),
    }),
  ]);
});

test('ApiUsageCard hides Get reported usage when not_applicable and opens OpenAI org key drawer when estimated', async () => {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  const calls: Array<{ method: string; url: string; body?: unknown }> = [];
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? 'GET';
      const body =
        typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
      calls.push({ method, url, body });
      if (
        method === 'PUT' &&
        url.includes('/openai/organization-credentials/')
      ) {
        return new Response(
          JSON.stringify({
            organization_id: 'org-test1234',
            label: null,
            redacted_hint: 'sk-...key',
            status: 'configured',
            revision: 1,
            created_at_unix_secs: 1,
            updated_at_unix_secs: 1,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(JSON.stringify({}), { status: 404 });
    }),
  );

  const { rerender } = render(
    <QueryClientProvider client={qc}>
      <ApiUsageCard
        provider="openai"
        data={undefined}
        isLoading={false}
        range="24h"
        onRangeChange={() => {}}
        metric="cost"
        onMetricChange={() => {}}
        provenance={{
          provider: 'openai',
          source: 'not_applicable',
          provider_report_state: 'not_applicable',
          stale: false,
          stopped: false,
          last_reported_unix_secs: null,
          pending_first_report: false,
          attribution: 'api_key',
          workspace: null,
          verified: true,
          key_class: 'unknown',
          fix: null,
        }}
        usageModeShown
        openaiOrgId="org-test1234"
      />
    </QueryClientProvider>,
  );
  expect(screen.queryByTestId('openai-get-reported-usage-btn')).toBeNull();

  rerender(
    <QueryClientProvider client={qc}>
      <ApiUsageCard
        provider="openai"
        data={undefined}
        isLoading={false}
        range="24h"
        onRangeChange={() => {}}
        metric="cost"
        onMetricChange={() => {}}
        provenance={{
          provider: 'openai',
          source: 'estimated',
          provider_report_state: 'not_configured',
          stale: false,
          stopped: false,
          last_reported_unix_secs: null,
          pending_first_report: false,
          attribution: 'api_key',
          workspace: null,
          verified: true,
          key_class: 'unknown',
          fix: null,
        }}
        usageModeShown
        openaiOrgId="org-test1234"
      />
    </QueryClientProvider>,
  );

  fireEvent.click(screen.getByTestId('openai-get-reported-usage-btn'));
  expect(screen.getByTestId('openai-org-key-drawer')).toBeTruthy();
  fireEvent.change(screen.getByLabelText('OpenAI admin API key'), {
    target: { value: 'sk-admin-test-secret-key' },
  });
  fireEvent.click(screen.getByTestId('openai-org-key-drawer-save'));

  await vi.waitFor(() => {
    expect(
      calls.some(
        (c) =>
          c.method === 'PUT' &&
          c.url.endsWith(
            '/admin/v1/openai/organization-credentials/org-test1234',
          ),
      ),
    ).toBe(true);
  });
});
