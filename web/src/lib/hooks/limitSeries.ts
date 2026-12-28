import type { SeriesResponseItem } from '../api';
import type { LimitHistoryPoint, LimitReadingHistory } from '../limitVerdict';

/**
 * One window of `/series` as used-percent points with explicit breaks. The
 * server repeats the last value through silent buckets and reports the silence
 * as markers, so values inside a gap are dropped here, never drawn.
 */
export function limitSeries(
  item: SeriesResponseItem,
  bucketSecs: number,
  /** Added to each bucket start to place its value. */
  offsetSecs = 0,
): LimitReadingHistory {
  const gaps: { from: number; to: number }[] = [];
  const resets: number[] = [];
  const points: LimitHistoryPoint[] = [];
  for (const marker of item.markers) {
    if (marker.kind === 'reset') {
      if (marker.at_unix_secs != null) resets.push(marker.at_unix_secs);
    } else if (marker.from_unix_secs != null) {
      const from = marker.from_unix_secs;
      const to = marker.to_unix_secs ?? Number.POSITIVE_INFINITY;
      gaps.push({ from, to });
      points.push({ at: from + offsetSecs, usedPct: null });
      if (marker.resume_utilization != null && Number.isFinite(to)) {
        points.push({
          at: to + offsetSecs,
          usedPct: marker.resume_utilization * 100,
        });
      }
    }
  }
  for (const bucket of item.buckets) {
    const start = bucket.bucket_start_unix_secs;
    if (gaps.some(({ from, to }) => start >= from && start < to)) continue;
    points.push({
      at: start + offsetSecs,
      usedPct:
        bucket.utilization_last == null ? null : bucket.utilization_last * 100,
    });
  }
  points.sort((a, b) => a.at - b.at);
  resets.sort((a, b) => a - b);
  return {
    points,
    // One reset can appear twice: at its due time and at the drop after it.
    resets: resets.filter(
      (reset, index) =>
        index === 0 || reset - (resets[index - 1] ?? 0) > 2 * bucketSecs,
    ),
  };
}
