import type { ReactNode } from 'react';
import type { UsageBucket } from '../../../lib/api';
import { useNumbers } from '../../../lib/numbers';
import { type PrincipalDefaultLimit, useUsage } from '../../../lib/queries';
import { TIME_PRESET_SECONDS, TIME_PRESETS } from '../../../lib/timePresets';
import { Skeleton } from '../../ui/primitives';
import { capSentence, rangeStep, windowWords } from './model';
import { ShareBar } from './ShareBar';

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

/**
 * The range that can say what a cap has used. Usage is recorded by the minute,
 * and how many requests ran at once is not recorded at all.
 */
export function recordedRange(cap: PrincipalDefaultLimit) {
  return cap.kind === 'concurrent' || cap.window_secs % 60 !== 0
    ? undefined
    : TIME_PRESETS.find(
        (range) => TIME_PRESET_SECONDS[range] >= cap.window_secs,
      );
}

/** One cap with what the principal used in the cap's own period. */
export function CapUse({
  cap,
  principalId,
}: {
  cap: PrincipalDefaultLimit;
  principalId: string;
}) {
  const range = recordedRange(cap);
  return (
    <li className="flex min-w-0 flex-col gap-1">
      {range ? (
        <RecordedUse cap={cap} range={range} principalId={principalId} />
      ) : (
        <>
          <span className="text-body text-text">{capSentence(cap)}</span>
          <span className="text-body-sm text-text-faint">
            {cap.kind === 'concurrent'
              ? 'How many run at once is not recorded'
              : 'Use is not recorded for this period'}
          </span>
        </>
      )}
    </li>
  );
}

function RecordedUse({
  cap,
  range,
  principalId,
}: {
  cap: PrincipalDefaultLimit;
  range: (typeof TIME_PRESETS)[number];
  principalId: string;
}) {
  const numbers = useNumbers();
  const step = rangeStep(range);
  const whole = TIME_PRESET_SECONDS[range] === cap.window_secs;
  const usage = useUsage(
    range,
    step,
    'none',
    undefined,
    whole ? 'totals' : 'full',
    { principalId },
  );
  const period = windowWords(cap.window_secs);
  const head = (figure: ReactNode) => (
    <span className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-4">
      <span className="text-body text-text">{capSentence(cap)}</span>
      <span className="text-body text-text-muted tabular-nums">{figure}</span>
    </span>
  );
  if (usage.data === undefined) {
    return head(
      usage.isPending ? (
        <Skeleton as="span" className="inline-block h-3 w-24" />
      ) : (
        'Use unavailable'
      ),
    );
  }
  const buckets = usage.data.series.flatMap((series) => series.buckets);
  // By the minute, count finished minutes only: the running one says nothing.
  const end =
    step === 'minute'
      ? Math.floor(usage.data.window_end_unix_secs / 60) * 60
      : usage.data.window_end_unix_secs;
  const used = counted(
    cap.kind,
    whole
      ? buckets
      : buckets.filter(
          ({ bucket_start_unix_secs: start }) =>
            start >= end - cap.window_secs && start < end,
        ),
  );
  const fraction = cap.cap_micros > 0 ? used / cap.cap_micros : null;
  return (
    <>
      {head(
        <>
          <span className="font-medium text-text">
            {cap.kind === 'cost_usd'
              ? numbers.cost(used)
              : numbers.compact(used)}
          </span>
          {` in the last ${period}`}
          {fraction === null ? null : `, ${numbers.share(fraction)}`}
        </>,
      )}
      {fraction === null ? null : <ShareBar fraction={fraction} />}
    </>
  );
}
