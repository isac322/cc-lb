import { useState } from 'react';
import type { HistoryData } from '../../lib/hooks/useLimitHistory';
import { Button, cx, Notice } from '../ui/primitives';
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
  if (
    limits.length === 0 &&
    !credits &&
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
  return (
    <div className={cx('flex min-w-0 grow flex-col', className)}>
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
          <LimitRowsSkeleton />
        ) : failed || failureShown ? null : (
          <p className="text-body-sm text-text-muted">No limit reading yet.</p>
        )}
        <div className="mt-auto min-w-0">
          {history.isPending ? (
            <div role="status" aria-label={`Loading ${ariaLabel}`}>
              <QuotaChartSkeleton {...size} />
            </div>
          ) : failed ? (
            failureShown ? null : (
              <Notice
                tone="danger"
                title="Could not load usage"
                action={<Button onClick={history.refetch}>Retry</Button>}
              />
            )
          ) : (
            <QuotaChart
              series={history.series}
              range={history}
              isolated={isolated}
              ariaLabel={ariaLabel}
              {...size}
            />
          )}
        </div>
      </div>
    </div>
  );
}
