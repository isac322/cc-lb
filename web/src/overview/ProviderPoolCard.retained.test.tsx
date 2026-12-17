import { cleanup, render, screen } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { PoolRetentionRow } from '../components/upstreams/quotaWindowVisibility';
import type { PoolHistoryWindowResponse, QuotaSnapshot } from '../lib/api';
import * as queries from '../lib/queries';
import { successQuery } from '../lib/test-utils/hook-results';
import { ProviderPoolCard } from './ProviderPoolCard';

const NOW = 1_700_000_000;
const T1 = NOW - 7200;

vi.mock('@tanstack/react-router', async () => ({
  ...(await vi.importActual('@tanstack/react-router')),
  Link: ({ children }: { children?: ReactNode }) => <a href="/">{children}</a>,
}));
vi.mock('../lib/queries', async () => ({
  ...(await vi.importActual('../lib/queries')),
  useSubscriptionQuotaPoolHistory: vi.fn(),
}));
// Each stroke renders its plotted points as `unix:value|…` so the test reads
// exactly what the chart was given.
const chart = vi.hoisted(() => ({
  data: [] as readonly Record<string, unknown>[],
}));
vi.mock('recharts', () => ({
  AreaChart: ({
    children,
    data = [],
  }: {
    children?: ReactNode;
    data?: readonly Record<string, unknown>[];
  }) => {
    chart.data = data;
    return <svg>{children}</svg>;
  },
  Area: ({ dataKey, stroke }: { dataKey: string; stroke?: string }) =>
    stroke === 'none' ? null : (
      <path
        data-testid={`pool-stroke-${dataKey}`}
        d={chart.data
          .filter((row) => row[dataKey] != null)
          .map((row) => `${String(row.unix)}:${String(row[dataKey])}`)
          .join('|')}
      />
    ),
  XAxis: () => null,
  YAxis: () => null,
  ResponsiveContainer: ({ children }: { children?: ReactNode }) => children,
  CartesianGrid: () => null,
  ReferenceArea: () => null,
  ReferenceLine: () => null,
  usePlotArea: () => null,
}));

afterEach(cleanup);

function historyWindow(
  window: string,
  points: readonly (readonly [number, number])[],
  stale = 0,
): PoolHistoryWindowResponse {
  const last = points.at(-1);
  return {
    window,
    latest: null,
    current: {
      snapshot_at_unix_secs: NOW,
      next_reset_unix_secs: NOW + 3600,
      pool_pace_fraction: 0.5,
      utilization: last ? last[1] / 100 : null,
      utilization_percent: last?.[1] ?? null,
      contributing_upstreams: 2,
      eligible_upstreams: 2,
      stale_upstreams: stale,
      max_observed_at_unix_millis: NOW * 1000,
      oldest_observed_at_unix_millis: (NOW - 30) * 1000,
      max_staleness_secs: 300,
      missing_observation_upstreams: 0,
    },
    series: points.map(([snapshot_at_unix_secs, utilization_percent]) => ({
      snapshot_at_unix_secs,
      utilization_percent,
    })),
  };
}

/** One upstream's `/latest` row: 5h and weekly observation times, raw meters. */
function upstreamRow(
  id: string,
  [fiveHourAt, weeklyAt]: readonly [number, number],
  rawMeterAt?: number,
): PoolRetentionRow {
  const snapshot = (window: QuotaSnapshot['window'], at: number) => ({
    window,
    state: 'fresh' as const,
    source: 'api',
    utilization: 0.5,
    status: null,
    resets_at_unix_secs: NOW + 3600,
    surpassed_threshold: null,
    representative_claim: null,
    disabled_reason: null,
    extra_usage_enabled: null,
    extra_usage_monthly_limit: null,
    extra_usage_used_credits: null,
    observed_at_unix_millis: at * 1000,
    age_secs: NOW - at,
  });
  return {
    upstream: { id },
    windows: [
      snapshot('gemini_5h', fiveHourAt),
      snapshot('gemini_7d', weeklyAt),
    ],
    periodUnknownMeters:
      rawMeterAt == null
        ? []
        : [
            {
              group: 'gemini',
              model_id: 'gemini-unlabeled',
              remaining_fraction: 0.5,
              utilization: 0.5,
              reset_time_unix_secs: null,
              origin: 'retrieve_user_quota_summary',
              source: 'api',
              state: 'fresh',
              observed_at_unix_millis: rawMeterAt * 1000,
              age_secs: NOW - rawMeterAt,
            },
          ],
  };
}

