// Pure derivation for the coupon ("limit reset") nudge. Counts and
// recommendations come from provider eligibility and exact target-window
// observations. The page's existing quota snapshots supply reset times.
// Nothing here invents readings or consumes a grant.
//
// Thresholds are display hints, not provider policy: an expiry notice
// appears when ends_at is within 24h or on/before the next natural reset
// of a covered window.

import { useSyncExternalStore } from 'react';
import {
  type CouponQuotaWindow,
  isFableRebateGrant,
} from './couponPresentation';
import type { CedarEmberLimitResets, LimitResetGrant } from './limitResets';

/** Structural subset of the page's existing QuotaSnapshot. */
export type NudgeQuotaWindow = CouponQuotaWindow;

export type CouponNudgeKind = 'quiet' | 'expiry';

export interface CouponNudge {
  /** Owned grants that still count: started, unexpired, resets remaining. */
  activeGrants: LimitResetGrant[];
  /** Remaining resets across activeGrants. */
  activeCount: number;
  /** Remaining resets across grants actually usable right now. */
  usableCount: number;
  kind: CouponNudgeKind;
  label: string | null;
  detail: string | null;
  /** ISO ends_at of the soonest-expiring usable grant; null when unlimited. */
  earliestExpiry: string | null;
  /** ms epoch of the soonest usable-grant expiry inside the 24h or
   *  before-reset notice window. Null when no usable grant is at risk. */
  expiresSoonAt: number | null;
}

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const EXPIRY_NOTICE_MS = 24 * HOUR_MS;

function parseMs(iso: string): number | null {
  const ms = Date.parse(iso);
  return Number.isNaN(ms) ? null : ms;
}

/** Owned and still countable: started, not ended, resets left, valid dates.
 *  A null starts_at means the provider did not report one; the grant counts
 *  as started rather than being hidden. */
export function isActiveGrant(grant: LimitResetGrant, nowMs: number): boolean {
  if (grant.resets_left <= 0) return false;
  if (grant.starts_at != null) {
    const startsMs = parseMs(grant.starts_at);
    if (startsMs == null || startsMs > nowMs) return false;
  }
  if (grant.ends_at != null) {
    const endsMs = parseMs(grant.ends_at);
    if (endsMs == null || endsMs <= nowMs) return false;
  }
  // An 'expired' blocking reason is the server stating a past ends_at; other
  // blocking reasons leave the grant countable even though it is unusable.
  return !grant.blocking.includes('expired');
}

/** Actually consumable right now: eligible account, no pause/block/cooldown. */
function isUsableGrant(
  grant: LimitResetGrant,
  ember: CedarEmberLimitResets,
  nowMs: number,
): boolean {
  if (!ember.eligible || !grant.usable_now || grant.paused) return false;
  if (grant.blocking.length > 0) return false;
  if (ember.cooldown_until != null) {
    const cooldownMs = parseMs(ember.cooldown_until);
    // An unparseable cooldown fails closed rather than urging consumption.
    if (cooldownMs == null || cooldownMs > nowMs) return false;
  }
  return true;
}

/** "in ~4h" / "in ~35m" / "in ~3d" / "in under a minute". Exported so the
 *  action button can render the same compact expiry phrasing. */
export function formatWait(ms: number): string {
  if (ms < MINUTE_MS) return 'in under a minute';
  const mins = Math.round(ms / MINUTE_MS);
  if (mins < 60) return `in ~${mins}m`;
  const hours = Math.round(mins / 60);
  if (hours < 48) return `in ~${hours}h`;
  return `in ~${Math.round(hours / 24)}d`;
}

function grantCoveredWindowResetsMs(
  grant: LimitResetGrant,
  ember: CedarEmberLimitResets,
  byWindow: ReadonlyMap<string, NudgeQuotaWindow>,
  nowMs: number,
): number[] {
  const resets: number[] = [];
  if (grant.openai_credit?.reset_type === 'codex_rate_limits') {
    for (const mw of grant.openai_manual_redemption?.windows ?? []) {
      const w = byWindow.get(mw.window);
      if (w != null && w.state !== 'fresh') continue;
      const resetSecs =
        w?.state === 'fresh' && w.resets_at_unix_secs != null
          ? w.resets_at_unix_secs
          : mw.resets_at_unix_secs;
      if (resetSecs != null && Number.isFinite(resetSecs)) {
        const ms = resetSecs * 1000;
        if (ms > nowMs) resets.push(ms);
      }
    }
    return resets;
  }

  const weeklyFallbackMs =
    ember.weekly_resets_at == null ? null : parseMs(ember.weekly_resets_at);
  const windowNames = isFableRebateGrant(grant)
    ? new Set(['5h', '7d', '7d_fable', ...grant.clears])
    : new Set(grant.clears);
  for (const name of windowNames) {
    const w =
      byWindow.get(name) ??
      (name === '7d_overage_included' ? byWindow.get('7d_fable') : undefined);
    if (
      w?.state === 'fresh' &&
      w.resets_at_unix_secs != null &&
      Number.isFinite(w.resets_at_unix_secs)
    ) {
      const ms = w.resets_at_unix_secs * 1000;
      if (ms > nowMs) resets.push(ms);
    } else if (
      w?.state !== 'absent' &&
      name.startsWith('7d') &&
      weeklyFallbackMs != null &&
      weeklyFallbackMs > nowMs
    ) {
      resets.push(weeklyFallbackMs);
    }
  }
  return resets;
}

