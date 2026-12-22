// The API usage card's month strip: this calendar month (UTC) at Anthropic —
// tokens used, credits used at list price, and the balance. No Anthropic API
// returns a credit balance, so Balance is "—" with a Console Billing link,
// unless there is a billing stop; then the reason and its remedy are on screen.
// WIF checks are shown separately from historical billing rejections. Provenance
// (reported or estimated) is the card's header badge; key status and
// permission fixes belong to the pane key notice and Access.

import type { ReactNode } from 'react';
import type {
  CreditGrantUsage,
  KeyBillingStopKind,
  KeyUsageMonth,
  KeyUsageProvenance,
  XaiCreditBalances,
} from '../../lib/api';
import { fmtUsdCents, formatUsdAmount, splitNum } from '../../lib/format';
import {
  isIndeterminatePricing,
  pricingQualifier,
} from '../../lib/pricingCompleteness';
import type { ProviderFamily } from '../../lib/providers';
import { cx, Skeleton, StatusBadge } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import { CONSOLE_BILLING_URL } from './connect/apiKeyCopy';
import { ConsoleLink } from './connect/parts';

/** `Nov 1`: month boundaries are UTC, so the day is read in UTC. */
function utcDay(unixSecs: number): string {
  return new Date(unixSecs * 1000).toLocaleDateString('en-US', {
    month: 'short',
    day: 'numeric',
    timeZone: 'UTC',
  });
}

const STOP_LABEL: Record<KeyBillingStopKind, string> = {
  credits_exhausted: 'Out of credits',
  tier_spend_cap: 'Spend limit reached',
  spend_limit: 'Spend limit reached',
  billing_error: 'Billing issue',
  openai_credit_balance_exhausted: 'Credit balance exhausted',
  openai_organization_spend_limit_exceeded: 'Organization spend limit exceeded',
  openai_project_spend_limit_exceeded: 'Project spend limit exceeded',
  openai_organization_usage_limit_exceeded: 'Organization usage limit exceeded',
  openai_api_key_spend_limit_exceeded: 'API key spend limit exceeded',
  openai_insufficient_quota: 'Insufficient quota',
  gemini_payment_required: 'Payment required',
  gemini_failed_precondition: 'Billing prerequisite failed',
  gemini_billing_disabled: 'Billing disabled',
  xai_spending_limit: 'Spend limit reached',
  xai_zero_rpm: 'Account not funded (0 RPM)',
  muse_billing_error: 'Billing issue',
};

type StopGuidance = {
  action: string;
  href?: string;
  linkLabel?: string;
};

const OPENAI_ERROR_CODES_URL =
  'https://developers.openai.com/api/docs/guides/error-codes';
const GEMINI_API_ERRORS_URL =
  'https://ai.google.dev/gemini-api/docs/api-errors';
const OPENAI_LIMITS_URL =
  'https://platform.openai.com/settings/organization/limits';

export const MUSE_BILLING_URL = 'https://dev.meta.ai/billing';

export type WifBillingRecovery = 'eligible' | 'disabled' | 'auth_blocked';

function stopLabel(kind: string): string {
  return STOP_LABEL[kind as KeyBillingStopKind] ?? 'Billing stop';
}

const OPENAI_BILLING_URL =
  'https://platform.openai.com/settings/organization/billing/overview';
const GEMINI_BILLING_URL =
  'https://aistudio.google.com/docs/billing#monitor-usage';

