import { useCallback } from 'react';
import { formatCreditInteger } from '../../../lib/creditHistory';
import type { UpstreamState } from '../../../lib/upstreamState';
import { selectCodexCredits } from '../codexCredits';
import { useQuotaLatest } from './useQuotaLatest';

/** "373 credits" of a Codex account, when a current reading says so. */
export function useListCredits(): (state: UpstreamState) => string | null {
  const { byId, maxStalenessSecs, clockOffsetMillis } = useQuotaLatest();
  return useCallback(
    ({ upstream }) => {
      if (upstream.kind !== 'openai_oauth') return null;
      const facts = selectCodexCredits(
        byId.get(upstream.id)?.windows ?? [],
        maxStalenessSecs,
        Date.now() + clockOffsetMillis,
      );
      return facts?.balance == null || facts.balanceStale
        ? null
        : `${formatCreditInteger(facts.balance)} credits`;
    },
    [byId, maxStalenessSecs, clockOffsetMillis],
  );
}
