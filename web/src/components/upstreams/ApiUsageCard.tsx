import { Fingerprint, KeyRound } from 'lucide-react';
import { type ReactNode, useState } from 'react';
import type {
  CreditGrantUsage,
  DashboardUsageResponse,
  KeyUsageMonth,
  KeyUsageProvenance,
  ProviderReportState,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { useNumbers } from '../../lib/numbers';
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
  utcDay,
  type WifBillingRecovery,
} from './CreditStrip';
import { CONSOLE_MEMBERS_URL } from './connect/apiKeyCopy';
import { ConsoleLink, QUIET_LINK_CLASS } from './connect/parts';
import { KeyUsageChart } from './KeyUsageChart';
import { OpenAiReportingDrawer } from './OpenAiReportingDrawer';

const REPORT_STATE_LABEL: Record<ProviderReportState, string> = {
  reported: 'Reported',
  estimated: 'Estimated',
  not_configured: 'Not configured',
  unavailable: 'Unavailable',
  denied: 'Denied',
  not_applicable: 'Not applicable',
  stale: 'Stale',
  failed: 'Failed',
};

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
   * Setup shows its Usage data row (the key is usable: verified and not
   * rejected), so "Get reported usage" has somewhere to point.
   */
  usageModeShown?: boolean;
  /**
   * Vertex AI uses Google Cloud billing rather than Gemini API Studio; set to
   * the console link for the upstream's project.
   */
  vertexBillingHref?: string;
  wifBillingRecovery?: WifBillingRecovery;
  /**
   * Anthropic WIF without `org:admin`: replaces the Estimated badge with the
   * setup progress (`UsageReportSetupProgress`).
   */
  setupProgress?: ReactNode;
  /** The matching header action (`FinishUsageReportSetup`). */
  setupAction?: ReactNode;
  /** Optional operator-entered credit grant envelope. */
  creditGrant?: CreditGrantUsage | null;
  upstreamId?: string;
  upstreamSpecRevision?: number;
  canEditBudget?: boolean;
  /** OpenAI reporting organization ID when known on this upstream. */
  openaiOrgId?: string | null;
  /** OpenAI reporting project ID when known on this upstream. */
  openaiProjectId?: string | null;
  /** Vertex WIF upstreams show a roles/monitoring.viewer note near billing. */
  isVertexWif?: boolean;
  /** Vertex project ID for scoping IAM & gcloud command hints. */
  vertexProjectId?: string | null;
  /** Optional service account email for Vertex WIF IAM binding hints. */
  vertexServiceAccountEmail?: string | null;
  /** Direct action callbacks for `Get reported usage`. */
  onReplaceKey?: () => void;
  onSwitchToWif?: () => void;
  onEditEndpoint?: () => void;
  /** Leads to the Setup row that explains where the figures come from. */
  onShowUsageMode?: () => void;
  onRecheckKey?: () => void;
  /** Optional external control for OpenAI reporting drawer. */
  openaiDrawerOpen?: boolean;
  onOpenaiDrawerOpenChange?: (open: boolean) => void;
  /** Coordinate inline editors with the parent pane. */
  budgetEditorOpen?: boolean;
  onBudgetEditorOpenChange?: (open: boolean) => void;
};

