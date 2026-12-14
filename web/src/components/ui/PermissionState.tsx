import { LockKeyhole } from 'lucide-react';
import { EmptyState } from './primitives';

export function PermissionState({
  headingLevel = 2,
}: {
  headingLevel?: 2 | 3 | 4;
}) {
  return (
    <EmptyState
      icon={<LockKeyhole aria-hidden="true" strokeWidth={1.75} />}
      headingLevel={headingLevel}
      title="Permission required"
      description="Ask an access administrator for permission to view this data."
    />
  );
}
