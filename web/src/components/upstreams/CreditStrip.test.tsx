import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, test } from 'vitest';
import type {
  KeyBillingStopKind,
  KeyUsageMonth,
  KeyUsageProvenance,
} from '../../lib/api';
import { CreditStrip, type WifBillingRecovery } from './CreditStrip';

afterEach(cleanup);

// October 2026, UTC.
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
  last_reported_unix_secs: null,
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

function renderStrip(
  month: KeyUsageMonth | undefined,
  provenance: KeyUsageProvenance | undefined = REPORTED,
  opts: {
    isLoading?: boolean;
    loadError?: string | null;
    wifRecovery?: WifBillingRecovery;
    vertexBillingHref?: string;
  } = {},
) {
  render(
    <CreditStrip
      provider={provenance?.provider ?? 'anthropic'}
      month={month}
      provenance={provenance}
      isLoading={opts.isLoading ?? false}
      loadError={opts.loadError ?? null}
      wifRecovery={opts.wifRecovery}
      vertexBillingHref={opts.vertexBillingHref}
    />,
  );
  return screen.getByTestId('api-key-credits');
}

function cell(strip: HTMLElement, label: string): HTMLElement {
  const el = strip.querySelector<HTMLElement>(`[data-cell="${label}"]`);
  if (!el) throw new Error(`no ${label} cell`);
  return el;
}

