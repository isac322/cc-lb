import { type DashboardUsageResponse, getJson } from '../../../lib/api';
import { usePermittedPolledData } from '../../../lib/permittedQuery';
import type { UpstreamState } from '../../../lib/upstreamState';

const HOUR = 3_600;
const FIVE_HOURS = 5 * HOUR;
/** Principals change slowly; minute buckets are too large to poll faster. */
const POLL_MS = 60_000;

export interface PrincipalShare {
  id: string;
  requests: number;
}

/**
 * When the running 5-hour window opened, or null when there is none to speak
 * of. Gemini runs two at once, so neither can stand for the upstream.
 */
export function fiveHourWindowStart(state: UpstreamState): number | null {
  const limit = state.limits.find((entry) => entry.window === '5h');
  if (limit?.resetsAt == null || limit.usedPct == null) return null;
  const { kind } = limit.verdict;
  return kind === 'stale' || kind === 'waiting' || kind === 'not_started'
    ? null
    : limit.resetsAt - FIVE_HOURS;
}

/**
 * Requests per principal through one upstream, most first: since `openedAt`,
 * or over the last 7 days without it.
 */
export function useTopPrincipals(upstreamId: string, openedAt: number | null) {
  return usePermittedPolledData<PrincipalShare[]>(
    'usage:read',
    {
      queryKey: ['usage', 'upstream-principals', upstreamId, openedAt],
      meta: { inlineError: true },
      staleTime: POLL_MS / 2,
      queryFn: async ({ signal }) => {
        const params = new URLSearchParams({
          group_by: 'principal',
          upstream_id: upstreamId,
          ...(openedAt === null
            ? { range: '7d', step: 'hour', projection: 'totals' }
            : {
                range: '6h',
                // Hour buckets are exact only for a window opened on the hour.
                step: openedAt % HOUR === 0 ? 'hour' : 'minute',
              }),
        });
        const usage = await getJson<DashboardUsageResponse>(
          `/admin/v1/dashboard/usage?${params}`,
          { signal },
        );
        return usage.series
          .map(({ key, buckets }) => ({
            id: key,
            requests: buckets.reduce(
              (sum, bucket) =>
                openedAt === null || bucket.bucket_start_unix_secs >= openedAt
                  ? sum + bucket.request_count
                  : sum,
              0,
            ),
          }))
          .filter(({ requests }) => requests > 0)
          .sort((a, b) => b.requests - a.requests);
      },
    },
    POLL_MS,
  );
}
