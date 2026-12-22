import { WINDOW_DURATION_SECS } from './colors';
import { formatWait, openAICouponExpiryRisk } from './couponNudge';
import {
  type CouponEffectRow,
  type CouponEffects,
  type CouponQuotaWindow,
  isFableRebateGrant,
} from './couponPresentation';
import type { LimitResetGrant } from './limitResets';

export type CouponAdviceKind =
  'scope' | 'nothing_to_restore' | 'wait' | 'save' | 'expiry' | 'unknown';

export interface CouponAdvice {
  kind: CouponAdviceKind;
  message: string;
}

export interface CouponAdviceInput {
  grant: LimitResetGrant;
  effects: CouponEffects;
  nowMs: number;
  /** Page reset times can be newer than the native OpenAI observation. */
  quotaWindows?: readonly CouponQuotaWindow[];
  /** Provider gates and unresolved operations always take precedence. */
  blocked?: boolean;
}

const WAIT_SECONDS = 3600;
const SAVE_PACE_MARGIN = 10;

function freshUsage(row: CouponEffectRow): number | null {
  const value = row.current.percentUsed;
  return row.current.state === 'fresh' &&
    value != null &&
    Number.isFinite(value) &&
    value >= 0
    ? value
    : null;
}

function durationSeconds(
  grant: LimitResetGrant,
  row: CouponEffectRow,
): number | null {
  const duration = grant.openai_credit
    ? grant.openai_manual_redemption?.windows.find(
        (window) => window.window === row.window,
      )?.duration_seconds
    : WINDOW_DURATION_SECS[row.window];
  return duration != null && Number.isFinite(duration) && duration > 0
    ? duration
    : null;
}

function resetSeconds(row: CouponEffectRow, nowSeconds: number): number | null {
  const reset = row.resetsAtUnixSecs;
  return reset != null && Number.isFinite(reset) && reset > nowSeconds
    ? reset
    : null;
}

/** Nonblocking guidance about this exact selected grant. This never chooses a
 * coupon, predicts exhaustion, or changes provider eligibility. */