function renderCard({
  history,
  rows,
  pending = false,
  error = false,
  staleFiveHour = 0,
}: {
  history: Record<'gemini_5h' | 'gemini_7d', [number, number][]>;
  rows: PoolRetentionRow[];
  pending?: boolean;
  error?: boolean;
  staleFiveHour?: number;
}) {
  vi.mocked(queries.useSubscriptionQuotaPoolHistory).mockReturnValue(
    successQuery({
      now_unix_secs: NOW,
      range_secs: 86_400,
      windows: [
        historyWindow('gemini_5h', history.gemini_5h, staleFiveHour),
        historyWindow('gemini_7d', history.gemini_7d),
      ],
    }),
  );
  render(
    <ProviderPoolCard
      compact
      provider="gemini"
      hasSubscription
      rangeSecs={86_400}
      retention={{ rows, pending, error }}
    />,
  );
  const legend = (window: string) =>
    screen
      .getAllByTestId('pool-quota-legend-slot')
      .find((row) => row.dataset.window === window);
  return { legend };
}

describe('Gemini pool card flags accounts retaining an earlier reading', () => {
  const fiveHour: [number, number][] = [
    [T1, 20],
    [NOW - 3600, 35],
    [NOW - 1800, 90],
  ];
  const history = {
    gemini_5h: fiveHour,
    gemini_7d: [[NOW - 1800, 10]] as [number, number][],
  };
  /** The warning icon on a legend row carries its caveats in its label. */
  const warning = (
    legend: (window: string) => HTMLElement | undefined,
    window: string,
  ) =>
    legend(window)
      ?.querySelector('[data-slot="warn-hint"]')
      ?.getAttribute('aria-label') ?? null;

  /** The pool figure presents `/pool-history` exactly as before retention. */
  function expectPoolUnchanged(
    legend: (window: string) => HTMLElement | undefined,
  ) {
    for (const window of ['gemini_5h', 'gemini_7d']) {
      expect(legend(window)?.dataset.state).toBeUndefined();
    }
    expect(
      legend('gemini_5h')?.querySelector('[data-slot="pool-quota-legend-used"]')
        ?.textContent,
    ).toBe('90%');
    expect(screen.queryByText('Stale reading')).toBeNull();
    expect(
      document.querySelector('[data-slot="provider-pool-headline"]')
        ?.textContent,
    ).toBe('90%used');
    const plotted = screen
      .getByTestId('pool-stroke-gemini_5h')
      .getAttribute('d')
      ?.split('|')
      .map((point) => Number(point.split(':')[0]));
    for (const [unix] of fiveHour) expect(plotted).toContain(unix);
  }

  it('states how many accounts have a retained reading, leaving the pool figure as reported', () => {
    const { legend } = renderCard({
      history,
      rows: [
        upstreamRow('a', [T1, NOW]),
        upstreamRow('b', [T1, NOW]),
        upstreamRow('c', [NOW, NOW]),
      ],
    });
    expect(warning(legend, 'gemini_5h')).toContain(
      "2 accounts' readings are from an earlier poll",
    );
    expect(warning(legend, 'gemini_7d')).toBeNull();
    expectPoolUnchanged(legend);
  });

  it('distinguishes stale members from accounts retaining an earlier reading', () => {
    const { legend } = renderCard({
      history,
      rows: [upstreamRow('a', [T1, NOW]), upstreamRow('b', [NOW, NOW])],
      staleFiveHour: 2,
    });
    expect(warning(legend, 'gemini_5h')).toContain(
      "2 accounts' readings are stale. 1 account's reading is from an earlier poll",
    );
    expect(warning(legend, 'gemini_7d')).toBeNull();
    expect(
      legend('gemini_5h')?.querySelector('[data-slot="pool-quota-legend-used"]')
        ?.textContent,
    ).toBe('90%');
  });

  it('notes both windows when the later poll returned only raw meters', () => {
    const { legend } = renderCard({
      history,
      rows: [upstreamRow('a', [T1, T1], NOW)],
    });
    for (const window of ['gemini_5h', 'gemini_7d']) {
      expect(warning(legend, window)).toContain(
        "1 account's reading is from an earlier poll",
      );
    }
  });

  it('healthy control: no note', () => {
    const { legend } = renderCard({
      history,
      rows: [upstreamRow('a', [NOW, NOW], NOW), upstreamRow('b', [NOW, NOW])],
    });
    expect(document.querySelector('[data-slot="warn-hint"]')).toBeNull();
    expectPoolUnchanged(legend);
  });

  it('says retained readings went unchecked when /latest failed', () => {
    const { legend } = renderCard({
      history,
      rows: [upstreamRow('a', [T1, NOW])],
      error: true,
    });
    for (const window of ['gemini_5h', 'gemini_7d']) {
      expect(warning(legend, window)).toContain(
        "Couldn't check for retained readings",
      );
    }
    expectPoolUnchanged(legend);
  });

  it('says nothing while /latest is pending', () => {
    const { legend } = renderCard({
      history,
      rows: [upstreamRow('a', [T1, NOW])],
      pending: true,
    });
    expect(document.querySelector('[data-slot="warn-hint"]')).toBeNull();
    expectPoolUnchanged(legend);
  });
});
