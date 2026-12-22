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
  new_request: 'The client sent a new message, so renewals stopped.',
  user_turn_detected:
    'The session is waiting for a person, so it is not renewed.',
  ambiguous_turn:
    'It was unclear whether the session would continue, so it is not renewed.',
  retention_recorded:
    'The cache retention was recorded. No renewal was needed.',
  renewal_not_beneficial:
    'Another renewal was not expected to save money, so renewals stopped.',
  session_identity_changed:
    'The session changed its identity, so renewals stopped.',
  snapshot_too_large:
    'The request is too large to keep a copy of, so it is not renewed.',
  cached_prefix_too_small:
    'Too little of the prompt is cached to be worth renewing.',
  zero_token_renewal_unsupported:
    'This model cannot be renewed without generating output.',
  completed_not_renewable: 'The finished response cannot be renewed.',
};

/** Why the session is in its state, in words; the server text as a fallback. */
export function sessionReason(
  session: Pick<CacheKeepaliveRow, 'cancel_reason' | 'reason'>,
): string {
  return session.cancel_reason
    ? CANCEL_REASON[session.cancel_reason]
    : session.reason;
}

export function sessionStateDisplay(state: SessionState) {
  return SESSION_STATE_DISPLAY[state];
}
