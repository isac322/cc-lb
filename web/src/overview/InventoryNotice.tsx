import type { ReactNode } from 'react';
import { PageSection } from '../components/kit/PageSection';
import { PermissionState } from '../components/ui/PermissionState';
import { Button, Notice } from '../components/ui/primitives';
import { isPermissionDenied } from '../lib/api';
import { useUpstreams } from '../lib/queries';

/** Says that the upstream list, and so every pool, is missing or old. */
export function InventoryNotice({
  action,
}: {
  /** The range control, while no section above holds it. */
  action?: ReactNode;
}) {
  const { data, error, isError, refetch } = useUpstreams();
  if (!isError)
    return action ? <div className="flex justify-end">{action}</div> : null;
  if (isPermissionDenied(error)) {
    return (
      <PageSection title="Pool usage" action={action}>
        <PermissionState headingLevel={3} />
      </PageSection>
    );
  }
  const notice = (
    <Notice
      tone="danger"
      title="Upstreams could not be loaded"
      action={<Button onClick={() => void refetch()}>Retry</Button>}
    >
      {data
        ? 'This page shows the last list that arrived.'
        : 'Pool usage is unknown until this works.'}
    </Notice>
  );
  return action ? (
    <PageSection title="Pool usage" action={action}>
      {notice}
    </PageSection>
  ) : (
    notice
  );
}
