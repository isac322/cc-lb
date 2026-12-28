/**
 * How a limit's used share reads on every page: amber once it is nearly full.
 * Never red, which means an upstream does not serve. Use ahead of even pace is
 * shown by the mark on the meter, not by the figure. Window identity (5h / 7d)
 * colors legends and series, never the number.
 */
export type QuotaSeverity = 'none' | 'ok' | 'warn';

/** Points off even pace that a forecast mentions. */
export const QUOTA_PACE_WARN_GAP = 10;

const NEARLY_FULL_PCT = 90;

/** `usedPct` is 0-100; no reading is not nearly full. */
export function isNearlyFull(usedPct: number | null): boolean {
  return usedPct !== null && usedPct >= NEARLY_FULL_PCT;
}

export function limitSeverity(usedPct: number | null): QuotaSeverity {
  if (usedPct === null || !Number.isFinite(usedPct)) return 'none';
  return isNearlyFull(usedPct) ? 'warn' : 'ok';
}

/**
 * The one display rule for a quota utilization figure (0-100): whole
 * percent everywhere, lists, cards and chart tooltips alike. A reading that
 * is not yet exhausted never rounds up to `100%`, and a non-zero reading
 * never rounds down to `0%`.
 */
export function formatQuotaPercent(pct: number | null | undefined): string {
  if (pct == null || !Number.isFinite(pct)) return '—';
  if (pct > 0 && pct < 1) return '<1%';
  if (pct >= 99 && pct < 100) return '99%';
  return `${Math.round(pct)}%`;
}

/** Text color for a quota percentage or label. Uses the AA-safe `*-text` tokens. */
export const QUOTA_SEVERITY_TEXT_CLASS: Record<QuotaSeverity, string> = {
  none: 'text-text-faint',
  ok: 'text-text',
  warn: 'text-warn-text',
};