function stopGuidance(
  kind: string,
  provider: ProviderFamily,
  resumes: string,
  wifRecovery: WifBillingRecovery | undefined,
  vertexBillingHref: string | undefined,
): StopGuidance {
  if (
    vertexBillingHref &&
    (kind === 'gemini_payment_required' ||
      kind === 'gemini_failed_precondition' ||
      kind === 'gemini_billing_disabled')
  ) {
    return {
      action:
        'Verify Cloud Billing for the Vertex AI project and any separate quota project.',
      href: vertexBillingHref,
      linkLabel: 'Google Cloud billing',
    };
  }
  switch (kind) {
    case 'credits_exhausted':
      return {
        action: wifRecovery
          ? 'Buy credits or turn on auto-reload.'
          : 'Buy credits or turn on auto-reload in Console Billing to resume requests.',
      };
    case 'tier_spend_cap':
      return {
        action: wifRecovery
          ? 'Request a higher monthly spend tier.'
          : `Request a tier increase in Console to resume before ${resumes}.`,
      };
    case 'spend_limit':
      return {
        action: wifRecovery
          ? 'Raise the configured spend limit.'
          : 'Raise the limit in Console Billing to resume requests.',
      };
    case 'billing_error':
      if (provider !== 'anthropic') {
        return provider === 'openai'
          ? {
              action: 'Review the OpenAI credit balance and payment settings.',
              href: OPENAI_BILLING_URL,
              linkLabel: 'OpenAI billing',
            }
          : {
              action:
                'Review billing for this upstream in the provider console.',
            };
      }
      return {
        action: wifRecovery
          ? 'Check your credit balance, spend limits and payment settings.'
          : 'Fix the payment method in Console Billing to resume requests.',
      };
    case 'openai_credit_balance_exhausted':
      return {
        action: 'Add credits to resume OpenAI requests.',
        href: OPENAI_ERROR_CODES_URL,
        linkLabel: 'OpenAI error codes',
      };
    case 'openai_organization_spend_limit_exceeded':
      return {
        action: 'Raise the organization spend limit to resume requests.',
        href: OPENAI_ERROR_CODES_URL,
        linkLabel: 'OpenAI error codes',
      };
    case 'openai_project_spend_limit_exceeded':
      return {
        action: 'Raise the project spend limit to resume requests.',
        href: OPENAI_ERROR_CODES_URL,
        linkLabel: 'OpenAI error codes',
      };
    case 'openai_organization_usage_limit_exceeded':
      return {
        action: 'Request a higher organization usage limit to resume requests.',
        href: OPENAI_ERROR_CODES_URL,
        linkLabel: 'OpenAI error codes',
      };
    case 'openai_api_key_spend_limit_exceeded':
      return {
        action: 'Review the credential’s spend limit in its OpenAI project.',
        href: OPENAI_LIMITS_URL,
        linkLabel: 'OpenAI limits',
      };
    case 'openai_insufficient_quota':
      return {
        action: 'Review the OpenAI credit balance and spend limits.',
        href: OPENAI_BILLING_URL,
        linkLabel: 'OpenAI billing',
      };
    case 'gemini_billing_disabled':
      return {
        action: 'Enable billing on the Gemini API project.',
        href: GEMINI_BILLING_URL,
        linkLabel: 'Gemini billing',
      };
    case 'gemini_payment_required':
      return {
        action: 'Add credits or enable auto-reload to resume requests.',
        href: GEMINI_API_ERRORS_URL,
        linkLabel: 'Gemini API errors',
      };
    case 'gemini_failed_precondition':
      return {
        action:
          'Verify project billing and account prerequisites to resume requests.',
        href: GEMINI_API_ERRORS_URL,
        linkLabel: 'Gemini API errors',
      };
    case 'xai_spending_limit':
      return {
        action:
          'Raise the team spending limit in the xAI Console to resume requests.',
      };
    case 'xai_zero_rpm':
      return {
        action:
          'Add credits or verify team billing in the xAI Console (0 RPM limit).',
      };
    case 'muse_billing_error':
      return {
        action:
          'Fix billing in the Meta Model API dashboard to resume requests.',
        href: MUSE_BILLING_URL,
        linkLabel: 'Meta billing',
      };
    default:
      return {
        action:
          provider === 'openai'
            ? 'Review OpenAI billing settings to resume requests.'
            : provider === 'gemini'
              ? 'Review Gemini billing settings to resume requests.'
              : provider === 'xai'
                ? 'Review xAI billing settings to resume requests.'
                : provider === 'muse'
                  ? 'Review Meta Model API billing to resume requests.'
                  : 'Review the provider billing settings to resume requests.',
      };
  }
}

