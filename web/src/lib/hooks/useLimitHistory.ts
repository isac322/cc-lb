import { useMemo } from 'react';
import {
  GEMINI_GROUP_PLACEHOLDER_TEXT,
  isOverageActive,
  poolGroupPlaceholders,
} from '../../components/upstreams/quotaWindowVisibility';
import {
  buildPoolQuotaChartData,
  poolQuotaWindowsPresent,
} from '../../routes/-overviewPoolQuota';
import type { PoolHistoryCurrent } from '../api';
import { LIMIT_WINDOWS, type LimitName, limitName } from '../limitNames';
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
import { TIME_PRESET_SECONDS, type TimePreset } from '../timePresets';
import { limitSeries } from './limitSeries';
import { useUpstreamStates } from './useUpstreamStates';

export interface HistorySeries {
  window: string;
  name: LimitName;
  /** In time order; a null value breaks the line. */
  points: LimitHistoryPoint[];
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
  const provider = state?.provider;
  const rangeSecs = TIME_PRESET_SECONDS[range];
  const enabled =
    state !== undefined && capabilitiesOf(state.upstream.kind).quotaHistory;
  // Extra usage is a budget with a used share of its own; it has a line only
  // while the account has it turned on.
  const extra =
    state?.windows.some(
      (snap) => snap.window === 'overage' && isOverageActive(snap),
    ) ?? false;
  const windows = useMemo(
    () => [
      ...(provider ? LIMIT_WINDOWS[provider] : []),
      ...(extra ? (['overage'] as const) : []),
    ],
    [provider, extra],
  );
  const query = useSubscriptionQuotaSeries({
    upstreamIds: upstreamId,
    windows: windows.join(','),
    source: 'merged',
    rangeSecs,
    bucketSecs: BUCKET_SECS[range],
    enabled,
  });
  const { data, isError, error, refetch } = query;
  const limits = state?.limits;
  return useMemo(() => {
    const end = data?.until_unix_secs ?? Math.floor(Date.now() / 1000);
    const start = data?.since_unix_secs ?? end - rangeSecs;
    const series: HistorySeries[] = [];
    for (const window of windows) {
      const item = data?.series.find((entry) => entry.window === window);
      if (!item || !provider) continue;
      const { points } = limitSeries(item, data?.bucket_secs ?? 0);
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
  }, [
    data,
    enabled,
    error,
    isError,
    limits,
    provider,
    rangeSecs,
    refetch,
    windows,
  ]);
}

export interface PoolLimit {
  window: string;
  name: LimitName;
  usedPct: number | null;
  /** Even pace (0-100) weighted over the pool's own windows. */
  pacePct: number | null;
  /** Soonest reset of any account in the pool. */
  nextResetAt: number | null;
  /** Upstreams the figure leaves out. */
  note?: string | undefined;
  /** Upstreams counted with an old reading. */
  oldReadings?: number | undefined;
  /** Set for a reported group's limit that has no figure of its own. */
  status?: string;
}

export interface PoolHistory extends HistoryData {
  provider: ProviderFamily;
  /** Every pool window now, in reading order. */
  current: PoolLimit[];
  /** How many windows such a pool can have; known before any reading. */
  windowCount: number;
  weighting: 'plan' | 'equal' | null;
}

function coverageNote(current: PoolHistoryCurrent | null | undefined) {
  if (!current) return undefined;
  const { contributing_upstreams: counted, eligible_upstreams: eligible } =
    current;
  return counted < eligible
    ? `${counted} of ${eligible} upstreams read`
    : undefined;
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
    const keys = POOL_WINDOWS[provider].split(',');
    const windows = poolQuotaWindowsPresent(data?.windows, keys, false);
    // A Gemini model group reports two limits; one without a figure says so
    // instead of leaving the list.
    const placeholders = poolGroupPlaceholders(
      keys,
      windows,
      data?.windows,
      data === undefined,
    );
    const series: HistorySeries[] = [];
    const current: PoolLimit[] = [];
    for (const window of keys) {
      const placeholder = placeholders[window];
      if (placeholder !== undefined) {
        current.push({
          window,
          name: limitName(provider, window),
          usedPct: null,
          pacePct: null,
          nextResetAt: null,
          status: GEMINI_GROUP_PLACEHOLDER_TEXT[placeholder],
        });
        continue;
      }
      if (!windows.includes(window)) continue;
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
        note: coverageNote(live),
        oldReadings: live?.stale_upstreams,
      });
      const points = buildPoolQuotaChartData(data?.windows, {
        windows: [window],
        rangeStartUnix: start,
        rangeEndUnix: end,
      }).map((row) => ({ at: row.unix, usedPct: row[window] ?? null }));
      if (!hasReading(points)) continue;
      series.push({ window, name, points });
    }
    return {
      provider,
      start,
      end,
      series,
      current,
      windowCount: keys.length,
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
  muse: LIMIT_WINDOWS.muse.join(','),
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
  const { byId, isError } = useUpstreamStates();
  // Without the upstream list every pool is asked for, and those that have
  // something to say are shown.
  const unlisted = byId.size === 0 && isError;
  const pooled = new Set<ProviderFamily>(unlisted ? providers : []);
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
  const muse = useProviderPool('muse', range, pooled.has('muse'));
  const pools = [anthropic, openai, gemini, xai, muse].filter(
    (pool) =>
      pooled.has(pool.provider) &&
      (!unlisted || pool.isPending || pool.isError || pool.current.length > 0),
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
