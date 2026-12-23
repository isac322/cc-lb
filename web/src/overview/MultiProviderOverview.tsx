import { Link, useNavigate, useSearch } from '@tanstack/react-router';
import { useMemo } from 'react';
import { HelpIcon } from '../components/ui/HelpIcon';
import { DocumentFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import {
  SECTION_LINK_CLASS,
  Section,
  SegmentedControl,
} from '../components/ui/primitives';
import {
  FeedLiveStatus,
  RequestEventsFeed,
} from '../components/ui/RequestEventsFeed';
import type {
  PoolRetentionRow,
  PoolRetentionSource,
} from '../components/upstreams/quotaWindowVisibility';
import { UPSTREAM_LATEST_WINDOWS_BY_PROVIDER } from '../components/upstreams/UpstreamUsageTable';
import { PoolWeightingHelp, UsageBlock } from '../designs/default/OverviewPage';
import { isPermissionDenied } from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import { GENERATION_REQUEST_EVENT_KINDS } from '../lib/logRows';
import {
  useEffectiveProviders,
  useProviderScope,
} from '../lib/previewControls';
import {
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
  useInstallation,
} from '../lib/providers';
import {
  type Upstream,
  usePrincipalNameMap,
  usePrincipalTotalsByProvider,
  useSubscriptionQuotaLatest,
  useUpstreams,
} from '../lib/queries';
import {
  TIME_PRESET_OPTIONS,
  TIME_PRESET_SECONDS,
  type TimePreset,
  useSharedTimeRange,
} from '../lib/timePresets';
import { useRequestEventsFeed } from '../lib/useRequestEventsFeed';
import { PrincipalProviderTable } from './PrincipalProviderTable';
import { ProviderPoolCard } from './ProviderPoolCard';
import { mergePrincipalProviderUsage } from './principalMerge';

function LiveRequestsSection({
  principalNameMap,
  providers,
  providerByUpstream,
}: {
  principalNameMap: Map<string, string>;
  providers: readonly ProviderFamily[];
  providerByUpstream: ReadonlyMap<string, ProviderFamily>;
}) {
  const feed = useRequestEventsFeed({
    filters: { event_kind_set: GENERATION_REQUEST_EVENT_KINDS },
    providers,
    mode: 'infinite',
    initialHistoryLimit: 50,
    pageSize: 50,
    maxRetained: 500,
    live: true,
  });

  return (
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
        providerByUpstream={providerByUpstream}
        emptyTitle="No recent requests"
        tableContainerClassName="relative min-w-0 max-md:-mx-4 md:glass md:rounded-md min-h-48 h-96 max-h-[60vh] overflow-auto"
      />
    </Section>
  );
}

function stepFor(range: TimePreset): 'hour' | 'minute' {
  return range === '7d' || range === '24h' ? 'hour' : 'minute';
}
function PrincipalUsageSection({
  range,
  providers: installedProviders,
  principalNames,
}: {
  range: TimePreset;
  providers: readonly ProviderFamily[];
  principalNames: Map<string, string>;
}) {
  const providers =
    useEffectiveProviders(installedProviders) ?? installedProviders;
  const usage = usePrincipalTotalsByProvider(range, stepFor(range), providers);
  const byProvider = usage.data?.providers;
  const denied =
    isPermissionDenied(usage.error) ||
    providers.some((provider) => {
      const result = byProvider?.[provider];
      return result && 'status' in result && result.status === 403;
    });
  const anyError =
    usage.isError ||
    (byProvider !== undefined &&
      providers.some((provider) => {
        const result = byProvider[provider];
        return !result || 'error' in result;
      }));
  const rows = useMemo(() => {
    if (!byProvider || anyError || denied) return [];
    const usageByProvider = Object.fromEntries(
      Object.entries(byProvider).flatMap(([provider, result]) =>
        result && 'data' in result ? [[provider, result.data] as const] : [],
      ),
    );
    return mergePrincipalProviderUsage(usageByProvider, principalNames);
  }, [byProvider, principalNames, anyError, denied]);
  return (
    <UsageBlock
      bleed
      title="Principal usage"
      subtitle="Estimated list price"
      action={
        <Link
          to="/principals"
          search={{ sort: 'active' }}
          className={SECTION_LINK_CLASS}
        >
          View all principals
        </Link>
      }
    >
      {denied ? (
        <PermissionState headingLevel={3} />
      ) : (
        <PrincipalProviderTable
          error={anyError}
          loading={providers.length > 0 && usage.isPending}
          providers={providers}
          rows={rows}
          tableClassName="md:[&_td:first-child]:pl-6 md:[&_td:last-child]:pr-6 md:[&_th:first-child]:pl-6 md:[&_th:last-child]:pr-6"
        />
      )}
    </UsageBlock>
  );
}

/** Anthropic pools are plan-weighted; the other providers count each upstream equally. */
function PoolWeightingSummary({
  providers,
}: {
  providers: readonly ProviderFamily[];
}) {
  const planned = providers.filter((provider) => provider === 'anthropic');
  const equal = providers.filter((provider) => provider !== 'anthropic');
  return (
    <>
      {planned.length > 0 ? (
        <span className="block">
          <span className="block text-text-muted">
            {planned.map((provider) => PROVIDER_LABELS[provider]).join(', ')}
          </span>
          <PoolWeightingHelp weighting="plan" />
        </span>
      ) : null}
      {equal.length > 0 ? (
        <span className={planned.length > 0 ? 'mt-2 block' : 'block'}>
          <span className="block text-text-muted">
            {equal.map((provider) => PROVIDER_LABELS[provider]).join(', ')}
          </span>
          <PoolWeightingHelp weighting="equal" />
        </span>
      ) : null}
    </>
  );
}

/** Only the Gemini card annotates its pool history from per-account readings. */
function useGeminiPoolRetention(
  upstreams: readonly Upstream[] | undefined,
  inScope: boolean,
) {
  const { subscriptions, upstreamIds } = useMemo(() => {
    const subscriptions = new Map<string, Upstream>();
    if (inScope) {
      for (const upstream of upstreams ?? []) {
        if (upstream.kind === 'gemini_oauth') {
          subscriptions.set(upstream.id, upstream);
        }
      }
    }
    return { subscriptions, upstreamIds: [...subscriptions.keys()].join(',') };
  }, [inScope, upstreams]);
  const enabled = upstreamIds !== '';
  const latest = useSubscriptionQuotaLatest({
    upstreamIds,
    windows: UPSTREAM_LATEST_WINDOWS_BY_PROVIDER.gemini,
    source: 'merged',
    enabled,
    refetchInterval: 5_000,
  });
  const allowed = useOrdinaryPermission()('quotas:read');
  const retention = useMemo<PoolRetentionSource | undefined>(() => {
    if (!enabled || !allowed) return undefined;
    const rows: PoolRetentionRow[] = [];
    if (!latest.isError) {
      for (const row of latest.data?.upstreams ?? []) {
        const upstream = subscriptions.get(row.upstream_id);
        if (upstream !== undefined) {
          rows.push({
            upstream,
            windows: row.windows,
            periodUnknownMeters: row.period_unknown_meters ?? [],
          });
        }
      }
    }
    return { rows, pending: latest.isLoading, error: latest.isError };
  }, [
    allowed,
    enabled,
    latest.data,
    latest.isError,
    latest.isLoading,
    subscriptions,
  ]);
  return {
    retention,
    denied: !allowed || (enabled && isPermissionDenied(latest.error)),
  };
}

export function MultiProviderOverview() {
  const { providers } = useInstallation();
  const upstreams = useUpstreams();
  const { providers: scopedProviders } = useProviderScope();
  const { retention, denied: quotaDenied } = useGeminiPoolRetention(
    upstreams.data?.upstreams,
    providers.includes('gemini') &&
      (scopedProviders === undefined || scopedProviders.includes('gemini')),
  );
  const search = useSearch({ from: '/' }) as {
    range?: TimePreset;
  };
  const shared = useSharedTimeRange();
  const range = search.range ?? shared.range;
  const navigate = useNavigate({ from: '/' });
  const principalNames = usePrincipalNameMap();
  const configuredUpstreams = upstreams.data?.upstreams ?? [];
  const providerByUpstream = useMemo(
    () =>
      new Map(
        configuredUpstreams.map((upstream) => [
          upstream.id,
          providerOf(upstream.kind),
        ]),
      ),
    [configuredUpstreams],
  );
  const hasSubscription = (provider: ProviderFamily) =>
    configuredUpstreams.some(
      (upstream) =>
        upstream.kind.startsWith(`${provider}_`) &&
        upstream.kind.endsWith('_oauth'),
    );
  const poolProviders = providers.filter(
    (provider) =>
      (provider !== 'xai' && provider !== 'muse') || hasSubscription(provider),
  );
  const selectRange = (next: TimePreset) => {
    shared.setRange(next);
    void navigate({
      search: (previous) => ({ ...previous, range: next }),
      replace: true,
      resetScroll: false,
    });
  };
  const poolGridClass =
    poolProviders.length === 1
      ? 'grid min-w-0 gap-4'
      : 'grid min-w-0 gap-4 md:grid-cols-2';

  return (
    <DocumentFrame title="Overview" data-testid="multi-provider-overview">
      <section
        aria-labelledby="multi-usage-title"
        className="min-w-0 md:rounded-md md:border md:border-subtle"
        data-testid="multi-usage-group"
      >
        <header className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3 md:flex-nowrap md:border-b md:border-subtle md:px-6 md:py-4">
          <h2 className="text-title-section text-text" id="multi-usage-title">
            Usage
          </h2>
          <SegmentedControl
            ariaLabel="Usage range"
            className="shrink-0 max-md:grid max-md:w-full max-md:grid-cols-4"
            options={TIME_PRESET_OPTIONS}
            value={range}
            onChange={selectRange}
          />
        </header>
        <div className="md:divide-y md:divide-subtle">
          {poolProviders.length > 0 ? (
            <UsageBlock
              title="Pool quota usage"
              titleAddon={
                <HelpIcon
                  label="How each pool figure is weighted"
                  text={<PoolWeightingSummary providers={poolProviders} />}
                />
              }
            >
              {quotaDenied ? (
                <PermissionState headingLevel={3} />
              ) : (
                <div className={poolGridClass}>
                  {poolProviders.map((provider) => (
                    <ProviderPoolCard
                      compact
                      hasSubscription={hasSubscription(provider)}
                      key={provider}
                      provider={provider}
                      rangeSecs={TIME_PRESET_SECONDS[range]}
                      retention={provider === 'gemini' ? retention : undefined}
                    />
                  ))}
                </div>
              )}
            </UsageBlock>
          ) : null}
          <PrincipalUsageSection
            principalNames={principalNames}
            providers={providers}
            range={range}
          />
        </div>
      </section>
      <LiveRequestsSection
        principalNameMap={principalNames}
        providers={providers}
        providerByUpstream={providerByUpstream}
      />
    </DocumentFrame>
  );
}