/** Credit an operator tracks: what is left of it, never a cap on spending. */
function CreditGrant({ grant }: { grant: CreditGrantUsage }) {
  const { cost } = useNumbers();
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
          <Badge tone="warn">Expired</Badge>
        ) : left <= 0 ? (
          <Badge tone="warn">Used up</Badge>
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
        {cost(spent)} used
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
  usageModeShown = false,
  vertexBillingHref,
  wifBillingRecovery,
  setupProgress,
  setupAction,
  creditGrant = null,
  upstreamId,
  upstreamSpecRevision,
  canEditBudget = false,
  openaiOrgId = null,
  openaiProjectId = null,
  isVertexWif = false,
  vertexProjectId = null,
  vertexServiceAccountEmail = null,
  onReplaceKey,
  onSwitchToWif,
  onEditEndpoint,
  onShowUsageMode,
  onRecheckKey,
  openaiDrawerOpen: controlledDrawerOpen,
  onOpenaiDrawerOpenChange,
  budgetEditorOpen,
  onBudgetEditorOpenChange,
}: Props) {
  const can = useOrdinaryPermission();
  const { dayLabel } = useNumbers();
  const canUpdateOpenaiOrgKey = can('openai_org_credential:update');
  const [ownDrawerOpen, setOwnDrawerOpen] = useState(false);
  const setOpenaiDrawerOpen = (next: boolean) => {
    setOwnDrawerOpen(next);
    onOpenaiDrawerOpenChange?.(next);
  };
  const [ownBudgetOpen, setOwnBudgetOpen] = useState(false);
  const isBudgetOpen = budgetEditorOpen ?? ownBudgetOpen;
  const setBudgetOpen = (next: boolean) => {
    setOwnBudgetOpen(next);
    onBudgetEditorOpenChange?.(next);
  };
  const [anthropicFixOpen, setAnthropicFixOpen] = useState(false);

  const effectiveProvider = provenance?.provider ?? provider;
  const nativeProvider =
    effectiveProvider === 'openai' || effectiveProvider === 'gemini';
  const providerLabel =
    effectiveProvider === 'openai'
      ? 'OpenAI'
      : effectiveProvider === 'gemini'
        ? 'Gemini'
        : effectiveProvider === 'xai'
          ? 'xAI (Grok)'
          : effectiveProvider === 'anthropic' ||
              provenance?.provider_report_state === undefined
            ? 'Anthropic'
            : 'the provider';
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

  // While the first report is on its way the description says so, instead of
  // an Estimated badge that contradicts Setup.
  const reportFailureBadgeLabel =
    estimated && (reportState === 'denied' || reportState === 'failed')
      ? `Reporting ${REPORT_STATE_LABEL[reportState].toLowerCase()}`
      : null;

  const singleAfterBadgeLabel = reported
    ? stale
      ? 'Last report'
      : 'Reported'
    : pendingFirstReport
      ? null
      : estimated
        ? 'Estimated'
        : reportState && reportState !== 'estimated'
          ? REPORT_STATE_LABEL[reportState]
          : null;

  const handleGetReportedUsage = () => {
    if (provenance?.fix === 'non_anthropic_base_url' && onEditEndpoint) {
      onEditEndpoint();
      return;
    }
    if (
      effectiveProvider === 'anthropic' &&
      (provenance?.key_class === 'workspace_bound' ||
        provenance?.fix === 'key_workspace_scoped_usage_unavailable' ||
        provenance?.fix === 'role_insufficient') &&
      (onReplaceKey || onSwitchToWif || onRecheckKey)
    ) {
      setAnthropicFixOpen((prev) => !prev);
      return;
    }
    onShowUsageMode?.();
  };
  const showOpenaiOrgCta =
    estimated &&
    effectiveProvider === 'openai' &&
    reportState !== 'not_applicable';
  const reportAction = showOpenaiOrgCta ? (
    <Button
      variant="ghost"
      className="relative @xl:-mr-3 @max-xl:-left-3"
      data-testid="openai-get-reported-usage-btn"
      disabled={!canUpdateOpenaiOrgKey}
      title={
        canUpdateOpenaiOrgKey
          ? undefined
          : 'Your role cannot save an OpenAI reporting key'
      }
      onClick={() => setOpenaiDrawerOpen(true)}
    >
      Get reported usage
    </Button>
  ) : estimated &&
    !pendingFirstReport &&
    usageModeShown &&
    reportState !== 'not_applicable' &&
    effectiveProvider !== 'xai' &&
    effectiveProvider !== 'gemini' ? (
    <Button
      variant="ghost"
      className="relative @xl:-mr-3 @max-xl:-left-3"
      aria-expanded={anthropicFixOpen || undefined}
      onClick={handleGetReportedUsage}
    >
      Get reported usage
    </Button>
  ) : undefined;

  // What the figures are and whose they are. Key status and the fix that
  // makes usage reported belong to the notices and Setup.
  const costNote = metric === 'cost' ? ' Cost computed at list price.' : '';
  const caption = nativeProvider
    ? reported
      ? `${stale ? 'Last reported' : 'Reported'} figures for ${provenance?.project_id ? `project ${provenance.project_id}` : 'the provider reporting scope'}.${costNote}`
      : `Proxy estimates cover cc-lb traffic only, not organization totals.${costNote}`
    : reported
      ? provenance?.attribution === 'service_account'
        ? `${stale ? 'Last reported' : 'Reported'} usage for this service account, including traffic outside cc-lb.${costNote}`
        : stale
          ? `Showing the last reported figures — ${provenance?.attribution === 'workspace' ? `all usage in ${provenance.workspace ?? 'the workspace'}` : "all of this key's usage"}.${costNote}`
          : provenance?.attribution === 'workspace'
            ? `All usage in ${provenance.workspace ?? 'the workspace'} — Anthropic can't attribute it to this key.${costNote}`
            : `All of this key's usage, including traffic outside cc-lb.${costNote}`
      : provenance?.fix === 'non_anthropic_base_url'
        ? `Real usage needs api.anthropic.com Admin API access. This upstream points elsewhere → showing estimates only.${costNote}`
        : (provenance?.report_hint ?? (costNote.trim() || null));

  const legacySummaryText =
    nativeProvider || reportState
      ? reported
        ? `${stale ? 'Last figures' : 'Figures'} reported by ${providerLabel}${notRefreshed ? ' · not refreshed' : ''}`
        : `Estimated from cc-lb traffic · provider reporting ${REPORT_STATE_LABEL[reportState ?? 'estimated'].toLowerCase()}`
      : reported
        ? stopped
          ? 'Last tokens reported by Anthropic · reports stopped'
          : stale
            ? "Last tokens reported by Anthropic · Anthropic hasn't answered lately"
            : notRefreshed
              ? 'Tokens reported by Anthropic · not refreshed'
              : 'Tokens reported by Anthropic · updates about every 5 min'
        : pendingFirstReport
          ? 'Reported figures arrive within 5 min'
          : estimated
            ? 'Estimated from cc-lb traffic'
            : 'Token and cost breakdown by model';

  const afterHelpText = (
    <div className="space-y-1">
      {legacySummaryText ? <div>{legacySummaryText}</div> : null}
      {caption ? <div>{caption}</div> : null}
    </div>
  );

  // Request-log retention can start an estimated month after the 1st.
  const period = month
    ? `${utcDay(month.start_unix_secs)} to today (UTC), starts over ${utcDay(month.end_unix_secs)}`
    : 'calendar month (UTC)';
  const grant =
    creditGrant && !creditGrant.superseded_by_billing_stop ? creditGrant : null;
  const mayEditBudget = canEditBudget && upstreamId !== undefined;
  const editing = isBudgetOpen && mayEditBudget;
  const showGrant =
    grant !== null || editing || (creditGrant !== null && mayEditBudget);
  return (
    <div data-testid="api-usage-card" className="flex min-w-0 flex-col gap-10">
      <DetailSection
        title="This month"
        titleAddon={
          <span className="flex flex-wrap items-center gap-1.5">
            {singleAfterBadgeLabel ? (
              <Badge>{singleAfterBadgeLabel}</Badge>
            ) : null}
            {reportFailureBadgeLabel ? (
              <Badge tone="warn">{reportFailureBadgeLabel}</Badge>
            ) : null}
            {estimated && setupProgress ? setupProgress : null}
            {notRefreshed ? <Badge>Not refreshed</Badge> : null}
            <HelpIcon label="API usage provenance" text={afterHelpText} />
          </span>
        }
        description={
          pendingFirstReport ? 'reported figures arrive within 5 min' : period
        }
        action={estimated && setupAction ? setupAction : reportAction}
      >
        {anthropicFixOpen && estimated ? (
          <div
            className="flex flex-col gap-2.5 rounded-md surface-raise px-4 py-3"
            data-testid="anthropic-reported-usage-panel"
          >
            {provenance?.key_class === 'workspace_bound' ||
            provenance?.fix === 'key_workspace_scoped_usage_unavailable' ? (
              <>
                <div>
                  <div>
                    <p className="text-body-sm font-medium text-text">
                      Workspace-bound keys cannot read Anthropic usage reports
                    </p>
                    <p className="mt-0.5 text-caption text-text-muted">
                      Replace with an All workspaces key, or switch to Workload
                      identity with{' '}
                      <code className="font-mono text-data">org:admin</code>.
                    </p>
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  {onReplaceKey ? (
                    <Button
                      variant="primary"
                      iconLeft={<KeyRound />}
                      onClick={() => {
                        setAnthropicFixOpen(false);
                        onReplaceKey();
                      }}
                    >
                      Replace key
                    </Button>
                  ) : null}
                  {onSwitchToWif ? (
                    <Button
                      iconLeft={<Fingerprint />}
                      onClick={() => {
                        setAnthropicFixOpen(false);
                        onSwitchToWif();
                      }}
                    >
                      Switch to workload identity
                    </Button>
                  ) : null}
                  <Button
                    variant="ghost"
                    onClick={() => setAnthropicFixOpen(false)}
                  >
                    Dismiss
                  </Button>
                </div>
              </>
            ) : (
              <>
                <div>
                  <p className="text-body-sm font-medium text-text">
                    Admin role required for Anthropic usage reports
                  </p>
                  <p className="mt-0.5 text-caption text-text-muted">
                    Set the linked account’s organization role to{' '}
                    <strong>Admin</strong> in Anthropic Console, then re-check.
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <ConsoleLink href={CONSOLE_MEMBERS_URL}>
                    Open Console Members
                  </ConsoleLink>
                  {onRecheckKey ? (
                    <Button onClick={onRecheckKey}>Check again</Button>
                  ) : null}
                  <Button
                    variant="ghost"
                    onClick={() => setAnthropicFixOpen(false)}
                  >
                    Dismiss
                  </Button>
                </div>
              </>
            )}
          </div>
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
              label="Credit grant estimate details"
              text="Estimated from spending seen since tracking started, plus what was already spent. It does not stop spending."
            />
          }
          description={
            creditGrant
              ? `${[
                  `from ${utcDay(creditGrant.tracking_start_unix_secs)}`,
                  creditGrant.expires_at_unix_secs != null
                    ? `to ${dayLabel(creditGrant.expires_at_unix_secs)}`
                    : null,
                ]
                  .filter(Boolean)
                  .join(' ')}, estimated`
              : 'tracked by hand'
          }
          action={
            mayEditBudget && !editing ? (
              <Button
                variant="ghost"
                className="relative @xl:-mr-3 @max-xl:-left-3"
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
              upstreamId={upstreamId}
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
      {controlledDrawerOpen === undefined &&
      ownDrawerOpen &&
      canUpdateOpenaiOrgKey ? (
        <OpenAiReportingDrawer
          open
          onOpenChange={setOpenaiDrawerOpen}
          initialOrgId={openaiOrgId}
          initialProjectId={openaiProjectId}
          upstreamId={upstreamId}
          upstreamSpecRevision={upstreamSpecRevision}
          canBindScope={can('upstreams:update')}
          isWif={effectiveProvider === 'openai' && !usageModeShown}
        />
      ) : null}
    </div>
  );
}
