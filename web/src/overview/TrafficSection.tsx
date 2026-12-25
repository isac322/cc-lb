import {
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { PageSection } from '../components/kit/PageSection';
import { useElementWidth } from '../components/kit/useElementWidth';
import { HelpIcon } from '../components/ui/HelpIcon';
import { LoadFailure } from '../components/ui/LoadFailure';
import { PermissionState } from '../components/ui/PermissionState';
import { cx, SECTION_LINK_CLASS, Skeleton } from '../components/ui/primitives';
import { StackedBar } from '../components/ui/StackedBar';
import { isPermissionDenied, type SummaryTotals } from '../lib/api';
import { cacheHitRatio, sumTokens } from '../lib/format';
import { useShownRange } from '../lib/hooks/useShownRange';
import type { LogStatusFilter } from '../lib/logRows';
import { type Numbers, percent, useNumbers } from '../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
  sumPricingCounts,
} from '../lib/pricingCompleteness';
import type { ProviderFamily } from '../lib/providers';
import { useSummary } from '../lib/queries';
import type { TimePreset } from '../lib/timePresets';
import { ExactFigure } from './ExactFigure';
import { LogsLink } from './LogsLink';
import { type TrafficPoint, trafficPoints } from './trafficModel';
import { RANGE_WORDS, stepFor } from './useOverviewRange';

/** Below `lg` a help icon's 44px target grows away from the link beside it. */
const HELP_BESIDE_LINK =
  'inline-flex max-lg:[&>button]:after:-right-[20px] max-lg:[&>button]:after:left-0';

const TREND_HEIGHT = 32;
/** The part of it that a share takes, 0 to 100 %. */
const SHARE_HEIGHT = 11;
const CACHE_COLOR = 'var(--color-series-cache-read)';

/** Straight line through the steps; a step without a figure breaks it. */
function trendPath(
  points: readonly TrafficPoint[],
  value: (point: TrafficPoint) => number | null,
  x: (at: number) => number,
  max: number,
  bottom = TREND_HEIGHT,
  height = TREND_HEIGHT,
): string {
  let path = '';
  let open = false;
  points.forEach((point, index) => {
    const y = value(point);
    if (y === null) {
      open = false;
      return;
    }
    const at = `${Math.round(x(point.at) * 10) / 10} ${
      Math.round((bottom - 1 - (y / max) * (height - 2)) * 10) / 10
    }`;
    const next = points[index + 1];
    const alone = !open && (!next || value(next) === null);
    path += `${open ? 'L' : 'M'}${at}${alone ? 'h1.5' : ''}`;
    open = true;
  });
  return path;
}

interface Metric {
  id: string;
  label: string;
  figure: string;
  exact?: string | undefined;
  help?: string;
  /** The requests behind the figure, where Logs can list just those. */
  logs?: { status?: LogStatusFilter };
  sub?: ReactNode;
  value: (point: TrafficPoint) => number | null;
  format: (value: number, point: TrafficPoint) => string;
  /** Beside the figure, in small print. */
  aside?: string | undefined;
  /** The trend's colour; neutral without one. */
  color?: string | undefined;
  /** A share drawn dashed above the trend, in a band of its own. */
  share?: {
    label: string;
    color: string;
    value: (point: TrafficPoint) => number | null;
  };
  bad?: boolean;
}

