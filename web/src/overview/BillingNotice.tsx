import { Button, Notice } from '../components/ui/primitives';
import type { BillingChecks } from '../lib/hooks/useUpstreamStates';
import { type ProviderFamily, providerOf } from '../lib/providers';
import type { Upstream } from '../lib/queries';
import { isServing, type UpstreamState } from '../lib/upstreamState';

const countOf = (upstreams: readonly Upstream[]) =>
  `${upstreams.length} ${upstreams.length === 1 ? 'upstream' : 'upstreams'}`;

/**
 * The checks of one provider scope. An upstream already known not to serve
 * needs no second doubt.
 */
export function scopeBilling(
  billing: BillingChecks,
  scope: ProviderFamily | undefined,
  byId: ReadonlyMap<string, UpstreamState>,
): BillingChecks {
  const inScope = ({ id, kind }: Upstream) => {
    if (scope !== undefined && providerOf(kind) !== scope) return false;
    const state = byId.get(id);
    return state === undefined || isServing(state) !== false;
  };
  return {
    pending: billing.pending.filter(inScope),
    failed: billing.failed.filter(inScope),
    denied: billing.denied.filter(inScope),
    retry: billing.retry,
  };
}

/** Which billing answers are missing for good; the badge says the same. */
export function billingGap({ failed, denied }: BillingChecks): string | null {
  if (failed.length > 0) {
    return `Billing status of ${countOf(failed)} could not be checked`;
  }
  return denied.length > 0
    ? `Billing status of ${countOf(denied)} is not shown`
    : null;
}

/** The same after a count of problems: "billing of 6 not checked". */
export function billingGapShort({
  failed,
  denied,
}: BillingChecks): string | null {
  if (failed.length > 0) return `billing of ${failed.length} not checked`;
  return denied.length > 0 ? `billing of ${denied.length} not shown` : null;
}

/** Says which upstreams may have stopped without this page knowing. */
export function BillingNotice({ billing }: { billing: BillingChecks }) {
  const { failed, denied, retry } = billing;
  if (failed.length > 0) {
    return (
      <Notice
        tone="warning"
        title={billingGap(billing)}
        action={<Button onClick={retry}>Retry</Button>}
      >
        {`${failed.map(({ name }) => name).join(', ')} may have stopped serving.`}
      </Notice>
    );
  }
  if (denied.length > 0) {
    return (
      <Notice title={billingGap(billing)}>
        Your role cannot read usage, so a billing stop would not appear here.
      </Notice>
    );
  }
  return null;
}
