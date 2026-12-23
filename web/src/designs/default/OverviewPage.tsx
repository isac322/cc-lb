import { Link, useNavigate, useSearch } from '@tanstack/react-router';
import { slider } from '@ui-sdk/core/slider';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { usePart, usePrimitive } from '@ui-sdk/react/primitive';
import { ArrowDown, ArrowUp, Coins } from 'lucide-react';
import {
  memo,
  type PointerEvent,
  type ReactNode,
  useEffect,
  useMemo,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import {
  Area,
  AreaChart,
  CartesianGrid,
  ReferenceLine,
  usePlotArea,
  XAxis,
  YAxis,
} from 'recharts';
import {
  FirstRunChecklist,
  useFirstRunIncomplete,
} from '../../components/onboarding/FirstRunChecklist';
import { OnboardingLink } from '../../components/onboarding/OnboardingLink';
import {
  BreakdownPopover,
  fmtTokens,
} from '../../components/ui/BreakdownPopover';
import { CostFigure } from '../../components/ui/CostFigure';
import {
  CHART_AXIS,
  CHART_GRID,
  SeriesFillGradient,
  SPARKLINE_SECONDARY_DASH,
  Sparkline,
  useChartId,
} from '../../components/ui/charts';
import { HelpIcon } from '../../components/ui/HelpIcon';
import { MetricCell } from '../../components/ui/MetricCell';
import { DocumentFrame } from '../../components/ui/PageFrame';
import { PermissionState } from '../../components/ui/PermissionState';
import { ProviderLogo } from '../../components/ui/ProviderLogo';
import {
  Button,
  cx,
  INPUT_SM_CLASS,
  SECTION_LINK_CLASS,
  Section,
  SegmentedControl,
  Skeleton,
} from '../../components/ui/primitives';
import {
  FeedLiveStatus,
  RequestEventsFeed,
} from '../../components/ui/RequestEventsFeed';
import {
  EmptyValue,
  Table,
  TableCell,
  TableEmptyRow,
  TableHead,
  TableHeadCell,
} from '../../components/ui/Table';
import { UsageMeter } from '../../components/ui/UsageMeter';
import {
  addBucketCostMicros,
  type CostComponentMicros,
  costCategorySegments,
  emptyCostComponents,
  sumCostMicros,
} from '../../components/ui/usage/costCategories';
import {
  OAuthReconnectSummary,
  UpstreamApplyFailureSummary,
} from '../../components/upstreams/OAuthReconnectNotice';
import {
  GEMINI_GROUP_PLACEHOLDER_TEXT,
  type GeminiGroupPlaceholderState,
  POOL_RETENTION_UNAVAILABLE_TEXT,
  type PoolRetentionSource,
  poolGroupPlaceholders,
  poolRetainedAccounts,
} from '../../components/upstreams/quotaWindowVisibility';
import {
  UpstreamUsageTable,
  useUpstreamUsageData,
} from '../../components/upstreams/UpstreamUsageTable';
import {
  type CreditPoolHistory,
  isPermissionDenied,
  MUSE_QUOTA_WINDOWS,
  type PoolHistoryWindowResponse,
  type RequestEventKind,
  windowLabel,
  XAI_QUOTA_WINDOWS,
} from '../../lib/api';
import { categoricalColor, getWindowColor } from '../../lib/colors';
import { formatCreditInteger, hasCreditHistory } from '../../lib/creditHistory';
import {
  cacheHitRatio,
  cacheMissRatio,
  formatCount,
  formatRate,
  splitNum,
  sumTokens,
} from '../../lib/format';
import { useTimezone } from '../../lib/locale';
import {
  isIndeterminatePricing,
  type PricingCounts,
  pricingQualifier,
  sumBucketPricing,
  sumPricingCounts,
} from '../../lib/pricingCompleteness';
import {
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
  requestEventKindsForProvider,
} from '../../lib/providers';
import {
  usePrincipalNameMap,
  usePrincipals,
  useSubscriptionQuotaPoolHistory,
  useSummary,
  useUsage,
} from '../../lib/queries';
import {
  formatQuotaPercent,
  QUOTA_SEVERITY_TEXT_CLASS,
  type QuotaSeverity,
  quotaSeverity,
} from '../../lib/quotaSeverity';
import {
  TIME_PRESET_OPTIONS,
  TIME_PRESET_SECONDS,
  type TimePreset,
  useSharedTimeRange,
} from '../../lib/timePresets';
import { formatInTimezone } from '../../lib/timezone';
import { useRequestEventsFeed } from '../../lib/useRequestEventsFeed';
import { PrincipalUsageRow } from '../../overview/PrincipalUsageRow';
import {
  accountsReadingPhrase,
  buildPoolQuotaChartData,
  formatResetIn,
  missingCapacityUpstreams,
  POOL_QUOTA_WINDOWS,
  type PoolQuotaChartRow,
  type PoolQuotaLatest,
  type PoolQuotaWindow,
  poolQuotaPointAt,
  poolQuotaResponseLatest,
  poolQuotaWindowsPresent,
  poolWindowPace,
  poolWindowResets,
  poolWindowStaleNotes,
} from '../../routes/-overviewPoolQuota';

type Range = TimePreset;
const RANGE_OPTIONS = TIME_PRESET_OPTIONS;
const RANGE_SECONDS = TIME_PRESET_SECONDS;
// The backend accepts one request with a comma-separated event-kind set. This
// keeps provider feeds filtered before pagination and in live-tail matching.
export const overviewEventFilters = (provider?: ProviderFamily) => ({
  event_kind_set: overviewEventKinds(provider),
});

export function overviewEventKinds(
  provider?: ProviderFamily,
): readonly RequestEventKind[] {
  const providers = provider === undefined ? PROVIDER_FAMILIES : [provider];
  return [
    ...new Set(
      providers
        .flatMap((family) => requestEventKindsForProvider(family))
        .filter((kind) => !kind.endsWith('count_tokens')),
    ),
  ];
}

const stepFor = (r: Range): 'hour' | 'minute' =>
  r === '7d' || r === '24h' ? 'hour' : 'minute';

const providerPoolWindows = (provider: ProviderFamily | undefined): string => {
  if (provider === 'openai') return '5h,7d';
  if (provider === 'gemini') return GEMINI_POOL_CHART_WINDOWS.join(',');
  if (provider === 'xai') return XAI_QUOTA_WINDOWS.join(',');
  if (provider === 'muse') return MUSE_QUOTA_WINDOWS.join(',');
  return POOL_QUOTA_WINDOWS.join(',');
};
const OPENAI_POOL_CHART_WINDOWS = ['5h', '7d'] as const;
const GEMINI_POOL_CHART_WINDOWS = [
  'gemini_5h',
  'gemini_7d',
  'third_party_5h',
  'third_party_7d',
] as const;
const GEMINI_POOL_WINDOW_LABELS = {
  gemini_5h: windowLabel('gemini_5h'),
  gemini_7d: windowLabel('gemini_7d'),
  third_party_5h: windowLabel('third_party_5h'),
  third_party_7d: windowLabel('third_party_7d'),
} as const;

function fmtMs(n: number | undefined | null): string {
  if (n == null) return '—';
  if (n >= 1000) return `${(n / 1000).toFixed(2)}s`;
  return `${Math.round(n)}ms`;
}
function fmtChartTick(unix: number): string {
  const d = new Date(unix * 1000);
  return `${d.getMonth() + 1}/${d.getDate()} ${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}
function fmtChartTooltip(unix: number): string {
  const d = new Date(unix * 1000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

/** One bucket of a KPI chart: the shared hover index addresses this array. */
export type KpiChartPoint = {
  timestamp: number;
  value: number | null;
  valueLabel?: string;
  /** Second series value for the bucket; null where it is undefined (gap). */
  secondaryValue?: number | null;
};

/**
 * Optional second series drawn over the primary area as a dashed line on its
 * own scale (the sparkline shows shape; the legend and readout carry figures).
 * A tile with a second series reads each readout row as a self-describing
 * figure with its unit (`formatChartValue` and `format` include the unit),
 * behind the same swatch as the legend.
 */
type KpiSecondarySeries = {
  color: string;
  format: (value: number | null) => string;
  /** Fixed scale of the second series; auto from zero when omitted. */
  domain?: [number, number];
};

const NO_KPI_POINTS: readonly KpiChartPoint[] = [];

/** One-decimal percent of a 0–100 value. */
function fmtPercent(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value)) return '—';
  return `${value.toFixed(1)}%`;
}
function fmtCostKpi(micros: number): string {
  if (!Number.isFinite(micros) || micros < 0) return '—';
  return `$${(micros / 1_000_000).toFixed(2)}`;
}

function fmtErrorPercent(value: number): string {
  return `${value.toFixed(2)}%`;
}

// KPI series are data, not status: they draw in neutral ink. Only the error
// rate turns danger, and only when there are errors to report. Tokens is the
// one two-series tile: total tokens in the neutral KPI ink, and the cache
// miss ratio (0-100 on its own scale) as a dashed amber line, the color that
// marks cache writes in the request tables.
const KPI_SERIES_COLOR = 'var(--color-text-muted)';
const TOKENS_CACHE_MISS_COLOR = 'var(--color-series-cache-create-5m)';

const TOKENS_CACHE_MISS_SERIES: KpiSecondarySeries = {
  color: TOKENS_CACHE_MISS_COLOR,
  format: (value) => `${fmtPercent(value)} cache miss`,
  domain: [0, 100],
};

function fmtTokensReadout(value: number): string {
  return `${fmtTokens(value)} tokens`;
}

/**
 * KPI tile values never truncate: counts at or past a million shrink to
 * `splitNum`'s compact unit (same `k`/`M`/`B` the tables use) and the exact
 * figure rides in `title` and screen-reader text.
 */
function fmtRateKpi(reqPerSec: number): {
  value: string;
  exact: string | null;
} {
  const compact = reqPerSec >= 1_000_000;
  const num = splitNum(Math.round(reqPerSec));
  return {
    value: compact ? `${num.value}${num.unit}/s` : formatRate(reqPerSec),
    exact: compact ? `${formatCount(Math.round(reqPerSec))} requests/s` : null,
  };
}

/**
 * "── Tokens 45.2k  ┄┄ Cache miss 12.3%" under the Tokens value: names both
 * chart series with the range figures. Wraps to two lines when the tile is
 * narrow rather than truncating a figure.
 */
function TokensLegend({ cacheMissPct }: { cacheMissPct: number | null }) {
  return (
    <div
      className="flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-0.5 text-caption tabular-nums text-text-muted"
      data-testid="overview-kpi-tokens-legend"
    >
      <span className="inline-flex h-4 items-center gap-1.5 whitespace-nowrap">
        <LegendSwatch stroke={KPI_SERIES_COLOR} strokeWidth={2} />
        <span className="text-text-faint">Total</span>
      </span>
      <span className="inline-flex h-4 items-center gap-1.5 whitespace-nowrap">
        <LegendSwatch
          stroke={TOKENS_CACHE_MISS_COLOR}
          strokeWidth={2}
          strokeDasharray={SPARKLINE_SECONDARY_DASH}
        />
        Cache miss <span className="text-text">{fmtPercent(cacheMissPct)}</span>
      </span>
    </div>
  );
}

/**
 * 1px left rules between the five traffic readouts at each grid width
 * (2 columns, then 3, then 5): a rule sits before every item that is not
 * first in its row.
 */
const KPI_CELL_CLASS = [
  '',
  'border-l border-row pl-4',
  'sm:border-l sm:border-row sm:pl-4',
  'border-l border-row pl-4 sm:border-l-0 sm:pl-0 xl:border-l xl:pl-4',
  'sm:border-l sm:border-row sm:pl-4',
] as const;

export function ValueTile({
  label,
  value,
  valueExact,
  legend,
  sub,
  chartId,
  spark,
  sparkColor,
  chartLabel,
  formatChartValue = String,
  secondary,
  activeIndex = null,
  onActiveIndexChange,
  loading = false,
  className,
}: {
  label: string;
  value: React.ReactNode;
  /**
   * Full-precision rendering of `value`, shown to screen readers and as the
   * hover `title` whenever the visible figure is a compacted form.
   */
  valueExact?: string | null;
  /** Series legend under the value, for a tile that draws two series. */
  legend?: React.ReactNode;
  sub?: React.ReactNode;
  chartId: string;
  spark?: readonly KpiChartPoint[];
  sparkColor?: string;
  chartLabel?: string;
  formatChartValue?: (value: number) => string;
  secondary?: KpiSecondarySeries;
  activeIndex?: number | null;
  onActiveIndexChange?: (index: number | null) => void;
  loading?: boolean;
  /** Cell geometry from the parent grid (dividers, column span). */
  className?: string;
}) {
  const points = spark ?? NO_KPI_POINTS;
  const color = sparkColor ?? KPI_SERIES_COLOR;
  const hasChart = !loading && points.length > 0;
  const activeIdx =
    hasChart && activeIndex != null
      ? Math.min(Math.max(activeIndex, 0), points.length - 1)
      : null;
  const activePoint = activeIdx == null ? null : points[activeIdx];

  const values = useMemo(() => points.map((point) => point.value), [points]);
  const secondaryValues = useMemo(
    () =>
      secondary
        ? points.map((point) => point.secondaryValue ?? null)
        : undefined,
    [points, secondary],
  );
  const secondaryColor = secondary?.color;
  const secondaryDomain = secondary?.domain;
  // Memoized so a hover on any sibling tile does not re-render Recharts.
  const chart = useMemo(
    () => (
      <Sparkline
        color={color}
        data={values}
        showZero
        secondary={
          secondaryValues && secondaryColor
            ? {
                data: secondaryValues,
                color: secondaryColor,
                domain: secondaryDomain,
              }
            : undefined
        }
      />
    ),
    [color, values, secondaryValues, secondaryColor, secondaryDomain],
  );

  // Bucket position across the plot, matching Sparkline's x axis.
  const activeX =
    activeIdx == null
      ? null
      : `${points.length > 1 ? (activeIdx / (points.length - 1)) * 100 : 50}%`;

  const handleMove = (event: React.MouseEvent<HTMLDivElement>) => {
    if (!onActiveIndexChange || points.length === 0) return;
    const rect = event.currentTarget.getBoundingClientRect();
    const ratio = rect.width > 0 ? (event.clientX - rect.left) / rect.width : 0;
    const clamped = Math.min(Math.max(ratio, 0), 1);
    onActiveIndexChange(Math.round(clamped * (points.length - 1)));
  };

  return (
    <div
      className={cx('relative flex min-w-0 flex-col gap-1.5', className)}
      data-testid={`overview-kpi-${chartId}`}
      data-slot="kpi-tile"
    >
      <span className="truncate text-label text-text-muted">{label}</span>
      <div
        className="flex h-9 min-w-0 items-center justify-between gap-2"
        data-slot="value"
      >
        {loading ? (
          <Skeleton className="h-8 w-20" />
        ) : (
          <span
            className="inline-flex min-w-0 max-w-full items-baseline text-display tabular-nums text-text"
            title={valueExact ?? undefined}
          >
            <span className="min-w-0 truncate">{value}</span>
            {valueExact != null ? (
              <span className="sr-only">{` (${valueExact})`}</span>
            ) : null}
          </span>
        )}
      </div>
      {legend !== undefined ? (
        loading ? (
          <Skeleton className="h-4 w-28" />
        ) : (
          legend
        )
      ) : null}
      {sub !== undefined ? (
        <div
          className="flex h-4 items-center truncate text-caption text-text-muted"
          data-slot="sub"
        >
          {loading ? <Skeleton className="h-3 w-20" /> : sub}
        </div>
      ) : null}
      {activePoint ? (
        <div
          className="glass-strong pointer-events-none absolute inset-x-2 bottom-10 z-10 flex flex-col gap-0.5 rounded-md px-2 py-1.5"
          data-testid={`overview-kpi-tooltip-${chartId}`}
        >
          <span className="truncate text-caption leading-none tabular-nums text-text-faint">
            {fmtChartTooltip(activePoint.timestamp)}
          </span>
          {secondary ? (
            <>
              <span className="inline-flex min-w-0 items-center gap-1.5 text-caption leading-none tabular-nums text-text">
                <LegendSwatch stroke={color} strokeWidth={2} />
                <span className="truncate">
                  {formatChartValue(activePoint.value ?? 0)}
                </span>
              </span>
              <span className="inline-flex min-w-0 items-center gap-1.5 text-caption leading-none tabular-nums text-text">
                <LegendSwatch
                  stroke={secondary.color}
                  strokeWidth={2}
                  strokeDasharray={SPARKLINE_SECONDARY_DASH}
                />
                <span className="truncate">
                  {secondary.format(activePoint.secondaryValue ?? null)}
                </span>
              </span>
            </>
          ) : (
            <span className="text-caption tabular-nums text-text">
              {activePoint.valueLabel ??
                `${chartLabel ?? label} ${formatChartValue(activePoint.value ?? 0)}`}
            </span>
          )}
        </div>
      ) : null}
      <div className="mt-auto h-8 shrink-0 pt-1" data-slot="sparkline">
        {loading ? (
          <Skeleton className="h-7" />
        ) : hasChart ? (
          <div
            // Keep the pointer on this stable box when polling replaces SVG paths.
            className="relative h-full w-full [&_*]:pointer-events-none"
            data-testid={`overview-kpi-chart-${chartId}`}
            onMouseLeave={() => onActiveIndexChange?.(null)}
            onMouseMove={handleMove}
          >
            {chart}
            {activeX != null ? (
              <div
                aria-hidden="true"
                className="pointer-events-none absolute inset-y-0 w-px -translate-x-1/2 bg-border-strong"
                style={{ left: activeX }}
              />
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  );
}

export type TopPrincipal = PricingCounts & {
  id: string;
  name: string;
  /** Authoritative rollup cost for the window, in micros. */
  cost_micros: number;
  /**
   * Per-category cost summed over the window, or null when no bucket recorded
   * any — legacy windows say so in the breakdown instead of an invented split.
   */
  cost_components_micros: CostComponentMicros | null;
  tokens: number;
  /**
   * Cache read over every prompt token (cache read + cache create + uncached
   * input), 0-1 (`cacheHitRatio`); null when the principal sent no prompt
   * tokens in the window.
   */
  cache_hit_ratio: number | null;
  requests: number;
  /** Share of every principal's cost in the window, 0-100. */
  share_pct: number | null;
};

/** Rows the ranking shows before "Show all N principals" expands it. */
export const TOP_PRINCIPAL_ROWS = 10;

type TopPrincipalSortKey = 'requests' | 'tokens' | 'hit' | 'cost';
type SortDirection = 'asc' | 'desc';

const TOP_PRINCIPAL_SORT_VALUE: Record<
  TopPrincipalSortKey,
  (principal: TopPrincipal) => number | null
> = {
  requests: (principal) => principal.requests,
  tokens: (principal) => principal.tokens,
  hit: (principal) => principal.cache_hit_ratio,
  cost: (principal) =>
    isIndeterminatePricing(principal.pricing_completeness)
      ? null
      : principal.cost_micros,
};

/**
 * Sorted copy: the chosen figure, then cost (desc) and name as tie-breaks. A
 * principal without the figure (no prompt tokens for Cache hit) sorts last in
 * either direction: it has no reading to rank.
 */
function sortTopPrincipals(
  principals: readonly TopPrincipal[],
  key: TopPrincipalSortKey,
  direction: SortDirection,
): TopPrincipal[] {
  const value = TOP_PRINCIPAL_SORT_VALUE[key];
  const sign = direction === 'desc' ? -1 : 1;
  return [...principals].sort((a, b) => {
    const left = value(a);
    const right = value(b);
    if (left == null && right == null) return a.name.localeCompare(b.name);
    const byValue =
      left == null || right == null
        ? Number(left == null) - Number(right == null)
        : sign * (left - right);
    return (
      byValue || b.cost_micros - a.cost_micros || a.name.localeCompare(b.name)
    );
  });
}

/**
 * Whole percent rounded down, like the request table's `hit`: a partial hit
 * never reads `100%`.
 */
function fmtCacheHit(ratio: number): string {
  return `${Math.floor(ratio * 100)}%`;
}

const PRINCIPAL_USD_FORMATTER = new Intl.NumberFormat('en-US', {
  minimumFractionDigits: 2,
  maximumFractionDigits: 2,
});

const PRINCIPAL_EXACT_COST_FORMATTER = new Intl.NumberFormat('en-US', {
  minimumFractionDigits: 4,
  maximumFractionDigits: 6,
});

function formatPrincipalCostMicros(micros: number): string {
  const usd = micros / 1_000_000;
  if (
    !Number.isFinite(micros) ||
    micros < 0 ||
    micros > Number.MAX_SAFE_INTEGER ||
    !Number.isFinite(usd) ||
    usd > Number.MAX_SAFE_INTEGER
  ) {
    return '—';
  }
  return `$${PRINCIPAL_EXACT_COST_FORMATTER.format(usd)}`;
}

function fmtPrincipalCost(totalMicros: number): string {
  const usd = totalMicros / 1_000_000;
  if (
    !Number.isFinite(totalMicros) ||
    totalMicros < 0 ||
    totalMicros > Number.MAX_SAFE_INTEGER ||
    !Number.isFinite(usd) ||
    usd > Number.MAX_SAFE_INTEGER
  ) {
    return '—';
  }
  return `$${PRINCIPAL_USD_FORMATTER.format(usd)}`;
}

/**
 * Cache efficiency cue, not a quota or SLO: misses increase cost, so lower
 * ratios receive stronger attention while missing prompt data stays neutral.
 */
function principalCacheHitClass(ratio: number | null): string {
  if (ratio == null || !Number.isFinite(ratio)) return 'text-text-muted';
  if (ratio >= 0.9) return 'text-text';
  if (ratio >= 0.8) return 'text-warn-text';
  return 'text-danger-text';
}

/**
 * Unit-only hues are categorical, not severity signals. Keep the numeric
 * value in primary ink so scale is read from the figure first.
 */
const PRINCIPAL_TOKEN_UNIT_COLORS = {
  k: categoricalColor(200).text,
  M: categoricalColor(255).text,
  B: categoricalColor(305).text,
} as const;

function PrincipalTokenFigure({ tokens }: { tokens: number }) {
  const { value, unit } = splitNum(tokens);
  const unitColor = unit ? PRINCIPAL_TOKEN_UNIT_COLORS[unit] : undefined;
  return (
    <span className="inline-flex w-[5.5ch] shrink-0 justify-end tabular-nums">
      <span className="text-text">{value}</span>
      <span
        className="w-[1.5ch] shrink-0 text-left"
        style={unitColor ? { color: unitColor } : undefined}
      >
        {unit}
      </span>
    </span>
  );
}

const PRINCIPAL_COST_NOTE =
  'Unsplit / total-only (unlisted models, server tools, images, or legacy rows)';

/**
 * The principal's cost over a bar of what it paid for, in the request
 * table's cost categories, order and colors (`costCategorySegments`), with
 * the same hover / Enter breakdown. Cost the recorded categories do not
 * account for (unlisted models, server tools, images, or legacy rows)
 * draws as the neutral Unsplit / total-only tail; a window with no split at
 * all leaves bare track and says so in the breakdown.
 */
function PrincipalCostCell({
  principal,
  maxTotalMicros,
}: {
  principal: TopPrincipal;
  maxTotalMicros: number;
}) {
  const totalMicros = principal.cost_micros;
  const components = principal.cost_components_micros;
  const unattributedMicros = components
    ? Math.max(0, totalMicros - sumCostMicros(components))
    : 0;
  const segments = components
    ? costCategorySegments(components, unattributedMicros)
    : [];
  // Keep the ranking scannable at two decimals; the trigger and breakdown
  // retain the full micros value, up to six fractional digits.
  const indeterminate = isIndeterminatePricing(principal.pricing_completeness);
  const qualifier = pricingQualifier(principal);
  const partial = principal.pricing_completeness === 'partial';
  const text = indeterminate ? '—' : fmtPrincipalCost(totalMicros);
  const exactText = indeterminate
    ? `${qualifier} for this window`
    : `${formatPrincipalCostMicros(totalMicros)}${partial ? ` (${qualifier})` : ''}`;

  return (
    <MetricCell
      className="@4xl/principals:w-36"
      label={`${principal.name} cost ${exactText}, show breakdown`}
      popover={
        <div data-testid="top-principal-cost-details">
          <BreakdownPopover
            title="Cost"
            note={
              indeterminate
                ? exactText
                : [
                    partial ? qualifier : undefined,
                    components ? undefined : PRINCIPAL_COST_NOTE,
                  ]
                    .filter(Boolean)
                    .join('. ') || undefined
            }
            rows={(indeterminate ? [] : segments).map((segment) => ({
              label: segment.label,
              value: segment.value,
              color: segment.color,
              fmt: formatPrincipalCostMicros,
            }))}
            footer={
              indeterminate
                ? undefined
                : {
                    label: 'Total',
                    value: totalMicros,
                    fmt: formatPrincipalCostMicros,
                  }
            }
          />
          {partial && segments.some((segment) => segment.value > 0) ? (
            <p className="text-caption text-text-faint">{qualifier}</p>
          ) : null}
          {!indeterminate && unattributedMicros > 0 ? (
            <p className="text-caption text-text-faint">
              {PRINCIPAL_COST_NOTE}
            </p>
          ) : null}
        </div>
      }
      segments={indeterminate ? [] : segments}
      total={totalMicros}
      maxTotal={maxTotalMicros}
    >
      {indeterminate ? (
        <span data-slot="cost" className="text-text-faint">
          —
        </span>
      ) : (
        <CostFigure text={text} />
      )}
    </MetricCell>
  );
}

/**
 * A sortable numeric column header: the whole label is the button, the
 * active column carries its direction arrow and `aria-sort`.
 */
function SortableHeadCell({
  label,
  sortKey,
  activeKey,
  direction,
  onSort,
  className,
}: {
  label: string;
  sortKey: TopPrincipalSortKey;
  activeKey: TopPrincipalSortKey;
  direction: SortDirection;
  onSort: (key: TopPrincipalSortKey) => void;
  className?: string;
}) {
  const active = sortKey === activeKey;
  const Arrow = direction === 'desc' ? ArrowDown : ArrowUp;
  return (
    <TableHeadCell
      aria-sort={
        active ? (direction === 'desc' ? 'descending' : 'ascending') : 'none'
      }
      // Figures get room in a wide list so they do not end up stranded far
      // right of short names.
      className={cx('@4xl/principals:w-36', className)}
      numeric
    >
      <SdkButton
        className={cx(
          'inline-flex items-center gap-1 rounded-sm transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
          // Phones: a 40px touch target inside the 36px header row.
          'max-md:-my-3 max-md:py-3',
          active && 'text-text',
        )}
        onClick={() => onSort(sortKey)}
        type="button"
      >
        {active ? (
          <Arrow aria-hidden="true" className="size-3" strokeWidth={1.75} />
        ) : null}
        {label}
      </SdkButton>
    </TableHeadCell>
  );
}

/**
 * Requests, Tokens and Cache hit drop below `sm`: Principal, Cost and Share
 * stay, and the cache hit folds into the name cell's second line.
 */
const TOP_PRINCIPAL_OPTIONAL_CELL = 'max-sm:hidden';

export function TopPrincipalsSection({
  rangeWords,
  principals,
  idleCount = 0,
  loading,
  suppressEmpty = false,
  emptyFallback,
}: {
  /** The range as the control words it, e.g. "last 24h". */
  rangeWords: string;
  /** Every principal with requests in the range, in any order. */
  principals: readonly TopPrincipal[];
  /** Known principals with no requests in the range: a footnote, not rows. */
  idleCount?: number;
  loading: boolean;
  suppressEmpty?: boolean;
  emptyFallback?: ReactNode;
}) {
  const [sortKey, setSortKey] = useState<TopPrincipalSortKey>('cost');
  const [direction, setDirection] = useState<SortDirection>('desc');
  const [expanded, setExpanded] = useState(false);
  const [query, setQuery] = useState('');
  const hasIncompleteCost = principals.some(
    (principal) =>
      isIndeterminatePricing(principal.pricing_completeness) ||
      principal.pricing_completeness === 'partial',
  );

  // Keep the reference over the whole active dataset: sorting, expanding and
  // filtering change the visible rows, never the meaning of their bar width.
  const maxTotalMicros = useMemo(
    () =>
      principals.reduce((max, principal) => {
        const cost = Number.isFinite(principal.cost_micros)
          ? Math.max(0, principal.cost_micros)
          : 0;
        return Math.max(max, cost);
      }, 0),
    [principals],
  );

  const sorted = useMemo(
    () => sortTopPrincipals(principals, sortKey, direction),
    [principals, sortKey, direction],
  );
  const canExpand = sorted.length > TOP_PRINCIPAL_ROWS;
  const showAll = expanded && canExpand;
  const needle = query.trim().toLowerCase();
  const rows = showAll
    ? needle
      ? sorted.filter((principal) =>
          principal.name.toLowerCase().includes(needle),
        )
      : sorted
    : sorted.slice(0, TOP_PRINCIPAL_ROWS);

  const handleSort = (key: TopPrincipalSortKey) => {
    if (key === sortKey) {
      setDirection((current) => (current === 'desc' ? 'asc' : 'desc'));
    } else {
      setSortKey(key);
      setDirection('desc');
    }
  };
  const collapse = () => {
    setExpanded(false);
    setQuery('');
  };

  // From a 56rem list every column fits, so a fixed layout can honour the
  // figure column widths and hand the rest to Principal; narrower, the auto
  // layout lets Principal absorb what the visible figures leave.
  const table = (
    <Table className="@4xl/principals:table-fixed md:[&_td:first-child]:pl-6 md:[&_td:last-child]:pr-6 md:[&_th:first-child]:pl-6 md:[&_th:last-child]:pr-6">
      <TableHead sticky={showAll}>
        <tr>
          <TableHeadCell>Principal</TableHeadCell>
          <SortableHeadCell
            activeKey={sortKey}
            className={TOP_PRINCIPAL_OPTIONAL_CELL}
            direction={direction}
            label="Requests"
            onSort={handleSort}
            sortKey="requests"
          />
          <SortableHeadCell
            activeKey={sortKey}
            className={TOP_PRINCIPAL_OPTIONAL_CELL}
            direction={direction}
            label="Tokens"
            onSort={handleSort}
            sortKey="tokens"
          />
          <SortableHeadCell
            activeKey={sortKey}
            className={TOP_PRINCIPAL_OPTIONAL_CELL}
            direction={direction}
            label="Cache hit"
            onSort={handleSort}
            sortKey="hit"
          />
          <SortableHeadCell
            activeKey={sortKey}
            direction={direction}
            label="Cost"
            onSort={handleSort}
            sortKey="cost"
          />
          <TableHeadCell
            className={
              hasIncompleteCost
                ? '@4xl/principals:w-36'
                : '@4xl/principals:w-24'
            }
            numeric
          >
            {hasIncompleteCost ? 'Known-cost share' : 'Share'}
          </TableHeadCell>
        </tr>
      </TableHead>
      <tbody>
        {rows.length === 0 ? (
          <TableEmptyRow colSpan={6}>
            {`No principals match "${query.trim()}"`}
          </TableEmptyRow>
        ) : (
          rows.map((principal) => {
            return (
              <PrincipalUsageRow
                principalId={principal.id}
                key={principal.id}
                className="cursor-pointer hover:bg-hover-bg"
                data-testid="top-principal-row"
              >
                <TableCell className="w-full max-w-0">
                  <Link
                    data-principal-link
                    className="block truncate rounded-sm text-text underline decoration-transparent underline-offset-4 transition-colors hover:decoration-border-strong focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 sm:max-md:-my-2.5 sm:max-md:py-2.5"
                    search={{ selectedId: principal.id }}
                    title={principal.name}
                    to="/principals"
                  >
                    {principal.name}
                  </Link>
                  <span
                    className={cx(
                      'block text-caption tabular-nums sm:hidden',
                      principalCacheHitClass(principal.cache_hit_ratio),
                    )}
                    data-slot="principal-cache-hit"
                  >
                    {principal.cache_hit_ratio == null
                      ? 'No prompt tokens'
                      : `${fmtCacheHit(principal.cache_hit_ratio)} cache hit`}
                  </span>
                </TableCell>
                <TableCell className={TOP_PRINCIPAL_OPTIONAL_CELL} numeric>
                  {formatCount(principal.requests)}
                </TableCell>
                <TableCell className={TOP_PRINCIPAL_OPTIONAL_CELL} numeric>
                  <PrincipalTokenFigure tokens={principal.tokens} />
                </TableCell>
                <TableCell className={TOP_PRINCIPAL_OPTIONAL_CELL} numeric>
                  {principal.cache_hit_ratio == null ? (
                    <EmptyValue label="No prompt tokens" />
                  ) : (
                    <span
                      className={principalCacheHitClass(
                        principal.cache_hit_ratio,
                      )}
                    >
                      {fmtCacheHit(principal.cache_hit_ratio)}
                    </span>
                  )}
                </TableCell>
                <PrincipalCostCell
                  principal={principal}
                  maxTotalMicros={maxTotalMicros}
                />
                <TableCell className="text-text-muted" numeric>
                  {fmtPercent(
                    isIndeterminatePricing(principal.pricing_completeness)
                      ? null
                      : principal.share_pct,
                  )}
                </TableCell>
              </PrincipalUsageRow>
            );
          })
        )}
      </tbody>
    </Table>
  );

  return (
    <UsageBlock
      action={
        <Link
          className={OVERVIEW_LINK_CLASS}
          search={{ sort: 'active' }}
          to="/principals"
        >
          View all principals
        </Link>
      }
      bleed
      testId="overview-top-principals"
      title="Top principals"
    >
      {loading ? (
        <div
          aria-hidden="true"
          className="flex flex-col px-4 md:px-6"
          data-slot="principal-list"
        >
          {Array.from({ length: 5 }).map((_, index) => (
            <div
              key={index}
              className="flex h-10 items-center gap-3 border-t border-row first:border-t-0"
              data-testid="top-principal-skeleton-row"
            >
              <Skeleton className="h-4 w-2/5" />
              <Skeleton className="ml-auto h-4 w-16" />
              <Skeleton className="h-1 w-24 rounded-none" />
            </div>
          ))}
        </div>
      ) : principals.length === 0 ? (
        emptyFallback ? (
          <div className="px-4 pb-3 md:px-6 md:pb-3">{emptyFallback}</div>
        ) : suppressEmpty ? null : (
          <p className="px-4 text-body text-text-muted md:px-6">
            {`No usage in the ${rangeWords}`}
          </p>
        )
      ) : (
        <div
          className="@container/principals flex flex-col"
          data-slot="principal-list"
        >
          {showAll ? (
            <div className="border-b border-row px-4 pb-3 md:px-6">
              <Input
                aria-label="Filter principals by name"
                className={cx(INPUT_SM_CLASS, 'w-full sm:w-64')}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Escape' && query !== '') {
                    event.preventDefault();
                    setQuery('');
                  }
                }}
                placeholder="Filter by name"
                type="search"
                value={query}
              />
            </div>
          ) : null}
          {showAll ? (
            <div
              className="max-h-[28rem] overflow-y-auto"
              data-testid="top-principals-scroll"
            >
              {table}
            </div>
          ) : (
            table
          )}
          {canExpand || idleCount > 0 ? (
            <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 border-t border-row px-4 py-2.5 md:px-6">
              <span
                className="min-w-0 text-caption tabular-nums text-text-faint"
                data-testid="top-principals-idle-note"
              >
                {idleCount > 0
                  ? `${formatCount(idleCount)} idle ${idleCount === 1 ? 'principal' : 'principals'}`
                  : null}
              </span>
              {canExpand ? (
                <Button
                  aria-expanded={showAll}
                  onClick={showAll ? collapse : () => setExpanded(true)}
                  size="sm"
                  variant="ghost"
                >
                  {showAll
                    ? `Show top ${TOP_PRINCIPAL_ROWS}`
                    : `Show all ${formatCount(sorted.length)} principals`}
                </Button>
              ) : null}
            </div>
          ) : null}
        </div>
      )}
    </UsageBlock>
  );
}

/**
 * One region inside the Usage group: an h3 title row, then the content.
 * `titleAddon` sits right after the title (e.g. a help icon). `bleed` drops
 * the horizontal inset so a table can run edge to edge inside the frame (its
 * cells keep the same inset); below `md`, where the group has no frame, the
 * content sits at the page inset and a bled table reaches the screen edges.
 */
export function UsageBlock({
  title,
  titleAddon,
  subtitle,
  action,
  bleed = false,
  testId,
  children,
}: {
  title: string;
  titleAddon?: ReactNode;
  subtitle?: ReactNode;
  action?: ReactNode;
  bleed?: boolean;
  testId?: string;
  children: ReactNode;
}) {
  return (
    <section
      aria-label={title}
      className={cx(
        'flex min-w-0 flex-col gap-4 py-5 md:py-6',
        // Phones: a bled table runs to the screen edges; its cells and the
        // title keep the 16px page inset.
        bleed ? 'pb-2 max-md:-mx-4 md:pb-3' : 'md:px-6',
      )}
      data-testid={testId}
    >
      <header
        className={cx(
          'flex flex-wrap justify-between gap-x-4 gap-y-2',
          subtitle ? 'items-start' : 'items-center',
          bleed && 'px-4 md:px-6',
        )}
      >
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <h3 className="text-title-card text-text">{title}</h3>
            {titleAddon}
          </div>
          {subtitle ? (
            <p className="mt-0.5 text-body-sm text-text-muted">{subtitle}</p>
          ) : null}
        </div>
        {action ? <div className="flex-shrink-0">{action}</div> : null}
      </header>
      {children}
    </section>
  );
}

/** Text link on the ground: ink with an underline rule that turns brand on hover. 44px tall on phones. */
const OVERVIEW_LINK_CLASS =
  'inline-flex items-center rounded-sm text-body text-text underline decoration-border-strong underline-offset-4 transition-colors hover:decoration-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-md:min-h-11';

/** "10-01 09:00" in the viewer's timezone. */
function formatMonthDayTime(unixSecs: number, timeZone: string): string {
  return formatInTimezone(unixSecs * 1000, timeZone)
    .slice(5)
    .replace('T', ' ');
}

/** Numeral ink for a quota figure: default ink until pace-relative warn / danger. */
const QUOTA_VALUE_CLASS: Record<QuotaSeverity, string> = {
  ...QUOTA_SEVERITY_TEXT_CLASS,
  none: 'text-text-faint',
  ok: 'text-text',
};

function UpstreamsUsageSection({ provider }: { provider?: ProviderFamily }) {
  return <ProviderUsageAreas provider={provider} />;
}

function ProviderUsageAreas({ provider }: { provider?: ProviderFamily }) {
  const usage = useUpstreamUsageData(provider);
  // Without `upstreams:read` there is no list to count; say so instead of "0".
  const denied = isPermissionDenied(usage.inventoryError);
  return (
    <Section
      title="Upstreams"
      titleAddon={
        <span className="inline-flex items-center gap-1.5">
          {!usage.isLoading && !denied ? (
            <span className="text-caption font-normal tabular-nums text-text-faint">
              {formatCount(usage.rows.length)}
            </span>
          ) : null}
          <HelpIcon
            label="Upstreams snapshot info"
            text="Used per window, as last observed (not limited to the usage range above)."
          />
        </span>
      }
      action={
        <Link className={SECTION_LINK_CLASS} to="/upstreams">
          Manage upstreams
        </Link>
      }
    >
      {denied ? (
        <PermissionState headingLevel={3} />
      ) : (
        <UpstreamUsageTable
          data={usage}
          empty={
            <p className="text-body text-text-muted">
              No upstreams configured.
            </p>
          }
        />
      )}
    </Section>
  );
}

type PoolQuotaChartProps = {
  data: PoolQuotaChartRow[];
  rangeStartUnix: number;
  rangeEndUnix: number;
  latest: PoolQuotaLatest;
  windows?: readonly PoolQuotaWindow[];
};

/**
 * Pool windows draw as filled areas: the shared vertical gradient
 * (`SeriesFillGradient`, 2× series fill opacity at the top, transparent at
 * the bottom) under a 1.5px stroke. Fills paint in one pass and every stroke
 * in a second pass on top, so a lower window's stroke is never covered by an
 * upper window's fill.
 */
const POOL_STROKE_WIDTH = 1.5;
const POOL_QUOTA_WINDOWS_DRAW_ORDER: readonly PoolQuotaWindow[] = [
  'xai_monthly',
  '7d',
  '7d_fable',
  'xai_weekly',
  'muse_7d',
  '5h',
  'muse_5h',
];

/** Filled square chip in a quota window's color: its legend identity. */
function WindowChip({ window }: { window: PoolQuotaWindow }) {
  return (
    <span
      aria-hidden="true"
      className="inline-block size-2.5 shrink-0 rounded-xs"
      data-slot="window-chip"
      style={{ backgroundColor: getWindowColor(window).fill }}
    />
  );
}

function LegendSwatch({
  stroke,
  strokeWidth = 1.5,
  strokeDasharray,
}: {
  stroke: string;
  strokeWidth?: number;
  strokeDasharray?: string;
}) {
  return (
    <svg aria-hidden="true" className="shrink-0" height="4" width="16">
      <line
        stroke={stroke}
        strokeDasharray={strokeDasharray}
        strokeWidth={strokeWidth}
        x1="0"
        x2="16"
        y1="2"
        y2="2"
      />
    </svg>
  );
}

const PLAN_WEIGHT_NOTE =
  "Each upstream's usage counts in proportion to its plan size relative to Claude Pro (Pro 1×, Max 5× counts 5×). Unknown plans count as Pro. Routing is not affected.";
const EQUAL_WEIGHT_NOTE =
  'Each upstream counts equally toward the pool figure. Routing is not affected.';

/** Help text for a pool's weighting, plus any upstreams whose share is unknown. */
export function PoolWeightingHelp({
  weighting,
  missingCapacity = 0,
}: {
  weighting: 'plan' | 'equal';
  missingCapacity?: number;
}) {
  return (
    <>
      <span className="block font-medium">
        {weighting === 'equal'
          ? 'Equal-weighted across upstreams'
          : 'Plan-weighted across upstreams'}
      </span>
      <span className="block">
        {weighting === 'equal' ? EQUAL_WEIGHT_NOTE : PLAN_WEIGHT_NOTE}
      </span>
      {missingCapacity > 0 ? (
        <span className="mt-1 block text-warn-text">
          {`Capacity unknown for ${formatCount(missingCapacity)} upstream${missingCapacity === 1 ? '' : 's'}`}
        </span>
      ) : null}
    </>
  );
}

/**
 * Per legend window, every caveat on its figure: stale readings and, for
 * Gemini, accounts whose `/latest` reading comes from an earlier poll.
 */
export function poolWindowCaveats(
  windows: readonly PoolQuotaWindow[],
  stale: Partial<Record<PoolQuotaWindow, string>>,
  retention: PoolRetentionSource | undefined,
): Partial<Record<PoolQuotaWindow, string[]>> {
  const counts =
    retention && !retention.error ? poolRetainedAccounts(retention) : null;
  const caveats: Partial<Record<PoolQuotaWindow, string[]>> = {};
  for (const window of windows) {
    const notes: string[] = [];
    const staleNote = stale[window];
    if (staleNote) notes.push(staleNote);
    if (retention?.error) notes.push(POOL_RETENTION_UNAVAILABLE_TEXT);
    const retained = counts?.get(window) ?? 0;
    if (retained > 0)
      notes.push(`${accountsReadingPhrase(retained)} from an earlier poll`);
    if (notes.length > 0) caveats[window] = notes;
  }
  return caveats;
}

/**
 * The Overview's lead: how pool usage moved over the selected range, with
 * each window's current `N% used` and next reset in the legend. Weighting
 * sits behind the title's help icon; stale or retained readings sit behind a
 * warning icon on the affected legend row.
 */
const PoolQuotaUsage = memo(function PoolQuotaUsage({
  chart,
  liveHistory,
  reportedWeighting,
  loading,
  windowLabels,
  windows,
  legendWindows,
  placeholders,
  retention,
  creditHistory,
  provider,
}: {
  chart: PoolQuotaChartProps;
  liveHistory?: readonly PoolHistoryWindowResponse[];
  reportedWeighting?: 'plan' | 'equal';
  loading: boolean;
  windowLabels?: Partial<Record<PoolQuotaWindow, string>>;
  windows?: readonly PoolQuotaWindow[];
  /** Legend rows: the plotted windows plus Gemini group placeholders. */
  legendWindows?: readonly PoolQuotaWindow[];
  placeholders?: Partial<Record<PoolQuotaWindow, GeminiGroupPlaceholderState>>;
  /** Gemini only: per-upstream `/latest` rows for retained-reading caveats. */
  retention?: PoolRetentionSource;
  creditHistory?: CreditPoolHistory;
  /** Scoped provider: its weighting applies until history reports one. */
  provider?: ProviderFamily;
}) {
  const { effective: timeZone } = useTimezone();
  const resets = poolWindowResets(liveHistory);
  const paces = poolWindowPace(liveHistory);
  const missingCapacity = missingCapacityUpstreams(liveHistory);
  const weighting =
    reportedWeighting === 'equal' ||
    (reportedWeighting == null &&
      provider !== undefined &&
      provider !== 'anthropic')
      ? 'equal'
      : 'plan';
  const scopedWindows = windows ?? chart.windows ?? POOL_QUOTA_WINDOWS;
  const rowWindows = legendWindows ?? scopedWindows;
  const caveats = loading
    ? {}
    : poolWindowCaveats(
        rowWindows,
        poolWindowStaleNotes(liveHistory),
        retention,
      );
  return (
    <div aria-busy={loading} className="min-w-0" data-testid="pool-quota-card">
      <UsageBlock
        title="Pool quota usage"
        titleAddon={
          <HelpIcon
            label="How the pool figure is weighted"
            text={
              <PoolWeightingHelp
                missingCapacity={missingCapacity}
                weighting={weighting}
              />
            }
          />
        }
      >
        <PoolQuotaLegend
          caveats={caveats}
          credits={creditHistory}
          latest={chart.latest}
          resets={resets}
          paces={paces}
          nowUnixSecs={chart.rangeEndUnix}
          timeZone={timeZone}
          loading={loading}
          windowLabels={windowLabels}
          placeholders={placeholders}
          windows={rowWindows}
        />
        <div
          className="relative h-[200px] w-full min-w-0 md:h-[240px] lg:h-[320px]"
          data-testid="pool-quota-chart-slot"
        >
          {loading ? (
            <Skeleton className="absolute inset-0 h-full w-full" />
          ) : (
            <PoolQuotaThemedChart
              seriesData={chart.data}
              rangeStartUnix={chart.rangeStartUnix}
              rangeEndUnix={chart.rangeEndUnix}
              windows={scopedWindows}
              windowLabels={windowLabels}
            />
          )}
        </div>
      </UsageBlock>
    </div>
  );
});

const POOL_QUOTA_WINDOW_SET = new Set<string>(POOL_QUOTA_WINDOWS);
const POOL_MINUTE_SECS = 60;

type PoolQuotaScrubberProps = {
  seriesData: readonly PoolQuotaChartRow[];
  rangeStartUnix: number;
  rangeEndUnix: number;
  windows: readonly PoolQuotaWindow[];
  windowLabels?: Partial<Record<PoolQuotaWindow, string>>;
};

function PoolQuotaHover({
  host,
  ...props
}: PoolQuotaScrubberProps & { host: HTMLDivElement }) {
  const plot = usePlotArea();
  const firstMinute = Math.ceil(props.rangeStartUnix / POOL_MINUTE_SECS);
  const lastMinute = Math.floor(props.rangeEndUnix / POOL_MINUTE_SECS);
  if (!plot || plot.width <= 0 || firstMinute > lastMinute) return null;

  return createPortal(
    <div
      className="absolute z-20 has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-accent"
      data-slot="pool-history-hover"
      style={{
        left: plot.x,
        top: plot.y,
        width: plot.width,
        height: plot.height,
      }}
    >
      <PoolQuotaScrubber
        {...props}
        firstMinute={firstMinute}
        lastMinute={lastMinute}
      />
    </div>,
    host,
  );
}

function PoolQuotaScrubber({
  seriesData,
  rangeStartUnix,
  rangeEndUnix,
  windows,
  windowLabels,
  firstMinute,
  lastMinute,
}: PoolQuotaScrubberProps & { firstMinute: number; lastMinute: number }) {
  const [selected, setSelected] = useState<number | null>(null);
  const minute = Math.max(
    firstMinute,
    Math.min(lastMinute, selected ?? lastMinute),
  );
  const unix = minute * POOL_MINUTE_SECS;
  const point = poolQuotaPointAt(seriesData, unix);
  const offset = (unix - rangeStartUnix) / (rangeEndUnix - rangeStartUnix);
  const label = fmtChartTooltip(unix);
  const values = windows.map((window) => {
    const value = point?.[window];
    return {
      window,
      label: windowLabels?.[window] ?? windowLabel(window),
      used: value != null ? `${formatQuotaPercent(value)} used` : '—',
    };
  });
  const handle = usePrimitive(slider, {
    min: firstMinute,
    max: lastMinute,
    value: minute,
    largeStep: 1,
    onValueChange: (value) => {
      if (typeof value === 'number') setSelected(value);
    },
  });
  // The stepped plot uses the preceding minute, not the slider's nearest step.
  const hoverMinute = (event: PointerEvent<HTMLInputElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (rect.width <= 0) return;
    const ratio = (event.clientX - rect.left) / rect.width;
    const at = Math.floor(
      (rangeStartUnix + ratio * (rangeEndUnix - rangeStartUnix)) /
        POOL_MINUTE_SECS,
    );
    setSelected(Math.max(firstMinute, Math.min(lastMinute, at)));
  };
  const input = usePart(
    handle,
    'thumb-input',
    { id: '0', index: 0 },
    {
      'aria-label': 'Pool quota history minute',
      dir: 'ltr',
      onBlur: () => setSelected(null),
      onFocus: () => setSelected((value) => value ?? lastMinute),
      onPointerLeave: () => setSelected(null),
      onPointerDown: (event) => {
        if (event.button === 0) {
          event.preventDefault();
          event.currentTarget.focus({ preventScroll: true });
        }
        hoverMinute(event);
      },
      onPointerMove: hoverMinute,
      render: ({ value, style, ...props }) => (
        <input
          {...props}
          defaultValue={value}
          aria-valuemin={firstMinute}
          aria-valuemax={lastMinute}
          aria-valuenow={minute}
          aria-valuetext={`${label}. ${values.map((entry) => `${entry.label}: ${entry.used}`).join('; ')}`}
          style={{ ...style, clipPath: 'none', touchAction: 'auto' }}
        />
      ),
    },
    'input',
  );

  return (
    <>
      {input}
      {selected != null ? (
        <>
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-y-0 border-l border-strong"
            style={{ left: `${offset * 100}%` }}
          />
          <div
            className="glass-strong pointer-events-none absolute top-2 w-40 rounded-md px-3 py-2 text-caption text-text"
            data-testid="pool-quota-tooltip"
            style={
              offset < 0.5
                ? { left: `${offset * 100}%` }
                : { right: `${(1 - offset) * 100}%` }
            }
          >
            <div className="mb-1.5 tabular-nums text-text-muted">{label}</div>
            {values.map(({ window, label: windowName, used }) => (
              <div
                key={window}
                className="flex items-center justify-between gap-2 py-0.5"
                data-slot="pool-tooltip-row"
              >
                <span
                  className="inline-flex items-center gap-1.5 text-text-muted"
                  title={windowLabel(window, { long: true })}
                >
                  <WindowChip window={window} />
                  {windowName} window
                </span>
                <span className="shrink-0 font-medium tabular-nums">
                  {used}
                </span>
              </div>
            ))}
          </div>
        </>
      ) : null}
    </>
  );
}

export const PoolQuotaThemedChart = memo(function PoolQuotaThemedChart({
  seriesData,
  rangeStartUnix,
  rangeEndUnix,
  windows: requestedWindows,
  windowLabels,
}: {
  /** Used rows (0-100). */
  seriesData: PoolQuotaChartRow[];
  rangeStartUnix: number;
  rangeEndUnix: number;
  windows?: readonly PoolQuotaWindow[];
  windowLabels?: Partial<Record<PoolQuotaWindow, string>>;
}) {
  const gradientPrefix = `pool-fill-${useChartId()}`;
  const [hoverHost, setHoverHost] = useState<HTMLDivElement | null>(null);
  // Back to front: the long windows first, 5h (the fastest mover) on top.
  const windows = requestedWindows
    ? [
        ...POOL_QUOTA_WINDOWS_DRAW_ORDER.filter((window) =>
          requestedWindows.includes(window),
        ),
        ...requestedWindows.filter(
          (window) => !POOL_QUOTA_WINDOWS_DRAW_ORDER.includes(window),
        ),
      ]
    : POOL_QUOTA_WINDOWS_DRAW_ORDER;
  const tooltipWindows = [
    ...POOL_QUOTA_WINDOWS.filter((window) => windows.includes(window)),
    ...windows.filter((window) => !POOL_QUOTA_WINDOW_SET.has(window)),
  ];
  return (
    <div className="absolute inset-0 min-h-0 min-w-0" ref={setHoverHost}>
      {!seriesData.length ? (
        <div className="pointer-events-none absolute inset-0 z-10 flex items-center justify-center text-body text-text-muted">
          No timeline data yet for this range
        </div>
      ) : null}
      <AreaChart
        accessibilityLayer={false}
        responsive
        className="size-full"
        data={seriesData}
        margin={{
          top: 16,
          right: 8,
          bottom: 0,
          left: 0,
        }}
      >
        <defs>
          {windows.map((window) => (
            <SeriesFillGradient
              key={window}
              color={getWindowColor(window).fill}
              id={`${gradientPrefix}-${window}`}
            />
          ))}
        </defs>
        <CartesianGrid {...CHART_GRID} />
        <XAxis
          {...CHART_AXIS}
          dataKey="unix"
          type="number"
          domain={[rangeStartUnix, rangeEndUnix]}
          allowDataOverflow
          tickFormatter={fmtChartTick}
          minTickGap={48}
          tickMargin={8}
        />
        <YAxis
          yAxisId="quota"
          {...CHART_AXIS}
          tickFormatter={(v) => `${v}%`}
          width={44}
          tickMargin={8}
          domain={[0, 100]}
          ticks={[0, 25, 50, 75, 100]}
          allowDataOverflow={false}
          includeHidden
        />
        <ReferenceLine
          y={0}
          yAxisId="quota"
          stroke="none"
          ifOverflow="extendDomain"
        />
        {hoverHost && seriesData.length > 0 ? (
          <PoolQuotaHover
            key={rangeEndUnix - rangeStartUnix}
            host={hoverHost}
            seriesData={seriesData}
            rangeStartUnix={rangeStartUnix}
            rangeEndUnix={rangeEndUnix}
            windows={tooltipWindows}
            windowLabels={windowLabels}
          />
        ) : null}
        {windows.map((window) => (
          <Area
            key={`fill-${window}`}
            data={seriesData}
            yAxisId="quota"
            type="stepAfter"
            dataKey={window}
            stroke="none"
            fill={`url(#${gradientPrefix}-${window})`}
            fillOpacity={1}
            activeDot={false}
            tooltipType="none"
            isAnimationActive={false}
            connectNulls={false}
          />
        ))}
        {windows.map((window) => (
          <Area
            key={`stroke-${window}`}
            data={seriesData}
            yAxisId="quota"
            type="stepAfter"
            dataKey={window}
            stroke={getWindowColor(window).stroke}
            strokeWidth={POOL_STROKE_WIDTH}
            fill="none"
            isAnimationActive={false}
            connectNulls={false}
          />
        ))}
      </AreaChart>
    </div>
  );
});

