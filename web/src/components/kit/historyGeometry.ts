import { formatInTimezone } from '../../lib/timezone';

export interface PlotPoint {
  at: number;
  /** Null ends the line until the next reading. */
  value: number | null;
}

/** The reading in force at `at`: the latest one, or null inside a gap. */
export function pointAt<T extends { at: number }>(
  points: readonly T[],
  at: number,
): T | null {
  let low = 0;
  let high = points.length;
  while (low < high) {
    const middle = (low + high) >>> 1;
    if ((points[middle]?.at ?? Number.POSITIVE_INFINITY) <= at) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return points[low - 1] ?? null;
}

const round = (value: number) => Math.round(value * 100) / 100;

/**
 * Line through readings; null breaks it. A rise is drawn straight between
 * two readings and a drop straight down at the later one, so a reset never
 * looks like a decline. `hold` keeps each value until the next reading.
 * Readings that share half a pixel collapse to their extremes, so a week of
 * minutes stays a short path without losing a peak.
 */
export function linePath(
  points: readonly PlotPoint[],
  x: (at: number) => number,
  y: (value: number) => number,
  hold = false,
): string {
  let path = '';
  let previous: number | null = null;
  let bucket: {
    x: number;
    first: number;
    min: number;
    max: number;
    last: number;
  } | null = null;

  const flush = () => {
    if (!bucket) return;
    const { x: px, first, min, max, last } = bucket;
    const top = round(y(first));
    if (previous === null) path += `M${px} ${top}h.01`;
    else if (hold || first < previous) path += `H${px}V${top}`;
    else path += `L${px} ${top}`;
    let level = first;
    for (const value of [min, max, last]) {
      if (value !== level) path += `V${round(y(value))}`;
      level = value;
    }
    previous = last;
    bucket = null;
  };

  for (const point of points) {
    if (point.value === null) {
      flush();
      previous = null;
      continue;
    }
    const px = Math.round(x(point.at) * 2) / 2;
    if (bucket && bucket.x === px) {
      bucket.min = Math.min(bucket.min, point.value);
      bucket.max = Math.max(bucket.max, point.value);
      bucket.last = point.value;
      continue;
    }
    flush();
    bucket = {
      x: px,
      first: point.value,
      min: point.value,
      max: point.value,
      last: point.value,
    };
  }
  flush();
  return path;
}

/** The area between a `linePath` and `base`, one shape per unbroken run. */
export function areaPath(line: string, base: number): string {
  return line
    .split('M')
    .slice(1)
    .map((run) => {
      const from = Number.parseFloat(run);
      const across = [...run.matchAll(/[LH](-?[\d.]+)/g)].at(-1);
      return across === undefined
        ? ''
        : `M${run}L${across[1]} ${base}H${from}Z`;
    })
    .join('');
}

/** True when a stretch of at least `shortest` seconds before `end` is blank. */
export function hasGap(
  points: readonly PlotPoint[],
  end: number,
  shortest: number,
): boolean {
  let seen = false;
  return points.some((point, index) => {
    if (point.value !== null) {
      seen = true;
      return false;
    }
    return seen && (points[index + 1]?.at ?? end) - point.at >= shortest;
  });
}

const MINUTE = 60;
const HOUR = 3600;
const DAY = 86_400;
const TICK_STEPS = [
  5 * MINUTE,
  10 * MINUTE,
  15 * MINUTE,
  30 * MINUTE,
  HOUR,
  2 * HOUR,
  3 * HOUR,
  6 * HOUR,
  12 * HOUR,
  DAY,
  2 * DAY,
  3 * DAY,
  7 * DAY,
];

function utcOffset(unix: number, timeZone: string): number {
  const minute = Math.floor(unix / MINUTE) * MINUTE;
  return (
    Date.parse(`${formatInTimezone(minute * 1000, timeZone)}Z`) / 1000 - minute
  );
}

/** Round wall-clock instants in `timeZone`, at most `count` of them. */
export function timeTicks(
  start: number,
  end: number,
  count: number,
  timeZone: string,
): { ticks: number[]; step: number } {
  const step =
    TICK_STEPS.find((candidate) => (end - start) / candidate <= count) ??
    7 * DAY;
  const ticks: number[] = [];
  const offset = utcOffset(start, timeZone);
  let tick = Math.ceil((start + offset) / step) * step - offset;
  for (; tick <= end; tick += step) {
    // Keep labels on the hour when daylight saving changes inside the range.
    ticks.push(tick + offset - utcOffset(tick, timeZone));
  }
  return { ticks, step };
}

/** Smallest 1, 2 or 5 × 10ⁿ at or above `value`. */
export function niceCeiling(value: number): number {
  if (!(value > 0)) return 1;
  const power = 10 ** Math.floor(Math.log10(value));
  const factor = [1, 2, 5, 10].find((step) => step * power >= value) ?? 10;
  return factor * power;
}
