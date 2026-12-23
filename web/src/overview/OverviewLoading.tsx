import { DocumentFrame } from '../components/ui/PageFrame';
import { Skeleton } from '../components/ui/primitives';

/** Holds the shape of the page while the upstream list loads. */
export function OverviewLoading() {
  return (
    <DocumentFrame title="Overview">
      <div
        role="status"
        aria-label="Loading upstreams"
        aria-busy="true"
        className="flex flex-col gap-10"
      >
        <div className="flex flex-col gap-4">
          <div className="flex justify-between gap-6">
            <Skeleton className="h-8 w-40" />
            <Skeleton className="h-8 w-40" />
          </div>
          <div className="grid gap-4 md:grid-cols-2">
            {['a', 'b', 'c', 'd'].map((key) => (
              <Skeleton key={key} className="h-96" />
            ))}
          </div>
        </div>
      </div>
    </DocumentFrame>
  );
}
