// This calendar month (UTC) of an API-key upstream: tokens, cost at list price
// and the balance, which no provider API returns. A billing stop replaces the
// balance; its remedy is the notice at the top of the page.
import type { ReactNode } from 'react';
import type {
  KeyBillingStopKind,
  KeyUsageMonth,
  KeyUsageProvenance,
} from '../../lib/api';
import { useNumbers } from '../../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
} from '../../lib/pricingCompleteness';
import type { ProviderFamily } from '../../lib/providers';
import { Button, cx, Notice, Skeleton } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';
import { CONSOLE_BILLING_URL } from './connect/apiKeyCopy';
import { ConsoleLink } from './connect/parts';
import { NoticeDetails } from './page/NoticeDetails';

/** `Nov 1`: month boundaries are UTC, so the day is read in UTC. */
export function utcDay(unixSecs: number): string {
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

export type WifBillingRecovery = 'eligible' | 'disabled' | 'auth_blocked';

export function billingStopLabel(kind: string): string {
  return STOP_LABEL[kind as KeyBillingStopKind] ?? 'Billing stop';
}

const OPENAI_BILLING_URL =
  'https://platform.openai.com/settings/organization/billing/overview';
const GEMINI_BILLING_URL =
  'https://aistudio.google.com/docs/billing#monitor-usage';

/** What the operator does about a billing stop, and where. */
export function billingRemedy({
  kind,
  provider,
  resumes,
  wifRecovery,
  vertexBillingHref,
}: {
  kind: string;
  provider: ProviderFamily;
  /** Day the month rolls over: "Jan 1". */
  resumes: string;
  wifRecovery: WifBillingRecovery | undefined;
  vertexBillingHref: string | undefined;
}): StopGuidance {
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
        href: CONSOLE_BILLING_URL,
        linkLabel: 'Console billing',
      };
    case 'tier_spend_cap':
      return {
        action: wifRecovery
          ? 'Request a higher monthly spend tier.'
          : `Request a tier increase in Console to resume before ${resumes}.`,
        href: CONSOLE_BILLING_URL,
        linkLabel: 'Console billing',
      };
    case 'spend_limit':
      return {
        action: wifRecovery
          ? 'Raise the configured spend limit.'
          : 'Raise the limit in Console Billing to resume requests.',
        href: CONSOLE_BILLING_URL,
        linkLabel: 'Console billing',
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
        href: CONSOLE_BILLING_URL,
        linkLabel: 'Console billing',
      };
    case 'openai_credit_balance_exhausted':
      return {
        action: 'Add credits to resume OpenAI requests.',
        href: OPENAI_BILLING_URL,
        linkLabel: 'OpenAI billing',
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
    default:
      return {
        action:
          provider === 'openai'
            ? 'Review OpenAI billing settings to resume requests.'
            : provider === 'gemini'
              ? 'Review Gemini billing settings to resume requests.'
              : provider === 'xai'
                ? 'Review xAI billing settings to resume requests.'
                : 'Review the provider billing settings to resume requests.',
      };
  }
}

function Figure({
  label,
  value,
  sub,
  title,
  className,
}: {
  label: string;
  value: ReactNode;
  sub: ReactNode;
  title?: string;
  className?: string;
}) {
  return (
    <div
      className={cx('flex min-w-0 flex-col gap-0.5', className)}
      data-cell={label}
    >
      <dt className="text-body-sm text-text-muted">{label}</dt>
      <dd className="text-figure text-text tabular-nums" title={title}>
        {value}
      </dd>
      {sub === null ? null : (
        <dd className="text-body-sm text-text-faint">{sub}</dd>
      )}
    </div>
  );
}

const NO_READING = (
  <span className="text-text-faint">
    <span aria-hidden="true">—</span>
    <span className="sr-only">No reading</span>
  </span>
);

export function LastBillingRejection({
  rejection,
}: {
  rejection: NonNullable<KeyUsageMonth['last_billing_rejection']>;
}) {
  return (
    <p className="text-body-sm text-text-muted">
      Last billing rejection: {billingStopLabel(rejection.kind)},{' '}
      <RelativeTime compact ts={rejection.observed_at_unix_secs * 1000} />.{' '}
      <span className="text-text-faint">
        Whether billing works now was not checked.
      </span>
    </p>
  );
}

