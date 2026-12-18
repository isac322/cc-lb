import {
  type DefaultError,
  type InfiniteData,
  type QueryKey,
  type UseInfiniteQueryOptions,
  type UseInfiniteQueryResult,
  type UseQueryOptions,
  type UseQueryResult,
  useInfiniteQuery,
  useQuery,
} from '@tanstack/react-query';
import { ApiError } from './api';
import { useOrdinaryPermission } from './authSession';
import { type PolledDataResult, usePolledData } from './usePolledData';

let preflightPermissionDenied: ApiError | null = null;

/**
 * Synthetic 403 returned synchronously when the authenticated session lacks an
 * ordinary read permission. Lazy-initialized so tests that mock `./api` without
 * `ApiError` can still import `queries.ts` transitively.
 */
export function getPreflightPermissionDenied(): ApiError {
  if (preflightPermissionDenied === null) {
    preflightPermissionDenied = new ApiError(
      403,
      'forbidden',
      null,
      'Permission required',
    );
  }
  return preflightPermissionDenied;
}

export function deniedQueryResult<TData, TError>(
  query: UseQueryResult<TData, TError>,
): UseQueryResult<TData, TError> {
  const denied = {
    ...query,
    data: undefined,
    error: getPreflightPermissionDenied() as unknown as TError,
    status: 'error',
    fetchStatus: 'idle',
    isPending: false,
    isLoading: false,
    isFetching: false,
    isRefetching: false,
    isError: true,
    isLoadingError: true,
    isRefetchError: false,
    isSuccess: false,
    isPlaceholderData: false,
    refetch: async () => denied,
  } as UseQueryResult<TData, TError>;
  return denied;
}

function maskedDisabledQueryResult<TData, TError>(
  query: UseQueryResult<TData, TError>,
): UseQueryResult<TData, TError> {
  const masked = {
    ...query,
    data: undefined,
    error: null,
    status: 'pending',
    fetchStatus: 'idle',
    isPending: true,
    isLoading: false,
    isFetching: false,
    isRefetching: false,
    isError: false,
    isLoadingError: false,
    isRefetchError: false,
    isSuccess: false,
    isPlaceholderData: false,
    refetch: async () => masked,
  } as UseQueryResult<TData, TError>;
  return masked;
}

function maskedDisabledInfiniteQueryResult<TData, TError>(
  query: UseInfiniteQueryResult<TData, TError>,
): UseInfiniteQueryResult<TData, TError> {
  const masked = {
    ...query,
    data: undefined,
    error: null,
    status: 'pending',
    fetchStatus: 'idle',
    isPending: true,
    isLoading: false,
    isFetching: false,
    isRefetching: false,
    isError: false,
    isLoadingError: false,
    isRefetchError: false,
    isSuccess: false,
    isPlaceholderData: false,
    hasNextPage: false,
    hasPreviousPage: false,
    isFetchingNextPage: false,
    isFetchingPreviousPage: false,
    isFetchNextPageError: false,
    isFetchPreviousPageError: false,
    refetch: async () => masked,
    fetchNextPage: async () => masked,
    fetchPreviousPage: async () => masked,
  } as UseInfiniteQueryResult<TData, TError>;
  return masked;
}

export function deniedInfiniteQueryResult<TData, TError>(
  query: UseInfiniteQueryResult<TData, TError>,
): UseInfiniteQueryResult<TData, TError> {
  const denied = {
    ...query,
    data: undefined,
    error: getPreflightPermissionDenied() as unknown as TError,
    status: 'error',
    fetchStatus: 'idle',
    isPending: false,
    isLoading: false,
    isFetching: false,
    isRefetching: false,
    isError: true,
    isLoadingError: true,
    isRefetchError: false,
    isSuccess: false,
    isPlaceholderData: false,
    hasNextPage: false,
    hasPreviousPage: false,
    isFetchingNextPage: false,
    isFetchingPreviousPage: false,
    isFetchNextPageError: false,
    isFetchPreviousPageError: false,
    refetch: async () => denied,
    fetchNextPage: async () => denied,
    fetchPreviousPage: async () => denied,
  } as UseInfiniteQueryResult<TData, TError>;
  return denied;
}

export function usePermittedQuery<
  TQueryFnData = unknown,
  TError = DefaultError,
  TData = TQueryFnData,
  TQueryKey extends QueryKey = QueryKey,
>(
  permission: string,
  options: UseQueryOptions<TQueryFnData, TError, TData, TQueryKey>,
  callerEnabled?: boolean,
): UseQueryResult<TData, TError> {
  const allowed = useOrdinaryPermission()(permission);
  const requested =
    callerEnabled !== undefined
      ? callerEnabled
      : typeof options.enabled === 'boolean'
        ? options.enabled
        : true;
  const query = useQuery({
    ...options,
    enabled: allowed ? (options.enabled ?? true) : false,
  });
  if (!allowed) {
    return requested
      ? deniedQueryResult(query)
      : maskedDisabledQueryResult(query);
  }
  return query;
}

export function usePermittedPolledData<
  TQueryFnData = unknown,
  TError = Error,
  TData = TQueryFnData,
  TQueryKey extends readonly unknown[] = readonly unknown[],
>(
  permission: string,
  options: UseQueryOptions<TQueryFnData, TError, TData, TQueryKey>,
  refetchInterval: number | false,
): PolledDataResult<TData, TError> {
  const allowed = useOrdinaryPermission()(permission);
  const requested = options.enabled !== false;
  const query = usePolledData(
    {
      ...options,
      enabled: allowed && requested,
    },
    allowed ? refetchInterval : false,
  );
  if (!allowed) {
    return requested
      ? deniedQueryResult(query)
      : maskedDisabledQueryResult(query);
  }
  return query;
}

export function usePermittedInfiniteQuery<
  TQueryFnData,
  TError = DefaultError,
  TData = InfiniteData<TQueryFnData>,
  TQueryKey extends QueryKey = QueryKey,
  TPageParam = unknown,
>(
  permission: string,
  options: UseInfiniteQueryOptions<
    TQueryFnData,
    TError,
    TData,
    TQueryKey,
    TPageParam
  >,
): UseInfiniteQueryResult<TData, TError> {
  const allowed = useOrdinaryPermission()(permission);
  const requested = options.enabled !== false;
  const query = useInfiniteQuery({
    ...options,
    enabled: allowed && requested,
  });
  if (!allowed) {
    return requested
      ? deniedInfiniteQueryResult(query)
      : maskedDisabledInfiniteQueryResult(query);
  }
  return query;
}
