import type {
  WarmupAttempt,
  WarmupAttemptStatus,
  WarmupLaneSummary,
} from '../../../../lib/queries';

export type Severity = 'ok' | 'warn' | 'danger' | 'neutral';

export const OUTCOME_SEVERITY: Record<WarmupAttemptStatus, Severity> = {
  success: 'ok',
  skipped: 'neutral',
  transient_failure: 'warn',
  permanent_failure: 'danger',
};

/** Text color for an explicit warm-up outcome; dots use `status-dot <severity>`. */
export const SEVERITY_TEXT_CLASS: Record<Severity, string> = {
  ok: 'text-traffic-success-text',
  warn: 'text-warn-text',
  danger: 'text-danger-text',
  neutral: 'text-text-muted',
};

/** Compact human duration: 12s, 5m, 5m 12s, 1h 47m, 3d 4h. */
export function formatDuration(secs: number | null | undefined): string {
  if (secs == null || !Number.isFinite(secs)) return '—';
  const n = Math.max(0, Math.floor(secs));
  if (n < 60) return `${n}s`;
  const m = Math.floor(n / 60);
  if (m < 60) {
    const s = n % 60;
    return s > 0 ? `${m}m ${s}s` : `${m}m`;
  }
  const h = Math.floor(m / 60);
  const mm = m % 60;
  if (h < 24) return mm > 0 ? `${h}h ${mm}m` : `${h}h`;
  const d = Math.floor(h / 24);
  const hh = h % 24;
  return hh > 0 ? `${d}d ${hh}h` : `${d}d`;
}

/** Did this run start a fresh limit window? */
export function formatFreshnessLine(attempt: WarmupAttempt): string {
  switch (attempt.status) {
    case 'success': {
      if (attempt.reason !== 'cycle_advanced') {
        return 'The limit window was already open, so nothing changed.';
      }
      const idle = attempt.idle_secs_since_prev_window;
      return idle != null && idle > 0
        ? `A new limit window opened after ${formatDuration(idle)} without use.`
        : 'A new limit window opened.';
    }
    case 'transient_failure':
    case 'permanent_failure':
      return 'The run failed, so no limit window was opened.';
    case 'skipped':
      return 'No request was sent.';
  }
}

/**
 * The failure a lane has not recovered from, or null. Newest first; a skipped
 * run neither settles nor extends it, a success does.
 */
export function laneFailureAttempt(
  lane: Pick<WarmupLaneSummary, 'recent_attempts' | 'last_attempt'>,
): WarmupAttempt | null {
  const decisive =
    (lane.recent_attempts ?? []).find(
      (attempt) => attempt.status !== 'skipped',
    ) ?? lane.last_attempt;
  return decisive?.status === 'permanent_failure' ||
    decisive?.status === 'transient_failure'
    ? decisive
    : null;
}