describe('CreditStrip', () => {
  test('reported month: three cells, Balance not in the API', () => {
    const strip = renderStrip(MONTH);

    expect(strip.textContent).toContain('This month (UTC) · resets Nov 1');
    const tokens = cell(strip, 'Tokens used');
    expect(tokens.textContent).toContain('48.2');
    expect(tokens.textContent).toContain('M');
    expect(tokens.textContent).not.toContain('Reported');
    const credits = cell(strip, 'Credits used');
    expect(credits.textContent).toContain('$412.30');
    expect(credits.textContent).toContain('At list price');
    const balance = cell(strip, 'Balance');
    expect(balance.textContent).toContain('No reading');
    expect(balance.textContent).toContain('Not in API');
    expect(
      within(balance)
        .getByRole('link', { name: /Billing/ })
        .getAttribute('href'),
    ).toBe('https://platform.claude.com/settings/billing');
  });

  test('estimated month: cc-lb traffic only, no key status or fix', () => {
    const strip = renderStrip(MONTH, ESTIMATED);

    expect(cell(strip, 'Tokens used').textContent).toContain(
      'cc-lb traffic only',
    );
    expect(within(strip).queryByText('Key not verified')).toBeNull();
    expect(
      within(strip).queryByRole('button', { name: 'Re-check' }),
    ).toBeNull();
    expect(strip.textContent).not.toContain('org role');
  });

  test('workspace attribution reads as the whole workspace', () => {
    const strip = renderStrip(MONTH, { ...REPORTED, attribution: 'workspace' });
    expect(cell(strip, 'Tokens used').textContent).toContain('Whole workspace');
  });

  test('a retention-shortened month says where it starts', () => {
    const strip = renderStrip({
      ...MONTH,
      start_unix_secs: Date.UTC(2026, 9, 5) / 1000,
    });
    expect(strip.textContent).toContain('Since Oct 5 (UTC) · resets Nov 1');
  });

  test.each<
    [
      KeyBillingStopKind,
      string,
      string,
      string,
      string | null,
      'openai' | 'gemini' | 'xai' | 'muse' | undefined,
    ]
  >([
    [
      'credits_exhausted',
      'Out of credits',
      'Seen',
      'Buy credits or turn on auto-reload in Console Billing to resume requests.',
      null,
      undefined,
    ],
    [
      'tier_spend_cap',
      'Spend limit reached',
      'Resumes Nov 1',
      'Request a tier increase in Console to resume before Nov 1.',
      null,
      undefined,
    ],
    [
      'spend_limit',
      'Spend limit reached',
      'Seen',
      'Raise the limit in Console Billing to resume requests.',
      null,
      undefined,
    ],
    [
      'billing_error',
      'Billing issue',
      'Seen',
      'Fix the payment method in Console Billing to resume requests.',
      null,
      undefined,
    ],
    [
      'openai_credit_balance_exhausted',
      'Credit balance exhausted',
      'Seen',
      'Add credits to resume OpenAI requests.',
      'https://developers.openai.com/api/docs/guides/error-codes',
      'openai',
    ],
    [
      'openai_organization_spend_limit_exceeded',
      'Organization spend limit exceeded',
      'Seen',
      'Raise the organization spend limit to resume requests.',
      'https://developers.openai.com/api/docs/guides/error-codes',
      'openai',
    ],
    [
      'openai_project_spend_limit_exceeded',
      'Project spend limit exceeded',
      'Seen',
      'Raise the project spend limit to resume requests.',
      'https://developers.openai.com/api/docs/guides/error-codes',
      'openai',
    ],
    [
      'openai_organization_usage_limit_exceeded',
      'Organization usage limit exceeded',
      'Seen',
      'Request a higher organization usage limit to resume requests.',
      'https://developers.openai.com/api/docs/guides/error-codes',
      'openai',
    ],
    [
      'gemini_payment_required',
      'Payment required',
      'Seen',
      'Add credits or enable auto-reload to resume requests.',
      'https://ai.google.dev/gemini-api/docs/api-errors',
      'gemini',
    ],
    [
      'gemini_failed_precondition',
      'Billing prerequisite failed',
      'Seen',
      'Verify project billing and account prerequisites to resume requests.',
      'https://ai.google.dev/gemini-api/docs/api-errors',
      'gemini',
    ],
    [
      'xai_spending_limit',
      'Spend limit reached',
      'Seen',
      'Raise the team spending limit in the xAI Console to resume requests.',
      null,
      'xai',
    ],
    [
      'muse_billing_error',
      'Billing issue',
      'Seen',
      'Fix billing in the Meta Model API dashboard to resume requests.',
      'https://dev.meta.ai/billing',
      'muse',
    ],
    [
      'xai_zero_rpm',
      'Account not funded (0 RPM)',
      'Seen',
      'Add credits or verify team billing in the xAI Console (0 RPM limit).',
      null,
      'xai',
    ],
  ])(
    'billing stop %s shows on Balance with a visible fix',
    (kind, label, fact, fix, href, provider) => {
      const strip = renderStrip(
        {
          ...MONTH,
          billing_stop: {
            kind,
            observed_at_unix_secs: Math.floor(Date.now() / 1000) - 180,
          },
        },
        provider ? { ...REPORTED, provider } : REPORTED,
      );
      const balance = cell(strip, 'Balance');
      expect(balance.textContent).toContain(label);
      expect(balance.textContent).toContain(fact);
      expect(balance.textContent).not.toContain('Not in API');
      expect(strip.textContent).toContain(fix);
      if (href) {
        const link = within(strip).getByRole('link', {
          name:
            provider === 'openai'
              ? /OpenAI error codes/i
              : provider === 'muse'
                ? 'Meta billing'
                : /Gemini API errors/i,
        });
        expect(link.getAttribute('href')).toBe(href);
      }
    },
  );

  const stoppedWif = {
    ...MONTH,
    billing_stop: {
      kind: 'credits_exhausted',
      observed_at_unix_secs: 1_790_900_000,
      last_probe_at_unix_secs: 1_790_900_060,
      next_probe_at_unix_secs: 1_790_900_120,
    },
  } satisfies KeyUsageMonth;

  test('active Anthropic WIF stop shows observation, remedy and the probe schedule', () => {
    const strip = renderStrip(stoppedWif, REPORTED, {
      wifRecovery: 'eligible',
    });
    expect(cell(strip, 'Balance').textContent).toMatch(/Out of credits.*Seen/);
    expect(strip.textContent).toContain('Buy credits or turn on auto-reload.');
    expect(strip.textContent).toContain('Last billing probe:');
    expect(strip.textContent).toContain('Next automatic billing check due');
    expect(strip.textContent).not.toContain('Not recorded');
    expect(within(strip).getByRole('link', { name: 'Billing' })).toBeDefined();
  });

  test.each([
    ['disabled', 'upstream disabled'],
    ['auth_blocked', 'WIF needs reconfiguration'],
  ] as const)(
    'does not display a stale next probe when %s',
    (wifRecovery, reason) => {
      const strip = renderStrip(stoppedWif, REPORTED, { wifRecovery });
      expect(strip.textContent).toContain(
        `Automatic billing checks suspended: ${reason}`,
      );
      expect(strip.textContent).not.toContain(
        'Next automatic billing check due',
      );
      expect(cell(strip, 'Balance').textContent).toContain('Out of credits');
    },
  );

  test('a legacy stop with no specific cause does not assume a payment failure', () => {
    const strip = renderStrip(
      {
        ...MONTH,
        billing_stop: {
          kind: 'billing_error',
          observed_at_unix_secs: 1_790_900_000,
        },
      },
      REPORTED,
      { wifRecovery: 'auth_blocked' },
    );
    expect(strip.textContent).toContain(
      'Check your credit balance, spend limits and payment settings.',
    );
    expect(strip.textContent).not.toContain('outstanding charges');
  });

  test('usage refresh failure labels the stop last known and hides the next-check timestamp', () => {
    const strip = renderStrip(stoppedWif, REPORTED, {
      wifRecovery: 'eligible',
      loadError: 'Service unavailable',
    });
    expect(cell(strip, 'Balance').textContent).toContain(
      'Last known: Out of credits',
    );
    expect(strip.textContent).toContain(
      'Next automatic billing check unavailable',
    );
    expect(strip.textContent).not.toContain('Next automatic billing check due');
    expect(within(strip).getByRole('alert').textContent).toContain(
      'Service unavailable',
    );
  });

  test.each([
    [
      'openai',
      'openai_insufficient_quota',
      'Insufficient quota',
      'OpenAI billing',
    ],
    ['gemini', 'gemini_billing_disabled', 'Billing disabled', 'Gemini billing'],
  ] as const)(
    'shows the %s WIF billing remedy',
    (provider, kind, label, link) => {
      const strip = renderStrip(
        {
          ...MONTH,
          billing_stop: { kind, observed_at_unix_secs: 1_790_900_000 },
        },
        { ...REPORTED, provider },
        { wifRecovery: 'eligible' },
      );
      expect(cell(strip, 'Balance').textContent).toContain(label);
      expect(within(strip).getByRole('link', { name: link })).toBeDefined();
    },
  );

  test('Vertex billing follows the Cloud project rather than AI Studio', () => {
    const vertexBillingHref =
      'https://console.cloud.google.com/billing?project=example';
    const strip = renderStrip(
      {
        ...MONTH,
        billing_stop: {
          kind: 'gemini_billing_disabled',
          observed_at_unix_secs: 1_790_900_000,
        },
      },
      { ...REPORTED, provider: 'gemini' },
      { wifRecovery: 'eligible', vertexBillingHref },
    );
    expect(strip.textContent).toContain('Billing disabled');
    expect(strip.textContent).toContain('No automatic billing check scheduled');
    expect(
      within(strip)
        .getByRole('link', { name: 'Google Cloud billing' })
        .getAttribute('href'),
    ).toBe(vertexBillingHref);
    expect(
      within(strip).queryByRole('link', { name: 'Gemini billing' }),
    ).toBeNull();
  });

  test('a failed usage request shows no reading and the error, never zero', () => {
    const strip = renderStrip(undefined, undefined, {
      loadError: 'Request failed (500)',
    });

    for (const label of ['Tokens used', 'Credits used']) {
      const el = cell(strip, label);
      expect(el.textContent).toContain('No reading');
      expect(el.textContent).not.toMatch(/\d/);
    }
    expect(within(strip).getByRole('alert').textContent).toBe(
      "Couldn't load this month: Request failed (500)",
    );
    expect(strip.textContent).not.toContain('cc-lb traffic only');
  });

  test('a failed refresh keeps the last figures and says they may be out of date', () => {
    const strip = renderStrip(MONTH, REPORTED, {
      loadError: 'Request failed (500)',
    });

    expect(cell(strip, 'Tokens used').textContent).toContain('48.2');
    expect(cell(strip, 'Credits used').textContent).toContain('$412.30');
    const alerts = within(strip).getAllByRole('alert');
    expect(alerts).toHaveLength(1);
    expect(alerts[0]?.textContent).toBe(
      "Couldn't refresh usage: Request failed (500) — showing the last loaded figures, which may be out of date.",
    );
  });

  test('a sub-cent month reads <$0.01; a zero month reads $0.00 and 0', () => {
    const tiny = renderStrip({ ...MONTH, cost_usd_micros: 4_000 });
    expect(cell(tiny, 'Credits used').textContent).toContain('<$0.01');
    cleanup();
    const zero = renderStrip({ ...MONTH, tokens: 0, cost_usd_micros: 0 });
    expect(cell(zero, 'Credits used').textContent).toContain('$0.00');
    expect(cell(zero, 'Tokens used').textContent).toContain('0');
  });

  test('loading shows skeletons', () => {
    const strip = renderStrip(undefined, undefined, { isLoading: true });
    expect(strip.querySelectorAll('.skeleton').length).toBeGreaterThan(0);
    expect(strip.textContent).not.toContain('No reading');
  });
});

