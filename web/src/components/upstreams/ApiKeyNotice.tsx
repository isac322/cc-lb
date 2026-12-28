import type { ApiKeyAccess } from '../../lib/api';

export type ApiKeyNoticeKind = 'rejected' | 'never_checked' | 'check_failed';

/** First match wins: a rejection outranks an unverified snapshot. */
export function apiKeyNoticeOf(
  access: ApiKeyAccess | null,
): ApiKeyNoticeKind | null {
  if (!access) return null;
  if (access.inference === 'denied') return 'rejected';
  if (!access.verified && access.checked_at_unix_secs === null)
    return 'never_checked';
  if (!access.verified) return 'check_failed';
  return null;
}

/**
 * A key whose capabilities are worth listing: verified and not rejected.
 * Connection shows Workspace and Usage data only then, and the usage card's
 * "Get reported usage" pointer targets that row.
 */
export function apiKeyUsable(access: ApiKeyAccess | null): boolean {
  return access?.verified === true && access.inference !== 'denied';
}
