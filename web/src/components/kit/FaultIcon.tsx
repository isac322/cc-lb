import { CircleAlert, Clock, TriangleAlert } from 'lucide-react';
import { isDeadline, type UpstreamFault } from '../../lib/upstreamState';
import { cx } from '../ui/primitives';

/**
 * The mark of an upstream's worst fault: red for a failure, an amber clock for
 * a deadline ahead, an amber triangle for any other warning.
 */
export function FaultIcon({
  faults,
  className,
}: {
  faults: readonly UpstreamFault[];
  className?: string;
}) {
  const [worst] = faults;
  if (!worst) return null;
  const bad = worst.severity === 'bad';
  const Icon = bad ? CircleAlert : isDeadline(worst) ? Clock : TriangleAlert;
  return (
    <Icon
      aria-hidden="true"
      strokeWidth={1.75}
      className={cx(
        'size-4 shrink-0',
        bad ? 'text-danger-text' : 'text-warn-text',
        className,
      )}
    />
  );
}
