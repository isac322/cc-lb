import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { QuotaCredits, QuotaSnapshot } from '../../lib/api';
import {
  CodexCreditSummary,
  reportsNoCredits,
  selectCodexCredits,
  serverClockOffsetMillis,
} from './codexCredits';

afterEach(cleanup);

const NOW = 1_794_355_200;
function snapshot(overrides: Partial<QuotaSnapshot> = {}): QuotaSnapshot {
  return {
    window: 'overage',
    state: 'fresh',
    source: 'api',
    utilization: null,
    status: null,
    resets_at_unix_secs: null,
    surpassed_threshold: null,
    representative_claim: null,
    disabled_reason: null,
    extra_usage_enabled: null,
    extra_usage_monthly_limit: null,
    extra_usage_used_credits: null,
    observed_at_unix_millis: NOW * 1000,
    age_secs: 0,
    ...overrides,
  };
}

function credit(overrides: Partial<QuotaCredits> = {}): QuotaCredits {
  return {
    has_credits: null,
    unlimited: null,
    limit_reached: null,
    balance: null,
    approx_local_messages: null,
    approx_cloud_messages: null,
    ...overrides,
  };
}

/** What the operator reads, as on the page: nothing without credits. */
function shownCredits(windows: QuotaSnapshot[]) {
  const facts = selectCodexCredits(windows, 300, NOW * 1000);
  if (!facts) return null;
  render(<CodexCreditSummary facts={facts} />);
  return screen.getByTestId('codex-credit-facts');
}

