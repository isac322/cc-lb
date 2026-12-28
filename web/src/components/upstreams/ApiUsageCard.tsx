import { type ReactNode, useEffect, useRef, useState } from 'react';
import type {
  CreditGrantUsage,
  DashboardUsageResponse,
  KeyUsageMonth,
  KeyUsageProvenance,
} from '../../lib/api';
import { type Numbers, useNumbers } from '../../lib/numbers';
import type { ProviderFamily } from '../../lib/providers';
import type { TimePreset } from '../../lib/timePresets';
import { CodeBlock } from '../kit/CopyField';
import { DetailSection } from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { Badge, Button } from '../ui/primitives';
import { CreditBudgetEditor } from './CreditBudgetEditor';
import {
  CreditStrip,
  LastBillingRejection,
  type WifBillingRecovery,
} from './CreditStrip';
import { usageFixLine } from './connect/apiKeyCopy';
import { ConsoleLink, QUIET_LINK_CLASS } from './connect/parts';
import { KeyUsageChart } from './KeyUsageChart';

type Props = {
  provider: ProviderFamily;
  data: DashboardUsageResponse | undefined;
  isLoading: boolean;
  range: TimePreset;
  onRangeChange: (r: TimePreset) => void;
  metric: 'tokens' | 'cost';
  onMetricChange: (m: 'tokens' | 'cost') => void;
  /**
   * Where the figures come from and whose they are. Legacy Anthropic
   * provenance and additive provider reporting states share this surface.
   * Omitted when the backend does not report provenance.
   */
  provenance?: KeyUsageProvenance;
  /** This calendar month (UTC) for the credit strip. */
  month?: KeyUsageMonth;
  monthLoading?: boolean;
  /**
   * Why the latest usage request failed. With retained figures they are
   * marked "Not refreshed"; the strip carries the one announced message.
   */
  monthError?: string | null;
  onRetry: () => void;
  /**
   * Vertex AI uses Google Cloud billing rather than Gemini API Studio; set to
   * the console link for the upstream's project.
   */
  vertexBillingHref?: string;
  wifBillingRecovery?: WifBillingRecovery;
  /**
   * Anthropic WIF without `org:admin`: shows the setup progress
   * (`UsageReportSetupProgress`).
   */
  setupProgress?: ReactNode;
  /** The matching header action (`FinishUsageReportSetup`). */
  setupAction?: ReactNode;
  /** Optional operator-entered credit grant envelope. */
  creditGrant?: CreditGrantUsage | null;
  upstream?: { id: string; name: string };
  canEditBudget?: boolean;
  /** Vertex WIF upstreams show a roles/monitoring.viewer note near billing. */
  isVertexWif?: boolean;
  /** Vertex project ID for scoping IAM & gcloud command hints. */
  vertexProjectId?: string | null;
  /** Optional service account email for Vertex WIF IAM binding hints. */
  vertexServiceAccountEmail?: string | null;
  /** Coordinate inline editors with the parent pane. */
  budgetEditorOpen?: boolean;
  onBudgetEditorOpenChange?: (open: boolean) => void;
};

/** `from Dec 17, 2026 to Feb 3, 2027`, on the days the editor holds. */
function grantPeriod(
  {
    tracking_start_unix_secs: start,
    expires_at_unix_secs: end,
  }: CreditGrantUsage,
  utcDay: Numbers['utcDay'],
): string {
  if (end == null) return `from ${utcDay(start, { year: true })}`;
  const sameYear =
    new Date(start * 1000).getUTCFullYear() ===
    new Date(end * 1000).getUTCFullYear();
  return `from ${utcDay(start, { year: !sameYear })} to ${utcDay(end, { year: true })}`;
}

/** Credit an operator tracks: what is left of it, never a cap on spending. */
function CreditGrant({ grant }: { grant: CreditGrantUsage }) {
  const { cost, utcDay } = useNumbers();
  const total = grant.total_amount_usd_micros;
  const left = grant.estimated_remaining_usd_micros;
  const spent = Math.max(0, total - left);
  const expired =
    grant.expires_at_unix_secs != null &&
    grant.expires_at_unix_secs * 1000 < Date.now();
  return (
    <div data-testid="credit-grant-well" className="flex flex-col gap-3">
      <p className="flex flex-wrap items-baseline gap-x-2.5 text-body text-text-muted">
        <span
          data-testid="credit-grant-remaining"
          className="text-figure text-text tabular-nums"
        >
          {cost(left)}
        </span>
        left of {cost(total)}
        {expired ? (
          <Badge>Expired</Badge>
        ) : left <= 0 ? (
          <Badge>Used up</Badge>
        ) : null}
      </p>
      {total > 0 ? (
        <div
          role="img"
          data-testid="credit-grant-meter"
          aria-label={`${cost(spent)} of ${cost(total)} used`}
          className="h-1.5 w-full bg-progress-track"
        >
          <div
            className="h-full bg-text-muted"
            style={{ width: `${Math.min(100, (spent / total) * 100)}%` }}
          />
        </div>
      ) : null}
      <p className="text-body-sm text-text-faint tabular-nums">
        {cost(spent)} used, {grantPeriod(grant, utcDay)}, estimated
      </p>
    </div>
  );
}

