import type {
  DashboardSummaryResponse,
  EventsHistogramRange,
  UsageBucket,
} from '../lib/api';
import { cacheHitRatio, sumTokens } from '../lib/format';
import {
  isIndeterminatePricing,
  type PricingCounts,
  pricingQualifier,
  sumBucketPricing,
} from '../lib/pricingCompleteness';
import { chooseBucketMs } from '../lib/timeBuckets';
import type { TimePreset } from '../lib/timePresets';

export const COST_HELP =
  'What this use would cost at API list prices. Subscriptions are not billed this way.';

export interface TrafficTotals extends PricingCounts {
  requests: number;
  errors: number;
  costMicros: number;
  /** Null without finished requests. */
  avgMs: number | null;
  firstMs: number | null;
  input_tokens: number;
  output_tokens: number;
  cache_creation_input_tokens: number;
  cache_read_input_tokens: number;
  tokens: number;
  cacheHit: number | null;
}

/** One row of figures over any set of buckets. */
export function sumTraffic(buckets: readonly UsageBucket[]): TrafficTotals {
  const sum = {
    requests: 0,
    errors: 0,
    costMicros: 0,
    input_tokens: 0,
    output_tokens: 0,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
  };
  let latencyMs = 0;
  let latencyCount = 0;
  let firstMs = 0;
  let firstCount = 0;
  for (const bucket of buckets) {
    sum.requests += bucket.request_count;
    sum.errors += bucket.error_count;
    sum.costMicros += bucket.virtual_cost_micros;
    sum.input_tokens += bucket.input_tokens;
    sum.output_tokens += bucket.output_tokens;
    sum.cache_creation_input_tokens += bucket.cache_creation_input_tokens;
    sum.cache_read_input_tokens += bucket.cache_read_input_tokens;
    latencyMs += bucket.latency_ms_sum;
    latencyCount += bucket.latency_count;
    firstMs += bucket.upstream_ttfb_ms_sum ?? 0;
    firstCount += bucket.upstream_ttfb_ms_count ?? 0;
  }
  return {
    ...sumBucketPricing(buckets),
    ...sum,
    avgMs: latencyCount > 0 ? latencyMs / latencyCount : null,
    firstMs: firstCount > 0 ? firstMs / firstCount : null,
    tokens: sumTokens(sum),
    cacheHit: cacheHitRatio(sum),
  };
}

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

/**
 * The span to count log entries over: the window the totals describe, never
 * the previous range's window while the new totals are still on their way.
 */
export function histogramSpan(
  summary: DashboardSummaryResponse | undefined,
  range: TimePreset,
): EventsHistogramRange | null {
  if (!summary || summary.range !== range) return null;
  const { window_start_unix_secs: sinceSecs, window_end_unix_secs: untilSecs } =
    summary;
  return {
    sinceSecs,
    untilSecs,
    bucketMs: chooseBucketMs((untilSecs - sinceSecs + 1) * 1000),
  };
}
