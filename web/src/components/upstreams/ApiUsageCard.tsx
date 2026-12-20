import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { type ReactNode, useMemo, useState } from 'react';
import {
  Area,
  AreaChart,
  CartesianGrid,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts';
import { toast } from 'sonner';
import type {
  CreditGrantUsage,
  DashboardUsageResponse,
  KeyUsageMonth,
  KeyUsageProvenance,
  ProviderReportState,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { getWindowColor } from '../../lib/colors';
import { fmtUsd, fmtUsdCents, splitNum, sumTokens } from '../../lib/format';
import {
  isIndeterminatePricing,
  type PricingCounts,
  pricingQualifier,
  sumBucketPricing,
} from '../../lib/pricingCompleteness';
import type { ProviderFamily } from '../../lib/providers';
import {
  useDeleteUpstreamCreditGrant,
  useUpdateUpstream,
  useUpsertOpenAiOrgReportingCredential,
  useUpsertUpstreamCreditGrant,
} from '../../lib/queries';
import { TIME_PRESET_OPTIONS, type TimePreset } from '../../lib/timePresets';
import {
  CHART_AXIS,
  CHART_CURSOR,
  CHART_GRID,
  SeriesFillGradient,
  useChartId,
} from '../ui/charts';
import { DetailSection } from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import {
  Badge,
  Button,
  buttonClassName,
  EmptyState,
  Field,
  INPUT_CLASS,
  Notice,
  SegmentedControl,
  Skeleton,
} from '../ui/primitives';
import {
  CreditStrip,
  formatCreditGrantSub,
  LastBillingRejection,
  type WifBillingRecovery,
} from './CreditStrip';
import { QUIET_LINK_CLASS } from './connect/parts';

// Model families reuse the quota series tokens so the same model reads in
// the same hue everywhere; anything else cycles through the remaining ones.
const MODEL_FAMILY_SERIES: [string, string][] = [
  ['opus', '7d_opus'],
  ['sonnet', '7d_sonnet'],
  ['haiku', '5h'],
  ['fable', '7d_fable'],
];
const FALLBACK_SERIES = ['7d', '5h', '7d_fable', '7d_sonnet', '7d_opus'];

function modelSeriesColor(model: string, index: number): string {
  const lower = model.toLowerCase();
  const family = MODEL_FAMILY_SERIES.find(([name]) => lower.includes(name));
  return getWindowColor(
    family?.[1] ?? FALLBACK_SERIES[index % FALLBACK_SERIES.length]!,
  ).stroke;
}

/** Anthropic reports usage without a model as `""`; it reads "Other". */
function modelLabel(model: string): string {
  return model === '' ? 'Other' : model;
}

const RANGE_OPTIONS = TIME_PRESET_OPTIONS;
const METRIC_OPTIONS = [
  { value: 'tokens', label: 'Tokens' },
  { value: 'cost', label: 'Cost' },
] as const;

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
  /**
   * Access shows its Usage data row (the key is usable: verified and not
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
  /** Vertex WIF upstreams show a roles/monitoring.viewer note near billing. */
  isVertexWif?: boolean;
};

function unixSecsToDateInput(unixSecs: number | null | undefined): string {
  if (!unixSecs || !Number.isFinite(unixSecs)) return '';
  return new Date(unixSecs * 1000).toISOString().slice(0, 10);
}

function dateInputToUtcMidnightSecs(raw: string): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const parsed = Date.parse(`${trimmed}T00:00:00Z`);
  if (!Number.isFinite(parsed)) return null;
  return Math.floor(parsed / 1000);
}

function CreditMeterBar({ grant }: { grant: CreditGrantUsage }) {
  const total = grant.total_amount_usd_micros;
  if (total <= 0) return null;
  const spent = Math.max(0, total - grant.estimated_remaining_usd_micros);
  const usedPct = Math.min(100, Math.max(0, (spent / total) * 100));
  const toneClass =
    usedPct >= 90 ? 'bg-danger' : usedPct >= 75 ? 'bg-warn' : 'bg-ok';
  return (
    <div
      className="flex flex-col gap-1"
      data-testid="credit-grant-meter"
      aria-label={`Credit usage ${fmtUsdCents(spent)} of ${fmtUsdCents(total)}`}
    >
      <div className="h-1.5 w-full overflow-hidden rounded-full bg-overlay-2">
        <div
          className={`h-full rounded-full transition-all ${toneClass}`}
          style={{ width: `${usedPct}%` }}
        />
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 text-caption text-text-faint tabular-nums">
        <span>{fmtUsdCents(spent)} used</span>
        <span>{fmtUsdCents(total)} total</span>
      </div>
    </div>
  );
}

