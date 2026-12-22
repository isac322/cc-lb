import type { UsageSeries } from '../../../lib/api';
import { sumTokens } from '../../../lib/format';

export interface Usage7d {
  cost_usd_micros: number;
  tokens: number;
}

/** Totals of a 7-day usage answer grouped by upstream. */
export function usage7dByUpstream(
  series: readonly UsageSeries[],
): Map<string, Usage7d> {
  return new Map(
    series.map(({ key, buckets }) => {
      const total: Usage7d = { cost_usd_micros: 0, tokens: 0 };
      for (const bucket of buckets) {
        total.cost_usd_micros += bucket.virtual_cost_micros;
        total.tokens += sumTokens(bucket);
      }
      return [key, total];
    }),
  );
}
