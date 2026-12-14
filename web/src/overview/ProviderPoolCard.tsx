import { Link } from '@tanstack/react-router';
import { ChevronRight } from 'lucide-react';
import { memo, useMemo } from 'react';
import { PermissionState } from '../components/ui/PermissionState';
import { ProviderLogo } from '../components/ui/ProviderLogo';
import { cx, Skeleton } from '../components/ui/primitives';
import {
  type PoolRetentionSource,
  poolGroupPlaceholders,
} from '../components/upstreams/quotaWindowVisibility';
import {
  PoolQuotaLegend,
  PoolQuotaThemedChart,
  poolWindowCaveats,
} from '../designs/default/OverviewPage';
import {
  type AggregateResponse,
  isPermissionDenied,
  isXaiQuotaWindow,
  type PoolHistoryWindowResponse,
  XAI_QUOTA_WINDOWS,
} from '../lib/api';
import { useTimezone } from '../lib/locale';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import {
  useSubscriptionQuotaAggregate,
  useSubscriptionQuotaPoolHistory,
} from '../lib/queries';
import { formatQuotaPercent } from '../lib/quotaSeverity';
import {
  buildPoolQuotaChartData,
  freshProviderPoolQuotaChartData,
  latestPoolQuotaSnapshotUnix,
  type PoolQuotaChartRow,
  type PoolQuotaLatest,
  type PoolQuotaWindow,
  poolQuotaResponseLatest,
  poolQuotaWindowsPresent,
  poolWindowPace,
  poolWindowResets,
  poolWindowStaleNotes,
  visiblePoolQuotaChartData,
} from '../routes/-overviewPoolQuota';

const PROVIDER_WINDOW_KEYS: Record<ProviderFamily, readonly PoolQuotaWindow[]> =
  {
    anthropic: ['5h', '7d', '7d_fable'],
    openai: ['5h', '7d'],
    gemini: ['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d'],
    xai: XAI_QUOTA_WINDOWS,
  };

/**
 * Keep only pool windows with current aggregate or history data. An explicit
 * absent provider lot is not a missing reading: it removes that window even if
 * the history endpoint still carries older buckets.
 */
export function presentProviderWindows(
  defaults: readonly PoolQuotaWindow[],
  aggregate: AggregateResponse | undefined,
  history: readonly PoolHistoryWindowResponse[] | undefined,
  loading: boolean,
): PoolQuotaWindow[] {
  if (loading && !defaults.some(isXaiQuotaWindow)) return [...defaults];
  return poolQuotaWindowsPresent(history, aggregate, defaults, true);
}

function providerMetricHeadline(
  latest: PoolQuotaLatest | undefined,
  visibleWindows: readonly PoolQuotaWindow[],
): string | null {
  const allowed = new Set(visibleWindows);
  if (!latest) return null;
  const values = Object.entries(latest)
    .filter(([key]) => allowed.has(key))
    .map(([, value]) => value)
    .filter((value): value is number => value != null);
  return values.length > 0 ? formatQuotaPercent(Math.max(...values)) : null;
}

export interface ProviderPoolCardProps {
  provider: ProviderFamily;
  hasSubscription: boolean;
  rangeSecs: number;
  compact?: boolean;
  /**
   * The page's per-upstream `/latest` query. Gemini cards state from it how
   * many accounts' readings come from an earlier poll; it never changes the
   * pool figure.
   */
  retention?: PoolRetentionSource;
}

