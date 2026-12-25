import { isXaiQuotaWindow, type PoolHistoryWindowResponse } from '../lib/api';

export const POOL_QUOTA_WINDOWS = ['5h', '7d', '7d_fable'] as const;
/** Window keys used by the pool quota chart and readout. */
export type PoolQuotaWindow = string;
/** One history bucket, as pool utilization per window (0-100 used). */
export type PoolQuotaChartRow = {
  unix: number;
  [window: string]: number | null;
};
/**
 * The default call ignores unknown provider windows; provider-specific callers
 * supply their own allowed window keys.
 */
export function poolQuotaWindowsPresent(
  history: readonly PoolHistoryWindowResponse[] | undefined,
  defaults: readonly PoolQuotaWindow[],
  loading: boolean,
): PoolQuotaWindow[] {
  if (loading && !defaults.some(isXaiQuotaWindow)) return [...defaults];
  return defaults.filter((window) => {
    const entry = history?.find((candidate) => candidate.window === window);
    const current = entry?.current;
    // Nobody serves it now, but its line of the range still counts.
    if (current?.eligible_upstreams === 0) {
      return (
        entry?.series.some((point) =>
          Number.isFinite(point.utilization_percent),
        ) === true
      );
    }
    if (isXaiQuotaWindow(window)) {
      return (
        Number.isFinite(current?.utilization_percent) ||
        ((current == null || current.stale_upstreams > 0) &&
          entry?.series.some((point) =>
            Number.isFinite(point.utilization_percent),
          ) === true)
      );
    }
    return (
      (current?.eligible_upstreams ?? 0) > 0 ||
      Number.isFinite(current?.utilization_percent) ||
      (current?.next_reset_unix_secs ?? 0) > 0 ||
      (entry?.series.length ?? 0) > 0
    );
  });
}

function clampPoolQuotaPercent(used: number | null | undefined): number | null {
  return used != null && Number.isFinite(used)
    ? Math.min(100, Math.max(0, used))
    : null;
}

/** One unchanged-reading heartbeat plus 300 seconds of scheduling slack. */
export const POOL_QUOTA_HEARTBEAT_CARRY_SECS = 3_600 + 300;

/**
 * Build step geometry from recorded values only. Each window advances on its
 * own clock. Extra vertices clip the geometry and break the line; they are
 * not observations, and never use the current readout as a sample.
 */
export function buildPoolQuotaChartData(
  history: readonly PoolHistoryWindowResponse[] | undefined,
  {
    windows,
    rangeStartUnix: start,
    rangeEndUnix: end,
  }: {
    windows: readonly PoolQuotaWindow[];
    rangeStartUnix: number;
    rangeEndUnix: number;
  },
): PoolQuotaChartRow[] {
  if (start > end) return [];
  const points = new Map<number, PoolQuotaChartRow>();
  const put = (unix: number, window: PoolQuotaWindow, value: number | null) => {
    const row = points.get(unix);
    if (row) row[window] = value;
    else points.set(unix, { unix, [window]: value });
  };
  let hasValue = false;
  for (const window of windows) {
    const entry = history?.find((candidate) => candidate.window === window);
    if (!entry) continue;
    for (const [index, point] of entry.series.entries()) {
      const unix = point.snapshot_at_unix_secs;
      const value = clampPoolQuotaPercent(point.utilization_percent);
      if (unix > end) break;
      const next = entry.series[index + 1];
      const nextUnix = next?.snapshot_at_unix_secs ?? Number.POSITIVE_INFINITY;
      const carryEnd = unix + POOL_QUOTA_HEARTBEAT_CARRY_SECS;
      const continues = nextUnix <= carryEnd;
      const carriesToEnd =
        !next && canCarryToNow(entry, unix, end, point.utilization_percent);
      if (unix < start && ((!continues && !carriesToEnd) || nextUnix <= start))
        continue;
      put(Math.max(unix, start), window, value);
      if (value == null) continue;
      hasValue = true;

      if (continues && nextUnix <= end && next?.utilization_percent != null)
        continue;
      const lastVisible = next
        ? Math.min(carryEnd, nextUnix - 1, end)
        : carriesToEnd
          ? end
          : unix;
      if (lastVisible >= start) put(lastVisible, window, value);
      if (lastVisible < end && lastVisible + 1 < nextUnix) {
        put(lastVisible + 1, window, null);
      }
    }
  }
  if (!hasValue) return [];

  const values: Record<PoolQuotaWindow, number | null> = {};
  for (const window of windows) values[window] = null;
  const rows = [...points.values()].sort((a, b) => a.unix - b.unix);
  for (const row of rows) {
    for (const window of windows) {
      if (window in row) values[window] = row[window];
      else row[window] = values[window];
    }
  }
  return rows;
}

/**
 * The last recorded value still holds while collection is healthy. The current
 * reading may already differ: its own point comes with the next snapshot.
 */
function canCarryToNow(
  entry: PoolHistoryWindowResponse,
  unix: number,
  now: number,
  utilization: number | null,
): boolean {
  const live = entry.current;
  const observed = live?.oldest_observed_at_unix_millis;
  const maxAge = live?.max_staleness_secs;
  return (
    now - unix <= POOL_QUOTA_HEARTBEAT_CARRY_SECS &&
    observed != null &&
    Number.isFinite(observed) &&
    observed <= now * 1000 &&
    maxAge != null &&
    Number.isFinite(maxAge) &&
    maxAge >= 0 &&
    now - observed / 1000 <= maxAge &&
    live?.stale_upstreams === 0 &&
    Number.isFinite(live.utilization_percent) &&
    utilization != null
  );
}

/** Highest count of upstreams without sizing metadata across pool windows. */
export function missingCapacityUpstreams(
  history: readonly PoolHistoryWindowResponse[] | undefined,
): number {
  let missing = 0;
  for (const { current } of history ?? []) {
    missing = Math.max(missing, current?.missing_metadata_upstreams ?? 0);
  }
  return missing;
}
