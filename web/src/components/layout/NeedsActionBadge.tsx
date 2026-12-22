import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import { billingGap } from '../../overview/BillingNotice';
import { cx } from '../ui/primitives';
import { useNeedsActionCount } from './useNeedsActionCount';

/**
 * How many upstreams need an administrator. No number when the answer is
 * none, or not known yet: a count is never made up. A known count stays
 * through a failed poll, with a note for assistive tech.
 */
export function NeedsActionBadge({ compact = false }: { compact?: boolean }) {
  const { needsAction, isPending, isError } = useUpstreamStates();
  const { count, checks } = useNeedsActionCount();
  if (count === null) {
    return <span className="sr-only">, billing is still being checked</span>;
  }
  // Billing stops that are not known, so a low count is not read as healthy.
  const gap = billingGap(checks);
  const note = gap ? `, ${gap}` : '';
  if (count === 0) {
    return note ? <span className="sr-only">{note}</span> : null;
  }
  const bad = needsAction.some(({ faults }) =>
    faults.some(({ severity }) => severity === 'bad'),
  );
  return (
    <span
      className={cx(
        'font-semibold tabular-nums',
        bad ? 'text-danger-text' : 'text-warn-text',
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
