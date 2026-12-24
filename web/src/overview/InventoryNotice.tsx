import { Button, Notice } from '../components/ui/primitives';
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
    <Notice
      tone="danger"
      title="Could not load upstreams"
      action={<Button onClick={() => void refetch()}>Retry</Button>}
    >
      {data ? 'Last list that arrived.' : null}
    </Notice>
  );
}