describe('UI-U-04 strip period is UTC whatever the browser zone', () => {
  const originalTz = process.env.TZ;
  afterEach(() => {
    process.env.TZ = originalTz;
  });

  test.each(['Asia/Seoul', 'America/Los_Angeles'])('%s', (tz) => {
    process.env.TZ = tz;
    // Oct 31 23:30 UTC is already Nov 1 in Seoul; the month is still October.
    const october = renderStrip(MONTH);
    expect(october.textContent).toContain('This month (UTC) · resets Nov 1');
    cleanup();
    // Nov 1 00:30 UTC is still Oct 31 in Los Angeles; the month is November.
    const november = renderStrip({
      ...MONTH,
      start_unix_secs: Date.UTC(2026, 10, 1) / 1000,
      end_unix_secs: Date.UTC(2026, 11, 1) / 1000,
    });
    expect(november.textContent).toContain('This month (UTC) · resets Dec 1');
    cleanup();
    const estimated = renderStrip(
      { ...MONTH, start_unix_secs: Date.UTC(2026, 9, 5) / 1000 },
      ESTIMATED,
    );
    expect(estimated.textContent).toContain('Since Oct 5 (UTC) · resets Nov 1');
  });
});

describe('UI-U-05 strip cells', () => {
  test('labels, values and subs; Billing opens Console in a new tab', () => {
    const strip = renderStrip(MONTH);
    const labels = [...strip.querySelectorAll('dt')].map((d) => d.textContent);
    expect(labels).toEqual(['Tokens used', 'Credits used', 'Balance']);
    // Values carry no "… used" suffix: the label says it.
    for (const dd of strip.querySelectorAll('dd')) {
      expect(dd.textContent).not.toMatch(/used/);
    }
    expect(cell(strip, 'Tokens used').textContent).toContain('48.2M');
    const link = within(cell(strip, 'Balance')).getByRole('link', {
      name: /Billing/,
    });
    expect(link.getAttribute('target')).toBe('_blank');
    expect(link.getAttribute('rel')).toContain('noopener');
  });
});
