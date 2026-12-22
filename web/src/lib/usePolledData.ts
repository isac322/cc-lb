import {
  type UseQueryOptions,
  type UseQueryResult,
  useQuery,
} from '@tanstack/react-query';
import { useEffect, useRef } from 'react';
import { isPermissionDenied } from './api';
import { useVisibility } from './visibilityManager';

export type PolledDataResult<TData, TError> = UseQueryResult<TData, TError>;

export function usePolledData<
  TQueryFnData = unknown,
  TError = Error,
  TData = TQueryFnData,
  TQueryKey extends readonly unknown[] = readonly unknown[],
>(
  options: UseQueryOptions<TQueryFnData, TError, TData, TQueryKey>,
  refetchInterval: number | false,
): PolledDataResult<TData, TError> {
  const visibility = useVisibility();
  const isHidden = visibility.gracePeriodElapsed || !visibility.visible;
  const wasHiddenRef = useRef(isHidden);

  const query = useQuery({
    ...options,
    // A denied read stays denied until the role changes; polling it only
    // writes another authz_denied audit row each interval.
    refetchInterval: (q) =>
      isHidden || isPermissionDenied(q.state.error) ? false : refetchInterval,
  });

  useEffect(() => {
    if (wasHiddenRef.current && !isHidden && query.isEnabled) {
      query.refetch();
    }
    wasHiddenRef.current = isHidden;
  }, [isHidden, query.isEnabled, query.refetch]);

  // TanStack drops the error of a query without data on every new attempt, so
  // a failing poll would flip back to "loading" forever. It stays failed until
  // an attempt succeeds.
  const lastError = useRef<TError | null>(null);
  useEffect(() => {
    if (query.error !== null) lastError.current = query.error;
  }, [query.error]);
  if (query.isPending && query.errorUpdateCount > 0) {
    return {
      ...query,
      status: 'error',
      error: query.failureReason ?? lastError.current,
      isPending: false,
      isLoading: false,
      isError: true,
      isLoadingError: true,
    } as PolledDataResult<TData, TError>;
  }

  return query;
}