function VertexMonitoringHint({
  projectId,
  serviceAccountEmail,
}: {
  projectId?: string | null;
  serviceAccountEmail?: string | null;
}) {
  const iamHref = projectId
    ? `https://console.cloud.google.com/iam-admin/iam?project=${encodeURIComponent(projectId)}`
    : 'https://console.cloud.google.com/iam-admin/iam';
  const gcloudCmd =
    projectId && serviceAccountEmail
      ? `gcloud projects add-iam-policy-binding ${projectId} --member="serviceAccount:${serviceAccountEmail}" --role="roles/monitoring.viewer"`
      : projectId
        ? `gcloud projects add-iam-policy-binding ${projectId} --member="serviceAccount:<SA_EMAIL>" --role="roles/monitoring.viewer"`
        : null;
  return (
    <div className="flex flex-col gap-2">
      <p className="flex flex-wrap items-baseline gap-x-4 gap-y-1 text-body text-text-muted">
        <span>
          To read usage from Google, grant{' '}
          <code className="font-mono text-data text-text">
            roles/monitoring.viewer
          </code>
          .
        </span>
        <ConsoleLink href={iamHref}>Open GCP IAM</ConsoleLink>
      </p>
      {gcloudCmd ? (
        <CodeBlock label="gcloud command" code={gcloudCmd} wrap />
      ) : null}
    </div>
  );
}

