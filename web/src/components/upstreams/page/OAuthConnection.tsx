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
import type { OAuthReconnectNudge } from '../../../lib/oauthReconnect';
import { providerPlanLabel } from '../../../lib/providerPlan';
import { PROVIDER_LABELS, providerOf } from '../../../lib/providers';
import {
  type Upstream,
  useTriggerSubscriptionMetadataRefresh,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import { DetailFacts, DetailSection } from '../../ui/DetailPane';
import { PermissionState } from '../../ui/PermissionState';
import { Button, cx, IconButton, Notice, Skeleton } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import {
  CONNECTION_ANCHOR,
  ConnectionBadge,
  ConnectionProblem,
  useConnectionFault,
} from '../ConnectionFault';
import { ConsoleLink } from '../connect/parts';
import { EndpointRow } from '../EndpointRow';
import { Fact } from '../Fact';
import { formatMinorUnits } from './money';
import { NoticeDetails } from './NoticeDetails';

/** The sign-in in words while nothing is wrong with it. */
function signInStatus(
  entry: UpstreamOAuthStatusResponse,
  nowUnixSecs: number,
): { tone: 'ok' | 'neutral'; label: string } {
  if (entry.status === 'corrupted') {
    return { tone: 'neutral', label: 'Sign-in unreadable' };
  }
  if (entry.status === 'wrong_kind') {
    return { tone: 'neutral', label: 'Unknown' };
  }
  if (!entry.has_credentials || entry.status === 'missing') {
    return { tone: 'neutral', label: 'Not connected' };
  }
  const accessEnded =
    entry.expires_at_unix_secs != null &&
    entry.expires_at_unix_secs <= nowUnixSecs;
  if (accessEnded) {
    return {
      tone: 'neutral',
      label: entry.can_refresh ? 'Renewing' : 'Sign-in expired',
    };
  }
  return { tone: 'ok', label: 'Connected' };
}

const at = (unixSecs: number) => (
  <RelativeTime ts={new Date(unixSecs * 1000)} />
);

function SkeletonFacts({ count }: { count: number }) {
  return (
    <DetailFacts className="pb-4">
      {Array.from({ length: count }, (_, index) => (
        <Fact
          key={index}
          label={<Skeleton as="span" className="inline-block h-4 w-24" />}
          value={<Skeleton as="span" className="inline-block h-4 w-32" />}
        />
      ))}
    </DetailFacts>
  );
}

interface TokenState {
  value: ReactNode;
  note?: string;
}

/** Whether the sign-in lasts, never at odds with the fault beside the title. */
function renewalFact(
  entry: UpstreamOAuthStatusResponse,
  nudge: OAuthReconnectNudge | null,
  applyError: string | null,
): TokenState | null {
  if (nudge?.tone === 'danger') {
    return { value: 'Stopped' };
  }
  if (entry.mode === 'long_lived_365d') {
    return {
      value: 'One-year token, no renewal',
      note: 'sign in again once a year',
    };
  }
  if (entry.mode !== 'refreshing') return null;
  if (nudge?.reason === 'refresh_token_missing') {
    return { value: 'Cannot renew itself' };
  }
  if (applyError && !nudge) {
    return { value: 'Failing' };
  }
  if (nudge?.reason === 'refresh_token_expiring') {
    return { value: 'Renews until the sign-in expires' };
  }
  return {
    value: 'Renews itself',
    note: 'sign in again about every 30 days',
  };
}

function accessFact(
  { expires_at_unix_secs: ends }: UpstreamOAuthStatusResponse,
  nudge: OAuthReconnectNudge | null,
  provider: string,
  nowUnixSecs: number,
  serving: boolean | null,
): TokenState {
  if (nudge?.reason === 'credentials_unreadable') {
    return { value: 'Cannot be read' };
  }
  if (nudge?.reason === 'long_lived_rejected') {
    return { value: `Rejected by ${provider}` };
  }
  if (ends == null) return { value: 'No expiry reported' };
  const ended = ends <= nowUnixSecs;
  return {
    // A date alone would read as if requests still went through until then.
    note: !ended && serving === false ? 'no longer used' : undefined,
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
): TokenState {
  if (nudge?.reason === 'credentials_unreadable') {
    return { value: 'Cannot be read' };
  }
  if (nudge?.reason === 'renewal_rejected') {
    return { value: `Rejected by ${provider}` };
  }
  if (!entry.can_refresh) {
    return {
      value: entry.refresh_token_present ? 'Saved, not used' : 'Not saved',
    };
  }
  if (!entry.refresh_token_present) return { value: 'Missing' };
  const ends = entry.refresh_token_expires_at_unix_secs;
  if (nudge?.reason === 'refresh_token_expired') {
    // The provider can end a token before the date it gave.
    return {
      value:
        ends != null && ends <= nowUnixSecs ? (
          <>Expired {at(ends)}</>
        ) : (
          'Expired'
        ),
    };
  }
  if (ends == null) return { value: 'Saved' };
  return {
    value: (
      <span data-testid="oauth-refresh-token-expiry">
        {ends <= nowUnixSecs ? 'Expired' : 'Expires'} {at(ends)}
      </span>
    ),
  };
}

function TokenFacts({
  entry,
  nudge,
  applyError,
  provider,
  nowUnixSecs,
  serving,
}: {
  entry: UpstreamOAuthStatusResponse;
  nudge: OAuthReconnectNudge | null;
  applyError: string | null;
  provider: string;
  nowUnixSecs: number;
  /** Whether requests go through; null when that is not known. */
  serving: boolean | null;
}) {
  const access = accessFact(entry, nudge, provider, nowUnixSecs, serving);
  const renewal = renewalFact(entry, nudge, applyError);
  const refresh = refreshFact(entry, nudge, provider, nowUnixSecs);
  return (
    <DetailFacts className="pb-4">
      <Fact label="Access token" value={access.value} note={access.note} />
      {renewal ? (
        <Fact
          data-testid="oauth-credential-mode"
          label="Renewal"
          value={renewal.value}
          note={renewal.note}
        />
      ) : null}
      <Fact label="Refresh token" value={refresh.value} />
    </DetailFacts>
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
  /** Left out for roles that cannot change credentials. */
  onConnect: (() => void) | undefined;
  endpointEditing: boolean;
  onEndpointEditingChange: (editing: boolean) => void;
}) {
  const statusQ = useUpstreamOAuthStatus(upstream.id);
  const entry = statusQ.data;
  const denied = isPermissionDenied(statusQ.error);
  const pending = entry === undefined && statusQ.isPending && !denied;
  const connected = entry?.has_credentials === true;
  const nowUnixSecs = Date.now() / 1000;
  const fault = useConnectionFault(upstream);
  const applyError = upstream.status.last_apply_error;
  // A role that cannot read the sign-in status has the fault, not the nudge.
  const renewalFailing =
    !nudge &&
    (fault?.code === 'refresh_failing' || fault?.code === 'apply_failed');
  const needsAction = nudge !== null || fault !== undefined;
  const task =
    nudge?.actionLabel === 'Connect' ? 'connect an account' : 'reconnect it';
  return (
    <DetailSection
      title="Connection"
      titleAddon={
        entry || fault ? (
          <ConnectionBadge
            upstream={upstream}
            fault={fault}
            healthy={
              entry
                ? signInStatus(entry, nowUnixSecs)
                : { tone: 'neutral', label: 'Unknown' }
            }
            testId="oauth-current-status"
          />
        ) : undefined
      }
      description={
        entry && statusQ.isError
          ? 'last loaded status, could not refresh'
          : undefined
      }
      data-testid="provider-oauth-connection"
      {...CONNECTION_ANCHOR}
      action={
        onConnect ? (
          <Button
            variant={needsAction ? 'primary' : 'secondary'}
            iconLeft={<KeyRound />}
            onClick={onConnect}
          >
            {/* An unread status must not pass for a missing sign-in. */}
            {nudge?.actionLabel ??
              (entry && !connected ? 'Connect' : 'Reconnect')}
          </Button>
        ) : undefined
      }
    >
      <ConnectionProblem code={fault?.detail ?? applyError}>
        {[
          nudge?.reason === 'long_lived_expired' &&
            'A one-year sign-in cannot renew itself.',
          renewalFailing && 'cc-lb keeps trying.',
          needsAction &&
            !onConnect &&
            `Ask someone who can edit upstreams to ${task}.`,
        ]
          .filter(Boolean)
          .join(' ')}
      </ConnectionProblem>
      <div data-testid="oauth-status-card-body">
        {pending ? (
          <SkeletonFacts count={3} />
        ) : denied ? (
          <PermissionState headingLevel={4} />
        ) : entry === undefined ? (
          <Notice
            title="Could not load the sign-in status"
            className="mb-3"
            action={
              <Button onClick={() => void statusQ.refetch()}>Retry</Button>
            }
          >
            <NoticeDetails code={statusQ.error?.message} />
          </Notice>
        ) : (
          connected && (
            <TokenFacts
              entry={entry}
              nudge={nudge}
              applyError={applyError}
              provider={PROVIDER_LABELS[providerOf(upstream.kind)]}
              nowUnixSecs={nowUnixSecs}
              serving={fault?.serving ?? null}
            />
          )
        )}
        <EndpointRow
          upstream={upstream}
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
  onConnect: (() => void) | undefined;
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
  const invoice = org?.payment_auth_hosted_invoice_url;
  const facts: [label: string, value: ReactNode, note?: ReactNode][] = [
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
        : invoice
          ? 'Not reported'
          : null,
      invoice ? (
        <>
          A payment needs your approval.{' '}
          <ConsoleLink href={invoice}>Open invoice</ConsoleLink>
        </>
      ) : undefined,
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
      data-testid="upstream-metadata-strip"
      id="upstream-account"
      className="scroll-mt-16 outline-none"
      tabIndex={-1}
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
                      onConnect
                        ? { action: { label: 'Reconnect', onClick: onConnect } }
                        : undefined,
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
          <SkeletonFacts count={3} />
        </div>
      ) : data === undefined ? (
        <Notice
          title="Could not load account details"
          action={
            <Button onClick={() => void metadataQ.refetch()}>Retry</Button>
          }
        >
          <NoticeDetails code={metadataQ.error?.message} />
        </Notice>
      ) : shown.length > 0 ? (
        <DetailFacts>
          {shown.map(([label, value, note]) => (
            <Fact key={label} label={label} value={value} note={note} />
          ))}
        </DetailFacts>
      ) : (
        <p className="text-body text-text-muted">Not reported yet</p>
      )}
    </DetailSection>
  );
}
