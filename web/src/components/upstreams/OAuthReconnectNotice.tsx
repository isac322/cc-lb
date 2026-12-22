// The one reconnect notice of a subscription, above its tabs. The reason is
// classified in lib/oauthReconnect; this only says it in words.

import type {
  OAuthReconnectNudge,
  OAuthReconnectReason,
} from '../../lib/oauthReconnect';
import { Button, Notice } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';

const WORDS: Record<OAuthReconnectReason, { title: string; body: string }> = {
  credentials_unreadable: {
    title: 'The saved sign-in cannot be read',
    body: 'Not serving. Sign in again to replace it.',
  },
  not_connected: {
    title: 'No account connected',
    body: 'Not serving. Connect an account so requests can use this upstream.',
  },
  long_lived_rejected: {
    title: 'The provider rejected the saved sign-in',
    body: 'Sign in again so requests can use this upstream.',
  },
  renewal_rejected: {
    title: 'The provider rejected the saved sign-in',
    body: 'cc-lb can no longer renew it. Sign in again to serve requests from this upstream.',
  },
  long_lived_expired: {
    title: 'The sign-in expired',
    body: 'A one-year sign-in cannot renew itself. Sign in again to serve requests.',
  },
  refresh_token_expired: {
    title: 'The sign-in expired',
    body: 'cc-lb can no longer renew it. Sign in again to serve requests from this upstream.',
  },
  access_token_expired: {
    title: 'The sign-in expired',
    body: 'Sign in again to serve requests.',
  },
  long_lived_expiring: {
    title: 'The sign-in expires soon',
    body: 'Still serving. Sign in again before then to avoid a gap.',
  },
  refresh_token_expiring: {
    title: 'The sign-in expires soon',
    body: 'Still serving. Sign in again before then to avoid a gap.',
  },
  refresh_token_missing: {
    title: 'This sign-in cannot renew itself',
    body: 'It stops working when it expires. Sign in again to fix that.',
  },
};

export function OAuthReconnectNotice({
  nudge,
  onReconnect,
  pending,
}: {
  nudge: OAuthReconnectNudge;
  onReconnect: () => void;
  pending?: boolean;
}) {
  const { title, body } = WORDS[nudge.reason];
  return (
    <Notice
      tone={nudge.tone === 'danger' ? 'danger' : 'warning'}
      title={title}
      action={
        <Button loading={pending} onClick={onReconnect}>
          {nudge.actionLabel}
        </Button>
      }
    >
      {body}
      {nudge.expiresAt != null ? (
        <>
          {' '}
          Expiry: <RelativeTime ts={nudge.expiresAt * 1000} />.
        </>
      ) : null}
    </Notice>
  );
}
