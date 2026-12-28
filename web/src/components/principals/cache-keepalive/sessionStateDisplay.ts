import type { CacheKeepaliveRow } from '../../../lib/cacheKeepaliveApi';

type SessionState = CacheKeepaliveRow['state'];
export type StateTone = 'live' | 'ok' | 'neutral' | 'danger';

// Describe the client-visible lifecycle rather than the scheduler's internal state.
const SESSION_STATE_DISPLAY: Record<
  SessionState,
  { label: string; tone: StateTone }
> = {
  scheduled: { label: 'Warm', tone: 'live' },
  renewed: { label: 'Warm', tone: 'live' },
  in_request: { label: 'In use', tone: 'neutral' },
  cancelled: { label: 'Returned', tone: 'ok' },
  capped: { label: 'At limit', tone: 'neutral' },
  expired: { label: 'Expired', tone: 'neutral' },
  failed: { label: 'Failed', tone: 'danger' },
  not_tracked: { label: 'Not tracked', tone: 'neutral' },
};

const CANCEL_REASON: Record<
  NonNullable<CacheKeepaliveRow['cancel_reason']>,
  string
> = {
  new_request: 'new message arrived',
  user_turn_detected: 'waiting for a person',
  ambiguous_turn: 'unclear whether it would continue',
  retention_recorded: 'not needed',
  renewal_not_beneficial: 'would not pay off',
  session_identity_changed: 'session changed identity',
  snapshot_too_large: 'request too large',
  cached_prefix_too_small: 'too little cached',
  zero_token_renewal_unsupported: 'model cannot be renewed',
  completed_not_renewable: 'response cannot be renewed',
};

/** Why the session is in its state, in words; the server text as a fallback. */
export function sessionReason(
  session: Pick<CacheKeepaliveRow, 'cancel_reason' | 'reason'>,
): string {
  return session.cancel_reason
    ? `Renewals stopped: ${CANCEL_REASON[session.cancel_reason]}`
    : session.reason;
}

export function sessionStateDisplay(state: SessionState) {
  return SESSION_STATE_DISPLAY[state];
}
