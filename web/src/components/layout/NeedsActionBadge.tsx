import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import { cx } from '../ui/primitives';

/**
 * How many upstreams need an administrator. Nothing at all when the answer is
 * none, or not known yet: a count is never made up. A known count stays
 * through a failed poll, with a note for assistive tech.
 */
export function NeedsActionBadge({ compact = false }: { compact?: boolean }) {
  const { needsAction, isPending, isError } = useUpstreamStates();
  const count = needsAction.length;
  if (count === 0) return null;
  const bad = needsAction.some(({ faults }) =>
    faults.some(({ severity }) => severity === 'bad'),
  );
  return (
    <span
      className={cx(
        'text-caption font-semibold tabular-nums',
        bad ? 'text-danger-text' : 'text-warn-text',
        compact ? 'absolute left-[calc(50%+0.4375rem)] top-0.5' : 'ml-auto',
      )}
    >
      <span aria-hidden="true">{count}</span>
      <span className="sr-only">
        {`, ${count} ${count === 1 ? 'needs' : 'need'} action`}
        {isPending || isError ? ' (status may be outdated)' : ''}
      </span>
    </span>
  );
}
