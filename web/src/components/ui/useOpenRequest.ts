import { useNavigate, useRouterState } from '@tanstack/react-router';
import { useMemo } from 'react';
import { ApiError, isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { useRequestEventDetail } from '../../lib/queries';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import type { LookupState } from '../kit/Inspector';
import { useOpenDetail } from '../kit/useOpenDetail';
import { eventIdentity } from './requestResult';

/** `request=` may name the event or the request. */
export function isRequest(event: RequestEventWithPhase, id: string | null) {
  return (
    id !== null && (eventIdentity(event) === id || event.request_id === id)
  );
}

/**
 * The request a page has open by its ID: from the loaded rows, else read by
 * the ID. `lookup` says why there is none yet.
 */
export function useOpenRequest(
  id: string | null,
  rows: readonly RequestEventWithPhase[],
  /** The rows are still on their way and may hold it. */
  loading: boolean,
) {
  const canRead = useOrdinaryPermission()('request_events:get');
  const loadedRow = id ? rows.find((row) => isRequest(row, id)) : undefined;
  const read = useRequestEventDetail(loadedRow || loading ? null : id);
  const event = useMemo<RequestEventWithPhase | null>(
    () => loadedRow ?? (read.data ? { ...read.data, _phase: 'final' } : null),
    [loadedRow, read.data],
  );
  let state: LookupState = 'loading';
  if (!canRead || isPermissionDenied(read.error)) state = 'denied';
  else if (read.isError) {
    state =
      read.error instanceof ApiError && read.error.status === 404
        ? 'missing'
        : 'failed';
  }
  return {
    event,
    isLoaded: loadedRow !== undefined,
    lookup: id && !event ? { id, state, error: read.error } : null,
    retryLookup: () => void read.refetch(),
  };
}

/** The open request of a page without its own `request=` handling. */
export function useRequestInUrl(holdPlace: () => () => void) {
  const id = useRouterState({
    select: ({ location }) => {
      const { request } = location.search as { request?: unknown };
      return request == null || request === '' ? null : String(request);
    },
  });
  const navigate = useNavigate();
  const open = useOpenDetail(
    id,
    (next, options) => {
      void navigate({
        ...options,
        to: '.',
        search: ((previous: object) => ({
          ...previous,
          request: next ?? undefined,
        })) as never,
      });
    },
    holdPlace,
  );
  return [id, open] as const;
}
