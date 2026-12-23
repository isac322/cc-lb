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
      title="Upstreams could not be loaded"
      action={<Button onClick={() => void refetch()}>Retry</Button>}
    >
      {data
        ? 'This page shows the last list that arrived.'
        : 'Problems of single upstreams are not shown until this works.'}
    </Notice>
  );
}
