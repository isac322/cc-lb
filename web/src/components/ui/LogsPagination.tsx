import { ChevronLeft, ChevronRight } from 'lucide-react';
import { useNumbers } from '../../lib/numbers';
import { Button, Skeleton, Spinner } from './primitives';

export interface LogsPaginationProps {
  readonly page: number;
  readonly pageCount: number;
  readonly totalRows: number;
  readonly pageSize: number;
  readonly hasMore: boolean;
  /** Older requests are not searched yet, so the total can still grow. */
  readonly partial?: boolean;
  readonly loadingNext?: boolean;
  readonly onPrev: () => void;
  readonly onNext: () => void;
  readonly loading?: boolean;
}

export function LogsPagination({
  page,
  pageCount,
  totalRows,
  pageSize,
  hasMore,
  partial = false,
  loadingNext = false,
  onPrev,
  onNext,
  loading = false,
}: LogsPaginationProps) {
  const { exact } = useNumbers();
  if (totalRows === 0 && !loading && !loadingNext) return null;

  const from = exact(page * pageSize + 1);
  const to = exact(Math.min((page + 1) * pageSize, totalRows));
  const more = hasMore || (partial && totalRows > 0);
  const pending = !loading && loadingNext;
  // A button at its end stays focusable, or focus would drop off the page.
  const end = (atEnd: boolean) =>
    atEnd
      ? { 'aria-disabled': true, className: 'control-disabled' }
      : undefined;
  const atStart = loading || page <= 0;
  const atEnd = loading || (page >= pageCount - 1 && !hasMore);

  return (
    <nav
      aria-label="Log pagination"
      aria-busy={loading || pending}
      data-toast-clear=""
      className="flex min-h-12 shrink-0 items-center justify-between gap-x-4 py-2"
    >
      <div
        aria-live="polite"
        className="min-w-0 text-body-sm text-text-muted tabular-nums"
      >
        {loading ? (
          <Skeleton className="h-3 w-28 sm:w-36" />
        ) : (
          <span>
            <span className="max-sm:sr-only">Showing </span>
            {`${from} to ${to} of ${exact(totalRows)}${more ? '+' : ''}`}
          </span>
        )}
      </div>
      <div className="flex shrink-0 items-center gap-2">
        <Button
          onClick={atStart ? undefined : onPrev}
          {...end(atStart)}
          aria-label="Previous page"
          iconLeft={<ChevronLeft />}
        >
          <span className="max-sm:sr-only">Previous</span>
        </Button>
        <Button
          onClick={atEnd || pending ? undefined : onNext}
          {...(pending ? { 'aria-disabled': true } : end(atEnd))}
          aria-busy={pending}
          aria-label={pending ? 'Loading next page' : 'Next page'}
          // In the arrow's place, so that no button moves.
          iconRight={
            pending ? <Spinner className="size-4" /> : <ChevronRight />
          }
        >
          <span className="max-sm:sr-only">Next</span>
        </Button>
      </div>
    </nav>
  );
}
