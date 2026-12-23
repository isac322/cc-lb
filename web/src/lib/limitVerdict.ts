import type { SubscriptionQuotaDataState } from './api';
import { ago, duration, momentLabel } from './numbers';
import { QUOTA_PACE_WARN_GAP } from './quotaSeverity';

export type VerdictKind =
  | 'no_reading'
  | 'not_reported'
  | 'stale'
  | 'not_started'
  | 'waiting'
  | 'full'
  | 'no_forecast'
  | 'filling_fast'
  | 'too_early'
  | 'no_use'
  | 'projected'
  | 'lasts';

export type VerdictTone = 'neutral' | 'warn' | 'bad';

export interface LimitVerdict {
  kind: VerdictKind;
  tone: VerdictTone;
  title: string;
  /** Supporting words beside the title; empty when the title says it all. */
  caption: string;
  /** Even pace (0-100) at the moment of the reading, when it is comparable. */
  pacePct: number | null;
  /** Estimated moment of 100 %, only for `projected`. */
  fullAtUnixSecs: number | null;
  /** For a sentence, e.g. "full in 2h 46m"; the time never breaks off. */
  fullWords: string | null;
  /** How long it stops requests once full; Infinity without a known reset. */
  blockedSecs: number;
  /** Full, projected full before reset, or filling fast. */
  nearLimit: boolean;
}

export interface LimitReading {
  state: SubscriptionQuotaDataState;
  usedPct: number | null;
  observedAt: number | null;
  resetsAt: number | null;
  /** Length of the window in seconds; null when the provider never says. */
  durationSecs: number | null;
  /** False when use is not counted up from the start of the window. */
  cumulative?: boolean;
}

export interface LimitHistoryPoint {
  /** Unix seconds. */
  at: number;
  /** Null breaks the line: a gap, or a withdrawn reading. */
  usedPct: number | null;
}

export interface LimitReadingHistory {
  /** In time order. */
  points: readonly LimitHistoryPoint[];
  resets: readonly number[];
}

export interface VerdictOptions {
  nowUnixSecs: number;
  history?: LimitReadingHistory | undefined;
  /** Writes the reset time in the operator's locale and timezone. */
  formatMoment?: ((unixSecs: number) => string) | undefined;
}

export const VERDICT_COLUMN_LABEL = 'At this pace';
export const VERDICT_HELP =
  "Estimate from this window's average and recent use. Even pace is where use would be if spread evenly over the window.";

const MIN_ELAPSED_FRACTION = 0.05;
const RECENT_FRACTION = 0.1;
const FILLING_FAST_PCT = 50;
const BAD_USED_PCT = 90;
/** Provider rounding can lower a reading slightly; a larger drop is a reset. */
const DROP_TOLERANCE_PCT = 0.5;

/**
 * Percent per second over the latest tenth of the window, from one unbroken
 * run of readings inside the current window that spans that tenth; else null.
 */
function recentRate(
  usedPct: number,
  observedAt: number,
  startedAt: number,
  durationSecs: number,
  history: LimitReadingHistory | undefined,
): number | null {
  if (!history) return null;
  const from = observedAt - durationSecs * RECENT_FRACTION;
  if (from < startedAt) return null;
  let next = usedPct;
  for (let i = history.points.length - 1; i >= 0; i -= 1) {
    const point = history.points[i];
    if (!point || point.at > observedAt) continue;
    if (
      point.usedPct == null ||
      point.at < startedAt ||
      point.usedPct > next + DROP_TOLERANCE_PCT ||
      history.resets.some((reset) => reset > point.at && reset <= observedAt)
    ) {
      return null;
    }
    if (point.at <= from) {
      return Math.max(0, usedPct - point.usedPct) / (observedAt - point.at);
    }
    next = point.usedPct;
  }
  return null;
}

