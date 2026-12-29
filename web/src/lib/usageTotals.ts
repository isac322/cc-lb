import type { UsageBucket } from './api';
import { cacheHitRatio } from './format';
import {
  isIndeterminatePricing,
  sumBucketPricing,
} from './pricingCompleteness';

export type UsageTotals = ReturnType<typeof usageTotals>;

export function usageTotals(buckets: readonly UsageBucket[]) {
  let requests = 0;
  let errors = 0;
  let uncached = 0;
  let cacheWrite = 0;
  let cacheRead = 0;
  let output = 0;
  let cost = 0;
  for (const bucket of buckets) {
    requests += bucket.request_count ?? 0;
    errors += bucket.error_count ?? 0;
    uncached += bucket.input_tokens ?? 0;
    cacheWrite +=
      (bucket.cache_creation_input_tokens ?? 0) +
      (bucket.cache_write_input_tokens ?? 0);
    cacheRead += bucket.cache_read_input_tokens ?? 0;
    output += bucket.output_tokens ?? 0;
    cost += bucket.virtual_cost_micros ?? 0;
  }
  return {
    requests,
    errors,
    errorRate: requests > 0 ? errors / requests : 0,
    input: uncached + cacheWrite + cacheRead,
    output,
    cacheHit: cacheHitRatio({
      input_tokens: uncached,
      cache_creation_input_tokens: cacheWrite,
      cache_read_input_tokens: cacheRead,
    }),
    cost,
    pricing: sumBucketPricing(buckets),
  };
}

/** What a range without requests used. */
export const NO_USAGE = usageTotals([]);

/** The cost, or null when none of the requests has a known price. */
export function knownCost({ cost, pricing }: UsageTotals): number | null {
  return isIndeterminatePricing(pricing.pricing_completeness) ? null : cost;
}
