import { useMemo } from 'react';
import { useUpstreamCouponInventory } from '../../../lib/couponInventory';
import type { UpstreamState } from '../../../lib/upstreamState';
import { CodexCreditSummary, selectCodexCredits } from '../codexCredits';
import { isOverageActive } from '../quotaWindowVisibility';
import { formatMinorUnits } from './money';
import { useQuotaLatest } from './useQuotaLatest';

/** Credits, extra usage and limit resets left, for the comparison table. */
export function useLimitExtras(states: readonly UpstreamState[]) {
  const latest = useQuotaLatest();
  const upstreams = useMemo(
    () => states.map((state) => state.upstream),
    [states],
  );
  const { inventories } = useUpstreamCouponInventory(upstreams);
  return (state: UpstreamState) => {
    const { id, kind } = state.upstream;
    const windows = latest.byId.get(id)?.windows ?? [];
    const credits =
      kind === 'openai_oauth'
        ? selectCodexCredits(
            windows,
            latest.maxStalenessSecs,
            Date.now() + latest.clockOffsetMillis,
          )
        : null;
    const extra = windows.find((snap) => snap.window === 'overage');
    const used = extra?.extra_usage_used_credits;
    const resets = inventories.get(id)?.total;
    const lines = [
      credits ? (
        <span key="credits" className="block">
          <CodexCreditSummary facts={credits} /> credits
        </span>
      ) : null,
      extra && isOverageActive(extra) && used != null ? (
        <span key="extra" className="block tabular-nums">
          {formatMinorUnits(used)} extra usage
        </span>
      ) : null,
      resets ? (
        <span key="resets" className="block tabular-nums">
          {resets} limit {resets === 1 ? 'reset' : 'resets'} left
        </span>
      ) : null,
    ].filter((line) => line !== null);
    return lines.length > 0 ? lines : null;
  };
}
