// Shared state for the limit-reset ("coupon") nudge. Decisions come from
// lib/couponNudge.deriveCouponNudge; limit readings stay the single source of
// truth for usage numbers.

import { useIsMutating } from '@tanstack/react-query';
import {
  type CouponNudge,
  deriveCouponNudge,
  type NudgeQuotaWindow,
  useCouponNow,
} from '../../lib/couponNudge';
import { couponInventory } from '../../lib/couponPresentation';
import {
  LIMIT_RESET_CLAIM_MUTATION_KEY,
  type LimitResetsResponse,
  loadPendingLimitResetOp,
  useLimitResets,
} from '../../lib/limitResets';
import type { PolledDataResult } from '../../lib/usePolledData';

export interface CouponNudgeState {
  resetsQ: PolledDataResult<LimitResetsResponse, Error>;
  nowMs: number;
  /** Pending, unknown, or unavailable state suppresses recommendations. */
  suppressed: boolean;
  nudge: CouponNudge | null;
  /** Counts and active-grant selection remain available without a nudge. */
  derived: CouponNudge | null;
  /** A claim for this upstream is in flight right now (survives remounts,
   *  unlike useMutation().isPending on a fresh hook instance). */
  claimInFlight: boolean;
}

/** Shared nudge state for every coupon surface of one upstream. Pass null
 *  upstreamId for non-OAuth upstreams — the query stays disabled. */
export function useCouponNudge(
  upstreamId: string | null,
  windows: readonly NudgeQuotaWindow[],
): CouponNudgeState {
  const resetsQ = useLimitResets(upstreamId);
  const nowMs = useCouponNow();
  const inFlight =
    useIsMutating({
      mutationKey: LIMIT_RESET_CLAIM_MUTATION_KEY,
      predicate: (mutation) =>
        (mutation.state.variables as { upstreamId?: string } | undefined)
          ?.upstreamId === upstreamId,
    }) > 0;

  const data = resetsQ.data;
  const ember = couponInventory(data);
  // A persisted marker only suppresses while it still matches the account it
  // was written for — the same rule LimitResetAction applies. localStorage
  // is re-read on every render; the shared clock tick and query updates keep
  // this fresh without a storage event (same-window writes do not fire one).
  const pendingOp = upstreamId ? loadPendingLimitResetOp(upstreamId) : null;
  const pendingOpActive =
    pendingOp != null &&
    (data == null ||
      (pendingOp.account_id === data.account_id &&
        pendingOp.organization_id === data.organization_id));

  const suppressed =
    inFlight || pendingOpActive || resetsQ.isError || resetsQ.isPending;
  const derived =
    upstreamId && ember ? deriveCouponNudge(ember, windows, nowMs) : null;
  return {
    resetsQ,
    nowMs,
    suppressed,
    nudge: suppressed ? null : derived,
    derived,
    claimInFlight: inFlight,
  };
}