function Trend({
  metric,
  points,
  start,
  end,
  cursor,
}: {
  metric: Metric;
  points: readonly TrafficPoint[];
  start: number;
  end: number;
  cursor: TrafficPoint | null;
}) {
  const [ref, width] = useElementWidth<HTMLDivElement>();
  const { value } = metric;
  const highest = useMemo(
    () => points.reduce((top, point) => Math.max(top, value(point) ?? 0), 0),
    [points, value],
  );
  const max = highest > 0 ? highest : 1;
  const share = metric.share;
  const span = Math.max(1, end - start);
  const x = (at: number) => ((at - start) / span) * Math.max(0, width - 1.5);
  return (
    <div ref={ref} className="mt-3" style={{ height: TREND_HEIGHT }}>
      <svg
        aria-hidden="true"
        width={width}
        height={TREND_HEIGHT}
        className="block overflow-visible"
      >
        <path
          d={`M0 ${TREND_HEIGHT - 0.5}H${width}`}
          className="stroke-border"
          shapeRendering="crispEdges"
        />
        <path
          d={trendPath(
            points,
            value,
            x,
            max,
            TREND_HEIGHT,
            share ? TREND_HEIGHT - SHARE_HEIGHT : TREND_HEIGHT,
          )}
          fill="none"
          style={{ stroke: metric.color ?? 'var(--color-text-muted)' }}
          strokeWidth={1.25}
          strokeLinejoin="round"
          strokeLinecap="round"
        />
        {share ? (
          <path
            d={trendPath(
              points,
              share.value,
              x,
              100,
              SHARE_HEIGHT,
              SHARE_HEIGHT,
            )}
            fill="none"
            style={{ stroke: share.color }}
            strokeWidth={1.25}
            strokeDasharray="3 2"
            strokeLinejoin="round"
          />
        ) : null}
        {cursor ? (
          <line
            x1={x(cursor.at)}
            x2={x(cursor.at)}
            y1={0}
            y2={TREND_HEIGHT}
            className="stroke-accent"
          />
        ) : null}
      </svg>
    </div>
  );
}

/** The step under the cursor, in place of the line under the figure. */
function Readout({
  metric: { value, format, share },
  point,
}: {
  metric: Metric;
  point: TrafficPoint;
}) {
  const figure = value(point);
  const shareAt = share ? share.value(point) : null;
  return (
    <span className="font-medium text-text">
      {figure === null ? 'No figure' : format(figure, point)}
      {shareAt === null ? null : `, ${percent(shareAt)} ${share?.label}`}
    </span>
  );
}

function useCursor(
  points: readonly TrafficPoint[],
  start: number,
  end: number,
) {
  const [at, setAt] = useState<number | null>(null);
  const area = useRef<HTMLDivElement>(null);
  const nearest = (unix: number) =>
    points.reduce<TrafficPoint | null>(
      (best, point) =>
        !best || Math.abs(point.at - unix) < Math.abs(best.at - unix)
          ? point
          : best,
      null,
    );
  const active = at === null ? null : nearest(at);
  useEffect(() => {
    if (at === null) return;
    // Touch has no leave event: a tap elsewhere puts the cursor away.
    const away = (event: globalThis.PointerEvent) => {
      if (!area.current?.contains(event.target as Node)) setAt(null);
    };
    document.addEventListener('pointerdown', away);
    return () => document.removeEventListener('pointerdown', away);
  }, [at]);
  const move = (event: PointerEvent<HTMLElement>) => {
    const cell = (event.target as Element).closest<HTMLElement>('[data-trend]');
    if (!cell) return setAt(null);
    const box = cell.getBoundingClientRect();
    if (box.width === 0) return;
    const ratio = Math.min(
      1,
      Math.max(0, (event.clientX - box.left) / box.width),
    );
    setAt(start + ratio * (end - start));
  };
  const pointer = {
    onPointerMove: move,
    onPointerDown: move,
    onPointerLeave: (event: PointerEvent<HTMLElement>) => {
      if (event.pointerType === 'mouse') setAt(null);
    },
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const index = active ? points.indexOf(active) : points.length - 1;
    const page = Math.max(1, Math.round(points.length / 12));
    const next: Record<string, number> = {
      ArrowLeft: index - 1,
      ArrowDown: index - 1,
      ArrowRight: index + 1,
      ArrowUp: index + 1,
      PageDown: index - page,
      PageUp: index + page,
      Home: 0,
      End: points.length - 1,
    };
    if (event.key === 'Escape' && active) {
      event.preventDefault();
      event.stopPropagation();
      setAt(null);
      return;
    }
    const target = next[event.key];
    if (target === undefined) return;
    event.preventDefault();
    setAt(points[Math.min(points.length - 1, Math.max(0, target))]?.at ?? null);
  };
  return { active, area, pointer, onKeyDown, setAt };
}

/** Requests per minute, or per hour when that is easier to read. */
function rateWords(
  requests: number,
  secs: number,
  { compact, decimal }: Pick<Numbers, 'compact' | 'decimal'>,
): string {
  const perMinute = requests / Math.max(1, secs / 60);
  const [rate, unit] =
    perMinute >= 1 ? [perMinute, 'minute'] : [perMinute * 60, 'hour'];
  const text =
    rate >= 10
      ? compact(Math.round(rate))
      : rate >= 0.1
        ? decimal(rate, 1)
        : '<0.1';
  return `${text} per ${unit}`;
}