function CreditBudgetEditor({
  upstreamId,
  creditGrant,
}: {
  upstreamId: string;
  creditGrant: CreditGrantUsage | null;
}) {
  const upsertGrant = useUpsertUpstreamCreditGrant();
  const deleteGrant = useDeleteUpstreamCreditGrant();
  const [budgetOpen, setBudgetOpen] = useState(false);
  const [budgetTotal, setBudgetTotal] = useState('');
  const [budgetBaseline, setBudgetBaseline] = useState('');
  const [budgetLabel, setBudgetLabel] = useState('');
  const [budgetTrackingStart, setBudgetTrackingStart] = useState('');
  const [budgetExpires, setBudgetExpires] = useState('');
  const [budgetError, setBudgetError] = useState<string | null>(null);

  const openBudgetEditor = () => {
    setBudgetTotal(
      creditGrant
        ? String(creditGrant.total_amount_usd_micros / 1_000_000)
        : '',
    );
    setBudgetBaseline(
      creditGrant && creditGrant.baseline_spent_usd_micros > 0
        ? String(creditGrant.baseline_spent_usd_micros / 1_000_000)
        : '',
    );
    setBudgetLabel(creditGrant?.label ?? '');
    setBudgetTrackingStart(
      unixSecsToDateInput(creditGrant?.tracking_start_unix_secs),
    );
    setBudgetExpires(unixSecsToDateInput(creditGrant?.expires_at_unix_secs));
    setBudgetError(null);
    setBudgetOpen(true);
  };

  const saveBudget = async () => {
    const totalUsd = Number(budgetTotal.trim());
    if (!Number.isFinite(totalUsd) || totalUsd <= 0) {
      setBudgetError('Enter a positive USD credit grant total.');
      return;
    }
    const baselineUsd = budgetBaseline.trim()
      ? Number(budgetBaseline.trim())
      : 0;
    if (!Number.isFinite(baselineUsd) || baselineUsd < 0) {
      setBudgetError('Baseline spent must be zero or positive.');
      return;
    }
    const trackingStartUnchanged =
      creditGrant != null &&
      budgetTrackingStart.trim() ===
        unixSecsToDateInput(creditGrant.tracking_start_unix_secs);
    const trackingStartSecs = trackingStartUnchanged
      ? creditGrant.tracking_start_unix_secs
      : budgetTrackingStart.trim()
        ? dateInputToUtcMidnightSecs(budgetTrackingStart)
        : undefined;
    if (budgetTrackingStart.trim() && trackingStartSecs === null) {
      setBudgetError('Enter a valid tracking start date (YYYY-MM-DD).');
      return;
    }
    const expiresUnchanged =
      creditGrant != null &&
      budgetExpires.trim() ===
        unixSecsToDateInput(creditGrant.expires_at_unix_secs);
    const expiresSecs = expiresUnchanged
      ? (creditGrant.expires_at_unix_secs ?? null)
      : budgetExpires.trim()
        ? dateInputToUtcMidnightSecs(budgetExpires)
        : null;
    if (budgetExpires.trim() && expiresSecs === null) {
      setBudgetError('Enter a valid expiry date (YYYY-MM-DD).');
      return;
    }
    setBudgetError(null);
    try {
      await upsertGrant.mutateAsync({
        id: upstreamId,
        body: {
          total_amount_usd_micros: Math.round(totalUsd * 1_000_000),
          baseline_spent_usd_micros: Math.round(baselineUsd * 1_000_000),
          label: budgetLabel.trim() || null,
          ...(trackingStartSecs !== undefined && trackingStartSecs !== null
            ? { tracking_start_unix_secs: trackingStartSecs }
            : {}),
          expires_at_unix_secs: expiresSecs,
        },
      });
      toast.success('Credit budget saved');
      setBudgetOpen(false);
    } catch (err) {
      setBudgetError(
        err instanceof Error ? err.message : 'Could not save credit budget.',
      );
    }
  };

  const clearBudget = async () => {
    setBudgetError(null);
    try {
      await deleteGrant.mutateAsync(upstreamId);
      toast.success('Credit budget removed');
      setBudgetOpen(false);
    } catch (err) {
      setBudgetError(
        err instanceof Error ? err.message : 'Could not remove credit budget.',
      );
    }
  };

  if (!budgetOpen) {
    return (
      <div>
        <Button
          size="sm"
          variant="ghost"
          data-testid="edit-credit-budget-btn"
          onClick={openBudgetEditor}
        >
          {creditGrant ? 'Edit budget' : 'Set credit budget'}
        </Button>
      </div>
    );
  }

  return (
    <div
      className="flex flex-col gap-3 rounded-sm border border-subtle bg-bg-sub p-3"
      data-testid="credit-budget-editor"
    >
      {budgetError ? (
        <Notice tone="danger" role="alert">
          {budgetError}
        </Notice>
      ) : null}
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
        <Field label="Grant total (USD)">
          <Input
            aria-label="Grant total (USD)"
            type="number"
            min="0"
            step="0.01"
            className={INPUT_CLASS}
            value={budgetTotal}
            onChange={(e) => setBudgetTotal(e.target.value)}
          />
        </Field>
        <Field label="Already spent (USD)">
          <Input
            aria-label="Already spent (USD)"
            type="number"
            min="0"
            step="0.01"
            className={INPUT_CLASS}
            value={budgetBaseline}
            placeholder="0"
            onChange={(e) => setBudgetBaseline(e.target.value)}
          />
        </Field>
        <Field label="Label (optional)">
          <Input
            aria-label="Credit grant label"
            className={INPUT_CLASS}
            value={budgetLabel}
            placeholder="Monthly credit"
            onChange={(e) => setBudgetLabel(e.target.value)}
          />
        </Field>
        <Field label="Tracking start (UTC)">
          <Input
            aria-label="Tracking start (UTC)"
            type="date"
            className={INPUT_CLASS}
            value={budgetTrackingStart}
            onChange={(e) => setBudgetTrackingStart(e.target.value)}
          />
        </Field>
        <Field label="Expires (UTC, optional)">
          <div className="flex items-center gap-1.5">
            <Input
              aria-label="Expires (UTC)"
              type="date"
              className={INPUT_CLASS}
              value={budgetExpires}
              onChange={(e) => setBudgetExpires(e.target.value)}
            />
            {budgetExpires ? (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => setBudgetExpires('')}
              >
                Clear
              </Button>
            ) : null}
          </div>
        </Field>
      </div>
      <div className="flex flex-wrap items-center justify-end gap-2">
        {creditGrant ? (
          <Button
            size="sm"
            variant="ghost"
            className="mr-auto"
            disabled={upsertGrant.isPending || deleteGrant.isPending}
            onClick={() => void clearBudget()}
          >
            Clear
          </Button>
        ) : null}
        <Button
          size="sm"
          disabled={upsertGrant.isPending || deleteGrant.isPending}
          onClick={() => setBudgetOpen(false)}
        >
          Cancel
        </Button>
        <Button
          size="sm"
          variant="primary"
          loading={upsertGrant.isPending}
          data-testid="save-credit-budget-btn"
          onClick={() => void saveBudget()}
        >
          Save budget
        </Button>
      </div>
    </div>
  );
}

