import { describe, expect, it } from 'vitest';
import type { DashboardSummaryResponse } from '../lib/api';
import { bucketCountFor, MAX_HISTOGRAM_BUCKETS } from '../lib/timeBuckets';
import { histogramSpan } from './trafficModel';

const END = 1_800_000_000;
const summary = (range: string, secs: number) =>
  ({
    range,
    window_start_unix_secs: END - secs,
    window_end_unix_secs: END,
  }) as DashboardSummaryResponse;

describe('histogramSpan', () => {
  it('skips the old 7-day window after a switch to 1 hour', () => {
    expect(histogramSpan(summary('7d', 7 * 86_400), '1h')).toBeNull();
    expect(histogramSpan(undefined, '1h')).toBeNull();
    expect(histogramSpan(summary('1h', 3_600), '1h')).toEqual({
      sinceSecs: END - 3_600,
      untilSecs: END,
      bucketMs: 60_000,
    });
  });

  it.each([
    ['1h', 3_600],
    ['6h', 21_600],
    ['24h', 86_400],
    ['7d', 7 * 86_400],
  ] as const)('stays under the bucket cap for %s', (range, secs) => {
    const span = histogramSpan(summary(range, secs), range);
    expect(span).not.toBeNull();
    if (!span) return;
    expect(
      bucketCountFor(span.sinceSecs, span.untilSecs, span.bucketMs),
    ).toBeLessThanOrEqual(MAX_HISTOGRAM_BUCKETS);
  });
});
