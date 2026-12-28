/**
 * Answers of the endpoints every page polls for the upstream states: nothing
 * wrong and no limit read. Undefined for any other path.
 */
export function quietUpstreamState(path: string): object | undefined {
  const now = Math.floor(Date.now() / 1000);
  switch (path) {
    case '/admin/v1/status':
      return { version: 'fixture', name: 'fixture', upstreams: [] };
    case '/admin/v1/subscription-quotas/latest':
      return { now_unix_secs: now, max_staleness_secs: 300, upstreams: [] };
    case '/admin/v1/subscription-quotas/series':
      return {
        since_unix_secs: now - 86_400,
        until_unix_secs: now,
        bucket_secs: 3600,
        source: 'merged',
        series: [],
      };
    default:
      return undefined;
  }
}
