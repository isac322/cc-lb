import type { CSSProperties } from 'react';
import { windowColor } from '../../lib/colors';
import { cx } from './primitives';

export type LaneTone = 'neutral' | 'warn' | 'bad';

export interface LaneProps {
  /** Share of the limit used, 0–100; `null` draws an empty lane. */
  usedPct: number | null | undefined;
  /**
   * Even pace, 0–100. Only when it describes the same measurement, scope and
   * period as `usedPct`; otherwise leave it out and no line is drawn.
   */
  pacePct?: number | null;
  /**
   * Quota window the lane is about: the bar takes that window's colour, and
   * severity belongs on the number beside it.
   */
  window?: string;
  /** Colours a lane that has no window. Print the words beside it. */
  tone?: LaneTone;
  size?: 'sm' | 'md';
  /** The limit's name: "5-hour limit". */
  label: string;
  /** The rest of the sentence: "95% used, even pace 78%, full in 12 minutes". */
  valueText: string;
  className?: string;
}

function clampPct(pct: number | null | undefined): number | null {
  return pct == null || !Number.isFinite(pct)
    ? null
    : Math.min(100, Math.max(0, pct));
}

/** The drawing alone, for places that already say the value in words. */
function LaneMarks({
  used,
  pace,
}: {
  used: number | null;
  pace: number | null;
}) {
  return (
    <span className="lane-track">
      {used !== null && used > 0 ? (
        // Any use at all stays visible: at least 1% of the lane.
        <span
          className="lane-used"
          style={{ width: `${Math.max(used, 1)}%` }}
        />
      ) : null}
      {pace !== null ? (
        <span
          className="lane-pace"
          data-pace-pct={pace}
          data-slot="pace-marker"
          style={{ left: `${pace}%` }}
        />
      ) : null}
    </span>
  );
}

/**
 * One limit, drawn the same everywhere: left bracket 0%, right bracket 100%,
 * the bar is what is used and the bright upright is even pace. Read as one
 * value, e.g. "5-hour limit, 95% used, even pace 78%, full in 12 minutes".
 */
export function Lane({
  usedPct,
  pacePct,
  window,
  tone = 'neutral',
  size = 'md',
  label,
  valueText,
  className,
}: LaneProps) {
  const used = clampPct(usedPct);
  const shared = {
    className: cx('lane w-full', className),
    'data-size': size,
    'data-tone': tone,
    ...(window === undefined
      ? {}
      : {
          'data-window': window,
          style: { '--lane-fill': windowColor(window) } as CSSProperties,
        }),
  };
  const marks = <LaneMarks used={used} pace={clampPct(pacePct)} />;
  // A meter must have a value; without a reading the lane is a named picture.
  return used === null ? (
    <span {...shared} role="img" aria-label={`${label}, ${valueText}`}>
      {marks}
    </span>
  ) : (
    <span
      {...shared}
      role="meter"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={used}
      aria-valuetext={valueText}
    >
      {marks}
    </span>
  );
}

/** The visible legend: once per section that draws lanes with a pace line. */
export function LaneKey({
  className,
  'data-testid': testId,
}: {
  className?: string;
  'data-testid'?: string;
}) {
  return (
    <span
      className={cx(
        'inline-flex flex-wrap items-center gap-x-4 gap-y-1 whitespace-nowrap text-caption text-text-faint',
        className,
      )}
      data-testid={testId}
      title="Even pace: where use would be if it were spread evenly over the window"
    >
      <span className="inline-flex items-center gap-1.5">
        <span aria-hidden="true" className="relative inline-block h-1 w-5">
          <span className="lane-used w-full" />
        </span>
        Used
      </span>
      <span className="inline-flex items-center gap-1.5">
        <span
          aria-hidden="true"
          className="relative inline-block h-1 w-5 bg-progress-track"
        >
          <span className="lane-pace left-1/2" />
        </span>
        Even pace
      </span>
    </span>
  );
}
