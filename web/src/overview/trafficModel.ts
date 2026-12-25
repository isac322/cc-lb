import type { DashboardSummaryResponse } from '../lib/api';
import { cacheHitRatio, sumTokens } from '../lib/format';
import {
  isIndeterminatePricing,
  pricingQualifier,
  sumBucketPricing,
} from '../lib/pricingCompleteness';

export interface TrafficPoint {
  at: number;
  requests: number;
  /** Null where the figure has no meaning: no requests in the step. */
  errorPct: number | null;
  avgMs: number | null;
  tokens: number;
  cacheHitPct: number | null;
  costMicros: number | null;
  costNote: string | undefined;
}

/** Every step of the range; steps the server left out had no requests. */
export function trafficPoints(
  summary: DashboardSummaryResponse,
  stepSecs: number,
): TrafficPoint[] {
  const byStart = new Map(
    summary.sparkline.buckets.map((bucket) => [
      bucket.bucket_start_unix_secs,
      bucket,
    ]),
  );
  const starts = new Set(byStart.keys());
  const first =
    Math.floor(summary.window_start_unix_secs / stepSecs) * stepSecs;
  for (let at = first; at < summary.window_end_unix_secs; at += stepSecs) {
    starts.add(at);
  }
  return [...starts]
    .sort((a, b) => a - b)
    .map((at) => {
      const bucket = byStart.get(at);
      if (!bucket || bucket.request_count === 0) {
        return {
          at,
          requests: 0,
          errorPct: null,
          avgMs: null,
          tokens: 0,
          cacheHitPct: null,
          costMicros: 0,
          costNote: undefined,
        };
      }
      const pricing = sumBucketPricing([bucket]);
      const hit = cacheHitRatio(bucket);
      return {
        at,
        requests: bucket.request_count,
        errorPct: (bucket.error_count / bucket.request_count) * 100,
        avgMs:
          bucket.latency_count > 0
            ? bucket.latency_ms_sum / bucket.latency_count
            : null,
        tokens: sumTokens(bucket),
        cacheHitPct: hit == null ? null : hit * 100,
        costMicros: isIndeterminatePricing(pricing.pricing_completeness)
          ? null
          : bucket.virtual_cost_micros,
        costNote: pricingQualifier(pricing),
      };
    });
}
