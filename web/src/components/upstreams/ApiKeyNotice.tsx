// The detail pane's one owner for a blocking API-key state: rejected, never
// checked, or last check failed. It sits in the pane `notices` where an OAuth
// upstream shows its reconnect notice, with the same shape (inline Notice,
// one secondary action). Access shows only the short badge for the same
// state and hands its matching action to this notice.

import { KeyRound } from 'lucide-react';
import type {
  ApiKeyAccess,
  ApiKeyProvider,
  RemediationCode,
} from '../../lib/api';
import { PROVIDER_LABELS } from '../../lib/providers';
import { Button, Notice } from '../ui/primitives';
import { apiKeyRemediationMessage } from './connect/apiKeyCopy';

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
 * Access shows Workspace and Usage data only then, and the usage card's
 * "Get reported usage" pointer targets that row.
 */
export function apiKeyUsable(access: ApiKeyAccess | null): boolean {
  return access?.verified === true && access.inference !== 'denied';
}

export function ApiKeyNotice({
  kind,
  provider,
  lastError,
  onReplace,
  onRecheck,
  rechecking,
  recheckError,
}: {
  kind: ApiKeyNoticeKind;
  /** Provider context from the API-key upstream kind; null keeps copy neutral. */
  provider: ApiKeyProvider | null;
  lastError: RemediationCode | null;
  onReplace?: () => void;
  onRecheck?: () => void;
  rechecking: boolean;
  /** Why the last check from this notice failed. */
  recheckError: string | null;
}) {
  const providerLabel = provider ? PROVIDER_LABELS[provider] : null;
  const failure = recheckError ? (
    <p role="alert" className="mt-1 text-danger-text">
      The check failed: {recheckError}
    </p>
  ) : null;
  const recheckButton = onRecheck ? (
    <Button loading={rechecking} onClick={onRecheck}>
      {rechecking ? 'Checking…' : 'Check again'}
    </Button>
  ) : undefined;
  const remediation = apiKeyRemediationMessage(lastError);
  const withLastError = (fix: string) =>
    remediation ? `${remediation} ${fix}` : fix;

  if (kind === 'rejected') {
    return (
      <Notice
        tone="danger"
        title={
          providerLabel
            ? `${providerLabel} rejected this key`
            : 'Your endpoint rejected this key'
        }
        action={
          onReplace ? (
            <Button
              variant="primary"
              iconLeft={<KeyRound />}
              onClick={onReplace}
            >
              Replace key
            </Button>
          ) : undefined
        }
      >
        <p className="break-words">
          {withLastError(
            onReplace
              ? 'Replace it to serve requests through this upstream again.'
              : 'Ask someone who can edit upstreams to replace it.',
          )}
        </p>
        {failure}
      </Notice>
    );
  }
  if (kind === 'never_checked') {
    return (
      <Notice
        tone="warning"
        title="This key was never checked"
        action={recheckButton}
      >
        <p>
          {onRecheck
            ? `Check it to see what it can do at ${providerLabel ?? 'your endpoint'}.`
            : 'Ask someone who can edit upstreams to check it.'}
        </p>
        {failure}
      </Notice>
    );
  }
  return (
    <Notice
      tone="warning"
      title="The last key check failed"
      action={recheckButton}
    >
      <p className="break-words">
        {withLastError(
          onRecheck
            ? 'Check again to confirm that the key works.'
            : 'Ask someone who can edit upstreams to check it again.',
        )}
      </p>
      {failure}
    </Notice>
  );
}