/** What one limit will do at the current pace, in words. */
export function limitVerdict(
  reading: LimitReading,
  { nowUnixSecs, history, formatMoment }: VerdictOptions,
): LimitVerdict {
  const { state, usedPct, observedAt, resetsAt, durationSecs } = reading;
  const say = (
    kind: VerdictKind,
    title: string,
    rest: Partial<LimitVerdict> = {},
  ): LimitVerdict => ({
    kind,
    title,
    tone: 'neutral',
    caption: '',
    pacePct: null,
    fullAtUnixSecs: null,
    fullWords: null,
    blockedSecs: 0,
    nearLimit: false,
    ...rest,
  });

  if (state === 'absent') {
    return say('not_reported', 'Not reported', {
      caption: 'Not estimated from the other limits',
    });
  }
  if (
    state === 'unobserved' ||
    usedPct == null ||
    !Number.isFinite(usedPct) ||
    observedAt == null
  ) {
    return say('no_reading', 'No reading');
  }
  const lastRead = `Last read ${ago(Math.max(0, nowUnixSecs - observedAt))}`;
  if (state === 'stale') return say('stale', lastRead);

  const startedAt =
    resetsAt != null && durationSecs != null ? resetsAt - durationSecs : null;
  if (
    usedPct <= 0 &&
    durationSecs != null &&
    (startedAt == null || startedAt > observedAt)
  ) {
    return say('not_started', 'Not started', {
      caption: 'Opens with the first request or a warm-up',
    });
  }
  if (resetsAt != null && resetsAt <= nowUnixSecs) {
    return say('waiting', 'Waiting for a new reading');
  }

  const cumulative = reading.cumulative !== false;
  const elapsed =
    startedAt != null && cumulative
      ? Math.max(0, observedAt - startedAt)
      : null;
  const pacePct =
    elapsed != null && durationSecs != null
      ? Math.min(100, (elapsed / durationSecs) * 100)
      : null;

  if (usedPct >= 100) {
    const until =
      resetsAt == null
        ? null
        : (formatMoment?.(resetsAt) ?? momentLabel(resetsAt, nowUnixSecs));
    return say(
      'full',
      until === null ? 'Full, reset unknown' : `Full until ${until}`,
      {
        tone: 'bad',
        pacePct,
        nearLimit: true,
        fullWords:
          until === null
            ? 'full, reset unknown'
            : `full until\u00a0${until.replaceAll(' ', '\u00a0')}`,
        blockedSecs: resetsAt == null ? Infinity : resetsAt - nowUnixSecs,
      },
    );
  }

  if (
    resetsAt == null ||
    durationSecs == null ||
    startedAt == null ||
    elapsed == null ||
    pacePct == null
  ) {
    return say('no_forecast', 'No forecast', {
      caption: !cumulative
        ? 'Use is not counted from a window start'
        : resetsAt == null
          ? 'No reset time reported'
          : 'Window length not reported',
    });
  }

  if (elapsed < durationSecs * MIN_ELAPSED_FRACTION) {
    return usedPct >= FILLING_FAST_PCT
      ? say('filling_fast', 'Filling fast', {
          tone: 'warn',
          caption: 'The window has just opened',
          pacePct,
          nearLimit: true,
        })
      : say('too_early', 'Too early to tell', { pacePct });
  }

  if (usedPct <= 0) return say('no_use', 'No use recorded', { pacePct });

  const average = usedPct / elapsed;
  const recent = recentRate(
    usedPct,
    observedAt,
    startedAt,
    durationSecs,
    history,
  );
  const recentDecides = recent != null && recent > average;
  const fullAt =
    observedAt + (100 - usedPct) / (recentDecides ? recent : average);
  const gap = usedPct - pacePct;

  if (fullAt < resetsAt) {
    const passed = fullAt <= nowUnixSecs;
    const left = duration(fullAt - nowUnixSecs);
    return say('projected', passed ? lastRead : `Full in ${left}`, {
      caption: passed
        ? 'Estimated to be full by now'
        : `${duration(resetsAt - fullAt)} before it resets${recentDecides ? ', at the recent rate' : ''}`,
      tone:
        usedPct >= BAD_USED_PCT ||
        fullAt - observedAt < (resetsAt - observedAt) / 4
          ? 'bad'
          : recentDecides || gap >= QUOTA_PACE_WARN_GAP
            ? 'warn'
            : 'neutral',
      pacePct,
      fullAtUnixSecs: fullAt,
      blockedSecs: resetsAt - Math.max(fullAt, nowUnixSecs),
      fullWords: passed
        ? 'estimated to be full by now'
        : `full in\u00a0${left}`,
      nearLimit: true,
    });
  }

  return say('lasts', 'Lasts to reset', {
    caption:
      gap <= -QUOTA_PACE_WARN_GAP
        ? `${Math.round(-gap)} points below even pace`
        : 'Close to even pace',
    pacePct,
  });
}

