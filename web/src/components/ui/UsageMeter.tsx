// Quota usage from raw percentages, drawn as a `Lane`. The tone is the
// pace-relative severity from `quotaSeverity`; views that have a full verdict
// (`limitVerdict`) render `Lane` directly.
import {
  formatQuotaPercent,
  QUOTA_SEVERITY_TEXT_CLASS,
  type QuotaSeverity,
  quotaSeverity,
} from '../../lib/quotaSeverity';
import { Lane, LaneKey, type LaneTone } from './Lane';
import { cx } from './primitives';

export interface UsageMeterProps {
  /** Window utilization 0–100; `null`/`undefined` renders an empty lane. */
  usedPct: number | null | undefined;
  /**
   * Even pace 0–100 (`quotaPacePct`): the share of the window elapsed.
   * `null`/`undefined` draws no line.
   */
  pacePct?: number | null;
  /** `md` prints `N% used` above the lane. */
  size?: 'sm' | 'md';
  /** Accessible name of the meter, e.g. the window ("7d"). */
  label?: string;
  className?: string;
}

const LANE_TONE: Record<QuotaSeverity, LaneTone> = {
  none: 'neutral',
  ok: 'neutral',
  warn: 'warn',
  danger: 'bad',
};

export function UsageMeter({
  usedPct,
  pacePct,
  size = 'sm',
  label = 'Usage',
  className,
}: UsageMeterProps) {
  const used =
    usedPct == null || !Number.isFinite(usedPct)
      ? null
      : Math.min(100, Math.max(0, usedPct));
  const severity = quotaSeverity(used, pacePct);
  const hasPace = pacePct != null && Number.isFinite(pacePct);
  const valueText = [
    used === null ? 'No reading' : `${formatQuotaPercent(used)} used`,
    hasPace ? `even pace ${formatQuotaPercent(pacePct)}` : null,
  ]
    .filter(Boolean)
    .join(', ');

  return (
    <div className={cx('flex min-w-0 flex-col gap-1.5', className)}>
      {size === 'md' ? (
        <span
          aria-hidden="true"
          className={cx(
            'text-title-card tabular-nums',
            QUOTA_SEVERITY_TEXT_CLASS[severity],
          )}
        >
          {used === null ? '—' : `${formatQuotaPercent(used)} used`}
        </span>
      ) : null}
      <Lane
        label={label}
        pacePct={pacePct}
        size={size}
        tone={LANE_TONE[severity]}
        usedPct={used}
        valueText={valueText}
      />
    </div>
  );
}

/** The lane legend under its established test id. */
export function PaceLegend({ className }: { className?: string }) {
  return <LaneKey className={className} data-testid="pace-legend" />;
}
