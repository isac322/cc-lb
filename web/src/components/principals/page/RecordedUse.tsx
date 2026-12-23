import type { UsageBucket } from '../../../lib/api';
import { useNumbers } from '../../../lib/numbers';
import { type PrincipalDefaultLimit, useUsage } from '../../../lib/queries';
import type { TimePreset } from '../../../lib/timePresets';
import { Skeleton } from '../../ui/primitives';
import { rangeStep } from './model';

/** What a cap of this kind counts, summed over the recorded usage. */
function counted(
  kind: PrincipalDefaultLimit['kind'],
  buckets: readonly UsageBucket[],
): number {
  let sum = 0;
  for (const bucket of buckets) {
    switch (kind) {
      case 'requests':
        sum += bucket.request_count;
        break;
      case 'input_tokens':
        sum += bucket.input_tokens;
        break;
      case 'output_tokens':
        sum += bucket.output_tokens;
        break;
      case 'total_tokens':
        sum += bucket.input_tokens + bucket.output_tokens;
        break;
      case 'cost_usd':
        sum += bucket.virtual_cost_micros;
        break;
      default:
    }
  }
  return sum;
}

const UNIT: Partial<Record<PrincipalDefaultLimit['kind'], string>> = {
  requests: ' requests',
  input_tokens: ' input tokens',
  output_tokens: ' output tokens',
  total_tokens: ' tokens',
};

/** Recorded use over the same window; mounted only when a window matches. */
export function RecordedUse({
  cap,
  range,
  principalId,
}: {
  cap: PrincipalDefaultLimit;
  range: TimePreset;
  principalId: string;
}) {
  const numbers = useNumbers();
  const usage = useUsage(range, rangeStep(range), 'none', undefined, 'totals', {
    principalId,
  });
  if (usage.data === undefined) {
    return usage.isPending ? (
      <Skeleton as="span" className="inline-block h-3 w-40" />
    ) : (
      <>Recorded use unavailable</>
    );
  }
  const sum = counted(
    cap.kind,
    usage.data.series.flatMap((series) => series.buckets),
  );
  return (
    <>
      Recorded in {range}:{' '}
      <span className="text-text tabular-nums">
        {cap.kind === 'cost_usd'
          ? numbers.cost(sum)
          : `${numbers.exact(sum)}${UNIT[cap.kind] ?? ''}`}
      </span>
    </>
  );
}
