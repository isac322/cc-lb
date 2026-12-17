import { useEffect, useMemo, useState } from 'react';
import {
  isPermissionDenied,
  type OAuthReconnectProjection,
  type Upstream,
} from './api';
import { useOrdinaryPermission } from './authSession';
import { isOAuthUpstreamKind } from './providers';

export type OAuthReconnectReason =
  | 'credentials_unreadable'
  | 'not_connected'
  | 'long_lived_rejected'
  | 'long_lived_expired'
  | 'long_lived_expiring'
  | 'refresh_token_expired'
  | 'renewal_rejected'
  | 'refresh_token_expiring'
  | 'access_token_expired'
  | 'refresh_token_missing';

export interface OAuthReconnectNudge {
  reason: OAuthReconnectReason;
  tone: 'warn' | 'danger';
  label: string;
  description: string;
  actionLabel: 'Connect' | 'Reconnect';
  /** Relevant deadline (unix secs) when one is known; null when unknown. */
  expiresAt: number | null;
}

/** Terminal credential failures outrank quota and ordinary health danger. */
export function isTerminalOAuthReconnectReason(
  reason: OAuthReconnectReason,
): boolean {
  return (
    reason === 'refresh_token_expired' ||
    reason === 'renewal_rejected' ||
    reason === 'long_lived_rejected'
  );
}

// setTimeout converts its delay to a signed 32-bit integer.
const MAX_TIMEOUT_MS = 2_147_483_647;

// Refreshing credentials live on the refresh token's multi-week clock, so
// "soon" is days, not minutes — warn while the refresh token is inside this
// window. Once it lapses the connection can no longer renew itself, and the
// upstream must be reauthorized.
export const REFRESH_EXPIRING_SOON_SECS = 3 * 24 * 60 * 60;

// A long-lived 365-day grant has no refresh token to renew it, so the access
// token's own expiry IS the login deadline. Two weeks gives an operator room
// to schedule the yearly reauthorization without an outage.
export const LONG_LIVED_EXPIRING_SOON_SECS = 14 * 24 * 60 * 60;

// The refresh worker persists status_400 only for invalid_grant, status_401
// for unauthorized credentials, and refresh_token_expired for a known lapsed
// deadline. Other HTTP, network and local failures remain transient.

export function classifyOAuthReconnect(
  status: (OAuthReconnectProjection & { kind: string }) | undefined,
  lastApplyError: string | null | undefined,
  nowSecs: number,
): OAuthReconnectNudge | null {
  return classifyReconnect(status?.kind, status, lastApplyError, nowSecs);
}

