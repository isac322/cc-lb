import { useMemo } from 'react';
import {
  buildPoolQuotaChartData,
  poolQuotaWindowsPresent,
} from '../../routes/-overviewPoolQuota';
import type { PoolHistoryCurrent } from '../api';
import {
  LIMIT_WINDOWS,
  type LimitName,
  limitName,
  type ReadingSource,
} from '../limitNames';
import type { LimitHistoryPoint } from '../limitVerdict';
import {
  capabilitiesOf,
  PROVIDER_FAMILIES,
  type ProviderFamily,
} from '../providers';
import {
  useSubscriptionQuotaPoolHistory,
  useSubscriptionQuotaSeries,
} from '../queries';
import { QUOTA_PACE_WARN_GAP } from '../quotaSeverity';
import { TIME_PRESET_SECONDS, type TimePreset } from '../timePresets';
import { limitSeries } from './limitSeries';
import { useUpstreamStates } from './useUpstreamStates';

export interface HistorySeries {
  window: string;
  name: LimitName;
  /** In time order; a null value breaks the line. */
  points: LimitHistoryPoint[];
  /** Known resets inside the range, unix seconds. */
  resets: number[];
  /** The live reading the rest of the page shows for this limit. */
  now?: { usedPct: number; at: number };
  /** Where the live reading came from. */
  source?: ReadingSource;
  /** Coverage or freshness, in words. */
  note?: string;
}

export interface HistoryData {
  /** Unix seconds. */
  start: number;
  end: number;
  series: HistorySeries[];
  isPending: boolean;
  isError: boolean;
  error: Error | null;
  refetch: () => void;
}

const BUCKET_SECS: Record<TimePreset, number> = {
  '1h': 60,
  '6h': 60,
  '24h': 300,
  '7d': 1800,
};

function hasReading(points: readonly LimitHistoryPoint[]): boolean {
  return points.some((point) => point.usedPct != null);
}

/** Recorded readings of every limit of one subscription upstream. */
export function useUpstreamHistory(
  upstreamId: string,
  range: TimePreset,
): HistoryData {
  const state = useUpstreamStates().byId.get(upstreamId);
  const rangeSecs = TIME_PRESET_SECONDS[range];
  const enabled =
    state !== undefined && capabilitiesOf(state.upstream.kind).quotaHistory;
  const query = useSubscriptionQuotaSeries({
    upstreamIds: upstreamId,
    windows: state ? LIMIT_WINDOWS[state.provider].join(',') : '',
    source: 'merged',
    rangeSecs,
    bucketSecs: BUCKET_SECS[range],
    enabled,
  });
  const { data, isError, error, refetch } = query;
  const limits = state?.limits;
  const provider = state?.provider;
  return useMemo(() => {
    const end = data?.until_unix_secs ?? Math.floor(Date.now() / 1000);
    const start = data?.since_unix_secs ?? end - rangeSecs;
    const series: HistorySeries[] = [];
    for (const window of provider ? LIMIT_WINDOWS[provider] : []) {
      const item = data?.series.find((entry) => entry.window === window);
      if (!item || !provider) continue;
      const { points, resets } = limitSeries(item, data?.bucket_secs ?? 0);
      const limit = limits?.find((candidate) => candidate.window === window);
      // Past the last real reading the server only repeats it.
      const cut =
        limit?.verdict.kind === 'stale' && limit.observedAt != null
          ? limit.observedAt
          : null;
      const visible =
        cut == null
          ? points.filter((point) => point.at <= end)
          : [
              ...points.filter((point) => point.at <= cut),
              { at: cut, usedPct: null },
            ];
      if (!hasReading(visible)) continue;
      series.push({
        window,
        name: limitName(provider, window),
        points: visible,
        resets: resets.filter((reset) => reset >= start && reset <= end),
        ...(limit?.usedPct != null && limit.observedAt != null
          ? { now: { usedPct: limit.usedPct, at: limit.observedAt } }
          : {}),
        ...(limit?.source ? { source: limit.source } : {}),
        ...(cut == null ? {} : { note: limit?.verdict.title ?? '' }),
      });
    }
    return {
      start,
      end,
      series,
      isPending: enabled && data === undefined && !isError,
      isError,
      error,
      refetch: () => void refetch(),
    };
  }, [data, enabled, error, isError, limits, provider, rangeSecs, refetch]);
}

export interface PoolLimit {
  window: string;
  name: LimitName;
  usedPct: number | null;
  /** Even pace (0-100) weighted over the pool's own windows. */
  pacePct: number | null;
  /** Soonest reset of any account in the pool. */
  nextResetAt: number | null;
}

export interface PoolHistory extends HistoryData {
  provider: ProviderFamily;
  /** The limit that speaks for the pool. */
  limiting: PoolLimit | null;
  /** Every pool window now, in reading order. */
  current: PoolLimit[];
  weighting: 'plan' | 'equal' | null;
}

function coverageNote(current: PoolHistoryCurrent | null | undefined) {
  if (!current) return undefined;
  const notes: string[] = [];
  const { contributing_upstreams: counted, eligible_upstreams: eligible } =
    current;
  if (counted < eligible)
    notes.push(`${counted} of ${eligible} upstreams read`);
  if (current.stale_upstreams > 0) {
    notes.push(
      `${current.stale_upstreams} ${current.stale_upstreams === 1 ? 'reading is' : 'readings are'} old`,
    );
  }
  return notes.length > 0 ? notes.join(', ') : undefined;
}