/**
 * One legend grid per surface keeps every window aligned while sizing the
 * label track only to that surface's longest label. Provider cards therefore
 * do not inherit the widest label from another provider.
 */
const POOL_QUOTA_LEGEND_GRID_CLASS =
  'grid grid-cols-[max-content_minmax(1rem,1fr)_fit-content(12ch)_8ch] items-center gap-x-2 gap-y-2 text-caption tabular-nums';
const POOL_QUOTA_LEGEND_ROW_CLASS =
  'col-span-full grid grid-cols-subgrid items-center';

export function PoolQuotaLegend({
  latest,
  resets,
  paces,
  nowUnixSecs = null,
  timeZone = 'UTC',
  windows,
  loading = false,
  windowLabels,
  placeholders,
  caveats,
  credits,
}: {
  latest?: PoolQuotaLatest;
  resets?: Record<string, number | null>;
  paces?: Record<string, number | null>;
  nowUnixSecs?: number | null;
  timeZone?: string;
  loading?: boolean;
  windowLabels?: Partial<Record<string, string>>;
  windows?: readonly PoolQuotaWindow[];
  /** Gemini group windows shown only as a neutral status beside a reported sibling. */
  placeholders?: Partial<Record<string, GeminiGroupPlaceholderState>>;
  /** Per window: stale or retained-reading notes behind a warning icon. */
  caveats?: Partial<Record<string, string[]>>;
  /** OpenAI credit balance: a legend row with the current integer balance. */
  credits?: CreditPoolHistory;
}) {
  const caveatIcon = (window: string, label: string) => {
    const notes = caveats?.[window];
    if (!notes?.length) return null;
    return (
      <HelpIcon
        label={`${label}: ${notes.join('. ')}`}
        text={notes.map((note) => (
          <span className="block" key={note}>
            {note}
          </span>
        ))}
        tone="warn"
      />
    );
  };
  const creditPoint =
    credits && hasCreditHistory(credits) ? credits.latest : null;
  const creditPartial =
    creditPoint != null &&
    creditPoint.contributing_upstreams < creditPoint.eligible_upstreams;
  return (
    <div className="min-w-0" data-testid="pool-quota-legend">
      <div
        className={POOL_QUOTA_LEGEND_GRID_CLASS}
        data-slot="pool-quota-legend-grid"
      >
        <div
          aria-hidden="true"
          className={cx(POOL_QUOTA_LEGEND_ROW_CLASS, 'text-text-faint')}
          data-slot="pool-quota-legend-header"
        >
          {/* Plain spacer cells: an `sr-only` child is absolutely positioned,
              leaves the grid flow, and shifts the headings one column left.
              Rows carry their own accessible labels. */}
          <span />
          <span />
          <span className="text-right">Used</span>
          <span className="text-right whitespace-nowrap">Resets in</span>
        </div>
        {(windows ?? POOL_QUOTA_WINDOWS).map((window) => {
          const shortLabel = windowLabels?.[window] ?? windowLabel(window);
          const longLabel = `${windowLabel(window, { long: true })
            .replace(/\b5h\b/g, '5-hour')
            .replace(/\b7d\b/g, '7-day')} window`;
          const placeholder = loading ? undefined : placeholders?.[window];
          if (placeholder != null) {
            const status = GEMINI_GROUP_PLACEHOLDER_TEXT[placeholder];
            return (
              <div
                aria-label={`${longLabel}, ${status}`}
                className={POOL_QUOTA_LEGEND_ROW_CLASS}
                key={window}
                role="group"
                title={longLabel}
                data-testid="pool-quota-legend-slot"
                data-slot="pool-quota-legend-row"
                data-window={window}
                data-placeholder={placeholder}
              >
                <span className="inline-flex min-w-0 items-center gap-2 text-text-muted">
                  <WindowChip window={window} />
                  <span className="whitespace-nowrap">{shortLabel}</span>
                  {caveatIcon(window, longLabel)}
                </span>
                <span
                  className="col-span-3 min-w-0 truncate text-text-muted"
                  data-slot="pool-quota-legend-placeholder"
                >
                  {status}
                </span>
              </div>
            );
          }
          const value = latest?.[window] ?? null;
          const reset = resets?.[window] ?? null;
          const resetText =
            reset != null && nowUnixSecs != null
              ? formatResetIn(reset, nowUnixSecs)
              : null;
          const countdown =
            reset != null && nowUnixSecs != null
              ? formatResetIn(reset, nowUnixSecs, { compact: true })
              : null;
          const pace = paces?.[window] ?? null;
          const valueText =
            value == null ? 'No reading' : `${formatQuotaPercent(value)} used`;
          const accessibleText = loading
            ? `${longLabel}, loading`
            : [longLabel, valueText, resetText].filter(Boolean).join(', ');
          return (
            <div
              aria-label={accessibleText}
              className={POOL_QUOTA_LEGEND_ROW_CLASS}
              key={window}
              role="group"
              title={longLabel}
              data-testid="pool-quota-legend-slot"
              data-slot="pool-quota-legend-row"
              data-window={window}
            >
              <span className="inline-flex min-w-0 items-center gap-2 text-text-muted">
                <WindowChip window={window} />
                <span className="whitespace-nowrap">{shortLabel}</span>
                {caveatIcon(window, longLabel)}
              </span>
              <div aria-hidden="true" data-slot="pool-quota-legend-meter">
                <UsageMeter
                  label={longLabel}
                  pacePct={loading ? null : pace}
                  usedPct={loading ? null : value}
                />
              </div>
              {loading ? (
                <Skeleton as="span" className="h-4 w-full" />
              ) : (
                <span
                  className={cx(
                    'text-right whitespace-nowrap text-label',
                    QUOTA_VALUE_CLASS[quotaSeverity(value, pace)],
                  )}
                  data-slot="pool-quota-legend-used"
                >
                  {formatQuotaPercent(value)}
                </span>
              )}
              {loading ? (
                <Skeleton as="span" className="h-4 w-full" />
              ) : (
                <span
                  className="text-right whitespace-nowrap text-text-muted"
                  data-slot="pool-quota-legend-reset"
                  title={
                    reset != null
                      ? `Resets ${formatMonthDayTime(reset, timeZone)}`
                      : undefined
                  }
                >
                  {countdown ?? '—'}
                </span>
              )}
            </div>
          );
        })}
        {creditPoint ? (
          <div
            aria-label={`Credits, ${formatCreditInteger(creditPoint.balance)}${creditPartial ? `, ${creditPoint.contributing_upstreams} of ${creditPoint.eligible_upstreams} accounts reported` : ''}`}
            className={POOL_QUOTA_LEGEND_ROW_CLASS}
            role="group"
            data-testid="pool-quota-legend-credits"
            data-slot="pool-quota-legend-credits"
          >
            <span className="inline-flex min-w-0 items-center gap-2 text-text-muted">
              <Coins aria-hidden="true" className="size-3 shrink-0" />
              <span className="whitespace-nowrap">Credits</span>
              {creditPartial ? (
                <HelpIcon
                  label="Partial credit balance"
                  text={`${creditPoint.contributing_upstreams} of ${creditPoint.eligible_upstreams} accounts reported. Balances belong to separate accounts and are not transferable.`}
                  tone="warn"
                />
              ) : null}
            </span>
            <span aria-hidden="true" />
            <span
              className="min-w-[4.5ch] text-right break-all text-label text-text"
              data-slot="pool-quota-legend-credits-value"
            >
              {formatCreditInteger(creditPoint.balance)}
            </span>
            <span aria-hidden="true" />
          </div>
        ) : null}
      </div>
    </div>
  );
}

