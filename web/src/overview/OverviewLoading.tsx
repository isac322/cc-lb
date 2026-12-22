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
        <div className="flex justify-between gap-6">
          <Skeleton className="h-8 w-72 max-w-full" />
          <Skeleton className="h-8 w-40 max-sm:hidden" />
        </div>
        <div className="grid grid-cols-2 gap-8 lg:grid-cols-4">
          {['a', 'b', 'c', 'd'].map((key) => (
            <Skeleton key={key} className="h-20" />
          ))}
        </div>
        <div className="flex flex-col gap-3">
          <Skeleton className="h-6 w-56 max-w-full" />
          {['a', 'b', 'c', 'd', 'e'].map((key) => (
            <Skeleton key={key} className="h-9" />
          ))}
        </div>
      </div>
    </DocumentFrame>
  );
}