export function deriveCouponNudge(
  ember: CedarEmberLimitResets | undefined,
  windows: readonly NudgeQuotaWindow[],
  nowMs: number,
): CouponNudge {
  const activeGrants = (ember?.grants ?? []).filter((g) =>
    isActiveGrant(g, nowMs),
  );
  const usableGrants =
    ember == null
      ? []
      : activeGrants.filter((g) => isUsableGrant(g, ember, nowMs));
  const byWindow = new Map(windows.map((w) => [w.window, w]));
  let earliestExpiry: string | null = null;
  let earliestExpiryMs = Infinity;
  let soonestRiskMs = Infinity;
  let soonestRiskReason: '24h' | 'before_reset' | null = null;
  for (const g of usableGrants) {
    if (g.ends_at == null) continue;
    const ms = parseMs(g.ends_at);
    if (ms == null) continue;
    if (ms < earliestExpiryMs) {
      earliestExpiryMs = ms;
      earliestExpiry = g.ends_at;
    }
    const within24h = ms - nowMs <= EXPIRY_NOTICE_MS;
    const beforeReset =
      ember != null &&
      grantCoveredWindowResetsMs(g, ember, byWindow, nowMs).some(
        (resetMs) => ms <= resetMs,
      );
    if ((within24h || beforeReset) && ms < soonestRiskMs) {
      soonestRiskMs = ms;
      soonestRiskReason = within24h ? '24h' : 'before_reset';
    }
  }

  const expiresSoonAt = soonestRiskMs !== Infinity ? soonestRiskMs : null;
  const base = {
    activeGrants,
    activeCount: activeGrants.reduce((sum, g) => sum + g.resets_left, 0),
    usableCount: usableGrants.reduce((sum, g) => sum + g.resets_left, 0),
    earliestExpiry,
    expiresSoonAt,
  };
  if (usableGrants.length === 0) {
    return { ...base, kind: 'quiet', label: null, detail: null };
  }

  if (expiresSoonAt != null) {
    return {
      ...base,
      kind: 'expiry',
      label:
        soonestRiskReason === 'before_reset'
          ? 'Expires before reset'
          : 'Reset expiring soon',
      detail:
        soonestRiskReason === 'before_reset'
          ? `Coupon expires ${formatWait(expiresSoonAt - nowMs)} (before natural reset).`
          : `Earliest reset expires ${formatWait(expiresSoonAt - nowMs)}.`,
    };
  }

  return { ...base, kind: 'quiet', label: null, detail: null };
}

// ── Shared ticking clock ─────────────────────────────────────────────────────
// One interval for every nudge consumer so expiry boundaries and countdown
// text re-evaluate as time passes without each component owning a timer.

const NOW_TICK_MS = 1_000;
let nowSnapshot = Date.now();
let nowTimer: ReturnType<typeof setInterval> | null = null;
const nowListeners = new Set<() => void>();

function subscribeNow(listener: () => void): () => void {
  nowListeners.add(listener);
  if (nowTimer == null) {
    nowSnapshot = Date.now();
    nowTimer = setInterval(() => {
      nowSnapshot = Date.now();
      for (const l of nowListeners) l();
    }, NOW_TICK_MS);
  }
  return () => {
    nowListeners.delete(listener);
    if (nowListeners.size === 0 && nowTimer != null) {
      clearInterval(nowTimer);
      nowTimer = null;
    }
  };
}

/** Current time in ms, re-rendered every second while subscribed. */
export function useCouponNow(): number {
  return useSyncExternalStore(
    subscribeNow,
    () => nowSnapshot,
    () => nowSnapshot,
  );
}
