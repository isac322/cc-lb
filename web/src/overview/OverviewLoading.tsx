import { DocumentFrame } from '../components/ui/PageFrame';
import { Skeleton } from '../components/ui/primitives';

export function OverviewLoading() {
  return (
    <DocumentFrame title="Overview">
      <div role="status" aria-label="Loading upstreams" aria-busy="true">
        <Skeleton className="h-6 w-32" />
      </div>
    </DocumentFrame>
  );
}
