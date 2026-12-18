import { cleanup, render, screen, within } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  type CreditHistoryResponse,
  getJson,
  type LatestResponse,
  type QuotaCredits,
  type QuotaSnapshot,
} from '../../lib/api';
import { formatCreditInteger } from '../../lib/creditHistory';
import type { Upstream } from '../../lib/queries';
import {
  reportsNoCredits,
  selectCodexCredits,
  serverClockOffsetMillis,
} from './codexCredits';
import { QuotaWindowRow, QuotaWindowRows } from './QuotaWindowRows';
import {
  selectQuotaCardSnapshots,
  selectVisibleGraphWindows,
} from './quotaWindowVisibility';
import {
  buildUpstreamUsageRows,
  UPSTREAM_LATEST_WINDOWS_BY_PROVIDER,
  UpstreamUsageTable,
} from './UpstreamUsageTable';

vi.mock('@tanstack/react-router', () => ({
  Link: ({
    to,
    search: _search,
    children,
    ...rest
  }: {
    to: string;
    search?: unknown;
    children?: ReactNode;
  }) => (
    <a href={to} {...rest}>
      {children}
    </a>
  ),
}));

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const NOW = 1_794_355_200;
const upstream = {
  id: 'codex',
  name: 'Codex subscription',
  kind: 'openai_oauth',
  enabled: true,
  spec_revision: 1,
  base_url: null,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
} as Upstream;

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