const TOKEN_KINDS = [
  ['cache_read_input_tokens', 'Cache read', 'var(--color-series-cache-read)'],
  [
    'cache_creation_input_tokens',
    'Cache write',
    'var(--color-series-cache-create-5m)',
  ],
  ['input_tokens', 'Uncached input', 'var(--color-series-input)'],
  ['output_tokens', 'Output', 'var(--color-series-output)'],
] as const;

/** The tokens of the range by kind, under the bar they add up to. */
function TokenKinds({ totals }: { totals: SummaryTotals }) {
  const numbers = useNumbers();
  return (
    <div className="mt-5">
      <StackedBar
        size="sm"
        segments={TOKEN_KINDS.map(([key, , color]) => ({
          value: totals[key],
          color,
        }))}
      />
      <dl className="mt-2 flex flex-wrap gap-x-8 gap-y-1 text-body tabular-nums">
        {TOKEN_KINDS.map(([key, label, color]) => (
          <div key={key} className="flex items-center gap-2">
            <span
              aria-hidden="true"
              className="size-2 shrink-0 rounded-xs forced-color-adjust-none"
              style={{ backgroundColor: color }}
            />
            <dt className="text-text-muted">{label}</dt>
            <dd className="text-text">
              <ExactFigure
                text={numbers.compact(totals[key])}
                exact={numbers.exact(totals[key])}
              />
            </dd>
          </div>
        ))}
      </dl>
    </div>
  );
}

function summarySums(totals: SummaryTotals) {
  return {
    tokens: sumTokens(totals),
    input:
      totals.input_tokens +
      totals.cache_creation_input_tokens +
      totals.cache_read_input_tokens,
    cacheHit: cacheHitRatio(totals),
    pricing:
      totals.pricing_completeness ??
      sumPricingCounts([totals]).pricing_completeness,
  };
}