function classifyReconnect(
  kind: string | undefined,
  status: OAuthReconnectProjection | undefined,
  lastApplyError: string | null | undefined,
  nowSecs: number,
  trackBoundary?: (time: number) => void,
): OAuthReconnectNudge | null {
  // No data yet (or query failed): never masquerade as either healthy or
  // broken — the caller distinguishes loading/error separately.
  if (!status) return null;
  // Non-OAuth upstreams are never queried, but stay honest if one arrives.
  if (status.status === 'wrong_kind') return null;
  const concise = kind !== 'anthropic_oauth';

  // Corrupted is checked before has_credentials so an undecryptable row can
  // never fall into the "not connected" branch below regardless of how the
  // backend reports has_credentials for it.
  if (status.status === 'corrupted') {
    return {
      reason: 'credentials_unreadable',
      tone: 'danger',
      label: concise ? 'Sign-in unavailable' : 'Stored credentials unreadable',
      description: concise
        ? 'The saved sign-in could not be read. Reconnect the account.'
        : 'The stored OAuth credentials could not be decrypted. Reconnect the account to restore requests.',
      actionLabel: 'Reconnect',
      expiresAt: null,
    };
  }

  if (status.status === 'missing' || !status.has_credentials) {
    return {
      reason: 'not_connected',
      tone: 'warn',
      label: concise ? 'Account not connected' : 'OAuth not connected',
      description: concise
        ? 'Connect an account to enable requests.'
        : 'No OAuth credentials are stored for this upstream. Connect an account to enable requests.',
      actionLabel: 'Connect',
      expiresAt: null,
    };
  }

  // A long-lived credential never refreshes: the refresh token is stored but
  // unusable, and no renewal ever runs. An authoritative authentication
  // failure still means the credential was rejected and must be reconnected.
  // Check it before access-token expiry so the actionable cause wins.
  if (!concise && status.mode === 'long_lived_365d') {
    if (lastApplyError === 'status_400' || lastApplyError === 'status_401') {
      return {
        reason: 'long_lived_rejected',
        tone: 'danger',
        label: 'Long-lived credential rejected',
        description:
          'The long-lived OAuth credential was rejected. Reconnect the account to restore requests.',
        actionLabel: 'Reconnect',
        expiresAt: null,
      };
    }

    // Ignore the refresh token entirely and drive the nudge off the access
    // token, which is the only real deadline.
    const accessExpiresAt = status.expires_at_unix_secs;
    // An unknown deadline gets no invented countdown.
    if (accessExpiresAt == null) return null;
    if (accessExpiresAt <= nowSecs) {
      return {
        reason: 'long_lived_expired',
        tone: 'danger',
        label: 'Long-lived token expired',
        description:
          'The 365-day OAuth access token has expired. It cannot be refreshed, so reconnect the account to restore requests.',
        actionLabel: 'Reconnect',
        expiresAt: accessExpiresAt,
      };
    }
    trackBoundary?.(accessExpiresAt);
    const warnAt = accessExpiresAt - LONG_LIVED_EXPIRING_SOON_SECS;
    if (warnAt <= nowSecs) {
      return {
        reason: 'long_lived_expiring',
        tone: 'warn',
        label: 'Long-lived token expiring soon',
        description:
          'The 365-day OAuth access token expires within 2 weeks and cannot be refreshed. Reconnect before the deadline to avoid interruption.',
        actionLabel: 'Reconnect',
        expiresAt: accessExpiresAt,
      };
    }
    trackBoundary?.(warnAt);
    return null;
  }

  const refreshExpiresAt = status.refresh_token_expires_at_unix_secs;
  if (
    lastApplyError === 'refresh_token_expired' ||
    (refreshExpiresAt != null && refreshExpiresAt <= nowSecs)
  ) {
    return {
      reason: 'refresh_token_expired',
      tone: 'danger',
      label: concise ? 'Sign-in expired' : 'Refresh token expired',
      description: concise
        ? 'The account sign-in has expired. Reconnect to restore requests.'
        : 'The OAuth refresh token has expired, so the connection can no longer renew itself. Reconnect the account to restore renewal.',
      actionLabel: 'Reconnect',
      expiresAt: concise ? null : refreshExpiresAt,
    };
  }

  // Expiry still takes precedence if an already rejected credential lapses.
  if (refreshExpiresAt != null) trackBoundary?.(refreshExpiresAt);
  if (lastApplyError === 'status_400' || lastApplyError === 'status_401') {
    return {
      reason: 'renewal_rejected',
      tone: 'danger',
      label: concise ? 'Sign-in rejected' : 'Token renewal failed',
      description: concise
        ? 'The provider rejected this account sign-in. Reconnect to restore requests.'
        : 'The latest token renewal attempt failed. Reconnect the account to restore automatic renewal.',
      actionLabel: 'Reconnect',
      expiresAt: null,
    };
  }

  if (
    refreshExpiresAt != null &&
    refreshExpiresAt - nowSecs <= REFRESH_EXPIRING_SOON_SECS
  ) {
    return {
      reason: 'refresh_token_expiring',
      tone: 'warn',
      label: concise ? 'Sign-in expires soon' : 'Refresh token expiring soon',
      description: concise
        ? 'Reconnect before the deadline to keep requests working.'
        : 'The OAuth refresh token expires within 3 days. Reconnect before the deadline to avoid interruption.',
      actionLabel: 'Reconnect',
      expiresAt: refreshExpiresAt,
    };
  }

  if (refreshExpiresAt != null)
    trackBoundary?.(refreshExpiresAt - REFRESH_EXPIRING_SOON_SECS);

  // Access-only provider imports intentionally cannot refresh. Their access
  // deadline still matters, but a missing refresh token is only a warning for
  // credentials that are expected to renew.
  if (!status.refresh_token_present || (concise && !status.can_refresh)) {
    const accessExpiresAt = status.expires_at_unix_secs;
    if (accessExpiresAt != null && accessExpiresAt <= nowSecs) {
      return {
        reason: 'access_token_expired',
        tone: 'danger',
        label: concise ? 'Sign-in expired' : 'Access token expired',
        description: concise
          ? 'The account sign-in has expired. Reconnect to restore requests.'
          : 'The OAuth access token has expired and no refresh token is stored to renew it. Reconnect the account to restore requests.',
        actionLabel: 'Reconnect',
        expiresAt: concise ? null : accessExpiresAt,
      };
    }
    if (accessExpiresAt != null) trackBoundary?.(accessExpiresAt);
    if (concise && !status.can_refresh) return null;
    return {
      reason: 'refresh_token_missing',
      tone: 'warn',
      label: concise ? 'Sign-in incomplete' : 'No refresh token',
      description: concise
        ? 'This sign-in cannot stay connected. Reconnect to keep requests working.'
        : 'The stored OAuth credentials have no refresh token, so the connection cannot renew itself. Reconnect the account before the access token expires.',
      actionLabel: 'Reconnect',
      expiresAt: accessExpiresAt,
    };
  }

  // Access-token expiry alone is not a reconnect signal while a refresh token
  // remains usable, and an unknown refresh expiry gets no countdown.
  return null;
}

