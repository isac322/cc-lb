import {
  keepPreviousData,
  MutationCache,
  QueryCache,
  QueryClient,
} from '@tanstack/react-query';
import { ApiError, isPermissionDenied } from './api';
import { reportFailure } from './errors';
import { reportReadFailure, reportReadSuccess } from './readFailures';

function isSilencedError(error: unknown): boolean {
  // 401 is handled by AuthRequiredGate via the cclb:auth-required event;
  // surfacing a toast for it would be redundant.
  return error instanceof ApiError && error.status === 401;
}

export const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: (failures, error) => failures < 1 && !isPermissionDenied(error),
      refetchOnWindowFocus: false,
      staleTime: 10_000,
      gcTime: 5 * 60_000,
      // Anti-flicker default: queryKey changes keep the previous data on
      // screen instead of flipping `isLoading` to true. Removing this
      // reintroduces dashboard-wide flicker on range/upstream toggles.
      placeholderData: keepPreviousData,
    },
    mutations: { retry: 0 },
  },
  queryCache: new QueryCache({
    onError: (error, query) => {
      if (isSilencedError(error) || isPermissionDenied(error)) return;
      // Queries that render their own error surface (a `role="alert"` next to
      // the data) opt out, so a failure is announced exactly once.
      if (query.meta?.inlineError === true) return;
      reportReadFailure(error, query);
    },
    onSuccess: (_data, query) => reportReadSuccess(query),
  }),
  mutationCache: new MutationCache({
    onError: (error, _vars, _ctx, mutation) => {
      if (isSilencedError(error)) return;
      // Mutations that render their own error next to the offending input opt
      // out here. Per-call mutate(..., { onError }) callbacks are stored on
      // MutationObserver's private options and are invisible to this handler.
      if (mutation.options.meta?.inlineError === true) return;
      // If the mutation defines its own onError, assume it already handles UX.
      if (mutation.options.onError) return;
      const failure = mutation.options.meta?.failure;
      reportFailure(
        typeof failure === 'string' ? failure : 'The change was not saved',
        error,
      );
    },
  }),
});
