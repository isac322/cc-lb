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
import { providerOf } from '../../../lib/providers';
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

function TokenRows({
  entry,
  nowUnixSecs,
}: {
  entry: UpstreamOAuthStatusResponse;
  nowUnixSecs: number;
}) {
  const { mode, expires_at_unix_secs: accessEnds } = entry;
  const refreshEnds = entry.can_refresh
    ? entry.refresh_token_expires_at_unix_secs
    : null;
  const refreshTone: Tone =
    refreshEnds == null
      ? 'neutral'
      : refreshEnds <= nowUnixSecs
        ? 'bad'
        : refreshEnds - nowUnixSecs < REFRESH_EXPIRING_SOON_SECS
          ? 'warn'
          : 'neutral';
  return (
    <>
      <ValueRow
        label="Access token"
        value={
          accessEnds == null ? (
            'No expiry reported'
          ) : (
            <>
              {accessEnds <= nowUnixSecs ? 'Expired' : 'Expires'}{' '}
              {at(accessEnds)}
            </>
          )
        }
      />
      {mode === 'long_lived_365d' || mode === 'refreshing' ? (
        <ValueRow
          data-testid="oauth-credential-mode"
          label="Renewal"
          value={
            mode === 'refreshing'
              ? 'Renews itself'
              : 'One-year token, no renewal'
          }
          note={
            mode === 'refreshing'
              ? 'sign in again about every 30 days'
              : 'sign in again once a year'
          }
        />
      ) : null}
      <ValueRow
        label="Refresh token"
        value={
          entry.can_refresh ? (
            entry.refresh_token_present ? (
              refreshEnds == null ? (
                'Saved'
              ) : (
                <span
                  data-testid="oauth-refresh-token-expiry"
                  className={TONE_CLASS[refreshTone]}
                >
                  {refreshEnds <= nowUnixSecs ? 'Expired' : 'Expires'}{' '}
                  {at(refreshEnds)}
                </span>
              )
            ) : (
              <span className={TONE_CLASS.warn}>Missing</span>
            )
          ) : entry.refresh_token_present ? (
            'Saved, not used'
          ) : (
            'Not saved'
          )
        }
      />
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
        pending ? (
          <Skeleton className="h-8 w-28" />
        ) : (
          <Button
            iconLeft={<KeyRound />}
            disabled={!mayReconnect}
            title={
              mayReconnect
                ? undefined
                : 'Your role cannot change upstream credentials'
            }
            onClick={onConnect}
          >
            {connected || nudge?.actionLabel === 'Reconnect'
              ? 'Reconnect'
              : 'Connect'}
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
            {statusQ.error?.message}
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
              <TokenRows entry={entry} nowUnixSecs={nowUnixSecs} />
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
          {metadataQ.error?.message}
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