export function deriveCouponAdvice({
  grant,
  effects,
  nowMs,
  quotaWindows,
  blocked = false,
}: CouponAdviceInput): CouponAdvice | null {
  if (blocked) return null;
  const expiresAtMs = grant.ends_at == null ? NaN : Date.parse(grant.ends_at);
  if (grant.openai_credit) {
    const risk = openAICouponExpiryRisk(grant, expiresAtMs, nowMs, (name) =>
      quotaWindows?.find((window) => window.window === name),
    );
    if (risk) {
      return {
        kind: 'expiry',
        message:
          risk === '24h'
            ? 'This limit reset expires within 24 hours.'
            : 'This limit reset expires before the limits it covers reset by themselves.',
      };
    }
  }
  const nowSeconds = nowMs / 1000;
  const rows = effects.rows;
  const restored = rows.filter((row) => row.effect === 'reset');
  const fableWeeklyRow =
    rows.find((row) => row.effect === 'fable_weekly') ?? null;
  const fableBucketRow = fableWeeklyRow
    ? (rows.find(
        (row) => row.window === '7d_fable' && row.effect === 'reset',
      ) ?? null)
    : null;
  const fableWeeklyUsed = fableWeeklyRow ? freshUsage(fableWeeklyRow) : null;
  const fableBucketUsed = fableBucketRow ? freshUsage(fableBucketRow) : null;
  const fableNoBucket = fableWeeklyRow != null && fableBucketRow == null;
  const fableZeroOnFullWeekly =
    fableWeeklyRow != null &&
    (fableWeeklyUsed ?? -1) >= 100 &&
    fableBucketUsed === 0;

  const unaddressed = rows.filter(
    (row) =>
      (row.window === '5h' || row.window === '7d') &&
      row.effect === 'unchanged' &&
      (freshUsage(row) ?? -1) >= 100,
  );
  if (unaddressed.length > 0) {
    return {
      kind: 'scope',
      message: `${unaddressed.map((row) => row.label).join(' and ')} is full, and this reset does not empty it. Requests may still be refused.`,
    };
  }
  if (fableZeroOnFullWeekly) {
    return {
      kind: 'scope',
      message:
        'The weekly limit is full, but none of it is Fable use, so this reset gives nothing back.',
    };
  }

  if (
    restored.length > 0 &&
    !fableNoBucket &&
    (fableWeeklyRow == null || fableWeeklyUsed != null) &&
    restored.every((row) => freshUsage(row) === 0)
  ) {
    return {
      kind: 'nothing_to_restore',
      message: 'Nothing is used right now, so this reset would change nothing.',
    };
  }

  const allUsageKnown =
    restored.every((row) => freshUsage(row) != null) &&
    (fableWeeklyRow == null || (fableWeeklyUsed != null && !fableNoBucket));
  const positive = restored.filter((row) => (freshUsage(row) ?? 0) > 0);
  const timingRows = [
    ...positive,
    ...(fableWeeklyRow != null && (fableBucketUsed ?? 0) > 0
      ? [fableWeeklyRow]
      : []),
  ];
  const expiry = expiresAtMs / 1000;
  const expiryKnown = Number.isFinite(expiry) && expiry > nowSeconds;
  // For Fable rebates, 7d_fable alone does not restore shared Weekly when 7d < 100%;
  // only non-Fable reset targets count as direct full limits here.
  const directRestored =
    isFableRebateGrant(grant) || fableWeeklyRow != null
      ? restored.filter((row) => row.window !== '7d_fable')
      : restored;
  const hasDirectFullTarget = directRestored.some(
    (row) => (freshUsage(row) ?? -1) >= 100,
  );
  const fableUnblocksWeekly =
    fableWeeklyRow != null &&
    (fableWeeklyUsed ?? -1) >= 100 &&
    (fableBucketUsed ?? 0) > 0;
  const hasFullTarget = hasDirectFullTarget || fableUnblocksWeekly;
  const resetTimes = timingRows.map((row) => resetSeconds(row, nowSeconds));
  const allResetsKnown = resetTimes.every((reset) => reset != null);
  const lastsBeyondResets =
    expiryKnown &&
    allResetsKnown &&
    resetTimes.every((reset) => reset != null && expiry > reset);
  const completeBenefit = allUsageKnown && positive.length > 0;

  if (
    completeBenefit &&
    lastsBeyondResets &&
    resetTimes.every(
      (reset) => reset != null && reset - nowSeconds <= WAIT_SECONDS,
    )
  ) {
    const waitUntil = resetTimes.reduce<number>(
      (latest, reset) => Math.max(latest, reset ?? nowSeconds),
      nowSeconds,
    );
    return {
      kind: 'wait',
      message: `These limits reset by themselves ${formatWait((waitUntil - nowSeconds) * 1000)}. If you can wait, keep this one.`,
    };
  }

  if (
    completeBenefit &&
    !hasFullTarget &&
    lastsBeyondResets &&
    timingRows.every((row) => {
      const used = freshUsage(row);
      const reset = resetSeconds(row, nowSeconds);
      const duration = durationSeconds(grant, row);
      if (used == null || reset == null || duration == null) return false;
      const elapsed = duration - (reset - nowSeconds);
      if (elapsed <= 0 || elapsed >= duration) return false;
      const pace = (elapsed / duration) * 100;
      return pace - used >= SAVE_PACE_MARGIN;
    })
  ) {
    return {
      kind: 'save',
      message:
        'Use is well below even pace, and this limit reset stays valid after the limits reset by themselves.',
    };
  }

  const expiryBeforeReset =
    !grant.openai_credit &&
    expiryKnown &&
    rows.some((row) => {
      if (row.effect === 'unchanged') return false;
      const reset = resetSeconds(row, nowSeconds);
      return reset != null && expiry <= reset;
    });
  if (expiryBeforeReset) {
    return {
      kind: 'expiry',
      message:
        'This limit reset expires before one of its limits resets by itself. Use it before then, or it is lost.',
    };
  }

  if (
    rows.length === 0 ||
    !allUsageKnown ||
    !expiryKnown ||
    (timingRows.length > 0 &&
      (!allResetsKnown ||
        timingRows.some((row) => durationSeconds(grant, row) == null)))
  ) {
    const stale = rows.some(
      (row) => row.effect !== 'unchanged' && row.current.state === 'stale',
    );
    return {
      kind: 'unknown',
      message: stale
        ? 'The last reading is old. Check the current use before you decide.'
        : !expiryKnown
          ? 'The provider does not say when this limit reset expires, so cc-lb cannot say whether waiting is safe.'
          : 'Current use or reset times are missing, so cc-lb cannot say whether this is a good moment.',
    };
  }
  return null;
}
