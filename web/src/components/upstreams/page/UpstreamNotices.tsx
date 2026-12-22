import { ExternalLink, KeyRound } from 'lucide-react';
import type {
  KeyUsageMonth,
  KeyUsageProvenance,
  RemediationCode,
} from '../../../lib/api';
import { WIF_RECONFIGURATION_REQUIRED } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useNumbers } from '../../../lib/numbers';
import type { OAuthReconnectNudge } from '../../../lib/oauthReconnect';
import {
  classifyVertexCredential,
  isOAuthUpstreamKind,
  PROVIDER_LABELS,
  providerOf,
} from '../../../lib/providers';
import {
  type Upstream,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import { Button, buttonClassName, Notice } from '../../ui/primitives';
import { ApiKeyNotice, type ApiKeyNoticeKind } from '../ApiKeyNotice';
import {
  billingRemedy,
  billingStopLabel,
  type WifBillingRecovery,
} from '../CreditStrip';
import { isAnthropicBaseUrl, usageFixLine } from '../connect/apiKeyCopy';
import { ConsoleLink } from '../connect/parts';
import { OAuthReconnectNotice } from '../OAuthReconnectNotice';
import { NoticeDetails } from './NoticeDetails';

/**
 * What is wrong with one upstream, each with its fix. One notice per problem:
 * a missing credential explains the failed check it causes. Null when all is
 * well, so the page keeps no room for it.
 */
export function useUpstreamNotices({
  upstream,
  nudge,
  applyError,
  credentialMissing,
  keyNotice,
  keyError,
  billingStop,
  billingResumesAt,
  vertexBillingHref,
  wifRecovery,
  reportsStopped,
  onConnect,
  onReplace,
  onRecheck,
  rechecking,
  recheckError,
}: {
  upstream: Upstream;
  nudge: OAuthReconnectNudge | null;
  applyError: string | null;
  credentialMissing: boolean;
  keyNotice: ApiKeyNoticeKind | null;
  keyError: RemediationCode | null;
  billingStop: KeyUsageMonth['billing_stop'];
  billingResumesAt: number | undefined;
  vertexBillingHref: string | undefined;
  wifRecovery: WifBillingRecovery | undefined;
  /** Set while the provider refuses usage reports it used to send. */
  reportsStopped: KeyUsageProvenance | undefined;
  onConnect: () => void;
  /** Left out for roles that cannot change credentials. */
  onReplace: (() => void) | undefined;
  onRecheck: (() => void) | undefined;
  rechecking: boolean;
  recheckError: string | null;
}) {
  const mayReadAccount = useOrdinaryPermission()('upstreams:read_account');
  const { dayLabel } = useNumbers();
  const provider = providerOf(upstream.kind);
  const subscription = isOAuthUpstreamKind(upstream.kind);
  const wif = upstream.credential_mode === 'wif';
  const vertexCredential = upstream.kind === 'vertex_credential' && !wif;
  const metadata = useUpstreamSubscriptionMetadata(
    upstream.kind === 'anthropic_oauth' && mayReadAccount ? upstream.id : null,
  );
  const invoice =
    metadata.data?.organization_metadata?.payment_auth_hosted_invoice_url;
  const health = vertexCredential ? classifyVertexCredential(applyError) : 'ok';
  const recheckButton = onRecheck ? (
    <Button loading={rechecking} onClick={onRecheck}>
      {rechecking ? 'Checking...' : 'Check again'}
    </Button>
  ) : null;
  const recheckFailure = recheckError ? (
    <p role="alert" className="mt-1 text-danger-text">
      The check failed: {recheckError}
    </p>
  ) : null;

  const credentialNoun = wif
    ? 'workload identity'
    : vertexCredential
      ? 'credential'
      : 'key';
  const remedy = billingStop
    ? billingRemedy({
        kind: billingStop.kind,
        provider,
        resumes: billingResumesAt ? dayLabel(billingResumesAt) : 'next month',
        wifRecovery,
        vertexBillingHref,
      })
    : null;
  const applyFailed =
    !subscription && !credentialMissing && health === 'ok' && applyError;

  const quiet =
    !nudge &&
    !applyError &&
    !credentialMissing &&
    !keyNotice &&
    !billingStop &&
    !reportsStopped &&
    !invoice;
  if (quiet) return null;
  return (
    <>
      {nudge ? (
        <OAuthReconnectNotice
          nudge={nudge}
          details={applyError}
          onReconnect={onConnect}
        />
      ) : null}
      {subscription && !nudge && !credentialMissing && applyError ? (
        <Notice tone="warning" title="Sign-in renewal is failing">
          The latest renewal did not go through. cc-lb keeps trying; reconnect
          if it does not recover.
          <NoticeDetails code={applyError} />
        </Notice>
      ) : null}
      {credentialMissing && !nudge ? (
        <Notice
          tone="danger"
          title={`No ${credentialNoun} saved`}
          action={
            subscription ? (
              <Button iconLeft={<KeyRound />} onClick={onConnect}>
                Connect
              </Button>
            ) : onReplace ? (
              <Button iconLeft={<KeyRound />} onClick={onReplace}>
                {wif ? 'Set up workload identity' : `Add ${credentialNoun}`}
              </Button>
            ) : undefined
          }
        >
          This upstream starts serving requests once it has one.
        </Notice>
      ) : null}
      {keyNotice && !credentialMissing ? (
        <ApiKeyNotice
          kind={keyNotice}
          provider={
            // A custom endpoint answers for itself, not for the provider.
            upstream.kind === 'vertex_api_key' ||
            (provider === 'anthropic' &&
              !isAnthropicBaseUrl(upstream.base_url ?? ''))
              ? null
              : provider
          }
          lastError={keyError}
          onReplace={onReplace}
          onRecheck={onRecheck}
          rechecking={rechecking}
          recheckError={recheckError}
        />
      ) : null}
      {health === 'rejected' ? (
        <Notice
          tone="danger"
          title="Google rejected this credential"
          action={
            onReplace ? (
              <Button iconLeft={<KeyRound />} onClick={onReplace}>
                Replace credential
              </Button>
            ) : undefined
          }
        >
          Replace it to serve requests through this upstream again.
        </Notice>
      ) : null}
      {health === 'warning' ? (
        <Notice
          tone="warning"
          title="The last credential check failed"
          action={recheckButton}
        >
          <p>The credential could not be used for the latest request.</p>
          <NoticeDetails code={applyError} />
          {recheckFailure}
        </Notice>
      ) : null}
      {applyFailed ? (
        <Notice
          tone="danger"
          title={
            applyError === WIF_RECONFIGURATION_REQUIRED
              ? 'Workload identity needs new settings'
              : 'The last change could not be applied'
          }
          action={
            wif ? (
              <div className="flex flex-wrap items-center gap-2">
                {recheckButton}
                {onReplace ? (
                  <Button onClick={onReplace}>Edit workload identity</Button>
                ) : null}
              </div>
            ) : undefined
          }
        >
          <p>
            {applyError === WIF_RECONFIGURATION_REQUIRED
              ? 'The provider refused the token exchange. Check the identity and its rule, then try again.'
              : 'cc-lb could not load this upstream with its current settings. Check them in Setup.'}
          </p>
          <NoticeDetails code={applyError} />
          {recheckFailure}
        </Notice>
      ) : null}
      {billingStop && remedy ? (
        <Notice
          tone="danger"
          title={`Billing stopped by ${PROVIDER_LABELS[provider]}: ${lowerWords(billingStopLabel(billingStop.kind))}`}
          action={
            remedy.href && remedy.linkLabel ? (
              <a
                href={remedy.href}
                target="_blank"
                rel="noreferrer"
                className={buttonClassName('secondary')}
              >
                {remedy.linkLabel}
                <ExternalLink aria-hidden="true" className="size-4" />
              </a>
            ) : undefined
          }
        >
          {remedy.action}
          <NoticeDetails code={billingStop.kind} />
        </Notice>
      ) : null}
      {reportsStopped ? (
        <Notice tone="warning" title="Usage reports stopped">
          {reportsStopped.report_hint ?? usageFixLine(reportsStopped.key_class)}
        </Notice>
      ) : null}
      {invoice ? (
        <Notice
          tone="warning"
          title="A payment needs your approval"
          action={<ConsoleLink href={invoice}>Open invoice</ConsoleLink>}
        >
          The organization's bank asks to confirm the latest payment.
        </Notice>
      ) : null}
    </>
  );
}

/** Lower-cases the first word unless it is a name such as "API". */
function lowerWords(text: string): string {
  return /^[A-Z][a-z]/.test(text)
    ? text.charAt(0).toLowerCase() + text.slice(1)
    : text;
}
