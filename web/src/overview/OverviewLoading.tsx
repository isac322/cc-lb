import { DocumentFrame } from '../components/ui/PageFrame';
import { cx, Skeleton } from '../components/ui/primitives';

/** Holds the shape of the page while the upstream list loads. */
export function OverviewLoading({
  title = 'Overview',
  pools = 4,
}: {
  title?: string;
  /** How many pools the page will show, as far as its address says. */
  pools?: number;
}) {
  return (
    <DocumentFrame title={title}>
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
          <div className={cx('grid gap-4', pools > 1 && 'md:grid-cols-2')}>
            {Array.from({ length: pools }, (_, index) => (
              <Skeleton key={index} className="h-96" />
            ))}
          </div>
        </div>
      </div>
    </DocumentFrame>
  );
}
