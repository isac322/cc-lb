import { useQueryClient } from '@tanstack/react-query';
import { useCallback } from 'react';

/**
 * Asks again for all usage that failed to load. The billing check and the
 * figures of the detail are separate requests, so one Retry covers both.
 */
export function useRetryUsage(): () => void {
  const client = useQueryClient();
  return useCallback(() => {
    void client.refetchQueries({
      queryKey: ['upstream-key-usage'],
      type: 'active',
      predicate: ({ state }) =>
        state.status === 'error' ||
        // A failed first read turns pending again while it is retried.
        (state.data === undefined && state.errorUpdateCount > 0),
    });
  }, [client]);
}