export function CreditStrip({
  provider,
  month,
  provenance,
  isLoading,
  loadError = null,
  onRetry,
  wifRecovery,
  vertexBillingHref,
  balanceAction,
}: {
  provider: ProviderFamily;
  month: KeyUsageMonth | undefined;
  provenance: KeyUsageProvenance | undefined;
  isLoading: boolean;
  /**
   * Why the latest usage request failed. Without figures the strip says so
   * instead of showing 0; with retained figures it says they were not
   * refreshed. The section's one announced refresh surface.
   */
  loadError?: string | null;
  onRetry: () => void;
  wifRecovery?: WifBillingRecovery;
  vertexBillingHref?: string;
  /** Beside the balance, e.g. "Track credit grant". */
  balanceAction?: ReactNode;
}) {
  const { compact, exact, cost } = useNumbers();
  const loading = month === undefined && isLoading;
  const reported = provenance?.source === 'reported';
  const billingHref =
    provider === 'anthropic'
      ? CONSOLE_BILLING_URL
      : provider === 'openai'
        ? OPENAI_BILLING_URL
        : (vertexBillingHref ??
          (provider === 'gemini' ? GEMINI_BILLING_URL : undefined));
  const stop = month?.billing_stop ?? null;
  const pricing =
    provenance?.source === 'estimated'
      ? month?.pricing_completeness
      : undefined;
  const qualifier = month && pricing ? pricingQualifier(month) : undefined;
  const value = <Skeleton as="span" className="inline-block h-7 w-24" />;
  const sub = <Skeleton as="span" className="inline-block h-4 w-20" />;
  return (
    <div data-testid="api-key-credits" className="flex flex-col gap-3">
      <dl className="grid grid-cols-1 gap-x-8 gap-y-5 @min-[14rem]:grid-cols-2 @lg:grid-cols-3">
        <Figure
          label="Tokens"
          title={month ? `${exact(month.tokens)} tokens` : undefined}
          value={loading ? value : month ? compact(month.tokens) : NO_READING}
          sub={
            loading
              ? sub
              : !month
                ? null
                : !reported
                  ? 'cc-lb traffic only'
                  : provider === 'openai'
                    ? 'whole project'
                    : provenance?.attribution === 'workspace'
                      ? 'whole workspace'
                      : provenance?.attribution === 'service_account'
                        ? 'whole service account'
                        : provenance?.project_id
                          ? 'whole project'
                          : null
          }
        />
        <Figure
          label="Cost"
          value={
            loading
              ? value
              : month && !isIndeterminatePricing(pricing)
                ? cost(month.cost_usd_micros)
                : NO_READING
          }
          sub={loading ? sub : month ? (qualifier ?? 'at list price') : null}
        />
        <Figure
          className="@min-[14rem]:col-span-2 @lg:col-span-1"
          label={stop ? 'Billing' : 'Balance'}
          value={
            loading ? (
              value
            ) : stop ? (
              <span
                className={cx(
                  'text-title-section',
                  wifRecovery && loadError
                    ? 'text-warn-text'
                    : 'text-danger-text',
                )}
              >
                {/* The notice above the tabs says why and what to do. */}
                {wifRecovery && loadError ? 'Last known: stopped' : 'Stopped'}
              </span>
            ) : (
              <span className="text-body text-text-muted">
                {provider === 'xai'
                  ? 'xAI does not report it'
                  : 'Not in the provider API'}
              </span>
            )
          }
          sub={
            loading ? (
              sub
            ) : (
              <span className="flex flex-wrap items-center gap-x-4 gap-y-1">
                {stop ? (
                  <span>
                    seen{' '}
                    <RelativeTime
                      compact
                      ts={stop.observed_at_unix_secs * 1000}
                    />
                  </span>
                ) : null}
                {billingHref ? (
                  <ConsoleLink href={billingHref}>Billing</ConsoleLink>
                ) : null}
                {stop ? null : balanceAction}
              </span>
            )
          }
        />
      </dl>
      {stop && wifRecovery ? (
        <p className="flex flex-wrap gap-x-4 gap-y-1 text-body-sm text-text-muted">
          <span>
            Last billing check:{' '}
            {stop.last_probe_at_unix_secs != null ? (
              <RelativeTime compact ts={stop.last_probe_at_unix_secs * 1000} />
            ) : (
              'not recorded'
            )}
          </span>
          <span>
            {wifRecovery === 'disabled' ? (
              'Automatic checks wait until the upstream is turned on'
            ) : wifRecovery === 'auth_blocked' ? (
              'Automatic checks wait until workload identity is fixed'
            ) : loadError ? (
              'Next automatic check unknown'
            ) : stop.next_probe_at_unix_secs != null ? (
              <>
                Next automatic check{' '}
                <RelativeTime
                  compact
                  ts={stop.next_probe_at_unix_secs * 1000}
                />
              </>
            ) : (
              'No automatic check scheduled'
            )}
          </span>
        </p>
      ) : null}
      {!loading && loadError ? (
        <Notice
          tone={month === undefined ? 'danger' : 'warning'}
          title={
            month === undefined
              ? 'This month could not be loaded'
              : 'Usage could not be refreshed'
          }
          action={
            <Button aria-label="Retry this month" onClick={onRetry}>
              Retry
            </Button>
          }
        >
          {month === undefined ? null : (
            <p>These are the last figures that loaded.</p>
          )}
          <NoticeDetails code={loadError} />
        </Notice>
      ) : null}
    </div>
  );
}
