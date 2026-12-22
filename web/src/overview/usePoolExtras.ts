import { useMemo } from 'react';
import type { CreditHistoryStrip } from '../components/kit/HistoryStrips';
import type { CreditPoolHistory } from '../lib/api';
import {
  creditChartCoordinate,
  formatCreditInteger,
  hasCreditHistory,
} from '../lib/creditHistory';
import { LIMIT_WINDOWS } from '../lib/limitNames';
import type { ProviderFamily } from '../lib/providers';
import { useSubscriptionQuotaPoolHistory } from '../lib/queries';
import { TIME_PRESET_SECONDS, type TimePreset } from '../lib/timePresets';
import {
  missingCapacityUpstreams,
  POOL_QUOTA_WINDOWS,
} from '../routes/-overviewPoolQuota';

export interface PoolCredits {
  balance: string;
  /** Set when some upstreams did not report a balance. */
  note: string | null;
  strip: CreditHistoryStrip;
}

function poolCredits(
  history: CreditPoolHistory | undefined,
): PoolCredits | null {
  if (!history || !hasCreditHistory(history)) return null;
  const { latest } = history;
  const partial = latest.contributing_upstreams < latest.eligible_upstreams;
  const last = history.series.at(-1);
  const points =
    last && last.at_unix_millis >= latest.at_unix_millis
      ? history.series
      : [...history.series, latest];
  const note = partial
    ? `${latest.contributing_upstreams} of ${latest.eligible_upstreams} upstreams reported a balance. `
    : '';
  return {
    balance: formatCreditInteger(latest.balance),
    note: partial ? note.trim() : null,
    strip: {
      label: 'Credit balance',
      note: `${note}Balances belong to separate upstreams and cannot be moved between them.`,
      points: points.map((point) => ({
        at: point.at_unix_millis / 1000,
        value: creditChartCoordinate(point.balance),
        text: formatCreditInteger(point.balance),
      })),
    },
  };
}

/**
 * What the pool history response says beside its limits: the OpenAI credit
 * balance and Anthropic plans of unknown size. Same cache entries as
 * `usePoolHistory`, so nothing is fetched twice.
 */
export function usePoolExtras(
  range: TimePreset,
  pooled: readonly ProviderFamily[],
) {
  const rangeSecs = TIME_PRESET_SECONDS[range];
  // A disabled query still returns what another scope cached, so each answer
  // counts only while its provider is on the page.
  const withOpenai = pooled.includes('openai');
  const withAnthropic = pooled.includes('anthropic');
  const openai = useSubscriptionQuotaPoolHistory({
    provider: 'openai',
    windows: LIMIT_WINDOWS.openai.join(','),
    rangeSecs,
    projection: 'overview',
    enabled: withOpenai,
  });
  const anthropic = useSubscriptionQuotaPoolHistory({
    provider: 'anthropic',
    windows: POOL_QUOTA_WINDOWS.join(','),
    rangeSecs,
    projection: 'overview',
    enabled: withAnthropic,
  });
  const history = withOpenai ? openai.data?.credits : undefined;
  const plans = withAnthropic ? anthropic.data : undefined;
  const credits = useMemo(() => poolCredits(history), [history]);
  return {
    credits,
    unknownPlans: missingCapacityUpstreams(plans?.windows),
    planWeighted: plans?.weighting !== 'equal',
  };
}
