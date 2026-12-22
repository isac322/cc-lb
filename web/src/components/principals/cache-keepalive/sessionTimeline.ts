import type {
  CacheKeepaliveDetail,
  CacheKeepaliveGap,
  CacheKeepaliveTurn,
} from '../../../lib/cacheKeepaliveApi';
import { fmtUsdSigned } from './money';

export function compactTokens(tokens: number): string {
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(2)}M`;
  if (tokens >= 1_000) return `${(tokens / 1_000).toFixed(1)}k`;
  return `${tokens}`;
}

export function deltaLabel(seconds: number): string {
  const clamped = Math.max(0, Math.round(seconds));
  if (clamped === 0) return '0s';
  const hours = Math.floor(clamped / 3600);
  const minutes = Math.floor((clamped % 3600) / 60);
  const secs = clamped % 60;
  if (hours > 0) {
    return minutes > 0 ? `${hours}h ${minutes}m` : `${hours}h`;
  }
  if (minutes === 0) return `${secs}s`;
  if (secs === 0) return `${minutes}m`;
  return `${minutes}m ${String(secs).padStart(2, '0')}s`;
}

export function plusDeltaLabel(seconds: number): string {
  return `+${deltaLabel(seconds)}`;
}

export function railTime(
  ms: number,
  timeZone: string,
  previousMs?: number,
): string {
  const formatter = new Intl.DateTimeFormat('en-GB', {
    timeZone,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hourCycle: 'h23',
  });
  const values = (at: number) =>
    Object.fromEntries(
      formatter
        .formatToParts(new Date(at))
        .map((part) => [part.type, part.value]),
    );
  const parts = values(ms);
  const day = (parts: Record<string, string>) =>
    `${parts.year}-${parts.month}-${parts.day}`;
  const needsDate =
    day(parts) !== day(values(Date.now())) ||
    (previousMs !== undefined && day(parts) !== day(values(previousMs)));
  return `${needsDate ? `${parts.month}-${parts.day} ` : ''}${parts.hour}:${parts.minute}:${parts.second}`;
}

export function shortThreadDisplay(id: string): string {
  const slashIdx = id.indexOf('/');
  const raw = slashIdx >= 0 ? id.slice(slashIdx + 1) : id;
  if (raw.length <= 28) return raw;
  return `${raw.slice(0, 15)}…${raw.slice(-12)}`;
}

export function fullTimestamp(ms: number, timeZone: string): string {
  return new Date(ms).toLocaleString('en-GB', {
    timeZone,
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hourCycle: 'h23',
    timeZoneName: 'short',
  });
}

export function followUpLabel(turn?: CacheKeepaliveTurn): string {
  if (!turn) return 'Unknown';
  if (turn.pending) return 'Waiting';
  if (turn.followed_up === true) return 'Seen';
  if (turn.followed_up === false) return 'None';
  return 'Unknown';
}

export function matchGapTurns(
  gaps: CacheKeepaliveGap[],
  turns: CacheKeepaliveTurn[],
  synthesized: boolean,
): Array<Array<CacheKeepaliveTurn | undefined>> {
  const available = [...turns].sort((a, b) => a.time_ms - b.time_ms);

  // Claim each turn at most once across the session. Reserve cycle ordinals
  // and exact timestamps before nearby pulses can consume their evidence.
  // Null-cycle turn ordinals span multiple gaps; only their timestamps identify
  // gap-local pulses, whose numbering restarts in each gap.
  const matched = gaps.map((gap) =>
    gap.pulses.map((pulse) => {
      const matchIndex = available.findIndex((turn) => {
        if (synthesized) return turn.time_ms === pulse.time_ms;
        if (turn.cycle_id !== gap.cycle_id) return false;
        return gap.cycle_id === null
          ? turn.time_ms === pulse.time_ms
          : turn.turn_number === pulse.pulse_number;
      });
      if (matchIndex >= 0) return available.splice(matchIndex, 1)[0];
      // The legacy rail is synthesized from this ordered turn list.
      return synthesized ? available.shift() : undefined;
    }),
  );

  return matched.map((gapTurns, gapIndex) =>
    gapTurns.map((turn, pulseIndex) => {
      if (turn) return turn;
      const gap = gaps[gapIndex];
      let nearestIndex = -1;
      let nearestDelta = 3001;
      available.forEach((candidate, candidateIndex) => {
        if (candidate.cycle_id !== gap.cycle_id) return;
        const delta = Math.abs(
          candidate.time_ms - gap.pulses[pulseIndex].time_ms,
        );
        if (delta <= 3000 && delta < nearestDelta) {
          nearestIndex = candidateIndex;
          nearestDelta = delta;
        }
      });
      return nearestIndex >= 0
        ? available.splice(nearestIndex, 1)[0]
        : undefined;
    }),
  );
}

export interface RailPoint {
  id: string;
  pct: number;
  kind:
    | 'start'
    | 'pulse'
    | 'end_hit'
    | 'end_not_needed'
    | 'end_waiting'
    | 'end_unknown'
    | 'end_miss';
  title: string;
  badgeText: string;
  absTime: string;
  sinceUserReq: string;
  sinceLastRenewal: string;
  timeMs: number;
  hit?: boolean;
  spent?: number | null;
  spendEstimated?: boolean;
  net?: number | null;
  followUp?: string;
  explanation?: string;
  naturalExpiry?: string;
}

export function buildRailPoints(
  gap: CacheKeepaliveGap,
  maxAttempts: number,
  timeZone: string,
  turns: Array<CacheKeepaliveTurn | undefined>,
  synthesized: boolean,
): RailPoint[] {
  const maxSec = Math.max(gap.total_duration_sec, 300);
  const points: RailPoint[] = [
    {
      id: 'start',
      pct: 0,
      kind: 'start',
      title: 'Session went idle',
      badgeText: `${compactTokens(gap.cached_tokens)} cached`,
      absTime: railTime(gap.pause_at_ms, timeZone),
      timeMs: gap.pause_at_ms,
      sinceUserReq: '0s',
      sinceLastRenewal: '—',
    },
  ];

  gap.pulses.forEach((pulse, idx) => {
    const prevPulse = idx > 0 ? gap.pulses[idx - 1] : null;
    const turn = turns[idx];
    const ratio = Math.min(1, Math.max(0, pulse.offset_sec / maxSec));
    const pct = 7 + ratio * 86;
    const sincePrevSec =
      pulse.since_prev_renewal_sec ??
      (prevPulse ? Math.max(0, pulse.offset_sec - prevPulse.offset_sec) : null);
    points.push({
      id: `pulse-${pulse.pulse_number}`,
      pct,
      kind: 'pulse',
      title: `Renewal #${turn?.turn_number ?? pulse.pulse_number}`,
      badgeText: pulse.hit ? 'Renewed' : 'Missed',
      absTime: fullTimestamp(pulse.time_ms, timeZone),
      timeMs: pulse.time_ms,
      hit: pulse.hit,
      spent: pulse.spent_usd,
      spendEstimated: synthesized,
      net: turn?.pnl ?? null,
      followUp:
        gap.ending_kind === 'followup_before_expiry'
          ? 'Not needed'
          : followUpLabel(turn),
      explanation:
        gap.ending_kind === 'followup_before_expiry'
          ? 'The next message came while the original cache was still warm, so the renewals were not needed.'
          : undefined,
      sinceUserReq: plusDeltaLabel(pulse.offset_sec),
      sinceLastRenewal:
        prevPulse && sincePrevSec !== null
          ? `${plusDeltaLabel(sincePrevSec)} (after #${prevPulse.pulse_number})`
          : 'First renewal',
    });
  });

  const lastPulse =
    gap.pulses.length > 0 ? gap.pulses[gap.pulses.length - 1] : null;
  const sinceLastSec =
    gap.since_last_renewal_sec ??
    (lastPulse
      ? Math.max(0, gap.total_duration_sec - lastPulse.offset_sec)
      : null);
  const sinceLastRenewalForEnd =
    lastPulse && sinceLastSec !== null
      ? `${plusDeltaLabel(sinceLastSec)} (after #${lastPulse.pulse_number})`
      : 'No renewals';

  if (gap.ending_kind === 'followup_hit') {
    points.push({
      id: 'end',
      pct: 100,
      kind: 'end_hit',
      title: 'Next message, read from cache',
      badgeText:
        gap.net_pnl_usd !== null && gap.net_pnl_usd > 0
          ? `${fmtUsdSigned(gap.net_pnl_usd)} saved`
          : fmtUsdSigned(gap.net_pnl_usd),
      absTime: railTime(gap.ending_at_ms, timeZone, gap.pause_at_ms),
      timeMs: gap.ending_at_ms,
      sinceUserReq: plusDeltaLabel(gap.total_duration_sec),
      sinceLastRenewal: sinceLastRenewalForEnd,
    });
  } else if (gap.ending_kind === 'followup_before_expiry') {
    points.push({
      id: 'end',
      pct: 100,
      kind: 'end_not_needed',
      title: 'Next message, renewals not needed',
      badgeText: fmtUsdSigned(gap.net_pnl_usd),
      absTime: railTime(gap.ending_at_ms, timeZone, gap.pause_at_ms),
      timeMs: gap.ending_at_ms,
      sinceUserReq: plusDeltaLabel(gap.total_duration_sec),
      sinceLastRenewal: sinceLastRenewalForEnd,
      explanation:
        'The next message came while the original cache was still warm, so the renewals were not needed.',
      naturalExpiry:
        gap.natural_expiry_ms !== null
          ? fullTimestamp(gap.natural_expiry_ms, timeZone)
          : undefined,
    });
  } else if (
    gap.ending_kind === 'scheduled_waiting' ||
    gap.ending_kind === 'followup_pending'
  ) {
    points.push({
      id: 'end',
      pct: 100,
      kind: 'end_waiting',
      title:
        gap.ending_kind === 'followup_pending'
          ? 'Waiting to confirm the next message'
          : 'Waiting for next message',
      badgeText: deltaLabel(gap.total_duration_sec),
      absTime: railTime(gap.ending_at_ms, timeZone, gap.pause_at_ms),
      timeMs: gap.ending_at_ms,
      sinceUserReq: plusDeltaLabel(gap.total_duration_sec),
      sinceLastRenewal: sinceLastRenewalForEnd,
    });
  } else if (gap.ending_kind === 'followup_unknown') {
    points.push({
      id: 'end',
      pct: 100,
      kind: 'end_unknown',
      title: 'Next message unknown',
      badgeText: fmtUsdSigned(gap.net_pnl_usd),
      absTime: railTime(gap.ending_at_ms, timeZone, gap.pause_at_ms),
      timeMs: gap.ending_at_ms,
      sinceUserReq: plusDeltaLabel(gap.total_duration_sec),
      sinceLastRenewal: sinceLastRenewalForEnd,
    });
  } else {
    const capTitle =
      gap.ending_kind === 'capped_no_followup'
        ? gap.pulses.length >= maxAttempts && maxAttempts > 0
          ? `No next message after ${gap.pulses.length} of ${maxAttempts} renewals`
          : 'No next message, renewal limit reached'
        : 'No next message, cache expired';
    points.push({
      id: 'end',
      pct: 100,
      kind: 'end_miss',
      title: capTitle,
      badgeText: fmtUsdSigned(gap.net_pnl_usd),
      absTime: railTime(gap.ending_at_ms, timeZone, gap.pause_at_ms),
      timeMs: gap.ending_at_ms,
      sinceUserReq: plusDeltaLabel(gap.total_duration_sec),
      sinceLastRenewal: sinceLastRenewalForEnd,
    });
  }

  return points;
}

