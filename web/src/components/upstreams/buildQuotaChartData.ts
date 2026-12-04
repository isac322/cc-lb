import {
  isXaiQuotaWindow,
  type QuotaSnapshot,
  type SeriesResponseItem,
} from '../../lib/api';
import { WINDOW_DURATION_SECS } from '../../lib/colors';

export type ChartRow = { ts: string; unix: number } & Record<
  string,
  number | null | string
>;
export type ChartMarker = { ts: number; kind: string; window: string };

function chartRowAt(
  bucketsByTime: Map<number, ChartRow>,
  unix: number,
  range: '1h' | '6h' | '24h' | '7d',
): ChartRow {
  let row = bucketsByTime.get(unix);
  if (!row) {
    const date = new Date(unix * 1000);
    const ts =
      range === '7d' || range === '24h'
        ? `${date.getMonth() + 1}/${date.getDate()} ${date.getHours()}h`
        : date.toTimeString().slice(0, 5);
    row = { ts, unix };
    bucketsByTime.set(unix, row);
  }
  return row;
}

export function buildQuotaChartData(
  seriesData: readonly SeriesResponseItem[] | undefined,
  selectedLatestWindows:
    | readonly {
        window: string;
        state?: QuotaSnapshot['state'];
        resets_at_unix_secs?: number | null;
      }[]
    | undefined,
  range: '1h' | '6h' | '24h' | '7d',
) {
  if (!seriesData?.length) {
    return { rows: [] as ChartRow[], markers: [] as ChartMarker[] };
  }

  const bucketsByTime = new Map<number, ChartRow>();
  const markers: ChartMarker[] = [];

  for (const series of seriesData) {
    const windowName = series.window;
    for (const bucket of series.buckets) {
      chartRowAt(bucketsByTime, bucket.bucket_start_unix_secs, range)[
        windowName
      ] =
        bucket.utilization_last == null ? null : bucket.utilization_last * 100;
    }

    let markerRecoveryAt: number | undefined;
    for (const marker of series.markers) {
      if (
        isXaiQuotaWindow(windowName) &&
        marker.kind === 'account_gap' &&
        marker.from_unix_secs != null
      ) {
        const from = marker.from_unix_secs;
        const to = marker.to_unix_secs ?? Infinity;
        if (from < to) {
          chartRowAt(bucketsByTime, from, range)[windowName] = null;
          for (const [unix, row] of bucketsByTime) {
            if (from <= unix && unix < to) row[windowName] = null;
          }
        }
        if (Number.isFinite(to) && marker.resume_utilization != null) {
          const row = chartRowAt(bucketsByTime, to, range);
          // Gaps arrive in chronological order. Replace only a recovery from
          // an earlier gap, never a numeric bucket from the same second.
          if (row[windowName] == null || markerRecoveryAt === to) {
            row[windowName] = marker.resume_utilization * 100;
            markerRecoveryAt = to;
          }
        }
        continue;
      }
      if (marker.at_unix_secs) {
        markers.push({
          ts: marker.at_unix_secs,
          kind: marker.kind,
          window: windowName,
        });
      }
    }
  }

  if (selectedLatestWindows) {
    for (const snap of selectedLatestWindows) {
      if (snap.state === 'absent' || snap.state === 'unobserved') continue;
      const duration = WINDOW_DURATION_SECS[snap.window];
      if (snap.resets_at_unix_secs && duration) {
        markers.push({
          ts: snap.resets_at_unix_secs - duration,
          kind: 'start',
          window: snap.window,
        });
      }
    }
  }

  // To ensure step interpolation works correctly across multiple series with unaligned timestamps,
  // we need to carry forward the last known value for each series explicitly if a bucket is missing.
  // But if the backend provides buckets at exact checkpoint timestamps, they might not align.
  // Let's sort the rows first.
  const rows = Array.from(bucketsByTime.values()).sort(
    (a, b) => a.unix - b.unix,
  );

  // Carry forward values for step chart if a series has a missing bucket but another series has one.
  const lastKnownValues: Record<string, number | null> = {};
  const safeSeriesData: readonly SeriesResponseItem[] = seriesData ?? [];
  for (const row of rows) {
    for (const s of safeSeriesData) {
      const windowName = s.window;
      const value = row[windowName];
      if (
        typeof value === 'number' ||
        (value === null && isXaiQuotaWindow(windowName))
      ) {
        lastKnownValues[windowName] = value;
      } else if (lastKnownValues[windowName] !== undefined) {
        row[windowName] = lastKnownValues[windowName];
      }
    }
  }

  return {
    rows,
    markers,
  };
}