function isAnthropicStop(kind: string): boolean {
  return (
    kind === 'credits_exhausted' ||
    kind === 'tier_spend_cap' ||
    kind === 'spend_limit' ||
    kind === 'billing_error'
  );
}

const CELL_CLASS = 'flex min-w-0 flex-col gap-0.5';
/** Cells after the first carry a left rule; Balance wraps under on narrow. */
const RULED_CELL_CLASS = 'border-l border-subtle pl-4';

function Cell({
  label,
  value,
  sub,
  className,
}: {
  label: string;
  value: ReactNode;
  sub: ReactNode;
  className?: string;
}) {
  return (
    <div className={cx(CELL_CLASS, className)} data-cell={label}>
      <dt className="text-caption text-text-faint">{label}</dt>
      <dd className="text-body font-medium tabular-nums text-text">{value}</dd>
      <dd className="text-caption text-text-muted">{sub}</dd>
    </div>
  );
}

export function XaiCreditStrip({ balances }: { balances: XaiCreditBalances }) {
  const prepaid = balances.prepaid_usd_cents;
  const used = balances.on_demand_used_usd_cents;
  const cap = balances.on_demand_cap_usd_cents;
  const hasPrepaid = prepaid != null && prepaid > 0;
  if (!hasPrepaid && used == null && cap == null) return null;
  const dollars = (cents: number) => formatUsdAmount(cents / 100);
  return (
    <dl className="mt-4 flex flex-wrap gap-4 border-t border-subtle pt-4">
      {hasPrepaid ? (
        <Cell label="Prepaid balance" value={dollars(prepaid)} sub={null} />
      ) : null}
      {used != null || cap != null ? (
        <Cell
          className={hasPrepaid ? RULED_CELL_CLASS : undefined}
          label="Pay-as-you-go"
          value={
            used != null
              ? cap != null
                ? `${dollars(used)} / ${dollars(cap)}`
                : dollars(used)
              : dollars(cap ?? 0)
          }
          sub={used != null ? (cap != null ? 'Used / cap' : 'Used') : 'Cap'}
        />
      ) : null}
    </dl>
  );
}

const NO_READING = (
  <span className="text-text-faint">
    <span aria-hidden="true">—</span>
    <span className="sr-only">No reading</span>
  </span>
);

export function formatCreditGrantSub(
  grant: CreditGrantUsage,
  sourceLabel: 'Reported' | 'Estimated',
): string {
  const parts: string[] = [];
  if (grant.label) parts.push(grant.label);
  parts.push(`From ${utcDay(grant.tracking_start_unix_secs)}`);
  if (grant.expires_at_unix_secs != null) {
    parts.push(`exp ${utcDay(grant.expires_at_unix_secs)}`);
  }
  parts.push(sourceLabel);
  return parts.join(' · ');
}

export function LastBillingRejection({
  rejection,
}: {
  rejection: NonNullable<KeyUsageMonth['last_billing_rejection']>;
}) {
  return (
    <p className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5 text-caption text-text-muted">
      <span className="font-medium text-text">Last billing rejection</span>
      <span>{stopLabel(rejection.kind)}</span>
      <RelativeTime compact ts={rejection.observed_at_unix_secs * 1000} />
      <span className="text-text-faint">Current billing status unverified</span>
    </p>
  );
}

