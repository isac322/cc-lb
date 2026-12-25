import { LoadFailure } from '../components/ui/LoadFailure';
import { isPermissionDenied } from '../lib/api';
import { useUpstreams } from '../lib/queries';

/**
 * Says that the upstream list is missing or old. A role that may not read it
 * gets no notice: nothing is broken.
 */
export function InventoryNotice() {
  const { data, error, isError, refetch } = useUpstreams();
  if (!isError || isPermissionDenied(error)) return null;
  return (
    <LoadFailure
      what="upstreams"
      error={error}
      onRetry={() => void refetch()}
      stale={data !== undefined}
    />
  );
}