function renderSurfaces(windows: QuotaSnapshot[]) {
  const base = [
    snapshot({
      window: '5h',
      utilization: 0.25,
      resets_at_unix_secs: NOW + 3600,
    }),
    snapshot({
      window: '7d',
      utilization: 0.5,
      resets_at_unix_secs: NOW + 86400,
    }),
    ...windows,
  ];
  const latest: LatestResponse = {
    now_unix_secs: NOW,
    max_staleness_secs: 300,
    upstreams: [
      { upstream_id: upstream.id, upstream_name: upstream.name, windows: base },
    ],
  };
  const creditFacts = selectCodexCredits(base);
  const creditState =
    creditFacts?.status === 'Stale'
      ? 'stale'
      : creditFacts?.status === 'Unlimited'
        ? 'unlimited'
        : creditFacts?.balance == null
          ? 'unknown'
          : 'fresh';
  const creditHistory: CreditHistoryResponse = {
    now_unix_secs: NOW,
    since_unix_secs: NOW - 3600,
    until_unix_secs: NOW,
    max_staleness_secs: 300,
    upstreams: [
      {
        upstream_id: upstream.id,
        latest: {
          balance: creditFacts?.balance ?? null,
          observed_at_unix_millis:
            creditFacts?.balance != null ? NOW * 1000 : null,
          state: creditState,
        },
        series:
          creditFacts?.balance == null
            ? []
            : [
                {
                  at_unix_millis: NOW * 1000,
                  balance: creditFacts.balance,
                  observed_at_unix_millis: NOW * 1000,
                  contributing_upstreams: 1,
                  eligible_upstreams: 1,
                },
              ],
      },
    ],
    pool: {
      latest: {
        at_unix_millis: NOW * 1000,
        balance: creditFacts?.balance ?? null,
        observed_at_unix_millis:
          creditFacts?.balance != null ? NOW * 1000 : null,
        contributing_upstreams: 1,
        eligible_upstreams: 1,
      },
      series: [],
    },
  };
  render(
    <>
      <section aria-label="Overview test surface">
        <UpstreamUsageTable
          data={{
            rows: buildUpstreamUsageRows({
              upstreams: [upstream],
              latest,
              status: [],
              nudges: new Map(),
              usageByUpstreamId: new Map(),
              creditHistory,
            }),
            isLoading: false,
            quotaPending: false,
            statusPending: false,
            usagePending: false,
            quotaError: false,
            quotaDenied: false,
            creditHistory,
          }}
        />
      </section>
      <section aria-label="Detail test surface">
        <QuotaWindowRows>
          {selectQuotaCardSnapshots({
            latestWindows: base,
            provider: 'openai',
          }).map((snap) => (
            <QuotaWindowRow
              key={snap.window}
              snap={snap}
              nowUnixSecs={NOW}
              creditObservations={base}
            />
          ))}
        </QuotaWindowRows>
      </section>
    </>,
  );
  return ['Overview test surface', 'Detail test surface'].map((name) =>
    within(screen.getByRole('region', { name })),
  );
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
  ])(
    'shows the same $name facts on overview and detail',
    ({ credits, reading, state }) => {
      const surfaces = renderSurfaces([
        snapshot({ credits, state: state ?? 'fresh' }),
      ]);
      const overview = surfaces[0];
      const detail = surfaces[1];
      const mini = overview.getByTestId('codex-credit-mini');
      expect(mini.querySelector('svg')).toBeNull();
      expect(mini.querySelector('.recharts-wrapper')).toBeNull();
      expect(mini.textContent).toContain(
        state === 'stale'
          ? '—'
          : credits.balance == null
            ? '—'
            : formatCreditInteger(credits.balance),
      );
      const facts = detail.getByTestId('codex-credit-facts');
      expect(detail.getAllByTestId('codex-credit-facts')).toHaveLength(1);
      expect(facts.textContent).toBe(reading);
      expect(facts.textContent).not.toContain('$');
      expect(facts.textContent).not.toContain('%');
      expect(within(facts).queryByRole('meter')).toBeNull();
      expect(overview.getAllByRole('meter')).toHaveLength(2);
    },
  );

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
    const [overview, detail] = renderSurfaces(windows);
    expect(overview.queryByTestId('codex-credit-mini')).toBeNull();
    expect(detail.queryByTestId('codex-credit-facts')).toBeNull();
    expect(overview.getAllByRole('meter')).toHaveLength(2);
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
    const [, detail] = renderSurfaces([
      snapshot({ credits: credit({ has_credits: false, balance: '-3.5' }) }),
    ]);
    expect(detail.getByTestId('codex-credit-facts').textContent).toBe('-3');
  });

  it('displays the newer balance once without routing provenance', () => {
    const surfaces = renderSurfaces([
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
    const facts = surfaces[1].getByTestId('codex-credit-facts');
    expect(facts.textContent).toBe('11');
  });

  it('keeps a fresh balance visible despite a separate stale restriction', () => {
    const surfaces = renderSurfaces([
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
    const facts = surfaces[1].getByTestId('codex-credit-facts');
    expect(facts.textContent).toBe('99');
  });

  it('keeps a fresh restriction over an independently stale balance', () => {
    const surfaces = renderSurfaces([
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
    const facts = surfaces[1].getByTestId('codex-credit-facts');
    expect(facts.textContent).toBe('Blocked');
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
    const surfaces = renderSurfaces([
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
    const facts = surfaces[1].getByTestId('codex-credit-facts');
    expect(facts.textContent).toBe('Stale');
  });

  it('never plots either credit observation, even with utilization and a budget', () => {
    const windows = ['overage', 'unified'].map((window) =>
      snapshot({
        window: window as QuotaSnapshot['window'],
        credits: credit({ has_credits: true }),
        utilization: 0.5,
        extra_usage_enabled: true,
        extra_usage_monthly_limit: 100,
      }),
    );
    expect(
      selectVisibleGraphWindows({
        latestWindows: windows,
        sinceUnixSecs: NOW - 60,
        series: windows.map((snap) => ({
          upstream_id: 'codex',
          upstream_name: 'Codex',
          window: snap.window,
          buckets: [{ bucket_start_unix_secs: NOW, utilization_last: 0.5 }],
          markers: [],
        })),
      }),
    ).toEqual([]);
  });

  it('requests both observations and preserves raw decimal balance through the API boundary', async () => {
    const windows = UPSTREAM_LATEST_WINDOWS_BY_PROVIDER.openai.split(',');
    expect(windows).toEqual(['5h', '7d', 'overage', 'unified']);
    const body: LatestResponse = {
      now_unix_secs: NOW,
      max_staleness_secs: 300,
      upstreams: [
        {
          upstream_id: 'codex',
          upstream_name: 'Codex',
          windows: [
            snapshot({
              credits: credit({
                balance: '62500.0000000000',
                limit_reached: true,
              }),
            }),
            snapshot({
              window: 'unified',
              source: 'header',
              fallback_available: false,
            }),
          ],
        },
      ],
    };
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        new Response(JSON.stringify(body), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        }),
      ),
    );
    const response = await getJson<LatestResponse>(
      `/admin/v1/subscription-quotas/latest?windows=${windows.join(',')}`,
    );
    expect(response).toEqual(body);
    expect(selectCodexCredits(response.upstreams[0]!.windows)).toMatchObject({
      status: 'Blocked',
      balance: '62500.0000000000',
      balanceSource: 'Usage API',
    });
  });
});

describe('Overview credits column', () => {
  function renderOverview(
    windows: QuotaSnapshot[],
    maxStalenessSecs: number,
    historyBalance: string | null,
  ) {
    const nowSecs = Math.floor(Date.now() / 1000);
    const latest: LatestResponse = {
      now_unix_secs: nowSecs,
      max_staleness_secs: maxStalenessSecs,
      upstreams: [
        { upstream_id: upstream.id, upstream_name: upstream.name, windows },
      ],
    };
    const point = (balance: string) => ({
      at_unix_millis: nowSecs * 1000,
      balance,
      observed_at_unix_millis: nowSecs * 1000,
      contributing_upstreams: 1,
      eligible_upstreams: 1,
    });
    const creditHistory: CreditHistoryResponse = {
      now_unix_secs: nowSecs,
      since_unix_secs: nowSecs - 3600,
      until_unix_secs: nowSecs,
      max_staleness_secs: maxStalenessSecs,
      upstreams: [
        {
          upstream_id: upstream.id,
          latest: {
            balance: historyBalance,
            observed_at_unix_millis:
              historyBalance == null ? null : nowSecs * 1000,
            state: historyBalance == null ? 'unknown' : 'fresh',
          },
          series: historyBalance == null ? [] : [point(historyBalance)],
        },
      ],
      pool: {
        latest: point(historyBalance ?? '0'),
        series: [],
      },
    };
    render(
      <UpstreamUsageTable
        data={{
          rows: buildUpstreamUsageRows({
            upstreams: [upstream],
            latest,
            latestReceivedAtMillis: Date.now(),
            status: [],
            nudges: new Map(),
            usageByUpstreamId: new Map(),
            creditHistory,
          }),
          isLoading: false,
          quotaPending: false,
          statusPending: false,
          usagePending: false,
          quotaError: false,
          quotaDenied: false,
          creditHistory,
        }}
      />,
    );
    return within(screen.getByTestId('upstream-usage-header'));
  }

  it('keeps recorded credit history when the latest poll has no credit fields', () => {
    const quota = [
      snapshot({ window: '5h', utilization: 0.25 }),
      snapshot({ window: '7d', utilization: 0.5 }),
    ];
    expect(reportsNoCredits(quota)).toBe(false);
    const header = renderOverview(quota, 1800, '20');
    expect(header.getByText('Credits')).toBeDefined();
    expect(screen.getByTestId('codex-credit-mini')).toBeDefined();
  });

  it('drops the column and its cells together for an aged no-credit reading', () => {
    // Ten minutes old: stale under a 300-second limit, fresh under the
    // configured 1,800. Header and cells must use the same limit.
    const observedAt = Date.now() - 600_000;
    const credits = credit({
      has_credits: false,
      balance: '0',
      observations: {
        has_credits: { observed_at_unix_millis: observedAt, source: 'api' },
        balance: { observed_at_unix_millis: observedAt, source: 'api' },
      },
    });
    const header = renderOverview(
      [
        snapshot({ window: '5h', utilization: 0.25 }),
        snapshot({ window: '7d', utilization: 0.5 }),
        snapshot({ credits, observed_at_unix_millis: observedAt }),
      ],
      1800,
      null,
    );
    expect(header.queryByText('Credits')).toBeNull();
    expect(screen.queryByTestId('codex-credit-mini')).toBeNull();
  });
});