export function CreditStrip({
  provider,
  month,
  provenance,
  creditGrant = null,
  isLoading,
  loadError = null,
  wifRecovery,
  vertexBillingHref,
  balanceAction,
}: {
  provider: ProviderFamily;
  month: KeyUsageMonth | undefined;
  provenance: KeyUsageProvenance | undefined;
  creditGrant?: CreditGrantUsage | null;
  isLoading: boolean;
  /**
   * Why the latest usage request failed. Without figures the strip says so
   * instead of showing 0; with retained figures it says they were not
   * refreshed. The card's one announced refresh surface.
   */
  loadError?: string | null;
  wifRecovery?: WifBillingRecovery;
  vertexBillingHref?: string;
  /** Inline action placed inside the Balance cell (e.g. "Track credit grant"). */
  balanceAction?: ReactNode;
}) {
  const loading = month === undefined && isLoading;
  const reported = provenance?.source === 'reported';
  const resets = month ? utcDay(month.end_unix_secs) : null;
  // Request-log retention can start the estimated month after the 1st.
  const fromFirst =
    month === undefined ||
    new Date(month.start_unix_secs * 1000).getUTCDate() === 1;
  const period = month
    ? `${fromFirst ? 'This month (UTC)' : `Since ${utcDay(month.start_unix_secs)} (UTC)`} · resets ${resets}`
    : 'This month (UTC)';

  const billing =
    provider === 'anthropic' ? (
      <ConsoleLink href={CONSOLE_BILLING_URL}>Billing</ConsoleLink>
    ) : provider === 'openai' ? (
      <ConsoleLink href={OPENAI_BILLING_URL}>Billing</ConsoleLink>
    ) : vertexBillingHref ? (
      <ConsoleLink href={vertexBillingHref}>Billing</ConsoleLink>
    ) : provider === 'gemini' ? (
      <ConsoleLink href={GEMINI_BILLING_URL}>Billing</ConsoleLink>
    ) : provider === 'muse' ? (
      <ConsoleLink href={MUSE_BILLING_URL}>Billing</ConsoleLink>
    ) : null;
  const stop = month?.billing_stop ?? null;
  const stopKind = stop?.kind;
  const guidance = stopKind
    ? stopGuidance(
        stopKind,
        provider,
        resets ?? '',
        wifRecovery,
        vertexBillingHref,
      )
    : null;
  const anthropicStop =
    provider === 'anthropic' && !!stopKind && isAnthropicStop(stopKind);
  const showGrantInStrip =
    !stop && creditGrant != null && !creditGrant.superseded_by_billing_stop;
  const tokens = month ? splitNum(month.tokens) : null;
  const pricing =
    provenance?.source === 'estimated'
      ? month?.pricing_completeness
      : undefined;
  const qualifier = month && pricing ? pricingQualifier(month) : undefined;
  const skeletonValue = (
    <Skeleton as="span" className="inline-block h-5 w-16" />
  );
  const skeletonSub = <Skeleton as="span" className="inline-block h-3 w-20" />;

  return (
    <div data-testid="api-key-credits" className="flex flex-col gap-2">
      {loading ? (
        <Skeleton className="h-3 w-40" />
      ) : (
        <p className="text-caption text-text-faint">{period}</p>
      )}
      <dl className="grid grid-cols-2 gap-y-3 @md:grid-cols-3">
        <Cell
          label="Tokens used"
          value={
            loading ? (
              skeletonValue
            ) : tokens ? (
              <>
                {tokens.value}
                {tokens.unit ? (
                  <span className="text-caption text-text-muted">
                    {tokens.unit}
                  </span>
                ) : null}
              </>
            ) : (
              NO_READING
            )
          }
          sub={
            loading
              ? skeletonSub
              : month
                ? !reported
                  ? 'cc-lb traffic only'
                  : provenance?.attribution === 'workspace'
                    ? 'Whole workspace'
                    : null
                : null
          }
        />
        <Cell
          label={
            provider === 'anthropic' ? 'Credits used' : 'Cost at list price'
          }
          className={RULED_CELL_CLASS}
          value={
            loading
              ? skeletonValue
              : month
                ? isIndeterminatePricing(pricing)
                  ? '—'
                  : fmtUsdCents(month.cost_usd_micros)
                : NO_READING
          }
          sub={
            loading
              ? skeletonSub
              : month
                ? provider === 'xai' || provider === 'muse'
                  ? (qualifier ?? null)
                  : (qualifier ?? 'At list price')
                : null
          }
        />
        <Cell
          label={showGrantInStrip ? 'Est. remaining' : 'Balance'}
          className={cx(
            'col-span-2 border-t border-border-row pt-3',
            '@md:col-span-1 @md:border-t-0 @md:pt-0',
            '@md:border-l @md:border-subtle @md:pl-4',
          )}
          value={
            loading ? (
              skeletonValue
            ) : stop ? (
              <StatusBadge
                tone={wifRecovery && loadError ? 'warn' : 'danger'}
                label={
                  wifRecovery && loadError
                    ? `Last known: ${stopLabel(stop.kind)}`
                    : stopLabel(stop.kind)
                }
              />
            ) : showGrantInStrip ? (
              <span data-testid="credit-grant-remaining">
                {fmtUsdCents(creditGrant.estimated_remaining_usd_micros)} est.
                remaining
              </span>
            ) : (
              NO_READING
            )
          }
          sub={
            loading ? (
              skeletonSub
            ) : stop ? (
              <>
                {!wifRecovery && stopKind === 'tier_spend_cap' ? (
                  <>Resumes {resets}</>
                ) : (
                  <>
                    Seen{' '}
                    <RelativeTime
                      compact
                      ts={stop.observed_at_unix_secs * 1000}
                    />
                  </>
                )}
                {!wifRecovery && anthropicStop && billing ? (
                  <>
                    {' · '}
                    {billing}
                  </>
                ) : null}
              </>
            ) : showGrantInStrip ? (
              <>
                {formatCreditGrantSub(
                  creditGrant,
                  reported ? 'Reported' : 'Estimated',
                )}
                {billing ? (
                  <>
                    {' · '}
                    {billing}
                  </>
                ) : null}
              </>
            ) : (
              <span className="inline-flex flex-wrap items-center gap-x-1.5 gap-y-0.5">
                <span>Not in API</span>
                {billing ? (
                  <>
                    <span aria-hidden="true">·</span>
                    {billing}
                  </>
                ) : null}
                {balanceAction ? (
                  <>
                    <span aria-hidden="true">·</span>
                    {balanceAction}
                  </>
                ) : null}
              </span>
            )
          }
        />
      </dl>
      {stop ? (
        <p className="text-caption text-text-muted">
          {guidance?.action ??
            'Review provider billing guidance to resume requests.'}{' '}
          {guidance?.href && guidance.linkLabel ? (
            <ConsoleLink href={guidance.href}>{guidance.linkLabel}</ConsoleLink>
          ) : anthropicStop ? (
            billing
          ) : null}
        </p>
      ) : null}
      {stop && wifRecovery ? (
        <p className="flex flex-wrap gap-x-4 gap-y-1 text-caption text-text-muted">
          <span>
            Last billing probe:{' '}
            {stop.last_probe_at_unix_secs != null ? (
              <RelativeTime compact ts={stop.last_probe_at_unix_secs * 1000} />
            ) : (
              'Not recorded'
            )}
          </span>
          <span>
            {wifRecovery === 'disabled' ? (
              'Automatic billing checks suspended: upstream disabled'
            ) : wifRecovery === 'auth_blocked' ? (
              'Automatic billing checks suspended: WIF needs reconfiguration'
            ) : loadError ? (
              'Next automatic billing check unavailable'
            ) : stop.next_probe_at_unix_secs != null ? (
              <>
                Next automatic billing check due{' '}
                <RelativeTime
                  compact
                  ts={stop.next_probe_at_unix_secs * 1000}
                />
              </>
            ) : (
              'No automatic billing check scheduled'
            )}
          </span>
        </p>
      ) : null}
      {!loading && loadError ? (
        <p role="alert" className="text-caption text-danger-text">
          {month === undefined
            ? `Couldn't load this month: ${loadError}`
            : `Couldn't refresh usage: ${loadError} — showing the last loaded figures, which may be out of date.`}
        </p>
      ) : null}
    </div>
  );
}
