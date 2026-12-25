import { useMemo } from 'react';
import {
  isPermissionDenied,
  type UpstreamLatestSnapshots,
} from '../../../lib/api';
import { isOAuthUpstreamKind } from '../../../lib/providers';
import { useSubscriptionQuotaLatest, useUpstreams } from '../../../lib/queries';
import { serverClockOffsetMillis } from '../codexCredits';
import { QUOTA_WINDOW_ORDER } from '../quotaWindowVisibility';

const WINDOWS = QUOTA_WINDOW_ORDER.join(',');

/**
 * The latest quota readings with what limits leave out: credits and extra
 * usage. Same request as `UpstreamStatesProvider`, so the poll is shared.
 */
export function useQuotaLatest() {
  const { data: inventory } = useUpstreams();
  const upstreams = inventory?.upstreams;
  const upstreamIds = useMemo(
    () =>
      (upstreams ?? [])
        .filter(({ kind }) => kind !== 'xai_api_key' && kind !== 'muse_api_key')
        .map((upstream) => upstream.id)
        .join(','),
    [upstreams],
  );
  const {
    data,
    dataUpdatedAt,
    error,
    errorUpdateCount,
    isError,
    isFetching,
    refetch,
  } = useSubscriptionQuotaLatest({
    upstreamIds,
    windows: WINDOWS,
    source: 'merged',
    enabled: (upstreams ?? []).some(({ kind }) => isOAuthUpstreamKind(kind)),
    refetchInterval: 5_000,
  });
  const failed = isPermissionDenied(error)
    ? false
    : // A failed first read turns pending again on every later attempt.
      isError || (data === undefined && errorUpdateCount > 0);
  const latest = useMemo(() => {
    const byId = new Map<string, UpstreamLatestSnapshots>(
      data?.upstreams.map((entry) => [entry.upstream_id, entry]),
    );
    return {
      byId,
      maxStalenessSecs: data?.max_staleness_secs,
      /** Added to the browser clock to read the server's. */
      clockOffsetMillis: serverClockOffsetMillis(data, dataUpdatedAt),
    };
  }, [data, dataUpdatedAt]);
  return { ...latest, failed, error, isFetching, retry: () => void refetch() };
}