export interface OAuthReconnectNudgesResult {
  nudges: ReadonlyMap<string, OAuthReconnectNudge>;
  isPending: boolean;
  isError: boolean;
}

/**
 * Derives reconnect nudges from the already-polled inventory. The local timer
 * wakes at the next possible classification change without issuing a request.
 */
export function useOAuthReconnectNudges(
  upstreams?: readonly Upstream[],
  error?: Error | null,
): OAuthReconnectNudgesResult {
  const can = useOrdinaryPermission();
  const canRead = can('upstreams:read') && can('upstreams:read_account');
  const denied = isPermissionDenied(error);
  const [lastWake, setLastWake] = useState(() => Date.now());
  const { nudges, nextAt } = useMemo(() => {
    const nudges = new Map<string, OAuthReconnectNudge>();
    let nextAt = Infinity;
    const nowSecs = Math.floor(Math.max(lastWake, Date.now()) / 1000);
    const trackBoundary = (time: number) => {
      if (time > nowSecs && time < nextAt) nextAt = time;
    };
    if (canRead && !denied && upstreams) {
      for (const { id, kind, oauth_reconnect, status } of upstreams) {
        if (!oauth_reconnect || !isOAuthUpstreamKind(kind)) continue;
        const nudge = classifyReconnect(
          kind,
          oauth_reconnect,
          status.last_apply_error,
          nowSecs,
          trackBoundary,
        );
        if (nudge) nudges.set(id, nudge);
      }
    }
    return { nudges, nextAt };
  }, [upstreams, canRead, denied, lastWake]);
  useEffect(() => {
    if (!Number.isFinite(nextAt)) return;
    const deadlineMs = nextAt * 1000;
    let timer: ReturnType<typeof setTimeout>;
    function schedule() {
      const remaining = Math.max(0, deadlineMs - Date.now());
      timer = setTimeout(
        () => {
          const now = Date.now();
          if (now < deadlineMs) schedule();
          else setLastWake(now);
        },
        Math.min(remaining, MAX_TIMEOUT_MS),
      );
    }
    schedule();
    return () => clearTimeout(timer);
  }, [nextAt]);

  return {
    nudges,
    isPending: upstreams === undefined && !error,
    isError: !!error && !denied,
  };
}
