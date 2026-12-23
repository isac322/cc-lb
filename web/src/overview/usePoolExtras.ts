import { useMemo } from 'react';
import type { CreditPoolHistory } from '../lib/api';
import { formatCreditInteger, hasCreditHistory } from '../lib/creditHistory';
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
}

function poolCredits(
  history: CreditPoolHistory | undefined,
): PoolCredits | null {
  if (!history || !hasCreditHistory(history)) return null;
  const { latest } = history;
  const partial = latest.contributing_upstreams < latest.eligible_upstreams;
  return {
    balance: formatCreditInteger(latest.balance),
    note: partial
      ? `${latest.contributing_upstreams} of ${latest.eligible_upstreams} upstreams reported a balance. Balances belong to separate upstreams and cannot be moved between them.`
      : null,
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
