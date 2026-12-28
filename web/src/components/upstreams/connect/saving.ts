// What every connect path needs when it names and saves an upstream.

import type { QueryClient } from '@tanstack/react-query';
import { useCallback, useRef } from 'react';
import { ApiError, apiErrorDetail, type Upstream } from '../../../lib/api';
import { isStaleRevision, withFieldNames } from '../../../lib/errors';
import { qk } from '../../../lib/queries';
import { STALE_EDITOR_MESSAGE } from '../staleRevision';
import { errorMessage } from './useOAuthConnectSession';

/**
 * Runs one save at a time. `isPending` is published a render late, so the
 * second of two quick clicks would otherwise create a second upstream.
 */
export function useSingleFlight() {
  const running = useRef(false);
  return useCallback(async (task: () => Promise<void>) => {
    if (running.current) return;
    running.current = true;
    try {
      await task();
    } finally {
      running.current = false;
    }
  }, []);
}

/** `base`, or `base 2`, `base 3`… when upstreams already carry it. */
export function freeName(base: string, taken: ReadonlySet<string>): string {
  if (!taken.has(base)) return base;
  let suffix = 2;
  while (taken.has(`${base} ${suffix}`)) suffix += 1;
  return `${base} ${suffix}`;
}

export function takenUpstreamNames(client: QueryClient): ReadonlySet<string> {
  const list = client.getQueryData<{ upstreams?: readonly Upstream[] }>(
    qk.upstreams,
  );
  return new Set((list?.upstreams ?? []).map(({ name }) => name));
}

/** The name field's error when a create was refused for its name, else null. */
export function nameConflict(error: unknown): string | null {
  if (!(error instanceof ApiError) || isStaleRevision(error)) return null;
  if (
    error.status !== 409 &&
    error.code !== 'upstream_name_conflict' &&
    error.code !== 'name_conflict'
  ) {
    return null;
  }
  return withFieldNames(apiErrorDetail(error) ?? error.message);
}

/** A save the server refused for a reason no field owns. */
export function saveErrorMessage(error: unknown): string {
  if (isStaleRevision(error)) return STALE_EDITOR_MESSAGE;
  return `Couldn't save: ${errorMessage(error)}`;
}