/** The Usage tab of everything billed by use: month, credit grant, models. */
export function ApiUsageCard({
  provider,
  data,
  isLoading,
  range,
  onRangeChange,
  metric,
  onMetricChange,
  provenance,
  month,
  monthLoading = false,
  monthError = null,
  onRetry,
  vertexBillingHref,
  wifBillingRecovery,
  setupProgress,
  setupAction,
  creditGrant = null,
  upstream,
  canEditBudget = false,
  isVertexWif = false,
  vertexProjectId = null,
  vertexServiceAccountEmail = null,
  budgetEditorOpen,
  onBudgetEditorOpenChange,
}: Props) {
  const { utcDay } = useNumbers();
  const [ownBudgetOpen, setOwnBudgetOpen] = useState(false);
  const isBudgetOpen = budgetEditorOpen ?? ownBudgetOpen;
  const setBudgetOpen = (next: boolean) => {
    setOwnBudgetOpen(next);
    onBudgetEditorOpenChange?.(next);
  };
  // Closing the editor hands focus to what opens it, and again when saving or
  // removing a grant swaps that button for the other one.
  const openerRef = useRef<HTMLButtonElement>(null);
  const wasOpen = useRef(false);
  const hasGrant = creditGrant !== null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the grant's arrival or removal replaces the button.
  useEffect(() => {
    if (isBudgetOpen) wasOpen.current = true;
    else if (wasOpen.current && document.activeElement === document.body) {
      openerRef.current?.focus({ preventScroll: true });
    }
  }, [isBudgetOpen, hasGrant]);

  const effectiveProvider = provenance?.provider ?? provider;
  const nativeProvider =
    effectiveProvider === 'openai' || effectiveProvider === 'gemini';
  const reportState =
    provenance?.provider_report_state ??
    (provenance?.source !== 'reported' && provenance?.source !== 'estimated'
      ? provenance?.source
      : undefined);
  // A stale provider snapshot is still reported data, never an estimate.
  const reported =
    provenance?.source === 'reported' || provenance?.source === 'stale';
  const stale =
    reported && (provenance?.stale === true || reportState === 'stale');
  // Stopped (Anthropic refuses reports) is a fix-code state; a stale
  // snapshot without it is a transient outage with no fix to offer.
  const stopped = stale && provenance?.stopped === true;
  const estimated = provenance !== undefined && !reported;
  // Setup already says Reported; the first poll is queued.
  const pendingFirstReport =
    estimated && !nativeProvider && provenance?.pending_first_report === true;
  // A background refetch failed while the previous answer stays on screen.
  const notRefreshed = month !== undefined && monthError !== null;

  const reportFailureBadgeLabel =
    estimated && (reportState === 'denied' || reportState === 'failed')
      ? `Reporting ${reportState}`
      : null;

  const reportBadgeLabel = reported
    ? stale
      ? 'Last report'
      : 'Reported'
    : null;

  // Request-log retention can start an estimated month after the 1st.
  const from =
    month && new Date(month.start_unix_secs * 1000).getUTCDate() !== 1
      ? `from ${utcDay(month.start_unix_secs)} (UTC)`
      : undefined;
  const grant =
    creditGrant && !creditGrant.superseded_by_billing_stop ? creditGrant : null;
  const mayEditBudget = canEditBudget && upstream !== undefined;
  const editing = isBudgetOpen && mayEditBudget;
  const showGrant =
    grant !== null || editing || (creditGrant !== null && mayEditBudget);
  return (
    <div data-testid="api-usage-card" className="flex min-w-0 flex-col gap-10">
      <DetailSection
        id="upstream-billing"
        tabIndex={-1}
        className="scroll-mt-16 outline-none"
        title="This month"
        titleAddon={
          <span className="flex flex-wrap items-center gap-1.5">
            {reportBadgeLabel ? <Badge>{reportBadgeLabel}</Badge> : null}
            {reportFailureBadgeLabel ? (
              <Badge>{reportFailureBadgeLabel}</Badge>
            ) : null}
            {estimated && setupProgress ? setupProgress : null}
            {notRefreshed ? <Badge>Not refreshed</Badge> : null}
          </span>
        }
        description={
          pendingFirstReport ? 'reported figures arrive within 5 min' : from
        }
        action={estimated ? setupAction : undefined}
      >
        {stopped && provenance ? (
          <p className="text-body-sm text-text-muted">
            Usage reports stopped.{' '}
            {provenance.report_hint ?? usageFixLine(provenance.key_class)}
          </p>
        ) : reportFailureBadgeLabel && provenance?.report_hint ? (
          <p className="text-body-sm text-text-muted">
            {provenance.report_hint}
          </p>
        ) : null}
        <CreditStrip
          provider={effectiveProvider}
          month={month}
          provenance={provenance}
          isLoading={monthLoading}
          loadError={monthError}
          onRetry={onRetry}
          wifRecovery={wifBillingRecovery}
          vertexBillingHref={vertexBillingHref}
          balanceAction={
            mayEditBudget && !creditGrant && !isBudgetOpen ? (
              <button
                ref={openerRef}
                type="button"
                className={QUIET_LINK_CLASS}
                data-testid="edit-credit-budget-btn"
                onClick={() => setBudgetOpen(true)}
              >
                Track credit grant
              </button>
            ) : undefined
          }
        />
        {!month?.billing_stop && month?.last_billing_rejection ? (
          <LastBillingRejection rejection={month.last_billing_rejection} />
        ) : null}
        {isVertexWif && !reported ? (
          <VertexMonitoringHint
            projectId={vertexProjectId}
            serviceAccountEmail={vertexServiceAccountEmail}
          />
        ) : null}
      </DetailSection>
      {showGrant ? (
        <DetailSection
          title={grant?.label || 'Credit grant'}
          titleAddon={
            <HelpIcon
              label="Whether the credit grant limits spending"
              text="Does not stop spending."
            />
          }
          description={creditGrant ? undefined : 'tracked by hand'}
          action={
            mayEditBudget && !editing ? (
              <Button
                ref={openerRef}
                variant="ghost"
                // Its words, not its padding, meet the edge of the section.
                className="-mr-3 max-w-none!"
                aria-label="Edit credit grant"
                data-testid="edit-credit-budget-btn"
                onClick={() => setBudgetOpen(true)}
              >
                Edit
              </Button>
            ) : undefined
          }
        >
          {editing ? (
            <CreditBudgetEditor
              upstreamId={upstream.id}
              upstreamName={upstream.name}
              creditGrant={creditGrant}
              onClose={() => setBudgetOpen(false)}
            />
          ) : grant ? (
            <CreditGrant grant={grant} />
          ) : (
            <p className="text-body text-text-muted">
              Not shown while billing is stopped.
            </p>
          )}
        </DetailSection>
      ) : null}
      <KeyUsageChart
        data={data}
        loading={data === undefined && isLoading}
        failed={data === undefined && monthError !== null}
        onRetry={onRetry}
        estimated={provenance?.source === 'estimated'}
        range={range}
        onRangeChange={onRangeChange}
        metric={metric}
        onMetricChange={onMetricChange}
      />
    </div>
  );
}
