import { useQueries, useQueryClient } from '@tanstack/react-query';
import {
  createContext,
  type ReactNode,
  useContext,
  useEffect,
  useMemo,
  useState,
} from 'react';
import { QUOTA_WINDOW_ORDER } from '../../components/upstreams/quotaWindowVisibility';
import {
  getJson,
  isPermissionDenied,
  type UpstreamKeyUsageResponse,
} from '../api';
import { useOrdinaryPermission } from '../authSession';
import type { LimitReadingHistory } from '../limitVerdict';
import { useNumbers } from '../numbers';
import { useOAuthReconnectNudges } from '../oauthReconnect';
import { useEffectiveProviders } from '../previewControls';
import { isOAuthUpstreamKind, providerOf } from '../providers';
import {
  qk,
  type Upstream,
  useStatus,
  useSubscriptionQuotaLatest,
  useSubscriptionQuotaSeries,
  useUpstreams,
} from '../queries';
import {
  compareByClosestLimit,
  compareByFault,
  isNearLimit,
  needsAction,
  type UpstreamState,
  upstreamFaults,
  upstreamLimits,
  upstreamState,
} from '../upstreamState';
import { limitSeries } from './limitSeries';

export interface UpstreamStates {
  /** Inventory order. */
  byId: ReadonlyMap<string, UpstreamState>;
  /** Confirmed failures first. */
  needsAction: UpstreamState[];
  /** Closest to a limit first; may also contain upstreams that need action. */
  nearLimit: UpstreamState[];
  /** The inventory itself. */
  isPending: boolean;
  isError: boolean;
  /** Limits are still loading, failed to refresh, or may not be read. */
  limitsPending: boolean;
  limitsError: boolean;
  limitsDenied: boolean;
  /** Without recent readings a forecast knows only the average pace. */
  recentError: boolean;
  billing: BillingChecks;
}

/** Upstreams whose billing may have stopped without the console knowing. */
export interface BillingChecks {
  pending: readonly Upstream[];
  failed: readonly Upstream[];
  denied: readonly Upstream[];
  /** Asks again for every failed one. */
  retry: () => void;
}

const LATEST_WINDOWS = QUOTA_WINDOW_ORDER.join(',');
const BILLING_POLL_MS = 60_000;
const CLOCK_TICK_MS = 30_000;

// The recent rate needs a tenth of each window (30 min, 16.8 h) whatever range
// the charts show, so each length has its own small series request.
const RECENT_SHORT = {
  windows: '5h,gemini_5h,third_party_5h',
  source: 'merged',
  rangeSecs: 3_600,
  bucketSecs: 300,
} as const;
const RECENT_WEEKLY = {
  windows: '7d,7d_fable,7d_sonnet,7d_opus,gemini_7d,third_party_7d,xai_weekly',
  source: 'merged',
  rangeSecs: 20 * 3_600,
  bucketSecs: 1_800,
} as const;

type BillingStop = NonNullable<
  UpstreamKeyUsageResponse['month']
>['billing_stop'];
type BillingAnswer = 'known' | 'pending' | 'failed' | 'denied';

function billingKey(upstream: Upstream) {
  return qk.upstreamKeyUsage(
    upstream.id,
    '24h',
    'hour',
    upstream.credential_mode === 'wif' ? upstream.spec_revision : undefined,
  );
}

function combineBilling(
  results: readonly {
    data: BillingStop | undefined;
    error: Error | null;
    isError: boolean;
    errorUpdateCount: number;
  }[],
): { stop: BillingStop | undefined; answer: BillingAnswer }[] {
  return results.map(({ data, error, isError, errorUpdateCount }) => ({
    stop: data ?? undefined,
    answer: isPermissionDenied(error)
      ? 'denied'
      : // A failed first read turns pending again on every later attempt.
        isError || (data === undefined && errorUpdateCount > 0)
        ? 'failed'
        : data === undefined
          ? 'pending'
          : 'known',
  }));
}

/**
 * An operator must act on a billing stop, but only each upstream's own usage
 * reports it. Same cache entries as the detail pane's 24-hour usage.
 */
function useBilling(upstreams: readonly Upstream[] | undefined) {
  const allowed = useOrdinaryPermission()('usage:read');
  const client = useQueryClient();
  const billed = useMemo(
    () =>
      (upstreams ?? []).filter(
        ({ enabled, kind }) => enabled && !isOAuthUpstreamKind(kind),
      ),
    [upstreams],
  );
  const answers = useQueries({
    queries: billed.map((upstream) => ({
      queryKey: billingKey(upstream),
      enabled: allowed,
      meta: { inlineError: true },
      staleTime: BILLING_POLL_MS,
      refetchInterval: (query: { state: { error: Error | null } }) =>
        isPermissionDenied(query.state.error) ? false : BILLING_POLL_MS,
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        getJson<UpstreamKeyUsageResponse>(
          `/admin/v1/upstreams/${upstream.id}/usage?range=24h&step=hour`,
          { signal },
        ),
      select: (usage: UpstreamKeyUsageResponse) =>
        usage.month?.billing_stop ?? null,
    })),
    combine: combineBilling,
  });
  return useMemo(() => {
    const stops = new Map<string, BillingStop>();
    const unknown: Record<Exclude<BillingAnswer, 'known'>, Upstream[]> = {
      pending: [],
      failed: [],
      denied: [],
    };
    billed.forEach((upstream, index) => {
      const { stop, answer } = answers[index] ?? { answer: 'pending' };
      if (stop) stops.set(upstream.id, stop);
      const known = allowed ? answer : 'denied';
      if (known !== 'known') unknown[known].push(upstream);
    });
    const checks: BillingChecks = {
      ...unknown,
      retry: () => {
        for (const upstream of unknown.failed) {
          void client.refetchQueries({ queryKey: billingKey(upstream) });
        }
      },
    };
    return { stops, checks };
  }, [billed, answers, allowed, client]);
}

