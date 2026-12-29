import { TriangleAlert } from 'lucide-react';
import type { ReactNode } from 'react';
import type { UsageBucket } from '../../../lib/api';
import { useNumbers } from '../../../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
  sumBucketPricing,
} from '../../../lib/pricingCompleteness';
import { type PrincipalDefaultLimit, useUsage } from '../../../lib/queries';
import { TIME_PRESET_SECONDS, TIME_PRESETS } from '../../../lib/timePresets';
import { cx, Skeleton } from '../../ui/primitives';
import type { CapDraft } from '../LimitsEditor';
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
function recordedRange({
  kind,
  window_secs: secs,
}: Pick<PrincipalDefaultLimit, 'kind' | 'window_secs'>) {
  return kind === 'concurrent' || secs <= 0 || secs % 60 !== 0
    ? undefined
    : TIME_PRESETS.find((range) => TIME_PRESET_SECONDS[range] >= secs);
}

type TimedCap = CapDraft & { window_secs: number };

/** One cap with what the principal used in the cap's own period. */
export function CapUse({
  cap,
  principalId,
}: {
  cap: PrincipalDefaultLimit;
  principalId: string;
}) {
  const numbers = useNumbers();
  const range = recordedRange(cap);
  return (
    <li className="@container flex min-w-0 flex-col gap-1">
      {range ? (
        <RecordedUse cap={cap} range={range} principalId={principalId} />
      ) : (
        <>
          <span className="text-body text-text">
            {capSentence(cap, numbers)}
          </span>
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

/**
 * What all keys and sign-ins of the principal used in the cap's period.
 * `null` while it is read, undefined when there is no true figure.
 */
function useRecordedUse(
  cap: TimedCap,
  range: (typeof TIME_PRESETS)[number],
  principalId: string,
): { used: number; partly?: string } | null | undefined {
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
  // Figures of the period chosen before are not this cap's.
  if (usage.isPending || usage.isPlaceholderData) return null;
  if (usage.data === undefined) return undefined;
  const buckets = usage.data.series.flatMap((series) => series.buckets);
  // By the minute, count finished minutes only: the running one says nothing.
  const end =
    step === 'minute'
      ? Math.floor(usage.data.window_end_unix_secs / 60) * 60
      : usage.data.window_end_unix_secs;
  const inPeriod = whole
    ? buckets
    : buckets.filter(
        ({ bucket_start_unix_secs: start }) =>
          start >= end - cap.window_secs && start < end,
      );
  const used = counted(cap.kind, inPeriod);
  if (cap.kind !== 'cost_usd') return { used };
  const pricing = sumBucketPricing(inPeriod);
  if (isIndeterminatePricing(pricing.pricing_completeness)) return undefined;
  return {
    used,
    partly:
      pricing.pricing_completeness === 'partial'
        ? pricingQualifier(pricing)?.toLowerCase()
        : undefined,
  };
}

/** Under a cap being edited: what it would already count. */
export function CurrentUse({
  cap,
  principalId,
  usedBy,
}: {
  cap: CapDraft;
  principalId: string;
  /** Whose use is summed, when that is more than one key. */
  usedBy: string | undefined;
}) {
  if (cap.window_secs === null) return null;
  const timed = { ...cap, window_secs: cap.window_secs };
  const range = recordedRange(timed);
  return range ? (
    <CurrentFigure
      cap={timed}
      range={range}
      principalId={principalId}
      usedBy={usedBy}
    />
  ) : null;
}

function CurrentFigure({
  cap,
  range,
  principalId,
  usedBy,
}: {
  cap: TimedCap;
  range: (typeof TIME_PRESETS)[number];
  principalId: string;
  usedBy: string | undefined;
}) {
  const numbers = useNumbers();
  const recorded = useRecordedUse(cap, range, principalId);
  if (recorded === undefined) return null;
  if (recorded === null) return <Skeleton className="h-4 w-40" />;
  const { used, partly } = recorded;
  // A cap of 0 has its own warning.
  const reached =
    cap.cap_micros !== null && cap.cap_micros > 0 && cap.cap_micros <= used;
  return (
    <p
      className={cx(
        'flex items-center gap-1.5 text-body-sm tabular-nums',
        reached ? 'text-warn-text' : 'text-text-muted',
      )}
    >
      {reached ? (
        <TriangleAlert
          role="img"
          aria-label="Already used up"
          strokeWidth={1.75}
          className="size-3.5 shrink-0"
        />
      ) : null}
      <span>
        {cap.kind === 'cost_usd' ? numbers.cost(used) : numbers.compact(used)}
        {` used in the last ${windowWords(cap.window_secs)}`}
        {partly ? `, ${partly}` : null}
        {usedBy ? `, ${usedBy}` : null}
      </span>
    </p>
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
  const recorded = useRecordedUse(cap, range, principalId);
  const period = windowWords(cap.window_secs);
  const head = (figure: ReactNode) => (
    <span className="flex min-w-0 flex-wrap items-baseline justify-between gap-x-4">
      <span className="text-body text-text">{capSentence(cap, numbers)}</span>
      {/* A line of its own where the longest figure might need it. */}
      <span className="text-body text-text-muted tabular-nums @max-[27rem]:basis-full">
        {figure}
      </span>
    </span>
  );
  if (recorded == null) {
    return (
      <>
        {head(
          recorded === null ? (
            <Skeleton as="span" className="inline-block h-3 w-24" />
          ) : (
            'Use unavailable'
          ),
        )}
        {/* The room of the bar. */}
        {cap.cap_micros > 0 ? (
          <span className="invisible">
            <ShareBar fraction={0} />
          </span>
        ) : null}
      </>
    );
  }
  const { used, partly } = recorded;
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
          {fraction === null ? null : ` (${numbers.share(fraction)})`}
          {` in the last ${period}`}
          {partly ? `, ${partly}` : null}
        </>,
      )}
      {fraction === null ? null : <ShareBar fraction={fraction} />}
    </>
  );
}
