import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import { billingGap, scopeBilling } from '../../overview/BillingNotice';
import { cx } from '../ui/primitives';

/**
 * How many upstreams need an administrator. No number when the answer is
 * none, or not known yet: a count is never made up. A known count stays
 * through a failed poll, with a note for assistive tech.
 */
export function NeedsActionBadge({ compact = false }: { compact?: boolean }) {
  const { needsAction, billing, byId, isPending, isError } =
    useUpstreamStates();
  const checks = scopeBilling(billing, undefined, byId);
  // The first billing checks can add to the count; a jumping number misleads.
  if (checks.pending.length > 0) {
    return <span className="sr-only">, billing is still being checked</span>;
  }
  const count = needsAction.length;
  // Billing stops that are not known, so a low count is not read as healthy.
  const gap = billingGap(checks);
  const note = gap ? `, ${gap}` : '';
  if (count === 0) {
    return note ? <span className="sr-only">{note}</span> : null;
  }
  return (
    <span
      className={cx(
        'font-medium tabular-nums text-text-muted',
        compact ? 'shell-corner' : 'ml-auto text-caption',
      )}
    >
      <span aria-hidden="true">{count}</span>
      <span className="sr-only">
        {`, ${count} ${count === 1 ? 'needs' : 'need'} action`}
        {isPending || isError ? ' (status may be outdated)' : ''}
        {note}
      </span>
    </span>
  );
}