export const ProviderPoolCard = memo(function ProviderPoolCard({
  provider,
  hasSubscription,
  rangeSecs,
  compact = false,
  retention,
}: ProviderPoolCardProps) {
  const { effective: timeZone } = useTimezone();
  const providerWindowKeys = PROVIDER_WINDOW_KEYS[provider];
  const windows = providerWindowKeys.join(',');
  const aggregate = useSubscriptionQuotaAggregate({
    provider,
    source: 'merged',
    windows,
    enabled: hasSubscription,
  });
  const history = useSubscriptionQuotaPoolHistory({
    provider,
    windows,
    rangeSecs,
    windowQuantumSecs: 1800,
    maxPointsPerSeries: 1000,
    enabled: hasSubscription,
  });
  const normalizedHistory = history.data?.windows;
  const chartData = useMemo(
    () => buildPoolQuotaChartData(normalizedHistory),
    [normalizedHistory],
  );
  const loading = hasSubscription && (aggregate.isPending || history.isPending);
  const normalizedAggregate = aggregate.data;
  const visibleWindows = useMemo(
    () =>
      presentProviderWindows(
        providerWindowKeys,
        normalizedAggregate,
        normalizedHistory,
        loading,
      ),
    [loading, normalizedAggregate, normalizedHistory, providerWindowKeys],
  );
  const placeholders = useMemo(
    () =>
      poolGroupPlaceholders(
        providerWindowKeys,
        visibleWindows,
        normalizedAggregate,
        normalizedHistory,
        loading,
      ),
    [
      loading,
      normalizedAggregate,
      normalizedHistory,
      providerWindowKeys,
      visibleWindows,
    ],
  );
  const legendWindows = useMemo(
    () =>
      providerWindowKeys.filter(
        (window) => visibleWindows.includes(window) || window in placeholders,
      ),
    [placeholders, providerWindowKeys, visibleWindows],
  );
  const latestSnapshotUnixSecs = useMemo(
    () => latestPoolQuotaSnapshotUnix(normalizedHistory),
    [normalizedHistory],
  );
  const rangeEndUnix =
    history.data?.now_unix_secs ?? Math.floor(Date.now() / 1000);
  const rangeStartUnix = rangeEndUnix - (history.data?.range_secs ?? rangeSecs);
  const visibleChartData = useMemo(() => {
    // Provider history is retained evidence, not a replay of the live reading.
    // Recovery must not paint over a recorded stale interval.
    const rows =
      provider === 'anthropic'
        ? visiblePoolQuotaChartData(
            chartData,
            rangeStartUnix,
            rangeEndUnix,
            latestSnapshotUnixSecs,
            normalizedHistory,
          )
        : freshProviderPoolQuotaChartData(
            chartData,
            rangeStartUnix,
            rangeEndUnix,
            normalizedHistory,
          );
    return rows.map((row) => {
      const sparseRow: PoolQuotaChartRow = { unix: row.unix };
      for (const window of visibleWindows) {
        if (window in row) sparseRow[window] = row[window];
      }
      return sparseRow;
    });
  }, [
    chartData,
    latestSnapshotUnixSecs,
    normalizedHistory,
    provider,
    rangeEndUnix,
    rangeStartUnix,
    visibleWindows,
  ]);
  const latest = useMemo(
    () =>
      poolQuotaResponseLatest(normalizedHistory, visibleChartData, {
        requireVisibleHistory: provider === 'anthropic',
      }),
    [normalizedHistory, provider, visibleChartData],
  );
  const headline = providerMetricHeadline(
    provider === 'anthropic' ? visibleChartData.at(-1) : latest,
    visibleWindows,
  );
  const resets = poolWindowResets(normalizedAggregate);
  const paces = poolWindowPace(normalizedAggregate);
  // A denied quota read is a permission state, not a failed load.
  const denied =
    isPermissionDenied(aggregate.error) || isPermissionDenied(history.error);
  const error =
    hasSubscription && !denied && (aggregate.isError || history.isError);
  const nowUnixSecs =
    normalizedAggregate?.now_unix_secs ?? Math.floor(Date.now() / 1000);
  const caveats = useMemo(
    () =>
      loading
        ? {}
        : poolWindowCaveats(
            legendWindows,
            poolWindowStaleNotes(
              legendWindows,
              provider === 'anthropic'
                ? { kind: 'aggregate', aggregate: normalizedAggregate }
                : { kind: 'history', history: normalizedHistory },
            ),
            provider === 'gemini' ? retention : undefined,
          ),
    [
      legendWindows,
      loading,
      normalizedAggregate,
      normalizedHistory,
      provider,
      retention,
    ],
  );
  const showHeadline =
    compact &&
    (provider === 'anthropic'
      ? headline != null
      : hasSubscription &&
        !loading &&
        !error &&
        !denied &&
        visibleWindows.length > 0);

  return (
    <article
      className="flex min-w-0 flex-col rounded-md border border-subtle bg-panel"
      data-testid={`provider-pool-${provider}`}
    >
      <header className="flex items-center justify-between gap-3 border-b border-subtle px-4 py-3">
        <div className="min-w-0">
          <Link
            className="group flex min-h-10 min-w-0 items-center gap-2 py-2.5 -my-2.5 text-[1.25rem] leading-7 font-semibold tracking-[-0.01em] text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent"
            params={{ provider }}
            to="/providers/$provider"
          >
            <ProviderLogo
              className="shrink-0 text-text-muted"
              provider={provider}
              size={22}
            />
            <span className="truncate">{PROVIDER_LABELS[provider]}</span>
            <ChevronRight
              className="size-4 shrink-0 text-text-faint transition-colors group-hover:text-text"
              aria-hidden="true"
            />
          </Link>
        </div>
        {showHeadline ? (
          <span
            className={cx(
              'inline-flex shrink-0 items-baseline gap-1 text-display tabular-nums',
              headline == null ? 'text-text-faint' : 'text-text',
            )}
            data-slot="provider-pool-headline"
            aria-label={
              headline == null ? 'Current pool usage unavailable' : undefined
            }
          >
            {headline ?? '—'}
            {headline != null ? (
              <span className="text-caption text-text-muted">used</span>
            ) : null}
          </span>
        ) : null}
      </header>
      <div className="flex flex-1 flex-col p-4">
        {!hasSubscription ? (
          <p className="py-8 text-body-sm text-text-muted">
            No subscription quota - API keys only
          </p>
        ) : denied ? (
          <PermissionState headingLevel={4} />
        ) : error ? (
          <p className="py-8 text-body-sm text-danger-text" role="alert">
            Quota data could not be loaded. Refresh to try again.
          </p>
        ) : (
          <>
            <div className="mb-3">
              <PoolQuotaLegend
                caveats={caveats}
                credits={
                  provider === 'openai' ? history.data?.credits : undefined
                }
                latest={latest}
                loading={loading}
                nowUnixSecs={nowUnixSecs}
                resets={resets}
                paces={paces}
                timeZone={timeZone}
                placeholders={placeholders}
                windows={legendWindows}
              />
            </div>
            <div
              className={cx(
                'relative mt-auto w-full min-w-0',
                compact ? 'h-60' : 'h-56',
              )}
            >
              {loading ? (
                <Skeleton className="size-full" />
              ) : (
                <PoolQuotaThemedChart
                  rangeEndUnix={rangeEndUnix}
                  rangeStartUnix={rangeStartUnix}
                  seriesData={visibleChartData}
                  windows={visibleWindows}
                />
              )}
            </div>
          </>
        )}
      </div>
    </article>
  );
});
