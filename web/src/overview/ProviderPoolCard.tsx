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
  isPermissionDenied,
  MUSE_QUOTA_WINDOWS,
  XAI_QUOTA_WINDOWS,
} from '../lib/api';
import { useTimezone } from '../lib/locale';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import { useSubscriptionQuotaPoolHistory } from '../lib/queries';
import { formatQuotaPercent } from '../lib/quotaSeverity';
import {
  buildPoolQuotaChartData,
  type PoolQuotaLatest,
  type PoolQuotaWindow,
  poolQuotaResponseLatest,
  poolQuotaWindowsPresent,
  poolWindowPace,
  poolWindowResets,
  poolWindowStaleNotes,
} from '../routes/-overviewPoolQuota';

const PROVIDER_WINDOW_KEYS: Record<ProviderFamily, readonly PoolQuotaWindow[]> =
  {
    anthropic: ['5h', '7d', '7d_fable'],
    openai: ['5h', '7d'],
    gemini: ['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d'],
    xai: XAI_QUOTA_WINDOWS,
    muse: MUSE_QUOTA_WINDOWS,
  };

function providerMetricHeadline(
  latest: PoolQuotaLatest,
  visibleWindows: readonly PoolQuotaWindow[],
): string | null {
  let peak: number | null = null;
  for (const window of visibleWindows) {
    const used = latest[window];
    if (used != null && (peak == null || used > peak)) peak = used;
  }
  return peak == null ? null : formatQuotaPercent(peak);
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
  const history = useSubscriptionQuotaPoolHistory({
    provider,
    windows,
    rangeSecs,
    projection: 'overview',
    enabled: hasSubscription,
  });
  const normalizedHistory = history.data?.windows;
  const loading = hasSubscription && history.isPending;
  const visibleWindows = useMemo(
    () =>
      poolQuotaWindowsPresent(normalizedHistory, providerWindowKeys, loading),
    [loading, normalizedHistory, providerWindowKeys],
  );
  const placeholders = useMemo(
    () =>
      poolGroupPlaceholders(
        providerWindowKeys,
        visibleWindows,
        normalizedHistory,
        loading,
      ),
    [loading, normalizedHistory, providerWindowKeys, visibleWindows],
  );
  const legendWindows = useMemo(
    () =>
      providerWindowKeys.filter(
        (window) => visibleWindows.includes(window) || window in placeholders,
      ),
    [placeholders, providerWindowKeys, visibleWindows],
  );
  const rangeEndUnix = history.data?.now_unix_secs ?? 0;
  const rangeStartUnix = rangeEndUnix - (history.data?.range_secs ?? rangeSecs);
  const visibleChartData = useMemo(
    () =>
      buildPoolQuotaChartData(normalizedHistory, {
        windows: visibleWindows,
        rangeStartUnix,
        rangeEndUnix,
      }),
    [normalizedHistory, rangeEndUnix, rangeStartUnix, visibleWindows],
  );
  const latest = poolQuotaResponseLatest(normalizedHistory);
  const headline = providerMetricHeadline(latest, visibleWindows);
  const resets = poolWindowResets(normalizedHistory);
  const paces = poolWindowPace(normalizedHistory);
  const denied = isPermissionDenied(history.error);
  const error = hasSubscription && !denied && history.isError;
  const caveats = useMemo(
    () =>
      loading
        ? {}
        : poolWindowCaveats(
            legendWindows,
            poolWindowStaleNotes(normalizedHistory),
            provider === 'gemini' ? retention : undefined,
          ),
    [legendWindows, loading, normalizedHistory, provider, retention],
  );
  const showHeadline =
    compact &&
    hasSubscription &&
    !loading &&
    !error &&
    !denied &&
    (provider === 'anthropic' ? headline != null : visibleWindows.length > 0);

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
            No subscription quota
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
                nowUnixSecs={history.data?.now_unix_secs}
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