describe('Codex credit observations', () => {
  it.each([
    {
      name: 'available',
      credits: credit({ has_credits: true, balance: '62500.0000000000' }),
      reading: '62,500',
    },
    {
      name: 'unlimited independent of has_credits',
      credits: credit({ has_credits: false, unlimited: true }),
      reading: 'Unlimited',
    },
    {
      name: 'blocked even when unlimited',
      credits: credit({ unlimited: true, limit_reached: true }),
      reading: 'Blocked',
    },
    {
      name: 'unknown despite balance',
      credits: credit({ balance: '123.4500000000' }),
      reading: '123',
    },
    {
      name: 'stale availability',
      credits: credit({ has_credits: true, balance: '123.4500000000' }),
      reading: 'Stale',
      state: 'stale' as const,
    },
  ])('reads $name credits as "$reading"', ({ credits, reading, state }) => {
    const facts = shownCredits([
      snapshot({ credits, state: state ?? 'fresh' }),
    ]);
    // A count of credits, never money or a share.
    expect(facts?.textContent).toBe(reading);
  });

  it.each([
    ['a Team member (no balance reported)', null],
    ['a Free or Pro account without purchased credits', '0.0000000000'],
  ])('hides credits for %s', (_name, balance) => {
    // Live shape: the API poll and the response headers both report the
    // credits, and the server derives `fallback_available: false` from the
    // same `has_credits: false`.
    const credits = credit({ has_credits: false, balance });
    const windows = [
      snapshot({ credits, fallback_available: false }),
      snapshot({
        window: 'unified',
        source: 'header',
        credits,
        fallback_available: false,
      }),
    ];
    expect(selectCodexCredits(windows, 300, NOW * 1000)).toBe(null);
    expect(reportsNoCredits(windows, 300, NOW * 1000)).toBe(true);
  });

  it('keeps an independent restriction from a snapshot without credit fields', () => {
    const facts = selectCodexCredits(
      [
        snapshot({ credits: credit({ has_credits: false, balance: '0' }) }),
        snapshot({
          window: 'unified',
          source: 'header',
          observed_at_unix_millis: NOW * 1000 + 1000,
          fallback_available: false,
        }),
      ],
      300,
      NOW * 1000 + 1000,
    );
    expect(facts?.status).toBe('Unavailable');
  });

  it('keeps a non-zero balance even when the account reports no credits', () => {
    const facts = shownCredits([
      snapshot({ credits: credit({ has_credits: false, balance: '-3.5' }) }),
    ]);
    expect(facts?.textContent).toBe('-3');
  });

  it('displays the newer balance once without routing provenance', () => {
    const facts = shownCredits([
      snapshot({
        credits: credit({
          limit_reached: true,
          has_credits: true,
          balance: '10.000',
        }),
      }),
      snapshot({
        window: 'unified',
        source: 'header',
        observed_at_unix_millis: NOW * 1000 + 1000,
        credits: credit({ has_credits: true, balance: '11.0000000000' }),
      }),
    ]);
    expect(facts?.textContent).toBe('11');
  });

  it('keeps a fresh balance visible despite a separate stale restriction', () => {
    const facts = shownCredits([
      snapshot({
        credits: credit({ has_credits: true, balance: '99' }),
        fallback_available: true,
      }),
      snapshot({
        window: 'unified',
        source: 'header',
        state: 'stale',
        observed_at_unix_millis: (NOW - 600) * 1000,
        fallback_available: false,
      }),
    ]);
    expect(facts?.textContent).toBe('99');
  });

  it('keeps a fresh restriction over an independently stale balance', () => {
    const facts = shownCredits([
      snapshot({
        state: 'stale',
        observed_at_unix_millis: (NOW - 600) * 1000,
        credits: credit({ has_credits: true, balance: '12.5' }),
      }),
      snapshot({
        window: 'unified',
        source: 'header',
        observed_at_unix_millis: NOW * 1000,
        credits: credit({ limit_reached: true }),
      }),
    ]);
    expect(facts?.textContent).toBe('Blocked');
  });

  it('lets newer explicit credit availability recover from a derived fallback restriction', () => {
    const facts = selectCodexCredits([
      snapshot({
        observed_at_unix_millis: (NOW - 600) * 1000,
        fallback_available: false,
        credits: credit({ has_credits: false }),
      }),
      snapshot({
        window: 'unified',
        observed_at_unix_millis: NOW * 1000,
        credits: credit({ has_credits: true }),
      }),
    ]);
    expect(facts?.status).toBe('Available');
  });

  it('uses a fresh unlimited field without stale companion availability', () => {
    const facts = selectCodexCredits(
      [
        snapshot({
          state: 'stale',
          observed_at_unix_millis: (NOW - 600) * 1000,
          credits: credit({
            has_credits: false,
            observations: {
              has_credits: {
                source: 'api',
                observed_at_unix_millis: (NOW - 600) * 1000,
              },
            },
          }),
        }),
        snapshot({
          window: 'unified',
          credits: credit({
            unlimited: true,
            observations: {
              unlimited: {
                source: 'api',
                observed_at_unix_millis: NOW * 1000,
              },
            },
          }),
        }),
      ],
      300,
      NOW * 1000,
    );
    expect(facts?.status).toBe('Unlimited');
  });

  it.each([
    ['ten minutes behind', -600, '12.5', true],
    ['ten minutes ahead', 600, '12.5', false],
  ] as const)(
    'ages the balance on the server clock with a browser %s',
    (_name, browserSkewSecs, reported, stale) => {
      // Server time is NOW; the balance was reported 6 minutes ago when the
      // browser lags (stale), or 30 seconds ago when it runs ahead (fresh).
      const observedAt = (NOW - (stale ? 360 : 30)) * 1000;
      const browserNow = (NOW + browserSkewSecs) * 1000;
      const offset = serverClockOffsetMillis(
        { now_unix_secs: NOW },
        browserNow,
      );
      const facts = selectCodexCredits(
        [
          snapshot({
            window: 'unified',
            observed_at_unix_millis: observedAt,
            credits: credit({
              balance: reported,
              observations: {
                balance: { source: 'api', observed_at_unix_millis: observedAt },
              },
            }),
          }),
        ],
        300,
        browserNow + offset,
      );
      expect(facts?.balanceStale).toBe(stale);
    },
  );

  it('uses comparable request order before snapshot timestamps', () => {
    const facts = selectCodexCredits(
      [
        snapshot({
          observed_at_unix_millis: NOW * 1000,
          credits: credit({
            has_credits: true,
            observations: {
              has_credits: {
                source: 'header',
                observed_at_unix_millis: NOW * 1000,
                request_order: { publisher: 'http', sequence: 2 },
              },
            },
          }),
        }),
        snapshot({
          window: 'unified',
          observed_at_unix_millis: (NOW + 10) * 1000,
          credits: credit({
            has_credits: false,
            observations: {
              has_credits: {
                source: 'api',
                observed_at_unix_millis: (NOW + 10) * 1000,
                request_order: { publisher: 'http', sequence: 1 },
              },
            },
          }),
        }),
      ],
      300,
      NOW * 1000,
    );
    expect(facts?.status).toBe('Available');
  });

  it('keeps an explicit limit restriction until a newer limit field clears it', () => {
    const facts = selectCodexCredits(
      [
        snapshot({
          observed_at_unix_millis: (NOW - 400) * 1000,
          credits: credit({
            limit_reached: true,
            observations: {
              limit_reached: {
                source: 'api',
                observed_at_unix_millis: (NOW - 400) * 1000,
              },
            },
          }),
        }),
        snapshot({
          window: 'unified',
          source: 'header',
          observed_at_unix_millis: (NOW - 100) * 1000,
          credits: credit({ has_credits: true }),
        }),
      ],
      300,
      NOW * 1000,
    );
    expect(facts?.status).toBe('Blocked');
  });

  it('uses the restrictive field value for equal-time availability ties', () => {
    const facts = selectCodexCredits(
      [
        snapshot({
          credits: credit({
            has_credits: true,
            balance: '5',
            observations: {
              has_credits: {
                source: 'api',
                observed_at_unix_millis: NOW * 1000,
              },
            },
          }),
        }),
        snapshot({
          window: 'unified',
          source: 'header',
          credits: credit({
            has_credits: false,
            observations: {
              has_credits: {
                source: 'header',
                observed_at_unix_millis: NOW * 1000,
              },
            },
          }),
        }),
      ],
      300,
      NOW * 1000,
    );
    expect(facts?.status).toBe('Unavailable');
  });
  it('lets fresh unlimited evidence override a newer derived fallback restriction', () => {
    const facts = selectCodexCredits(
      [
        snapshot({
          observed_at_unix_millis: NOW * 1000,
          fallback_available: false,
          credits: credit({ has_credits: false }),
        }),
        snapshot({
          window: 'unified',
          observed_at_unix_millis: (NOW - 100) * 1000,
          credits: credit({
            unlimited: true,
            observations: {
              unlimited: {
                source: 'api',
                observed_at_unix_millis: (NOW - 100) * 1000,
              },
            },
          }),
        }),
      ],
      300,
      NOW * 1000,
    );
    expect(facts?.status).toBe('Unlimited');
  });

  it('does not refresh stale availability with a fresh balance-only observation', () => {
    const facts = selectCodexCredits([
      snapshot({
        state: 'stale',
        observed_at_unix_millis: (NOW - 600) * 1000,
        credits: credit({ has_credits: true, balance: '1.0' }),
      }),
      snapshot({
        window: 'unified',
        source: 'header',
        credits: credit({ balance: '2.000' }),
      }),
    ]);
    expect(facts).toMatchObject({
      status: 'Stale',
      statusSource: 'Usage API · stale',
      balance: '2.000',
      balanceSource: 'Response headers',
    });
  });

  it('uses the balance observation age for balance freshness', () => {
    const fresh = selectCodexCredits(
      [
        snapshot({
          credits: credit({
            balance: '2.000',
            observations: {
              balance: {
                source: 'api',
                observed_at_unix_millis: (NOW - 30) * 1000,
              },
            },
          }),
        }),
      ],
      300,
      NOW * 1000,
    );
    const stale = selectCodexCredits(
      [
        snapshot({
          credits: credit({
            balance: '2.000',
            observations: {
              balance: {
                source: 'api',
                observed_at_unix_millis: (NOW - 301) * 1000,
              },
            },
          }),
        }),
      ],
      300,
      NOW * 1000,
    );
    expect(fresh?.balanceSource).toBe('Usage API');
    expect(stale?.balanceSource).toBe('Usage API · stale');
  });

  it('labels an older balance honestly when a fresh availability observation has none', () => {
    const facts = shownCredits([
      snapshot({
        state: 'stale',
        observed_at_unix_millis: (NOW - 600) * 1000,
        credits: credit({ balance: '1.0000000000' }),
      }),
      snapshot({
        window: 'unified',
        source: 'header',
        credits: credit({ has_credits: true }),
      }),
    ]);
    expect(facts?.textContent).toBe('Stale');
  });

  it('trusts "no credits" only while that answer is fresh', () => {
    const observedAt = (NOW - 600) * 1000;
    const at = { observed_at_unix_millis: observedAt, source: 'api' as const };
    const windows = [
      snapshot({
        observed_at_unix_millis: observedAt,
        credits: credit({
          has_credits: false,
          balance: '0',
          observations: { has_credits: at, balance: at },
        }),
      }),
    ];
    expect(reportsNoCredits(windows, 1_800, NOW * 1000)).toBe(true);
    expect(reportsNoCredits(windows, 300, NOW * 1000)).toBe(false);
    // Silence about credits is not the statement that there are none.
    const silent = [snapshot({ window: '5h' })];
    expect(reportsNoCredits(silent, 300, NOW * 1000)).toBe(false);
  });
});
