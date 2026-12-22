// The one reconnect notice of a subscription, above its tabs. The reason is
// classified in lib/oauthReconnect; this only says it in words.

import type {
  OAuthReconnectNudge,
  OAuthReconnectReason,
} from '../../lib/oauthReconnect';
import { Button, Notice } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import { NoticeDetails } from './page/NoticeDetails';

const WORDS: Record<OAuthReconnectReason, { title: string; body: string }> = {
  credentials_unreadable: {
    title: 'The saved sign-in cannot be read',
    body: 'Sign in again to replace it.',
  },
  not_connected: {
    title: 'No account connected',
    body: 'Connect an account so requests can use this upstream.',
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
    body: 'Sign in again before then to avoid a gap.',
  },
  refresh_token_expiring: {
    title: 'The sign-in expires soon',
    body: 'Sign in again before then to avoid a gap.',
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
  details,
}: {
  nudge: OAuthReconnectNudge;
  /** Left out for roles that cannot sign in for this upstream. */
  onReconnect: (() => void) | undefined;
  pending?: boolean;
  /** The server's raw code for the problem. */
  details?: string | null;
}) {
  const { title, body } = WORDS[nudge.reason];
  const urgent = nudge.tone === 'danger';
  return (
    <Notice
      tone={urgent ? 'danger' : 'warning'}
      title={title}
      action={
        onReconnect ? (
          <Button
            variant={urgent ? 'primary' : undefined}
            loading={pending}
            onClick={onReconnect}
          >
            {nudge.actionLabel}
          </Button>
        ) : undefined
      }
    >
      {onReconnect
        ? body
        : `Ask someone who can edit upstreams to ${nudge.actionLabel === 'Connect' ? 'connect an account' : 'reconnect it'}.`}
      {nudge.expiresAt != null ? (
        <>
          {' '}
          Expiry: <RelativeTime ts={nudge.expiresAt * 1000} />.
        </>
      ) : null}
      <NoticeDetails code={details} />
    </Notice>
  );
}
