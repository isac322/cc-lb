/**
 * Whether a first answer is on its way. Pending alone does not say so: a read
 * may be paused offline, turned off or not permitted, or have failed once.
 */
export function isAwaited(query: {
  isLoading: boolean;
  failureCount: number;
}): boolean {
  return query.isLoading && query.failureCount === 0;
}