/** How a provider served requests in the range. */
export function TrafficSection({
  range: chosenRange,
  provider,
}: {
  range: TimePreset;
  /** Every provider without one. */
  provider?: ProviderFamily | undefined;
}) {
  const providers = useMemo(
    () => (provider ? [provider] : undefined),
    [provider],
  );
  const numbers = useNumbers();
  const [frameRef, pixelWidth, scale] = useElementWidth<HTMLDivElement>();
  const frameWidth = pixelWidth / scale;
  const summary = useSummary(chosenRange, providers ? { providers } : {});
  const range = useShownRange(chosenRange, summary.isPlaceholderData);
  const { data } = summary;
  const totals = data?.totals;
  const stepSecs = stepFor(range) === 'hour' ? 3_600 : 60;
  const points = useMemo(
    () => (data ? trafficPoints(data, stepSecs) : []),
    [data, stepSecs],
  );
  const start = points[0]?.at ?? 0;
  const end = points.at(-1)?.at ?? 1;
  const cursor = useCursor(points, start, end);
  const worst = useMemo(
    () =>
      points.reduce<TrafficPoint | null>(
        (top, point) =>
          (point.errorPct ?? 0) > (top?.errorPct ?? 0) ? point : top,
        null,
      ),
    [points],
  );

  if (isPermissionDenied(summary.error)) {
    return (
      <PageSection title="Traffic">
        <PermissionState headingLevel={3} />
      </PageSection>
    );
  }

  const none = totals?.request_count === 0;
  const sums = totals ? summarySums(totals) : null;
  const step = stepSecs === 3_600 ? 'hour' : 'minute';
  const errorWords = (value: number, { requests }: TrafficPoint) =>
    `${numbers.decimal(value, 1)}%, ${numbers.compact(Math.round((value * requests) / 100))} of ${numbers.compact(requests)} ${requests === 1 ? 'request' : 'requests'}`;
  const metrics: Metric[] = [
    {
      id: 'requests',
      logs: {},
      label: 'Requests',
      figure: numbers.compact(totals?.request_count),
      exact: numbers.exact(totals?.request_count),
      sub:
        totals && data
          ? rateWords(
              totals.request_count,
              data.window_end_unix_secs - data.window_start_unix_secs,
              numbers,
            )
          : null,
      value: (point) => point.requests,
      format: (value) =>
        `${numbers.compact(value)} ${value === 1 ? 'request' : 'requests'}`,
    },
    {
      id: 'tokens',
      label: 'Tokens',
      figure: numbers.compact(sums?.tokens),
      exact: numbers.exact(sums?.tokens),
      sub: sums ? (
        sums.cacheHit == null ? (
          'No input tokens'
        ) : (
          <span className="flex items-center gap-1.5">
            <span
              aria-hidden="true"
              className="w-4 border-t-[1.5px] border-dashed"
              style={{ borderColor: CACHE_COLOR }}
            />
            {`${numbers.share(sums.cacheHit)} cache hit`}
          </span>
        )
      ) : null,
      value: (point) => point.tokens,
      format: (value) => numbers.compact(value),
      share: {
        label: 'cache hit',
        color: CACHE_COLOR,
        value: (point) => point.cacheHitPct,
      },
    },
    {
      id: 'cost',
      label: 'Cost at list price',
      figure:
        !totals || isIndeterminatePricing(sums?.pricing)
          ? '—'
          : numbers.cost(totals.virtual_cost_micros),
      sub: totals
        ? (pricingQualifier({
            ...totals,
            pricing_completeness: sums?.pricing,
          }) ?? null)
        : null,
      value: (point) => point.costMicros,
      format: (value) => numbers.cost(value),
    },
    {
      id: 'time',
      label: 'Average total time',
      figure: numbers.latency(totals?.avg_latency_ms),
      sub: !totals?.avg_upstream_ttfb_ms
        ? null
        : `First response after ${numbers.latency(totals.avg_upstream_ttfb_ms)}`,
      value: (point) => point.avgMs,
      format: (value) => numbers.latency(value),
    },
    {
      id: 'errors',
      label: 'Errors',
      logs: { status: 'errors' },
      help: `Without ${provider ? '401, 403, 404 and requests cc-lb refused' : '401, 403 and 404'}; Logs counts those too.`,
      figure: !totals
        ? '—'
        : `${numbers.decimal((totals.error_count / totals.request_count) * 100, 1)}%`,
      aside: totals && `${numbers.compact(totals.error_count)} failed`,
      sub:
        worst?.errorPct == null
          ? null
          : `Peak ${errorWords(worst.errorPct, worst)}`,
      value: (point) => point.errorPct,
      format: errorWords,
      color: totals?.error_count ? 'var(--color-danger)' : undefined,
    },
  ];
  const layout =
    frameWidth === 0 || frameWidth >= 860
      ? 'one-row'
      : frameWidth >= 520
        ? 'three-two'
        : frameWidth >= 240
          ? 'pairs'
          : 'stack';
  const spoken = (point: TrafficPoint) =>
    `${numbers.momentLabel(point.at)}: ${metrics
      .map(({ label, value, format }) => {
        const figure = value(point);
        return `${label} ${figure === null ? 'no figure' : format(figure, point)}`;
      })
      .join(', ')}`;

  return (
    <PageSection
      title="Traffic"
      subtitle={
        cursor.active
          ? `${numbers.momentLabel(cursor.active.at)}, one ${step}`
          : RANGE_WORDS[range].replace('last', 'Last')
      }
      action={
        <LogsLink target={{ provider, range }} className={SECTION_LINK_CLASS}>
          Open in Logs
        </LogsLink>
      }
    >
      <div ref={frameRef} />
      {none ? (
        <p className="text-body text-text-muted">
          {`No requests in the ${RANGE_WORDS[range]}.`}
        </p>
      ) : summary.isError && !data ? (
        <LoadFailure
          what="traffic"
          error={summary.error}
          onRetry={() => void summary.refetch()}
        />
      ) : (
        <div ref={cursor.area} {...cursor.pointer} className="relative">
          <ul
            className={cx(
              'grid gap-y-8',
              layout === 'one-row'
                ? 'grid-cols-5'
                : layout === 'three-two'
                  ? 'grid-cols-6'
                  : layout === 'pairs'
                    ? 'grid-cols-2'
                    : 'grid-cols-1',
            )}
          >
            {metrics.map((metric, index) => {
              const last = index === metrics.length - 1;
              const startsRow =
                index === 0 ||
                layout === 'stack' ||
                (layout === 'three-two' && index === 3) ||
                (layout === 'pairs' && index % 2 === 0);
              const endsRow =
                last ||
                layout === 'stack' ||
                (layout === 'three-two' && index === 2) ||
                (layout === 'pairs' && index % 2 === 1);
              const metricLabel = (
                <span className="inline-flex min-h-6 min-w-0 items-center text-body text-text-muted">
                  {metric.label}
                </span>
              );
              return (
                <li
                  key={metric.id}
                  data-testid={`overview-traffic-${metric.id}`}
                  className={cx(
                    'flex min-w-0 flex-col',
                    !startsRow && 'border-l border-subtle pl-5',
                    !endsRow && 'pr-5',
                    layout === 'pairs' && last && 'col-span-2',
                    layout === 'three-two' &&
                      (index < 3 ? 'col-span-2' : 'col-span-3'),
                  )}
                >
                  {/* The link covers the name and the figure under it. */}
                  <div className="relative">
                    <div className="flex items-center gap-1.5">
                      {metric.logs ? (
                        <LogsLink
                          target={{ provider, range, ...metric.logs }}
                          plain={metricLabel}
                          label={`${metric.label}, open in Logs`}
                          className="inline-flex min-h-6 min-w-0 items-center rounded-sm text-body text-text-muted after:absolute after:inset-0 hover:text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                        >
                          {metric.label}
                        </LogsLink>
                      ) : (
                        metricLabel
                      )}
                      {metric.help ? (
                        <span className={cx('relative z-1', HELP_BESIDE_LINK)}>
                          <HelpIcon
                            label={`Help: ${metric.label}`}
                            text={metric.help}
                          />
                        </span>
                      ) : null}
                    </div>
                    {data ? (
                      <p className="mt-1 text-figure text-text tabular-nums [overflow-wrap:anywhere]">
                        <ExactFigure
                          text={metric.figure}
                          exact={metric.exact ?? metric.figure}
                          // Above the link that covers the tile.
                          className="relative z-1"
                        />
                        {metric.aside ? (
                          <span className="ml-2 text-caption font-normal tracking-normal text-text-faint">
                            {metric.aside}
                          </span>
                        ) : null}
                      </p>
                    ) : null}
                  </div>
                  {data ? (
                    <>
                      <div className="mt-0.5 min-h-4 text-caption text-text-faint tabular-nums">
                        {cursor.active ? (
                          <Readout metric={metric} point={cursor.active} />
                        ) : (
                          metric.sub
                        )}
                      </div>
                      <div data-trend className="mt-auto touch-pan-y">
                        <Trend
                          metric={metric}
                          points={points}
                          start={start}
                          end={end}
                          cursor={cursor.active}
                        />
                      </div>
                    </>
                  ) : (
                    <div role="status" aria-label={`Loading ${metric.label}`}>
                      <Skeleton className="mt-1 h-7 w-24 max-w-full" />
                      <Skeleton className="mt-1 h-4 w-28 max-w-full" />
                      <Skeleton className="mt-3 h-8" />
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
          {data ? (
            <div
              role="slider"
              tabIndex={0}
              aria-label="Traffic time cursor"
              aria-valuemin={start}
              aria-valuemax={end}
              aria-valuenow={cursor.active?.at ?? end}
              aria-valuetext={
                cursor.active
                  ? spoken(cursor.active)
                  : `${numbers.momentLabel(start)} to ${numbers.momentLabel(end)}`
              }
              onKeyDown={cursor.onKeyDown}
              // It says at once where it stands: at the newest step.
              onFocus={() => cursor.setAt(points.at(-1)?.at ?? null)}
              onBlur={() => cursor.setAt(null)}
              className="pointer-events-none absolute -inset-2 rounded-sm focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            />
          ) : null}
        </div>
      )}
      {none || (!totals && summary.isError) ? null : totals ? (
        <TokenKinds totals={totals} />
      ) : (
        <div className="mt-5" aria-hidden="true">
          <Skeleton className="h-1.5 w-full" />
          <Skeleton className="mt-2 h-5 w-96 max-w-full" />
        </div>
      )}
    </PageSection>
  );
}