function OpenAiOrgKeyDrawer({
  initialOrgId,
  upstreamId,
  upstreamSpecRevision,
  canBindScope,
  onClose,
}: {
  initialOrgId: string | null;
  upstreamId?: string;
  upstreamSpecRevision?: number;
  canBindScope: boolean;
  onClose: () => void;
}) {
  const upsertOpenaiOrgKey = useUpsertOpenAiOrgReportingCredential();
  const updateUpstream = useUpdateUpstream({ inlineError: true });
  const [orgInput, setOrgInput] = useState(initialOrgId ?? '');
  const [orgKeyInput, setOrgKeyInput] = useState('');
  const [orgError, setOrgError] = useState<string | null>(null);
  const busy = upsertOpenaiOrgKey.isPending || updateUpstream.isPending;

  const saveOpenaiOrgReportingKey = async () => {
    const trimmedOrg = orgInput.trim();
    const trimmedKey = orgKeyInput.trim();
    if (!trimmedOrg) {
      setOrgError('Enter the OpenAI organization ID (org-...).');
      return;
    }
    if (!trimmedKey) {
      setOrgError('Enter an OpenAI organization admin key (sk-admin-...).');
      return;
    }
    setOrgError(null);
    try {
      await upsertOpenaiOrgKey.mutateAsync({
        orgId: trimmedOrg,
        administrator_key: trimmedKey,
      });
      const needsScopeBind = trimmedOrg !== (initialOrgId ?? '');
      if (needsScopeBind) {
        if (upstreamId && upstreamSpecRevision !== undefined && canBindScope) {
          await updateUpstream.mutateAsync({
            id: upstreamId,
            spec_revision: upstreamSpecRevision,
            body: { openai_org_id: trimmedOrg },
          });
          toast.success(
            `Saved reporting key and bound ${trimmedOrg} to this upstream`,
          );
        } else {
          toast.warning(
            `Saved reporting key for ${trimmedOrg}, but this upstream's openai_org_id is not bound to it yet.`,
          );
        }
      } else {
        toast.success(`Saved reporting key for ${trimmedOrg}`);
      }
      setOrgKeyInput('');
      onClose();
    } catch (err) {
      setOrgError(
        err instanceof Error
          ? err.message
          : 'Could not save OpenAI reporting key.',
      );
    }
  };

  return (
    <div
      className="flex flex-col gap-3 rounded-sm border border-subtle bg-bg-sub p-3"
      data-testid="openai-org-key-drawer"
    >
      {orgError ? (
        <Notice tone="danger" role="alert">
          {orgError}
        </Notice>
      ) : null}
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Field label="OpenAI organization ID">
          <Input
            aria-label="OpenAI organization ID"
            className={INPUT_CLASS}
            placeholder="org-..."
            spellCheck={false}
            value={orgInput}
            disabled={busy}
            onChange={(e) => setOrgInput(e.target.value)}
          />
        </Field>
        <Field label="Admin API key">
          <Input
            aria-label="OpenAI admin API key"
            type="password"
            className={INPUT_CLASS}
            placeholder="sk-admin-..."
            autoComplete="off"
            value={orgKeyInput}
            disabled={busy}
            onChange={(e) => setOrgKeyInput(e.target.value)}
          />
        </Field>
      </div>
      <div className="flex justify-end gap-2">
        <Button size="sm" disabled={busy} onClick={onClose}>
          Cancel
        </Button>
        <Button
          size="sm"
          variant="primary"
          loading={busy}
          data-testid="openai-org-key-drawer-save"
          onClick={() => void saveOpenaiOrgReportingKey()}
        >
          Save reporting key
        </Button>
      </div>
    </div>
  );
}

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
  isVertexWif = false,
}: Props) {
  const can = useOrdinaryPermission();
  const canUpdateOpenaiOrgKey = can('openai_org_credential:update');
  const canBindOpenaiOrgScope = can('upstreams:update');
  const [openaiDrawerOpen, setOpenaiDrawerOpen] = useState(false);
  const showLoading = data === undefined && isLoading;
  const chartId = useChartId();

  const { chartData, pricingByTimestamp, models } = useMemo(() => {
    const bucketsByTs = new Map<number, Record<string, number>>();
    const pricingByTimestamp = new Map<number, Map<string, PricingCounts>>();
    const models = (data?.series ?? []).map((series, index) => ({
      key: `model-${index}`,
      label: modelLabel(series.key),
    }));

    for (const [index, series] of (data?.series ?? []).entries()) {
      const key = models[index].key;
      for (const bucket of series.buckets) {
        const pricing = {
          ...bucket,
          pricing_completeness:
            bucket.pricing_completeness ??
            sumBucketPricing([bucket]).pricing_completeness,
        };
        const ts = bucket.bucket_start_unix_secs;
        if (!bucketsByTs.has(ts)) {
          bucketsByTs.set(ts, { ts });
        }
        const row = bucketsByTs.get(ts)!;
        if (metric === 'cost' && provenance?.source === 'estimated') {
          let byModel = pricingByTimestamp.get(ts);
          if (!byModel) {
            byModel = new Map();
            pricingByTimestamp.set(ts, byModel);
          }
          byModel.set(key, pricing);
        }
        if (metric === 'tokens') {
          row[key] = sumTokens(bucket);
        } else if (
          !(
            provenance?.source === 'estimated' &&
            isIndeterminatePricing(pricing.pricing_completeness)
          )
        ) {
          row[key] = bucket.virtual_cost_micros / 1_000_000;
        }
      }
    }

    return {
      chartData: Array.from(bucketsByTs.values()).sort((a, b) => a.ts - b.ts),
      pricingByTimestamp,
      models,
    };
  }, [data, metric, provenance?.source]);

  const formatXAxis = (ts: number) => {
    const d = new Date(ts * 1000);
    if (range !== '7d') {
      return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
    }
    return d.toLocaleDateString([], { month: 'short', day: 'numeric' });
  };

  const formatYAxis = (val: number) => {
    if (metric === 'cost') {
      return fmtUsd(val * 1_000_000);
    }
    // Compact counts share the app's k/M/B casing (splitNum, like fmtTokens).
    const { value, unit } = splitNum(val);
    return `${value}${unit}`;
  };

  const formatTooltip = (val: number, pricing?: PricingCounts) => {
    if (metric === 'cost') {
      const amount = fmtUsd(val * 1_000_000);
      if (pricing?.pricing_completeness !== 'partial') return amount;
      const qualifier = pricingQualifier(pricing);
      return `${amount}${qualifier ? ` (${qualifier})` : ''}`;
    }
    return val.toLocaleString();
  };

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
  // Access already says Reported; the first poll is queued (plan R2-4).
  const pendingFirstReport =
    estimated && !nativeProvider && provenance?.pending_first_report === true;
  // A background refetch failed while the previous answer stays on screen.
  const notRefreshed = month !== undefined && monthError !== null;
  const nativeBillingStop = nativeProvider && month?.billing_stop != null;
  const monthState =
    provenance?.source === 'estimated'
      ? month?.pricing_completeness
      : undefined;
  const monthQualifier =
    monthState && month ? pricingQualifier(month) : undefined;

  // The header holds only the provenance badge; chart controls sit in the
  // toolbar row above the chart. While the first report is on its way the
  // description says so instead of an Estimated badge contradicting Access.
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
  const goToUsageMode = () => {
    const row = document.querySelector<HTMLElement>(
      '[data-testid="api-key-usage-mode"]',
    );
    row?.scrollIntoView({ block: 'center' });
    row?.focus();
  };

  const showOpenaiOrgCta =
    estimated &&
    effectiveProvider === 'openai' &&
    reportState !== 'not_applicable' &&
    canUpdateOpenaiOrgKey;

  const action = showOpenaiOrgCta ? (
    <SdkButton
      type="button"
      className={buttonClassName('ghost', 'sm')}
      data-testid="openai-get-reported-usage-btn"
      onClick={() => setOpenaiDrawerOpen((prev) => !prev)}
    >
      Get reported usage
    </SdkButton>
  ) : estimated &&
    !pendingFirstReport &&
    usageModeShown &&
    reportState !== 'not_applicable' &&
    provenance?.provider !== 'xai' &&
    provider !== 'xai' ? (
    <SdkButton
      type="button"
      className={buttonClassName('ghost', 'sm')}
      onClick={goToUsageMode}
    >
      Get reported usage
    </SdkButton>
  ) : undefined;

  // What the figures are and whose they are. Key status and the fix that
  // makes usage reported belong to the pane notice and Access.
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

  return (
    <DetailSection
      span="full"
      data-testid="api-usage-card"
      title="API usage"
      titleAddon={
        <>
          {estimated && setupProgress ? (
            setupProgress
          ) : singleAfterBadgeLabel ? (
            <Badge>{singleAfterBadgeLabel}</Badge>
          ) : null}
          {notRefreshed ? <Badge>Not refreshed</Badge> : null}
          <HelpIcon label="API usage provenance" text={afterHelpText} />
        </>
      }
      description={
        pendingFirstReport ? 'Reported figures arrive within 5 min' : undefined
      }
      action={estimated && setupAction ? setupAction : action}
    >
      <div className="flex flex-col gap-4">
        {openaiDrawerOpen && showOpenaiOrgCta ? (
          <OpenAiOrgKeyDrawer
            initialOrgId={openaiOrgId}
            upstreamId={upstreamId}
            upstreamSpecRevision={upstreamSpecRevision}
            canBindScope={canBindOpenaiOrgScope}
            onClose={() => setOpenaiDrawerOpen(false)}
          />
        ) : null}
        {nativeProvider && !nativeBillingStop ? (
          <div className="flex flex-col gap-2">
            <p className="text-caption text-text-faint">This month (UTC)</p>
            {monthLoading && !month ? (
              <Skeleton className="h-5 w-40" />
            ) : (
              <dl
                className={
                  creditGrant && !creditGrant.superseded_by_billing_stop
                    ? 'grid grid-cols-2 gap-4 @md:grid-cols-3'
                    : 'grid grid-cols-2 gap-4'
                }
              >
                <div>
                  <dt className="text-caption text-text-faint">Tokens used</dt>
                  <dd className="text-body font-medium tabular-nums">
                    {month ? month.tokens.toLocaleString() : 'No reading'}
                  </dd>
                </div>
                <div className="border-l border-subtle pl-4">
                  <dt className="text-caption text-text-faint">
                    Cost at list price
                  </dt>
                  <dd className="text-body font-medium tabular-nums">
                    {month
                      ? isIndeterminatePricing(monthState)
                        ? '—'
                        : fmtUsd(month.cost_usd_micros)
                      : 'No reading'}
                  </dd>
                  {isIndeterminatePricing(monthState) ||
                  monthState === 'partial' ? (
                    <dd className="text-caption text-text-faint">
                      {monthQualifier}
                    </dd>
                  ) : null}
                </div>
                {creditGrant && !creditGrant.superseded_by_billing_stop ? (
                  <div className="col-span-2 border-t border-border-row pt-3 @md:col-span-1 @md:border-l @md:border-t-0 @md:border-subtle @md:pl-4 @md:pt-0">
                    <dt className="text-caption text-text-faint">
                      Est. remaining
                    </dt>
                    <dd
                      className="text-body font-medium tabular-nums text-text"
                      data-testid="credit-grant-remaining"
                    >
                      {fmtUsdCents(creditGrant.estimated_remaining_usd_micros)}{' '}
                      est. remaining
                    </dd>
                    <dd className="text-caption text-text-muted">
                      {formatCreditGrantSub(
                        creditGrant,
                        provenance?.source === 'reported'
                          ? 'Reported'
                          : 'Estimated',
                      )}
                    </dd>
                  </div>
                ) : null}
              </dl>
            )}
            {monthError ? (
              <p role="alert" className="text-caption text-warn-text">
                {month ? 'Usage not refreshed' : 'Usage unavailable'}
              </p>
            ) : null}
            {effectiveProvider === 'openai' ? (
              <a
                className={QUIET_LINK_CLASS}
                href="https://platform.openai.com/settings/organization/billing/overview"
                target="_blank"
                rel="noopener noreferrer"
              >
                OpenAI billing and credits
              </a>
            ) : effectiveProvider === 'gemini' && !vertexBillingHref ? (
              <a
                className={QUIET_LINK_CLASS}
                href="https://aistudio.google.com/docs/billing#monitor-usage"
                target="_blank"
                rel="noopener noreferrer"
              >
                Gemini usage and billing in AI Studio
              </a>
            ) : vertexBillingHref ? (
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                <a
                  className={QUIET_LINK_CLASS}
                  href={vertexBillingHref}
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  Google Cloud credits and billing
                </a>
                {isVertexWif ? (
                  <span className="text-caption text-text-faint">
                    Grant{' '}
                    <span className="font-mono">roles/monitoring.viewer</span>{' '}
                    for Cloud Monitoring metrics.
                  </span>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : (
          <CreditStrip
            provider={provider}
            month={month}
            provenance={provenance}
            creditGrant={creditGrant}
            isLoading={monthLoading}
            loadError={monthError}
            wifRecovery={wifBillingRecovery}
            vertexBillingHref={vertexBillingHref}
          />
        )}
        {!month?.billing_stop && month?.last_billing_rejection ? (
          <LastBillingRejection rejection={month.last_billing_rejection} />
        ) : null}
        {creditGrant && !creditGrant.superseded_by_billing_stop ? (
          <CreditMeterBar grant={creditGrant} />
        ) : null}
        {canEditBudget && upstreamId ? (
          <CreditBudgetEditor
            upstreamId={upstreamId}
            creditGrant={creditGrant}
          />
        ) : null}
        <div className="flex flex-col gap-3 border-t border-border-row pt-4">
          <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
            <div className="flex flex-wrap items-center gap-2">
              <SegmentedControl
                ariaLabel="Time range"
                value={range}
                onChange={onRangeChange}
                options={RANGE_OPTIONS}
              />
              <SegmentedControl
                ariaLabel="Metric"
                value={metric}
                onChange={onMetricChange}
                options={METRIC_OPTIONS}
              />
            </div>
            {showLoading || chartData.length > 0 ? (
              <div
                data-testid="api-usage-legend-slot"
                className="flex min-h-[28px] flex-wrap items-center gap-x-4 gap-y-1 text-caption"
              >
                {!showLoading && chartData.length > 0
                  ? models.map((model, index) => {
                      const lastBucket = chartData[chartData.length - 1];
                      const val = lastBucket ? lastBucket[model.key] || 0 : 0;
                      const pricing = lastBucket
                        ? pricingByTimestamp.get(lastBucket.ts)?.get(model.key)
                        : undefined;
                      const partial =
                        pricing?.pricing_completeness === 'partial';
                      const qualifier = partial
                        ? pricingQualifier(pricing)
                        : undefined;
                      return (
                        <div
                          key={model.key}
                          className="flex items-center gap-1.5"
                        >
                          <span
                            aria-hidden="true"
                            className="size-2.5 shrink-0 rounded-xs"
                            style={{
                              backgroundColor: modelSeriesColor(
                                model.label,
                                index,
                              ),
                            }}
                          />
                          <span className="text-text-muted">{model.label}</span>
                          <span
                            className="tabular-nums text-text"
                            title={qualifier}
                            aria-label={
                              qualifier
                                ? `${fmtUsd(val * 1_000_000)} (${qualifier})`
                                : undefined
                            }
                          >
                            {metric === 'cost' &&
                            provenance?.source === 'estimated' &&
                            lastBucket?.[model.key] === undefined
                              ? '—'
                              : partial
                                ? fmtUsd(val * 1_000_000)
                                : formatTooltip(val)}

                            {qualifier ? (
                              <span className="sr-only">{` (${qualifier})`}</span>
                            ) : null}
                          </span>
                        </div>
                      );
                    })
                  : null}
              </div>
            ) : null}
          </div>
          {!showLoading && chartData.length === 0 ? (
            <EmptyState title="No usage in selected range" />
          ) : (
            <div className="h-64 w-full">
              {showLoading ? (
                <Skeleton className="h-full w-full" />
              ) : (
                <ResponsiveContainer width="100%" height="100%">
                  <AreaChart
                    data={chartData}
                    margin={{ top: 10, right: 10, left: 0, bottom: 0 }}
                  >
                    <CartesianGrid {...CHART_GRID} />
                    <XAxis
                      {...CHART_AXIS}
                      dataKey="ts"
                      tickFormatter={formatXAxis}
                      minTickGap={60}
                    />
                    <YAxis
                      {...CHART_AXIS}
                      tickFormatter={formatYAxis}
                      tickCount={3}
                      width={48}
                    />
                    <Tooltip
                      labelFormatter={(label) => formatXAxis(label as number)}
                      formatter={(value: unknown, name: unknown, item) => [
                        formatTooltip(
                          Number(value ?? 0),
                          pricingByTimestamp
                            .get(Number(item.payload?.ts))
                            ?.get(String(item.dataKey)),
                        ),
                        String(name),
                      ]}
                      cursor={CHART_CURSOR}
                    />
                    <defs>
                      {models.map((model, index) => (
                        <SeriesFillGradient
                          key={model.key}
                          id={`${chartId}-${index}`}
                          color={modelSeriesColor(model.label, index)}
                        />
                      ))}
                    </defs>
                    {models.map((model, index) => (
                      <Area
                        key={model.key}
                        type="monotone"
                        dataKey={model.key}
                        name={model.label}
                        stackId="1"
                        stroke={modelSeriesColor(model.label, index)}
                        fill={`url(#${chartId}-${index})`}
                        fillOpacity={1}
                        strokeWidth={1.5}
                        connectNulls={false}
                        isAnimationActive={false}
                      />
                    ))}
                  </AreaChart>
                </ResponsiveContainer>
              )}
            </div>
          )}
        </div>
      </div>
    </DetailSection>
  );
}