export function ProviderOverviewPage({
  provider,
  providerHeading = false,
}: {
  provider?: ProviderFamily;
  /** Multi-provider page: title the usage group with the provider. */
  providerHeading?: boolean;
} = {}) {
  // One range governs the whole Usage group: pool quota usage, Traffic and
  // Top principals. An explicit `?range=` in the URL owns the view; without
  // it the shared, persisted range applies, so a preset chosen on another
  // surface follows the reader here. The page also renders under
  // `/providers/$provider`, so search and navigation are not bound to `/`.
  const { range: urlRange } = useSearch({ strict: false }) as {
    range?: TimePreset;
  };
  const shared = useSharedTimeRange();
  const range = urlRange ?? shared.range;
  const navigate = useNavigate();
  const rangeWords = `last ${range}`;
  const scopedProvider = provider;
  const providerOptions = scopedProvider
    ? { providers: [scopedProvider] as const }
    : undefined;
  // One hover index shared by every KPI chart so all five read the same bucket.
  const [activeKpiIndex, setActiveKpiIndex] = useState<number | null>(null);
  // Switching windows re-buckets every series, so an index carried over from
  // the previous window would address unrelated data: drop it with the range.
  const selectRange = (next: Range) => {
    setActiveKpiIndex(null);
    // The selection writes the shared store directly (not via an effect) so
    // every non-Logs surface follows it, and the URL keeps its explicit
    // `?range=` so the link still encodes the view.
    shared.setRange(next);
    // `resetScroll: false`: the router's scroll restoration would otherwise
    // snap the page to the top, and the control sits above what it scopes —
    // the reader changing the range from Traffic or Top principals keeps
    // their place while the figures re-scope in place.
    void navigate({
      to: '.',
      search: ((prev: Record<string, unknown>) => ({
        ...prev,
        range: next,
      })) as never,
      replace: true,
      resetScroll: false,
    });
  };

  const summary = useSummary(
    range,
    ...(providerOptions === undefined ? [] : [providerOptions]),
  );
  const principalUsage = useUsage(
    range,
    stepFor(range),
    'principal',
    undefined,
    'totals',
    ...(providerOptions === undefined ? [] : [providerOptions]),
  );
  const feed = useRequestEventsFeed({
    filters: overviewEventFilters(scopedProvider),
    providers: scopedProvider ? [scopedProvider] : undefined,
    mode: 'infinite',
    initialHistoryLimit: 50,
    pageSize: 50,
    maxRetained: 500,
    live: true,
  });
  const principalNameMap = usePrincipalNameMap();
  const principalConfig = usePrincipals();
  const principalCount = principalConfig.data?.principals.length;
  const poolUpstreamUsage = useUpstreamUsageData(scopedProvider);
  const showPoolQuota =
    (scopedProvider !== 'xai' && scopedProvider !== 'muse') ||
    poolUpstreamUsage.rows.some(
      (row) => row.upstream.kind === `${scopedProvider}_oauth`,
    );
  const poolWindows = providerPoolWindows(scopedProvider);
  const poolWindowLabels =
    scopedProvider === 'gemini' ? GEMINI_POOL_WINDOW_LABELS : undefined;
  const poolChartWindows =
    scopedProvider === undefined || scopedProvider === 'anthropic'
      ? POOL_QUOTA_WINDOWS
      : scopedProvider === 'gemini'
        ? GEMINI_POOL_CHART_WINDOWS
        : scopedProvider === 'xai'
          ? XAI_QUOTA_WINDOWS
          : scopedProvider === 'muse'
            ? MUSE_QUOTA_WINDOWS
            : OPENAI_POOL_CHART_WINDOWS;

  const seriesRangeSecs = RANGE_SECONDS[range];
  const quotaPoolHistory = useSubscriptionQuotaPoolHistory({
    windows: poolWindows,
    provider: scopedProvider,
    rangeSecs: seriesRangeSecs,
    projection: 'overview',
    enabled: showPoolQuota,
  });
  const quotaLoading = quotaPoolHistory.isPending;

  // KPI Data
  const totals = summary.data?.totals;
  const durationSecs = summary.data
    ? Math.max(
        1,
        summary.data.window_end_unix_secs - summary.data.window_start_unix_secs,
      )
    : 1;
  const reqPerSec = totals ? totals.request_count / durationSecs : 0;
  const totalTokens = totals ? sumTokens(totals) : 0;
  const totalCostMicros = totals?.virtual_cost_micros ?? 0;
  const errRate =
    totals && totals.request_count > 0
      ? (totals.error_count / totals.request_count) * 100
      : 0;
  const latency = totals?.avg_latency_ms ?? 0;
  const latencyLabel = 'Avg latency';
  // Compact tile figures: the exact count stays in `title`/screen-reader text.
  const kpiRate = fmtRateKpi(reqPerSec);
  // With zero requests, averages and ratios are undefined, not zero.
  const noTraffic = totals?.request_count === 0;
  const costPricing = totals
    ? {
        ...totals,
        pricing_completeness:
          totals.pricing_completeness ??
          sumPricingCounts([totals]).pricing_completeness,
      }
    : undefined;
  const costState = costPricing?.pricing_completeness;
  const costIndeterminate = isIndeterminatePricing(costState);
  const costQualifier = costPricing ? pricingQualifier(costPricing) : undefined;
  const costPartial = costState === 'partial';
  const costValue = costIndeterminate ? '—' : fmtCostKpi(totalCostMicros);
  const costExact = costIndeterminate
    ? costQualifier
    : costPartial
      ? `${fmtCostKpi(totalCostMicros)} (${costQualifier})`
      : noTraffic
        ? undefined
        : fmtCostKpi(totalCostMicros);
  const requestSeen =
    feed.rows.length > 0 || (totals?.request_count ?? 0) > 0
      ? true
      : feed.loading || summary.isPending
        ? undefined
        : false;
  const firstRunIncomplete = useFirstRunIncomplete(scopedProvider);
  const showPrincipalSetup =
    firstRunIncomplete === false &&
    principalCount !== undefined &&
    requestSeen !== undefined &&
    (principalCount === 0 || !requestSeen);

  const cacheMissAvg = totals ? cacheMissRatio(totals) : null;

  const kpiPoints = useMemo(() => {
    const buckets = summary.data?.sparkline.buckets ?? [];
    const stepSecs = summary.data?.step === 'hour' ? 3600 : 60;
    const series = {
      rate: [] as KpiChartPoint[],
      tokens: [] as KpiChartPoint[],
      cost: [] as KpiChartPoint[],
      latency: [] as KpiChartPoint[],
      error: [] as KpiChartPoint[],
    };
    for (const b of buckets) {
      const timestamp = b.bucket_start_unix_secs;
      const miss = cacheMissRatio(b);
      const pricing = {
        ...b,
        pricing_completeness:
          b.pricing_completeness ?? sumBucketPricing([b]).pricing_completeness,
      };
      series.rate.push({ timestamp, value: b.request_count / stepSecs });
      // Total tokens, with the bucket's cache miss ratio (0-100) as the
      // second series; a bucket with no prompt tokens has no ratio.
      series.tokens.push({
        timestamp,
        value: sumTokens(b),
        secondaryValue: miss == null ? null : miss * 100,
      });
      series.cost.push({
        timestamp,
        value:
          b.request_count === 0 ||
          pricing.pricing_completeness === 'known_zero' ||
          pricing.pricing_completeness === 'unmetered'
            ? 0
            : isIndeterminatePricing(pricing.pricing_completeness)
              ? null
              : b.virtual_cost_micros / 1_000_000,
        // A bucket with no requests has no cost, latency or error rate: the
        // line stays flat at zero and its hover reads a missing value.
        valueLabel:
          b.request_count === 0
            ? 'Cost —'
            : isIndeterminatePricing(pricing.pricing_completeness)
              ? pricingQualifier(pricing)
              : pricing.pricing_completeness === 'partial'
                ? `Cost ${fmtCostKpi(b.virtual_cost_micros)} (${pricingQualifier(pricing)})`
                : undefined,
      });
      series.latency.push({
        timestamp,
        value: b.latency_ms_sum / Math.max(1, b.latency_count),
        valueLabel: b.request_count === 0 ? 'Avg latency —' : undefined,
      });
      series.error.push({
        timestamp,
        value:
          b.request_count > 0 ? (b.error_count / b.request_count) * 100 : 0,
        valueLabel: b.request_count === 0 ? 'Error rate —' : undefined,
      });
    }
    // No requests in the range: chart a flat zero line across it so the
    // tiles still show what they measure. Cost, latency and error rate are
    // undefined without requests, so their hover readouts say so.
    if (series.rate.length === 0 && summary.data) {
      const start =
        Math.floor(summary.data.window_start_unix_secs / stepSecs) * stepSecs;
      for (
        let timestamp = start;
        timestamp < summary.data.window_end_unix_secs;
        timestamp += stepSecs
      ) {
        series.rate.push({ timestamp, value: 0 });
        series.tokens.push({ timestamp, value: 0, secondaryValue: null });
        series.cost.push({ timestamp, value: 0, valueLabel: 'Cost —' });
        series.latency.push({
          timestamp,
          value: 0,
          valueLabel: 'Avg latency —',
        });
        series.error.push({ timestamp, value: 0, valueLabel: 'Error rate —' });
      }
    }
    return series;
  }, [summary.data]);

  const kpiBucketCount = kpiPoints.rate.length;
  // An emptied summary drops the buckets the shared hover addressed, so the
  // index goes with them. Polling refreshes that keep the same bucket count
  // leave an active hover alone.
  useEffect(() => {
    if (kpiBucketCount === 0) setActiveKpiIndex(null);
  }, [kpiBucketCount]);

  // Anchor the visible window to the last successful response.
  // A range control may move immediately, but placeholder data keeps its own
  // plot context until the replacement response lands.
  const poolHistoryNowUnixSecs =
    quotaPoolHistory.data?.now_unix_secs ?? Math.floor(Date.now() / 1000);
  const displayedPoolHistoryRangeSecs =
    quotaPoolHistory.data?.range_secs ?? seriesRangeSecs;
  const normalizedPoolHistoryWindows = quotaPoolHistory.data?.windows;
  const visiblePoolWindows = useMemo(
    () =>
      poolQuotaWindowsPresent(
        normalizedPoolHistoryWindows,
        poolChartWindows,
        quotaLoading,
      ),
    [normalizedPoolHistoryWindows, poolChartWindows, quotaLoading],
  );
  const poolPlaceholders = useMemo(
    () =>
      poolGroupPlaceholders(
        poolChartWindows,
        visiblePoolWindows,
        normalizedPoolHistoryWindows,
        quotaLoading,
      ),
    [
      normalizedPoolHistoryWindows,
      poolChartWindows,
      quotaLoading,
      visiblePoolWindows,
    ],
  );
  const poolLegendWindows = useMemo(
    () =>
      poolChartWindows.filter(
        (window) =>
          visiblePoolWindows.includes(window) || window in poolPlaceholders,
      ),
    [poolChartWindows, poolPlaceholders, visiblePoolWindows],
  );
  // Gemini pool notes read per-upstream `/latest` rows from the Upstreams
  // section's query.
  const poolRetention = useMemo(
    (): PoolRetentionSource | undefined =>
      scopedProvider === 'gemini'
        ? {
            rows: poolUpstreamUsage.rows,
            pending: poolUpstreamUsage.quotaPending,
            error: poolUpstreamUsage.quotaError,
          }
        : undefined,
    [
      scopedProvider,
      poolUpstreamUsage.rows,
      poolUpstreamUsage.quotaPending,
      poolUpstreamUsage.quotaError,
    ],
  );
  const visibleChartData = useMemo(
    () =>
      buildPoolQuotaChartData(normalizedPoolHistoryWindows, {
        windows: visiblePoolWindows,
        rangeStartUnix: poolHistoryNowUnixSecs - displayedPoolHistoryRangeSecs,
        rangeEndUnix: poolHistoryNowUnixSecs,
      }),
    [
      displayedPoolHistoryRangeSecs,
      normalizedPoolHistoryWindows,
      poolHistoryNowUnixSecs,
      visiblePoolWindows,
    ],
  );
  const chartLatest = useMemo(
    () => poolQuotaResponseLatest(normalizedPoolHistoryWindows),
    [normalizedPoolHistoryWindows],
  );
  const poolQuotaChart = useMemo<PoolQuotaChartProps>(
    () => ({
      data: visibleChartData,
      rangeStartUnix: poolHistoryNowUnixSecs - displayedPoolHistoryRangeSecs,
      rangeEndUnix: poolHistoryNowUnixSecs,
      latest: chartLatest,
    }),
    [
      chartLatest,
      displayedPoolHistoryRangeSecs,
      poolHistoryNowUnixSecs,
      visibleChartData,
    ],
  );

  // Principals Data: every principal with requests in the range (the table
  // sorts and pages them), and how many known principals had none.
  const principalRanking = useMemo(() => {
    const series = principalUsage.data?.series ?? [];
    const listed: Omit<TopPrincipal, 'share_pct'>[] = [];
    const listedIds = new Set<string>();
    let totalCostMicros = 0;

    for (const s of series) {
      if (!s.key) continue;
      let costMicros = 0;
      let requests = 0;
      // Window token totals per component: the cache hit is taken over the
      // whole window (cache read over every prompt token), not averaged
      // over buckets.
      const tokenTotals = {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: 0,
      };
      const components = emptyCostComponents();
      let recordedComponents = false;
      for (const b of s.buckets) {
        costMicros += b.virtual_cost_micros ?? 0;
        requests += b.request_count ?? 0;
        tokenTotals.input_tokens += b.input_tokens ?? 0;
        tokenTotals.output_tokens += b.output_tokens ?? 0;
        tokenTotals.cache_creation_input_tokens +=
          b.cache_creation_input_tokens ?? 0;
        tokenTotals.cache_read_input_tokens += b.cache_read_input_tokens ?? 0;
        if (addBucketCostMicros(b, components)) recordedComponents = true;
      }
      if (requests <= 0) continue;

      const pricing = sumBucketPricing(s.buckets);
      if (!isIndeterminatePricing(pricing.pricing_completeness))
        totalCostMicros += costMicros;
      listedIds.add(s.key);
      listed.push({
        ...pricing,
        id: s.key,
        name: principalNameMap.get(s.key) ?? s.key,
        cost_micros: costMicros,
        cost_components_micros: recordedComponents ? components : null,
        tokens: sumTokens(tokenTotals),
        cache_hit_ratio: cacheHitRatio(tokenTotals),
        requests,
      });
    }

    const hasDeterminateCost = listed.some(
      (row) => !isIndeterminatePricing(row.pricing_completeness),
    );
    const principals: TopPrincipal[] = listed.map((p) => ({
      ...p,
      share_pct:
        isIndeterminatePricing(p.pricing_completeness) || !hasDeterminateCost
          ? null
          : totalCostMicros > 0
            ? (p.cost_micros / totalCostMicros) * 100
            : 0,
    }));
    let idleCount = 0;
    for (const id of principalNameMap.keys()) {
      if (!listedIds.has(id)) idleCount += 1;
    }
    return { principals, idleCount };
  }, [principalUsage.data, principalNameMap]);

  return (
    <DocumentFrame
      title={scopedProvider ? PROVIDER_LABELS[scopedProvider] : 'Overview'}
    >
      <div
        className="min-w-0 space-y-4 lg:space-y-5"
        data-testid="overview-top-cluster"
      >
        <div
          className="space-y-3 empty:hidden"
          data-testid="overview-alerts-stack"
        >
          <OAuthReconnectSummary provider={scopedProvider} />
          <UpstreamApplyFailureSummary provider={scopedProvider} />
        </div>

        {/* Only a scope without upstreams needs the full setup checklist. */}
        <FirstRunChecklist
          requestSeen={requestSeen}
          scopedProvider={scopedProvider}
        />

        {firstRunIncomplete ? null : (
          /* Usage first: one frame binds the range control to everything it
          scopes (pool quota usage, traffic, top principals); the sections
          after it read "as last observed" or "any time". Below `md` the
          frame and its rules drop: the blocks sit on the ground at the page
          inset, separated by space and their own titles. */
          <section
            aria-labelledby="overview-usage-title"
            className="min-w-0 md:rounded-md md:border md:border-subtle"
            data-testid="overview-usage-group"
          >
            <header className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 md:flex-nowrap md:border-b md:border-subtle md:px-6 md:py-4">
              <div className="min-w-0">
                <h2
                  className="flex items-center gap-2 text-title-section text-text"
                  id="overview-usage-title"
                >
                  {providerHeading && scopedProvider ? (
                    <>
                      <ProviderLogo
                        className="text-text-muted"
                        provider={scopedProvider}
                      />
                      Usage
                    </>
                  ) : (
                    'Usage'
                  )}
                </h2>
              </div>
              {/* Phones: the four presets share the full width as equal
              segments, one row under the title. */}
              <SegmentedControl
                ariaLabel="Usage range"
                className="shrink-0 max-md:grid max-md:w-full max-md:grid-cols-4"
                options={RANGE_OPTIONS}
                value={range}
                onChange={selectRange}
              />
            </header>
            <div className="md:divide-y md:divide-subtle">
              {showPoolQuota && isPermissionDenied(quotaPoolHistory.error) ? (
                <UsageBlock title="Pool quota usage">
                  <PermissionState headingLevel={3} />
                </UsageBlock>
              ) : showPoolQuota && quotaPoolHistory.isError ? (
                <UsageBlock title="Pool quota usage">
                  <p
                    className="py-8 text-body-sm text-danger-text"
                    role="alert"
                  >
                    Quota data could not be loaded. Refresh to try again.
                  </p>
                </UsageBlock>
              ) : showPoolQuota ? (
                <PoolQuotaUsage
                  chart={poolQuotaChart}
                  liveHistory={normalizedPoolHistoryWindows}
                  reportedWeighting={quotaPoolHistory.data?.weighting}
                  loading={quotaLoading}
                  windowLabels={poolWindowLabels}
                  windows={visiblePoolWindows}
                  legendWindows={poolLegendWindows}
                  placeholders={poolPlaceholders}
                  retention={poolRetention}
                  creditHistory={quotaPoolHistory.data?.credits}
                  provider={scopedProvider}
                />
              ) : null}

              <UsageBlock testId="overview-traffic" title="Traffic">
                {isPermissionDenied(summary.error) ? (
                  <PermissionState headingLevel={3} />
                ) : (
                  <div className="min-w-0" data-testid="overview-kpi-strip">
                    <div className="grid grid-cols-2 gap-y-6 sm:grid-cols-3 xl:grid-cols-5">
                      <ValueTile
                        className={KPI_CELL_CLASS[0]}
                        chartId="request-rate"
                        label="Requests/s"
                        loading={summary.isPending}
                        value={kpiRate.value}
                        valueExact={kpiRate.exact}
                        sub={`${formatCount(totals?.request_count)} in ${range}`}
                        spark={kpiPoints.rate}
                        sparkColor={KPI_SERIES_COLOR}
                        chartLabel="Req/s"
                        formatChartValue={formatRate}
                        activeIndex={activeKpiIndex}
                        onActiveIndexChange={setActiveKpiIndex}
                      />
                      <ValueTile
                        className={KPI_CELL_CLASS[1]}
                        chartId="tokens"
                        label="Tokens"
                        loading={summary.isPending}
                        value={fmtTokens(totalTokens)}
                        valueExact={`${formatCount(totalTokens)} tokens`}
                        legend={
                          <TokensLegend
                            cacheMissPct={
                              cacheMissAvg == null ? null : cacheMissAvg * 100
                            }
                          />
                        }
                        spark={kpiPoints.tokens}
                        sparkColor={KPI_SERIES_COLOR}
                        formatChartValue={fmtTokensReadout}
                        secondary={TOKENS_CACHE_MISS_SERIES}
                        activeIndex={activeKpiIndex}
                        onActiveIndexChange={setActiveKpiIndex}
                      />
                      <ValueTile
                        className={KPI_CELL_CLASS[2]}
                        chartId="cost"
                        label="Cost at list price"
                        loading={summary.isPending}
                        value={noTraffic ? '—' : costValue}
                        valueExact={noTraffic ? undefined : costExact}
                        legend={
                          !noTraffic && (costIndeterminate || costPartial) ? (
                            <p className="text-caption text-text-faint">
                              {costQualifier}
                            </p>
                          ) : undefined
                        }
                        chartLabel="Cost"
                        spark={kpiPoints.cost}
                        sparkColor={KPI_SERIES_COLOR}
                        formatChartValue={(value) =>
                          fmtCostKpi(value * 1_000_000)
                        }
                        activeIndex={activeKpiIndex}
                        onActiveIndexChange={setActiveKpiIndex}
                      />
                      <ValueTile
                        className={KPI_CELL_CLASS[3]}
                        chartId="latency"
                        label={latencyLabel}
                        loading={summary.isPending}
                        value={noTraffic ? '—' : fmtMs(latency)}
                        spark={kpiPoints.latency}
                        sparkColor={KPI_SERIES_COLOR}
                        formatChartValue={fmtMs}
                        activeIndex={activeKpiIndex}
                        onActiveIndexChange={setActiveKpiIndex}
                      />
                      <ValueTile
                        className={KPI_CELL_CLASS[4]}
                        chartId="error-rate"
                        label="Error rate"
                        loading={summary.isPending}
                        value={noTraffic ? '—' : fmtErrorPercent(errRate)}
                        spark={kpiPoints.error}
                        sparkColor={
                          errRate > 0 ? 'var(--color-danger)' : KPI_SERIES_COLOR
                        }
                        formatChartValue={fmtErrorPercent}
                        activeIndex={activeKpiIndex}
                        onActiveIndexChange={setActiveKpiIndex}
                      />
                    </div>
                  </div>
                )}
              </UsageBlock>

              <div data-testid="overview-principal-area">
                {isPermissionDenied(principalUsage.error) ? (
                  <UsageBlock title="Top principals">
                    <PermissionState headingLevel={3} />
                  </UsageBlock>
                ) : (
                  <TopPrincipalsSection
                    idleCount={principalRanking.idleCount}
                    loading={
                      principalUsage.data === undefined &&
                      principalUsage.isPending
                    }
                    principals={principalRanking.principals}
                    rangeWords={rangeWords}
                    suppressEmpty={showPrincipalSetup}
                    emptyFallback={
                      showPrincipalSetup ? (
                        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-body-sm text-text-muted">
                          <p>
                            {principalCount === 0
                              ? 'Create a principal to start sending requests.'
                              : scopedProvider
                                ? `No requests through ${PROVIDER_LABELS[scopedProvider]} upstreams yet.`
                                : 'No requests through the pool yet.'}
                          </p>
                          <OnboardingLink
                            target={
                              principalCount === 0
                                ? 'new-principal'
                                : 'principals'
                            }
                          >
                            {principalCount === 0
                              ? 'Create a principal'
                              : 'Issue a proxy key and send a request'}
                          </OnboardingLink>
                        </div>
                      ) : undefined
                    }
                  />
                )}
              </div>
            </div>
          </section>
        )}
      </div>

      {firstRunIncomplete ? null : (
        <>
          <UpstreamsUsageSection provider={scopedProvider} />

          {/* Latest requests: the feed is not range-scoped (newest events of any
          age), so its label must not suggest it follows the range picker. */}
          <Section
            title="Latest requests"
            titleAddon={<FeedLiveStatus feed={feed} />}
            action={
              <Link to="/logs" className={SECTION_LINK_CLASS}>
                Open logs
              </Link>
            }
          >
            <RequestEventsFeed
              feed={feed}
              principalNameMap={principalNameMap}
              providerScope={scopedProvider}
              emptyTitle="No recent requests"
              tableContainerClassName="relative min-w-0 max-md:-mx-4 md:glass md:rounded-md min-h-48 h-96 max-h-[60vh] overflow-auto"
            />
          </Section>
        </>
      )}
    </DocumentFrame>
  );
}

export default function OverviewPage() {
  return <ProviderOverviewPage />;
}