export interface RankableLimit {
  usedPct: number | null;
  verdict: LimitVerdict;
}

// Confirmed full, projected early, incomplete readings, then the rest. A limit
// that the provider does not report, or that has not opened, constrains nothing.
const RANK: Record<VerdictKind, number> = {
  full: 0,
  projected: 1,
  filling_fast: 1,
  no_reading: 2,
  stale: 2,
  waiting: 2,
  no_forecast: 2,
  too_early: 3,
  no_use: 3,
  lasts: 3,
  not_started: 4,
  not_reported: 5,
};

const TONE_RANK: Record<VerdictTone, number> = { bad: 0, warn: 1, neutral: 2 };

/**
 * The limit that matters most first; null (no limit at all) last. A limit that
 * fills early ranks by what that costs before when it happens: a calm 5-hour
 * window must not hide a weekly one that stops the upstream for days.
 */
export function compareLimits(
  a: RankableLimit | null,
  b: RankableLimit | null,
): number {
  if (!a || !b) return Number(!a) - Number(!b);
  const rank = RANK[a.verdict.kind] - RANK[b.verdict.kind];
  if (rank !== 0) return rank;
  const usedA = a.usedPct ?? -1;
  const usedB = b.usedPct ?? -1;
  if (a.verdict.kind === 'full') {
    // The longest outage decides when requests go through again.
    const longA = a.verdict.blockedSecs;
    const longB = b.verdict.blockedSecs;
    if (longA !== longB) return longB > longA ? 1 : -1;
  } else if (RANK[a.verdict.kind] === 1) {
    const tone = TONE_RANK[a.verdict.tone] - TONE_RANK[b.verdict.tone];
    if (tone !== 0) return tone;
    const fullA = a.verdict.fullAtUnixSecs ?? Number.MAX_VALUE;
    const fullB = b.verdict.fullAtUnixSecs ?? Number.MAX_VALUE;
    if (fullA !== fullB) return fullA - fullB;
  } else if (RANK[a.verdict.kind] === 3) {
    const pressure =
      usedB - (b.verdict.pacePct ?? 0) - (usedA - (a.verdict.pacePct ?? 0));
    if (pressure !== 0) return pressure;
  }
  return usedB - usedA;
}

export function rankLimits<T extends RankableLimit>(limits: readonly T[]): T[] {
  return [...limits].sort(compareLimits);
}

export function closestLimit<T extends RankableLimit>(
  limits: readonly T[],
): T | null {
  return rankLimits(limits)[0] ?? null;
}

/** The limit that fills first, when that is before the one shown. */
function soonerLimit<T extends RankableLimit>(
  limits: readonly T[],
  shown: T | null,
): T | null {
  if (!shown || RANK[shown.verdict.kind] !== 1) return null;
  let first = shown;
  for (const limit of limits) {
    if (
      (limit.verdict.fullAtUnixSecs ?? Infinity) <
      (first.verdict.fullAtUnixSecs ?? Infinity)
    ) {
      first = limit;
    }
  }
  return first === shown ? null : first;
}

/**
 * The one other limit worth naming beside the one shown, with the words that
 * follow its name: one that stops requests for longer, else one that fills
 * sooner.
 */
export function secondLimit<T extends RankableLimit>(
  limits: readonly T[],
  shown: T | null,
): { limit: T; words: string } | null {
  if (!shown) return null;
  let longest = shown;
  for (const limit of limits) {
    if (limit.verdict.blockedSecs > longest.verdict.blockedSecs) {
      longest = limit;
    }
  }
  if (longest !== shown) {
    return { limit: longest, words: `also ${longest.verdict.fullWords}` };
  }
  const sooner = soonerLimit(limits, shown);
  return sooner && { limit: sooner, words: sooner.verdict.fullWords ?? '' };
}
