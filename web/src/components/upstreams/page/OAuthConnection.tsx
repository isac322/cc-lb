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
import { reportFailure } from '../../../lib/errors';
import { type Numbers, useNumbers } from '../../../lib/numbers';
import type { OAuthReconnectNudge } from '../../../lib/oauthReconnect';
import { PROVIDER_LABELS, providerOf } from '../../../lib/providers';
import {
  type Upstream,
  useTriggerSubscriptionMetadataRefresh,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import { ValueRow } from '../../kit/ValueRow';
import { DetailFacts, DetailSection } from '../../ui/DetailPane';
import { LoadFailure } from '../../ui/LoadFailure';
import { PermissionState } from '../../ui/PermissionState';
import { Button, IconButton, Skeleton } from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import {
  CONNECTION_ANCHOR,
  ConnectionBadge,
  ConnectionProblem,
  useConnectionFault,
} from '../ConnectionFault';
import { ConsoleLink } from '../connect/parts';
import { signInHealth } from '../connectionHealth';
import { Fact } from '../Fact';
import { formatMinorUnits } from './money';

const at = (unixSecs: number) => (
  <RelativeTime ts={new Date(unixSecs * 1000)} />
);

function SkeletonFacts({ count }: { count: number }) {
  return (
    <>
      {Array.from({ length: count }, (_, index) => (
        <Fact
          key={index}
          label={<Skeleton as="span" className="inline-block h-4 w-24" />}
          value={<Skeleton as="span" className="inline-block h-4 w-32" />}
        />
      ))}
    </>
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
    <>
      <Fact label="Access token" value={access.value} note={access.note} />
      {renewal ? (
        <Fact
          data-testid="oauth-credential-mode"
          label="Renewal"
          value={renewal.value}
          note={renewal.note}
        />
      ) : null}
      {/* Meta issues no refresh token, so none is missing. */}
      {entry.kind === 'muse_oauth' ? null : (
        <Fact label="Refresh token" value={refresh.value} />
      )}
    </>
  );
}

/** How a subscription signs in, whose it is, and where its requests go. */
export function OAuthConnection({
  upstream,
  nudge,
  onConnect,
  endpoint,
  details,
}: {
  upstream: Upstream;
  nudge: OAuthReconnectNudge | null;
  /** Left out for roles that cannot change credentials. */
  onConnect: (() => void) | undefined;
  /** The endpoint row; the page holds its editing state. */
  endpoint: ReactNode;
  details?: ReactNode;
}) {
  const statusQ = useUpstreamOAuthStatus(upstream.id);
  const entry = statusQ.data;
  const denied = isPermissionDenied(statusQ.error);
  const pending = entry === undefined && statusQ.isPending && !denied;
  const connected = entry?.has_credentials === true;
  const nowUnixSecs = Date.now() / 1000;
  const account = useAccount(upstream);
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
                ? signInHealth(entry, nowUnixSecs)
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
        <>
          <RefreshAccount upstream={upstream} onConnect={onConnect} />
          {onConnect ? (
            <Button
              variant={needsAction ? 'primary' : 'secondary'}
              iconLeft={<KeyRound />}
              onClick={onConnect}
            >
              {/* An unread status must not pass for a missing sign-in. */}
              {nudge?.actionLabel ??
                (entry && !connected ? 'Connect' : 'Reconnect')}
            </Button>
          ) : null}
        </>
      }
    >
      <ConnectionProblem>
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
        {denied ? (
          <PermissionState headingLevel={4} />
        ) : entry === undefined && !pending ? (
          <LoadFailure
            what="the sign-in status"
            error={statusQ.error}
            retrying={statusQ.isFetching}
            onRetry={() => void statusQ.refetch()}
            className="mb-3"
          />
        ) : null}
        {account.failed ? (
          <LoadFailure
            what="account details"
            error={account.error}
            onRetry={account.retry}
            className="mb-3"
          />
        ) : null}
        <DetailFacts className="pb-4 empty:hidden">
          {pending ? (
            <SkeletonFacts count={3} />
          ) : entry && connected ? (
            <TokenFacts
              entry={entry}
              nudge={nudge}
              applyError={applyError}
              provider={PROVIDER_LABELS[providerOf(upstream.kind)]}
              nowUnixSecs={nowUnixSecs}
              serving={fault?.serving ?? null}
            />
          ) : null}
          {account.pending ? (
            <SkeletonFacts count={3} />
          ) : (
            account.facts.map(([label, value, note]) => (
              <Fact key={label} label={label} value={value} note={note} />
            ))
          )}
        </DetailFacts>
        {/* One lock is enough when neither may be read. */}
        {account.denied && !denied ? (
          <ValueRow label="Account" value="Permission required" />
        ) : null}
        {endpoint}
        {details}
      </div>
    </DetailSection>
  );
}

function promoCredits(
  org: OrganizationMetadataInner,
  numbers: Numbers,
): ReactNode {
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
      ? formatMinorUnits(amount, numbers)
      : `${numbers.decimal(amount / 100, 2)} ${currency}`;
  return `${text}, ${state.toLowerCase()}`;
}

type AccountFact = [label: string, value: ReactNode, note?: ReactNode];

/** What its provider reports of the account, beyond the page header. */
function useAccount(upstream: Upstream) {
  const numbers = useNumbers();
  const can = useOrdinaryPermission();
  const provider = providerOf(upstream.kind);
  const metadataQ = useUpstreamSubscriptionMetadata(upstream.id);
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
  const facts: AccountFact[] = [
    // The header goes by the email, or by the name when there is none.
    ['Account name', email && name !== email ? name : null],
    ['Google Cloud project', provider === 'gemini' ? data?.project_id : null],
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
    ['Promo credits', org ? promoCredits(org, numbers) : null],
  ];
  const shown = facts.filter(([, value]) => value != null && value !== '');
  if (
    data &&
    shown.length === 0 &&
    !email &&
    !name &&
    !org?.organization_name &&
    !data.account_team_name
  ) {
    shown.push(['Account', 'Not reported yet']);
  }
  return {
    denied,
    pending,
    failed: data === undefined && !denied && !pending,
    error: metadataQ.error,
    retry: () => void metadataQ.refetch(),
    facts: denied ? [] : shown,
  };
}

/** Reads the account again; only Anthropic offers it. */
function RefreshAccount({
  upstream,
  onConnect,
}: {
  upstream: Upstream;
  onConnect: (() => void) | undefined;
}) {
  const can = useOrdinaryPermission();
  const refresh = useTriggerSubscriptionMetadataRefresh();
  if (
    providerOf(upstream.kind) !== 'anthropic' ||
    !can('upstreams:probe_stored')
  ) {
    return null;
  }
  return (
    <IconButton
      label="Refresh account details"
      loading={refresh.isPending}
      onClick={() =>
        refresh.mutate(upstream.id, {
          onSuccess: () =>
            toast.success(`Account details for ${upstream.name} refreshed`),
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
            reportFailure(
              `Account details for ${upstream.name} not refreshed`,
              error,
            );
          },
        })
      }
    >
      <RefreshCw strokeWidth={1.75} />
    </IconButton>
  );
}