function leadWindowSec(session: CacheKeepaliveDetail): number | null {
  if (session.ttl === '12h') return null;
  const ttlSec =
    session.ttl === '1h' ? 3600 : session.ttl === '30m' ? 30 * 60 : 300;
  const leadSec =
    session.ttl === '1h'
      ? (session.config_snapshot?.lead_1h ?? 300)
      : (session.config_snapshot?.lead_5m ?? 10);
  return Math.max(0, ttlSec - leadSec);
}

export function synthesizeGapsFromTurns(
  session: CacheKeepaliveDetail,
): CacheKeepaliveGap[] {
  const leadSec = leadWindowSec(session);
  if (leadSec === null) return [];
  if (session.turns.length === 0) {
    if (session.state === 'scheduled') {
      return [
        {
          cycle_id: null,
          pause_at_ms: session.last_message_at_ms,
          cached_tokens: session.renewal_tokens,
          pulses: [],
          ending_kind: 'scheduled_waiting',
          ending_at_ms: session.last_message_at_ms + leadSec * 1000,
          natural_expiry_ms: null,
          total_duration_sec: leadSec,
          since_last_renewal_sec: null,
          spent_usd: 0,
          avoided_usd: null,
          net_pnl_usd: null,
        },
      ];
    }
    return [];
  }

  const ordered = [...session.turns].sort((a, b) => a.time_ms - b.time_ms);
  const firstPulseMs = ordered[0].time_ms;
  const pauseAtMs = Math.max(0, firstPulseMs - leadSec * 1000);
  const pulses = ordered.map((turn, idx) => {
    const prev = idx > 0 ? ordered[idx - 1] : null;
    const offsetSec = Math.max(
      0,
      Math.round((turn.time_ms - pauseAtMs) / 1000),
    );
    const prevOffsetSec = prev
      ? Math.max(0, Math.round((prev.time_ms - pauseAtMs) / 1000))
      : null;
    return {
      pulse_number: idx + 1,
      time_ms: turn.time_ms,
      offset_sec: offsetSec,
      since_prev_renewal_sec:
        prevOffsetSec !== null ? Math.max(0, offsetSec - prevOffsetSec) : null,
      spent_usd:
        ordered.length > 0 ? session.total_spent / ordered.length : null,
      hit: turn.renewals > 0,
    };
  });
  const lastPulseMs = ordered[ordered.length - 1].time_ms;
  const anyFollowedUp = ordered.some((t) => t.followed_up === true);
  const anyUnknown = ordered.some(
    (t) => t.followed_up === null || t.evidence_status === 'unknown',
  );
  const anyPending = ordered.some((t) => t.pending);
  const endingAtMs = Math.max(session.last_message_at_ms, lastPulseMs);
  const totalDurationSec = Math.max(
    0,
    Math.round((endingAtMs - pauseAtMs) / 1000),
  );
  const sinceLastSec = Math.max(
    0,
    Math.round((endingAtMs - lastPulseMs) / 1000),
  );

  return [
    {
      cycle_id: null,
      pause_at_ms: pauseAtMs,
      cached_tokens: session.renewal_tokens,
      pulses,
      ending_kind: anyPending
        ? session.is_active
          ? 'scheduled_waiting'
          : 'followup_pending'
        : anyUnknown
          ? 'followup_unknown'
          : anyFollowedUp
            ? 'followup_hit'
            : session.state === 'capped'
              ? 'capped_no_followup'
              : 'ttl_expired_no_followup',
      ending_at_ms: endingAtMs,
      natural_expiry_ms: null,
      total_duration_sec: totalDurationSec,
      since_last_renewal_sec: sinceLastSec,
      spent_usd: session.total_spent,
      avoided_usd: session.total_avoided,
      net_pnl_usd: session.net_pnl,
    },
  ];
}
