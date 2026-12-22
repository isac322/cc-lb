import { Link } from '@tanstack/react-router';
import { ChevronDown } from 'lucide-react';
import { type ReactNode, useId, useMemo } from 'react';
import type { PoolHistory } from '../../lib/hooks/useLimitHistory';
import { percent } from '../../lib/numbers';
import { PROVIDER_LABELS, type ProviderFamily } from '../../lib/providers';
import { ProviderLogo } from '../ui/ProviderLogo';
import { Button, cx, Skeleton } from '../ui/primitives';
import {
  type CreditHistoryStrip,
  HistoryStrips,
  HistoryStripsSkeleton,
} from './HistoryStrips';
import { linePath } from './historyGeometry';
import { LimitNameText } from './LimitNameText';
import { useElementWidth } from './useElementWidth';

const TREND_HEIGHT = 34;

function PoolTrend({ pool }: { pool: PoolHistory }) {
  const [ref, width] = useElementWidth<HTMLDivElement>();
  const { start, end } = pool;
  const points = pool.series.find(
    (series) => series.window === pool.limiting?.window,
  )?.points;
  const path = useMemo(() => {
    if (!points || width === 0) return '';
    const span = Math.max(1, end - start);
    return linePath(
      points.map(({ at, usedPct }) => ({ at, value: usedPct })),
      (at) => ((Math.min(end, Math.max(start, at)) - start) / span) * width,
      (value) =>
        1 + (TREND_HEIGHT - 2) * (1 - Math.min(100, Math.max(0, value)) / 100),
    );
  }, [points, start, end, width]);
  return (
    <div ref={ref} className="mt-1.5" style={{ height: TREND_HEIGHT }}>
      <svg
        aria-hidden="true"
        width={width}
        height={TREND_HEIGHT}
        className="block"
      >
        <path
          d={`M0 .5H${width}M0 ${TREND_HEIGHT - 0.5}H${width}`}
          className="stroke-border"
          shapeRendering="crispEdges"
        />
        <path
          d={path}
          fill="none"
          className="stroke-text-muted"
          strokeWidth={1.5}
          strokeLinejoin="round"
          strokeLinecap="round"
        />
      </svg>
    </div>
  );
}

function PoolSummary({ pool }: { pool: PoolHistory }) {
  const { limiting } = pool;
  const used = limiting?.usedPct ?? null;
  return (
    <>
      <div className="flex items-center gap-2 text-body font-medium">
        <span aria-hidden="true" className="inline-flex text-text-muted">
          <ProviderLogo provider={pool.provider} size={14} />
        </span>
        {/* The link covers the whole cell. */}
        <Link
          to="/providers/$provider"
          params={{ provider: pool.provider }}
          className="min-w-0 flex-1 rounded-sm text-text no-underline after:absolute after:inset-0 hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        >
          {`${PROVIDER_LABELS[pool.provider]} pool`}
        </Link>
        {pool.isPending ? (
          <Skeleton className="h-4 w-8" />
        ) : used === null ? null : (
          <span className="text-text tabular-nums">
            {percent(used)}
            <span className="sr-only"> used</span>
          </span>
        )}
      </div>
      <PoolTrend pool={pool} />
      <p className="mt-1.5 text-caption text-text-faint">
        {pool.isPending ? (
          'Loading'
        ) : pool.isError ? (
          'Usage could not be loaded'
        ) : limiting ? (
          <LimitNameText name={limiting.name} />
        ) : pool.current.length > 0 ? (
          'No reading'
        ) : (
          'No subscription limit'
        )}
      </p>
    </>
  );
}

/**
 * How full each provider's pool is now, with the trend of its limiting
 * window on one 0 to 100 % scale. "Pool history" opens every window.
 */
export function PoolStrip({
  pools,
  rangeLabel,
  expanded,
  onExpandedChange,
  credits,
  help,
  onRetry,
  renderCurrent,
  className,
}: {
  pools: readonly PoolHistory[];
  /** Completes "Trends show 0 to 100% used, …", e.g. "last 24 hours". */
  rangeLabel: string;
  expanded: boolean;
  /** Omit where the history is always open (a provider page). */
  onExpandedChange?: (expanded: boolean) => void;
  credits?: Partial<Record<ProviderFamily, CreditHistoryStrip>>;
  /** Weighting and coverage help, e.g. a `HelpIcon`. */
  help?: ReactNode;
  onRetry?: () => void;
  /** The pool's current figures, above its history. */
  renderCurrent?: (pool: PoolHistory) => ReactNode;
  className?: string;
}) {
  const historyId = useId();
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLElement>();
  if (pools.length === 0) return null;
  const width = frameWidth / scale;
  const perRow =
    width === 0 || width >= pools.length * 200
      ? pools.length
      : width >= 300
        ? 2
        : 1;
  const failed = pools.some((pool) => pool.isError);
  return (
    <section
      ref={frameRef}
      aria-label="Pool usage"
      className={cx('min-w-0', className)}
    >
      <ul
        className="grid gap-y-5"
        style={{ gridTemplateColumns: `repeat(${perRow}, minmax(0, 1fr))` }}
      >
        {pools.map((pool, index) => {
          const column = index % perRow;
          return (
            <li
              key={pool.provider}
              data-provider={pool.provider}
              className={cx(
                'relative min-w-0',
                column > 0 && 'border-l border-subtle pl-5',
                column < perRow - 1 && 'pr-5',
              )}
            >
              <PoolSummary pool={pool} />
            </li>
          );
        })}
      </ul>
      <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className="inline-flex items-center gap-1 text-caption text-text-faint">
          {`Trends show 0 to 100% used, ${rangeLabel}`}
          {help}
        </span>
        <span className="ml-auto inline-flex items-center gap-1">
          {failed && onRetry ? (
            <Button variant="ghost" onClick={onRetry}>
              Retry
            </Button>
          ) : null}
          {onExpandedChange ? (
            <Button
              variant="ghost"
              className="-mr-3 max-w-none! whitespace-nowrap!"
              aria-expanded={expanded}
              aria-controls={expanded ? historyId : undefined}
              onClick={() => onExpandedChange(!expanded)}
              iconRight={
                <ChevronDown
                  aria-hidden="true"
                  strokeWidth={1.75}
                  className={cx(
                    'transition-transform motion-reduce:transition-none',
                    expanded && 'rotate-180',
                  )}
                />
              }
            >
              Pool history
            </Button>
          ) : null}
        </span>
      </div>
      {expanded ? (
        <div id={historyId} className="mt-4 flex flex-col gap-8">
          {pools.map((pool) => {
            const name = `${PROVIDER_LABELS[pool.provider]} pool`;
            return (
              <div key={pool.provider}>
                {pools.length > 1 ? (
                  <h3 className="mb-3 flex items-center gap-2 text-body font-medium text-text">
                    <span
                      aria-hidden="true"
                      className="inline-flex text-text-muted"
                    >
                      <ProviderLogo provider={pool.provider} size={14} />
                    </span>
                    {name}
                  </h3>
                ) : null}
                {renderCurrent?.(pool)}
                {pool.isPending ? (
                  <HistoryStripsSkeleton
                    count={Math.max(1, pool.series.length)}
                  />
                ) : pool.isError && pool.series.length === 0 ? (
                  <p className="text-body text-danger-text">
                    {`${name} history could not be loaded.`}
                  </p>
                ) : (
                  <HistoryStrips
                    ariaLabel={`${name} history`}
                    series={pool.series}
                    range={pool}
                    credits={credits?.[pool.provider]}
                  />
                )}
              </div>
            );
          })}
        </div>
      ) : null}
    </section>
  );
}
