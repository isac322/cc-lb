import { isXaiQuotaWindow, type PoolHistoryWindowResponse } from '../lib/api';

export const POOL_QUOTA_WINDOWS = ['5h', '7d', '7d_fable'] as const;
/** Window keys used by the pool quota chart and readout. */
export type PoolQuotaWindow = string;
/** One history bucket, as pool utilization per window (0-100 used). */
export type PoolQuotaChartRow = {
  unix: number;
  [window: string]: number | null;
};
/** Latest pool utilization per window (0-100 used), for legends. */
export type PoolQuotaLatest = Record<PoolQuotaWindow, number | null>;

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

  const values: PoolQuotaLatest = {};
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

function canCarryToNow(
  entry: PoolHistoryWindowResponse,
  unix: number,
  now: number,
  utilization: number | null,
): boolean {
  const live = entry.current;
  const observed = live?.oldest_observed_at_unix_millis;
  const maxAge = live?.max_staleness_secs;
  const used = live?.utilization_percent;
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
    used != null &&
    utilization != null &&
    Math.abs(used / 100 - utilization / 100) < 0.001
  );
}

/** Step value at an instant; no backward fill before the first reading. */
export function poolQuotaPointAt(
  rows: readonly PoolQuotaChartRow[],
  unix: number,
): PoolQuotaChartRow | undefined {
  let low = 0;
  let high = rows.length;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if ((rows[mid]?.unix ?? Number.POSITIVE_INFINITY) <= unix) low = mid + 1;
    else high = mid;
  }
  return rows[low - 1];
}

export function poolQuotaResponseLatest(
  windows: readonly PoolHistoryWindowResponse[] | undefined,
): PoolQuotaLatest {
  const latest: PoolQuotaLatest = {};
  for (const window of windows ?? []) {
    latest[window.window] = window.current?.utilization_percent ?? null;
  }
  return latest;
}

/** "1 account's reading is" / "3 accounts' readings are". */
export function accountsReadingPhrase(count: number): string {
  return count === 1
    ? "1 account's reading is"
    : `${count} accounts' readings are`;
}

export function poolWindowStaleNotes(
  history: readonly PoolHistoryWindowResponse[] | undefined,
): Partial<Record<PoolQuotaWindow, string>> {
  const notes: Partial<Record<PoolQuotaWindow, string>> = {};
  for (const { window, current } of history ?? []) {
    const count = current?.stale_upstreams ?? 0;
    if (count > 0) notes[window] = `${accountsReadingPhrase(count)} stale`;
  }
  return notes;
}

/** Soonest account reset in each pool window, if reported. */
export function poolWindowResets(
  history: readonly PoolHistoryWindowResponse[] | undefined,
): Record<PoolQuotaWindow, number | null> {
  const resets: Record<PoolQuotaWindow, number | null> = {};
  for (const { window, current } of history ?? []) {
    const reset = current?.next_reset_unix_secs;
    resets[window] = reset != null && Number.isFinite(reset) ? reset : null;
  }
  return resets;
}

/** Server-weighted elapsed account-window fractions as even pace (0-100). */
export function poolWindowPace(
  history: readonly PoolHistoryWindowResponse[] | undefined,
): Record<PoolQuotaWindow, number | null> {
  const paces: Record<PoolQuotaWindow, number | null> = {};
  for (const { window, current } of history ?? []) {
    const fraction = current?.pool_pace_fraction;
    paces[window] =
      fraction != null && Number.isFinite(fraction) ? fraction * 100 : null;
  }
  return paces;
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

/** "2d 4h" / "3h 12m" / "8m": the two largest units, rounded down, at least 1m. */
export function formatDuration(secs: number): string {
  const minutes = Math.max(1, Math.floor(secs / 60));
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor((minutes % 1440) / 60);
  const mins = minutes % 60;
  if (days > 0) return `${days}d${hours > 0 ? ` ${hours}h` : ''}`;
  if (hours > 0) return `${hours}h${mins > 0 ? ` ${mins}m` : ''}`;
  return `${mins}m`;
}

/** Reset sentence, or only its countdown for a column headed "Resets in". */
export function formatResetIn(
  resetUnixSecs: number | null,
  nowUnixSecs: number,
  { compact = false }: { compact?: boolean } = {},
): string | null {
  if (resetUnixSecs == null) return null;
  const secs = resetUnixSecs - nowUnixSecs;
  if (secs <= 0) return compact ? 'Passed' : 'reset time passed';
  const duration = formatDuration(secs);
  return compact ? duration : `resets in ${duration}`;
}
