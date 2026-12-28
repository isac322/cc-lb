import { useState } from 'react';
import type { HistoryData } from '../../lib/hooks/useLimitHistory';
import { LoadFailure } from '../ui/LoadFailure';
import { cx } from '../ui/primitives';
import { type LimitRowData, LimitRows, LimitRowsSkeleton } from './LimitRows';
import { QuotaChart, QuotaChartSkeleton } from './QuotaChart';

/**
 * How full every limit of one pool or upstream is, and how it got there: the
 * rows of limits are the legend of one chart that holds all of them.
 */
export function QuotaPanel({
  limits,
  credits,
  history,
  ariaLabel,
  height,
  rows,
  legend,
  failureShown = false,
  className,
}: {
  limits: readonly LimitRowData[];
  credits?: { balance: string; note?: string | null } | null | undefined;
  history: HistoryData;
  /** Names the chart, e.g. "Anthropic pool history". */
  ariaLabel: string;
  height?: number;
  /**
   * How many rows there can be. The panel then has the height of all of them
   * from the start, whichever the answers bring.
   */
  rows?: number;
  /** Whether this panel names the pace mark. */
  legend?: boolean;
  /** The section above already says that readings could not be loaded. */
  failureShown?: boolean;
  className?: string;
}) {
  const [isolated, setIsolated] = useState<string | null>(null);
  const size = height === undefined ? {} : { height };
  const failed = history.isError && history.series.length === 0;
  // One sentence for both: without a limit there is no line to miss either.
  const unread = limits.length === 0 && !credits;
  if (
    rows === undefined &&
    unread &&
    history.series.length === 0 &&
    !history.isPending &&
    !failed &&
    !failureShown
  )
    return (
      <p className={cx('text-body-sm text-text-muted', className)}>
        No limit reading yet.
      </p>
    );
  const panel = (
    <div
      className={cx(
        'flex min-w-0 grow flex-col',
        rows === undefined ? className : '[grid-area:1/1]',
      )}
    >
      <div className="flex min-w-0 grow flex-col gap-4">
        {limits.length > 0 || credits ? (
          <LimitRows
            limits={limits}
            credits={credits}
            legend={legend}
            isolated={isolated}
            onIsolate={setIsolated}
          />
        ) : history.isPending ? (
          <LimitRowsSkeleton count={rows} />
        ) : failed || failureShown || rows !== undefined ? null : (
          <p className="text-body-sm text-text-muted">No limit reading yet.</p>
        )}
        <div className="mt-auto min-w-0">
          {history.isPending ? (
            <div role="status" aria-label={`Loading ${ariaLabel}`}>
              <QuotaChartSkeleton {...size} />
            </div>
          ) : failed ? (
            failureShown ? null : (
              <LoadFailure
                what="usage"
                error={history.error}
                onRetry={history.refetch}
              />
            )
          ) : (
            <QuotaChart
              series={history.series}
              range={history}
              isolated={isolated}
              ariaLabel={ariaLabel}
              emptyText={
                rows !== undefined && unread
                  ? 'No limit reading yet.'
                  : undefined
              }
              {...size}
            />
          )}
        </div>
      </div>
    </div>
  );
  // A failure is one line; nothing of the size of a chart is to come.
  if (rows === undefined || failed) return panel;
  return (
    <div className={cx('grid min-w-0 grow', className)}>
      <div
        aria-hidden="true"
        className="invisible flex min-w-0 flex-col gap-4 [grid-area:1/1]"
      >
        <LimitRowsSkeleton count={rows} />
        <QuotaChartSkeleton {...size} />
      </div>
      {panel}
    </div>
  );
}
