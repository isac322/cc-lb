import {
  type UpstreamStates,
  useUpstreamStates,
} from '../../lib/hooks/useUpstreamStates';
import { cx } from '../ui/primitives';

/** Billing stops that are not known, so a low count is not read as healthy. */
function billingNote({ pending, failed, denied }: UpstreamStates['billing']) {
  const unknown = failed.length + denied.length;
  if (unknown > 0) {
    return `, billing of ${unknown} ${unknown === 1 ? 'upstream' : 'upstreams'} could not be checked`;
  }
  return pending.length > 0 ? ', billing is still being checked' : '';
}

/**
 * How many upstreams need an administrator. No number when the answer is
 * none, or not known yet: a count is never made up. A known count stays
 * through a failed poll, with a note for assistive tech.
 */
export function NeedsActionBadge({ compact = false }: { compact?: boolean }) {
  const { needsAction, isPending, isError, billing } = useUpstreamStates();
  const count = needsAction.length;
  const note = billingNote(billing);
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