const UpstreamStatesContext = createContext<UpstreamStates | null>(null);

/**
 * Polls once for the whole console. Mount inside the authenticated root;
 * every badge, list and sentence then reads the same states.
 */
export function UpstreamStatesProvider({ children }: { children: ReactNode }) {
  const can = useOrdinaryPermission();
  const canReconnect = can('upstream_credentials:update');
  const canCheck = can('upstreams:probe_stored');
  const { momentLabel } = useNumbers();
  const scope = useEffectiveProviders();
  const inventory = useUpstreams();
  const upstreams = inventory.data?.upstreams;
  const hasSubscription = (upstreams ?? []).some((upstream) =>
    isOAuthUpstreamKind(upstream.kind),
  );
  // Same identity as the Upstreams list, so TanStack dedups the 5 s poll.
  const latestIds = useMemo(
    () =>
      (upstreams ?? [])
        .filter((upstream) => upstream.kind !== 'xai_api_key')
        .map((upstream) => upstream.id)
        .join(','),
    [upstreams],
  );
  const latest = useSubscriptionQuotaLatest({
    upstreamIds: latestIds,
    windows: LATEST_WINDOWS,
    source: 'merged',
    enabled: hasSubscription,
    refetchInterval: 5_000,
  });
  const recentShort = useSubscriptionQuotaSeries({
    ...RECENT_SHORT,
    enabled: hasSubscription,
  });
  const recentWeekly = useSubscriptionQuotaSeries({
    ...RECENT_WEEKLY,
    enabled: hasSubscription,
  });
  const status = useStatus();
  const { nudges } = useOAuthReconnectNudges(upstreams, inventory.error);
  const { stops, checks: billing } = useBilling(upstreams);

  const [browserNow, setBrowserNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setBrowserNow(Date.now()), CLOCK_TICK_MS);
    return () => clearInterval(timer);
  }, []);

  const history = useMemo(() => {
    const byKey = new Map<string, LimitReadingHistory>();
    for (const data of [recentShort.data, recentWeekly.data]) {
      for (const item of data?.series ?? []) {
        byKey.set(
          `${item.upstream_id}/${item.window}`,
          // A bucket holds its last reading, so its value belongs to its end.
          limitSeries(item, data?.bucket_secs ?? 0, data?.bucket_secs ?? 0),
        );
      }
    }
    return byKey;
  }, [recentShort.data, recentWeekly.data]);

  const recentError =
    (recentShort.isError && !isPermissionDenied(recentShort.error)) ||
    (recentWeekly.isError && !isPermissionDenied(recentWeekly.error));

  const value = useMemo<UpstreamStates>(() => {
    const readings = latest.data;
    // Compare readings with the server's clock, advanced by our own.
    const nowUnixSecs = readings
      ? readings.now_unix_secs +
        Math.max(0, browserNow - latest.dataUpdatedAt) / 1000
      : browserNow / 1000;
    const formatMoment = (unixSecs: number) =>
      momentLabel(unixSecs, nowUnixSecs);
    const latestById = new Map(
      readings?.upstreams.map((entry) => [entry.upstream_id, entry]),
    );
    const runtimeById = new Map(
      status.data?.upstreams.map((entry) => [entry.id, entry]),
    );
    const byId = new Map<string, UpstreamState>();
    for (const upstream of upstreams ?? []) {
      const provider = providerOf(upstream.kind);
      if (scope && !scope.includes(provider)) continue;
      const reading = latestById.get(upstream.id);
      byId.set(
        upstream.id,
        upstreamState(
          upstream,
          upstreamFaults({
            upstream,
            nudge: nudges.get(upstream.id) ?? null,
            runtime: runtimeById.get(upstream.id),
            billingStop: stops.get(upstream.id),
            canReconnect,
            canCheck,
            nowUnixSecs,
            formatMoment,
          }),
          reading && readings && isOAuthUpstreamKind(upstream.kind)
            ? upstreamLimits({
                provider,
                windows: reading.windows,
                periodUnknownMeters: reading.period_unknown_meters ?? [],
                maxStalenessSecs: readings.max_staleness_secs,
                nowUnixSecs,
                historyOf: (window) => history.get(`${upstream.id}/${window}`),
                formatMoment,
              })
            : [],
          reading?.windows,
        ),
      );
    }
    const states = [...byId.values()];
    const limitsDenied = isPermissionDenied(latest.error);
    return {
      byId,
      needsAction: states.filter(needsAction).sort(compareByFault),
      nearLimit: states.filter(isNearLimit).sort(compareByClosestLimit),
      isPending: inventory.isPending,
      isError: inventory.isError,
      limitsPending: hasSubscription && latest.isPending,
      limitsError: latest.isError && !limitsDenied,
      limitsDenied,
      recentError,
      billing,
    };
  }, [
    upstreams,
    scope,
    latest.data,
    latest.dataUpdatedAt,
    latest.error,
    latest.isError,
    latest.isPending,
    status.data,
    nudges,
    stops,
    billing,
    history,
    recentError,
    canReconnect,
    canCheck,
    momentLabel,
    browserNow,
    hasSubscription,
    inventory.isPending,
    inventory.isError,
  ]);

  return (
    <UpstreamStatesContext.Provider value={value}>
      {children}
    </UpstreamStatesContext.Provider>
  );
}

/** The one source for counts, badges, list groups and limit sentences. */
export function useUpstreamStates(): UpstreamStates {
  const states = useContext(UpstreamStatesContext);
  if (!states) {
    throw new Error('useUpstreamStates needs UpstreamStatesProvider above it');
  }
  return states;
}
