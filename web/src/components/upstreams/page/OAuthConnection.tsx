import { KeyRound, RefreshCw } from 'lucide-react';
import type { ReactNode } from 'react';
import { toast } from 'sonner';
import {
  ApiError,
  isPermissionDenied,
  type OrganizationMetadataInner,
  type UpstreamOAuthStatusResponse,
} from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import {
  type OAuthReconnectNudge,
  REFRESH_EXPIRING_SOON_SECS,
} from '../../../lib/oauthReconnect';
import { providerPlanLabel } from '../../../lib/providerPlan';
import {
  isMissingCredentialError,
  PROVIDER_LABELS,
  providerOf,
} from '../../../lib/providers';
import {
  type Upstream,
  useTriggerSubscriptionMetadataRefresh,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import { ValueRow } from '../../kit/ValueRow';
import { DetailSection } from '../../ui/DetailPane';
import { PermissionState } from '../../ui/PermissionState';
import { Button, cx, IconButton, Notice, Skeleton } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import { EndpointRow } from '../EndpointRow';
import { formatMinorUnits } from './money';
import { NoticeDetails } from './NoticeDetails';

type Tone = 'neutral' | 'warn' | 'bad';

const TONE_CLASS: Record<Tone, string | undefined> = {
  neutral: undefined,
  warn: 'text-warn-text',
  bad: 'text-danger-text',
};

/** The sign-in in words. The reconnect nudge owns what needs an operator. */
function signInStatus(
  entry: UpstreamOAuthStatusResponse | undefined,
  nudge: OAuthReconnectNudge | null,
  applyError: string | null,
  nowUnixSecs: number,
): { tone: Tone; label: string } {
  if (entry?.status === 'corrupted') {
    return { tone: 'bad', label: 'Reconnect required' };
  }
  if (nudge?.tone === 'danger') {
    return {
      tone: 'bad',
      label:
        nudge.reason === 'long_lived_expired' ||
        nudge.reason === 'refresh_token_expired' ||
        nudge.reason === 'access_token_expired'
          ? 'Sign-in expired'
          : 'Reconnect required',
    };
  }
  if (!entry || entry.status === 'wrong_kind') {
    return { tone: 'neutral', label: 'Unknown' };
  }
  if (!entry.has_credentials || entry.status === 'missing') {
    return { tone: 'neutral', label: 'Not connected' };
  }
  if (applyError) {
    return {
      tone: 'warn',
      label:
        entry.mode === 'long_lived_365d'
          ? 'Connected, last check failed'
          : 'Renewal failed, trying again',
    };
  }
  if (nudge) {
    return {
      tone: 'warn',
      label:
        nudge.reason === 'refresh_token_missing'
          ? 'Cannot renew itself'
          : 'Expires soon',
    };
  }
  if (
    entry.can_refresh &&
    entry.expires_at_unix_secs != null &&
    entry.expires_at_unix_secs <= nowUnixSecs
  ) {
    return { tone: 'neutral', label: 'Renewing' };
  }
  return { tone: 'neutral', label: 'Connected' };
}

const at = (unixSecs: number) => (
  <RelativeTime ts={new Date(unixSecs * 1000)} />
);

function SkeletonRows({ count }: { count: number }) {
  return Array.from({ length: count }, (_, index) => (
    <ValueRow
      key={index}
      label={<Skeleton as="span" className="inline-block h-4 w-24" />}
      value={<Skeleton as="span" className="inline-block h-4 w-40" />}
    />
  ));
}

interface Fact {
  tone: Tone;
  value: ReactNode;
  note?: string;
}

/** Whether the sign-in lasts, never at odds with the notice above the tabs. */
function renewalFact(
  entry: UpstreamOAuthStatusResponse,
  nudge: OAuthReconnectNudge | null,
  applyError: string | null,
): Fact | null {
  if (nudge?.tone === 'danger') {
    return { tone: 'bad', value: 'Stopped, sign in again' };
  }
  if (entry.mode === 'long_lived_365d') {
    return {
      tone: 'neutral',
      value: 'One-year token, no renewal',
      note: 'sign in again once a year',
    };
  }
  if (entry.mode !== 'refreshing') return null;
  if (nudge?.reason === 'refresh_token_missing') {
    return { tone: 'warn', value: 'Cannot renew itself' };
  }
  if (applyError && !nudge) {
    return { tone: 'warn', value: 'Failing, cc-lb keeps trying' };
  }
  return {
    tone: 'neutral',
    value: 'Renews itself',
    note:
      nudge?.reason === 'refresh_token_expiring'
        ? 'only until the refresh token expires'
        : 'sign in again about every 30 days',
  };
}

function accessFact(
  { expires_at_unix_secs: ends }: UpstreamOAuthStatusResponse,
  nudge: OAuthReconnectNudge | null,
  provider: string,
  nowUnixSecs: number,
): Fact {
  if (nudge?.reason === 'credentials_unreadable') {
    return { tone: 'bad', value: 'Cannot be read' };
  }
  if (nudge?.reason === 'long_lived_rejected') {
    return { tone: 'bad', value: `Rejected by ${provider}` };
  }
  if (ends == null) return { tone: 'neutral', value: 'No expiry reported' };
  const ended = ends <= nowUnixSecs;
  return {
    tone: ended && nudge?.tone === 'danger' ? 'bad' : 'neutral',
    value: (
      <>
        {ended ? 'Expired' : 'Expires'} {at(ends)}
      </>
    ),
  };
}

function refreshFact(
  entry: UpstreamOAuthStatusResponse,
  nudge: OAuthReconnectNudge | null,
  provider: string,
  nowUnixSecs: number,
): Fact {
  if (nudge?.reason === 'credentials_unreadable') {
    return { tone: 'bad', value: 'Cannot be read' };
  }
  if (nudge?.reason === 'renewal_rejected') {
    return { tone: 'bad', value: `Rejected by ${provider}` };
  }
  if (!entry.can_refresh) {
    return {
      tone: 'neutral',
      value: entry.refresh_token_present ? 'Saved, not used' : 'Not saved',
    };
  }
  if (!entry.refresh_token_present) return { tone: 'warn', value: 'Missing' };
  const ends = entry.refresh_token_expires_at_unix_secs;
  if (nudge?.reason === 'refresh_token_expired') {
    // The provider can end a token before the date it gave.
    return {
      tone: 'bad',
      value:
        ends != null && ends <= nowUnixSecs ? (
          <>Expired {at(ends)}</>
        ) : (
          'Expired'
        ),
    };
  }
  if (ends == null) return { tone: 'neutral', value: 'Saved' };
  return {
    tone:
      ends <= nowUnixSecs
        ? 'bad'
        : ends - nowUnixSecs < REFRESH_EXPIRING_SOON_SECS
          ? 'warn'
          : 'neutral',
    value: (
      <span data-testid="oauth-refresh-token-expiry">
        {ends <= nowUnixSecs ? 'Expired' : 'Expires'} {at(ends)}
      </span>
    ),
  };
}

function TokenRows({
  entry,
  nudge,
  applyError,
  provider,
  nowUnixSecs,
}: {
  entry: UpstreamOAuthStatusResponse;
  nudge: OAuthReconnectNudge | null;
  applyError: string | null;
  provider: string;
  nowUnixSecs: number;
}) {
  const access = accessFact(entry, nudge, provider, nowUnixSecs);
  const renewal = renewalFact(entry, nudge, applyError);
  const refresh = refreshFact(entry, nudge, provider, nowUnixSecs);
  const colored = ({ tone, value }: Fact) => (
    <span className={TONE_CLASS[tone]}>{value}</span>
  );
  return (
    <>
      <ValueRow label="Access token" value={colored(access)} />
      {renewal ? (
        <ValueRow
          data-testid="oauth-credential-mode"
          label="Renewal"
          value={colored(renewal)}
          note={renewal.note}
        />
      ) : null}
      <ValueRow label="Refresh token" value={colored(refresh)} />
    </>
  );
}

/** How a subscription signs in, and where its requests go. */
export function OAuthConnection({
  upstream,
  nudge,
  onConnect,
  endpointEditing,
  onEndpointEditingChange,
}: {
  upstream: Upstream;
  nudge: OAuthReconnectNudge | null;
  onConnect: () => void;
  endpointEditing: boolean;
  onEndpointEditingChange: (editing: boolean) => void;
}) {
  const can = useOrdinaryPermission();
  const mayReconnect = can('upstream_credentials:update');
  const statusQ = useUpstreamOAuthStatus(upstream.id);
  const entry = statusQ.data;
  const denied = isPermissionDenied(statusQ.error);
  const pending = entry === undefined && statusQ.isPending && !denied;
  const connected = entry?.has_credentials === true;
  const nowUnixSecs = Date.now() / 1000;
  const status = signInStatus(
    entry,
    nudge,
    upstream.status.last_apply_error,
    nowUnixSecs,
  );
  return (
    <DetailSection
      title="Connection"
      data-testid="provider-oauth-connection"
      action={
        // A notice above the tabs then holds the one button that fixes it.
        !mayReconnect ||
        nudge ||
        isMissingCredentialError(
          upstream.status.last_apply_error,
        ) ? undefined : pending ? (
          <Skeleton className="h-8 w-28" />
        ) : (
          <Button iconLeft={<KeyRound />} onClick={onConnect}>
            {/* An unread status must not pass for a missing sign-in. */}
            {entry && !connected ? 'Connect' : 'Reconnect'}
          </Button>
        )
      }
    >
      <div data-testid="oauth-status-card-body">
        {pending ? (
          <SkeletonRows count={4} />
        ) : denied ? (
          <PermissionState headingLevel={4} />
        ) : entry === undefined ? (
          <Notice
            tone="danger"
            title="Could not load the sign-in status"
            className="mb-3"
            action={
              <Button onClick={() => void statusQ.refetch()}>Retry</Button>
            }
          >
            <NoticeDetails code={statusQ.error?.message} />
          </Notice>
        ) : (
          <>
            <ValueRow
              label="Sign-in"
              value={
                <span
                  data-testid="oauth-current-status"
                  className={cx(TONE_CLASS[status.tone])}
                >
                  {status.label}
                </span>
              }
              note={
                statusQ.isError
                  ? 'last loaded status, could not refresh'
                  : undefined
              }
            />
            {connected ? (
              <TokenRows
                entry={entry}
                nudge={nudge}
                applyError={upstream.status.last_apply_error}
                provider={PROVIDER_LABELS[providerOf(upstream.kind)]}
                nowUnixSecs={nowUnixSecs}
              />
            ) : null}
          </>
        )}
        <EndpointRow
          upstream={upstream}
          kind="oauth"
          editing={endpointEditing}
          onEditingChange={onEndpointEditingChange}
        />
      </div>
    </DetailSection>
  );
}

function promoCredits(org: OrganizationMetadataInner): ReactNode {
  const amount = org.overage_credit_amount_minor_units;
  const granted = org.overage_credit_granted === true;
  if (
    !granted &&
    org.overage_credit_eligible !== true &&
    !(amount && amount > 0)
  ) {
    return null;
  }
  const state = granted
    ? 'Granted'
    : org.overage_credit_eligible
      ? 'Eligible, not claimed'
      : 'Available';
  if (amount == null) return state;
  const currency = org.overage_credit_currency ?? 'USD';
  const text =
    currency === 'USD'
      ? formatMinorUnits(amount)
      : `${(amount / 100).toFixed(2)} ${currency}`;
  return `${text}, ${state.toLowerCase()}`;
}

/** Who the subscription belongs to, as its provider reports it. */
export function AccountSection({
  upstream,
  onConnect,
}: {
  upstream: Upstream;
  onConnect: () => void;
}) {
  const can = useOrdinaryPermission();
  const provider = providerOf(upstream.kind);
  const metadataQ = useUpstreamSubscriptionMetadata(upstream.id);
  const refresh = useTriggerSubscriptionMetadataRefresh();
  const data = metadataQ.data;
  const denied =
    !can('upstreams:read_account') || isPermissionDenied(metadataQ.error);
  const pending = data === undefined && metadataQ.isPending && !denied;
  const role = data?.subscription_metadata;
  const org = data?.organization_metadata;
  const email = org?.account_email || data?.account_email;
  const name = org?.account_display_name || data?.account_name;
  const billing = org?.billing_type;
  const facts: [label: string, value: ReactNode][] = [
    ['Account', email],
    ['Account name', name],
    ['Organization', org?.organization_name],
    ['Team', provider === 'xai' ? data?.account_team_name : null],
    ['Workspace', provider === 'openai' ? data?.account_id : null],
    ['Google Cloud project', provider === 'gemini' ? data?.project_id : null],
    ['Plan', data ? providerPlanLabel(provider, data) : null],
    ['Role', role?.organization_role],
    ['Seat', role?.workspace_role],
    [
      'Billing',
      // "stripe_subscription" reads "Stripe subscription".
      billing
        ? `${billing.charAt(0).toUpperCase()}${billing.slice(1).replaceAll('_', ' ')}`
        : null,
    ],
    [
      'Subscribed',
      org?.subscription_created_at_unix_secs
        ? at(org.subscription_created_at_unix_secs)
        : null,
    ],
    [
      'Claude Code trial',
      org?.claude_code_trial_ends_at ? (
        <>Ends {at(org.claude_code_trial_ends_at)}</>
      ) : null,
    ],
    ['Promo credits', org ? promoCredits(org) : null],
  ];
  const shown = facts.filter(([, value]) => value != null && value !== '');
  return (
    <DetailSection
      title="Account"
      description="as reported by the provider"
      data-testid="upstream-metadata-strip"
      action={
        provider === 'anthropic' && can('upstreams:probe_stored') ? (
          <IconButton
            label="Refresh account details"
            disabled={refresh.isPending}
            onClick={() =>
              refresh.mutate(upstream.id, {
                onSuccess: () => toast.success('Account details refreshed'),
                onError: (error) => {
                  if (
                    error instanceof ApiError &&
                    error.status === 409 &&
                    error.code === 'stale_oauth_credential'
                  ) {
                    toast.error(
                      'Reconnect this upstream to refresh its account details.',
                      { action: { label: 'Reconnect', onClick: onConnect } },
                    );
                    return;
                  }
                  toast.error(
                    `Could not refresh account details: ${error.message}`,
                  );
                },
              })
            }
          >
            <RefreshCw
              strokeWidth={1.75}
              className={cx(
                refresh.isPending && 'animate-spin motion-reduce:animate-none',
              )}
            />
          </IconButton>
        ) : undefined
      }
    >
      {denied ? (
        <PermissionState headingLevel={4} />
      ) : pending ? (
        <div data-testid="upstream-metadata-loading">
          <SkeletonRows count={4} />
        </div>
      ) : data === undefined ? (
        <Notice
          tone="danger"
          title="Could not load account details"
          action={
            <Button onClick={() => void metadataQ.refetch()}>Retry</Button>
          }
        >
          <NoticeDetails code={metadataQ.error?.message} />
        </Notice>
      ) : shown.length > 0 ? (
        <div>
          {shown.map(([label, value]) => (
            <ValueRow key={label} label={label} value={value} />
          ))}
        </div>
      ) : (
        <p className="text-body text-text-muted">
          The provider has not reported account details yet.
        </p>
      )}
    </DetailSection>
  );
}