/** How far past even pace, where the page starts to call it that. */
function pressure({ usedPct, pacePct }: PoolLimit): number {
  if (usedPct == null) return 0;
  if (usedPct >= 100) return Number.POSITIVE_INFINITY;
  const gap = pacePct == null ? 0 : Math.round(usedPct - pacePct);
  return gap >= QUOTA_PACE_WARN_GAP ? gap : 0;
}

/**
 * The limit that speaks for a pool: the furthest above even pace, else simply
 * the fullest, so that calm pools are compared by one measure.
 */
export function limitingPoolLimit(
  limits: readonly PoolLimit[],
): PoolLimit | null {
  let worst: PoolLimit | null = null;
  for (const limit of limits) {
    if (limit.usedPct == null) continue;
    const lead =
      worst === null
        ? 1
        : pressure(limit) - pressure(worst) ||
          limit.usedPct - (worst.usedPct ?? 0);
    if (lead > 0) worst = limit;
  }
  return worst;
}

function useProviderPool(
  provider: ProviderFamily,
  range: TimePreset,
  enabled: boolean,
): PoolHistory {
  const rangeSecs = TIME_PRESET_SECONDS[range];
  const { data, isError, error, refetch } = useSubscriptionQuotaPoolHistory({
    provider,
    windows: POOL_WINDOWS[provider],
    rangeSecs,
    projection: 'overview',
    enabled,
  });
  return useMemo(() => {
    const end = data?.now_unix_secs ?? Math.floor(Date.now() / 1000);
    const start = end - (data?.range_secs ?? rangeSecs);
    const windows = poolQuotaWindowsPresent(
      data?.windows,
      POOL_WINDOWS[provider].split(','),
      false,
    );
    const series: HistorySeries[] = [];
    const current: PoolLimit[] = [];
    for (const window of windows) {
      const live = data?.windows.find(
        (entry) => entry.window === window,
      )?.current;
      const name = limitName(provider, window);
      current.push({
        window,
        name,
        usedPct: live?.utilization_percent ?? null,
        pacePct:
          live?.pool_pace_fraction == null
            ? null
            : live.pool_pace_fraction * 100,
        nextResetAt: live?.next_reset_unix_secs ?? null,
      });
      const points = buildPoolQuotaChartData(data?.windows, {
        windows: [window],
        rangeStartUnix: start,
        rangeEndUnix: end,
      }).map((row) => ({ at: row.unix, usedPct: row[window] ?? null }));
      if (!hasReading(points)) continue;
      const note = coverageNote(live);
      // Accounts reset at different times and the API keeps no pool resets.
      series.push({
        window,
        name,
        points,
        resets: [],
        ...(live?.utilization_percent != null
          ? {
              now: {
                usedPct: live.utilization_percent,
                at: live.snapshot_at_unix_secs,
              },
            }
          : {}),
        ...(note ? { note } : {}),
      });
    }
    return {
      provider,
      start,
      end,
      series,
      limiting: limitingPoolLimit(current),
      current,
      weighting: data?.weighting ?? null,
      isPending: enabled && data === undefined && !isError,
      isError,
      error,
      refetch: () => void refetch(),
    };
  }, [data, enabled, error, isError, provider, rangeSecs, refetch]);
}

// The windows today's pool cards request, so both share one cached response.
const POOL_WINDOWS: Record<ProviderFamily, string> = {
  anthropic: '5h,7d,7d_fable',
  openai: LIMIT_WINDOWS.openai.join(','),
  gemini: LIMIT_WINDOWS.gemini.join(','),
  xai: LIMIT_WINDOWS.xai.join(','),
};

/** Pool usage and history of every provider with a subscription turned on. */
export function usePoolHistory(
  range: TimePreset,
  providers: readonly ProviderFamily[] = PROVIDER_FAMILIES,
): {
  pools: PoolHistory[];
  isPending: boolean;
  isError: boolean;
  refetch: () => void;
} {
  const { byId } = useUpstreamStates();
  const pooled = new Set<ProviderFamily>();
  for (const { upstream, provider, off } of byId.values()) {
    if (
      !off &&
      providers.includes(provider) &&
      capabilitiesOf(upstream.kind).subscriptionQuota
    ) {
      pooled.add(provider);
    }
  }
  const anthropic = useProviderPool(
    'anthropic',
    range,
    pooled.has('anthropic'),
  );
  const openai = useProviderPool('openai', range, pooled.has('openai'));
  const gemini = useProviderPool('gemini', range, pooled.has('gemini'));
  const xai = useProviderPool('xai', range, pooled.has('xai'));
  const pools = [anthropic, openai, gemini, xai].filter((pool) =>
    pooled.has(pool.provider),
  );
  return {
    pools,
    isPending: pools.some((pool) => pool.isPending),
    isError: pools.some((pool) => pool.isError),
    refetch: () => {
      for (const pool of pools) pool.refetch();
    },
  };
}
