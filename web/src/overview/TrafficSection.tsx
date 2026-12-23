import { ChevronDown } from 'lucide-react';
import {
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from 'react';
import { PageSection } from '../components/kit/PageSection';
import { useElementWidth } from '../components/kit/useElementWidth';
import { HelpIcon } from '../components/ui/HelpIcon';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  Notice,
  SECTION_LINK_CLASS,
  Skeleton,
} from '../components/ui/primitives';
import {
  type EventsHistogramRange,
  isPermissionDenied,
  type SummaryTotals,
} from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import { cacheHitRatio, sumTokens } from '../lib/format';
import type { LogStatusFilter } from '../lib/logRows';
import { percent, useNumbers } from '../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
  sumPricingCounts,
} from '../lib/pricingCompleteness';
import type { ProviderFamily } from '../lib/providers';
import { useEventsHistogram, useSummary, useUsage } from '../lib/queries';
import type { TimePreset } from '../lib/timePresets';
import { LogsLink } from './LogsLink';
import {
  COST_HELP,
  histogramSpan,
  sumTraffic,
  type TrafficPoint,
  type TrafficTotals,
  trafficPoints,
} from './trafficModel';
import { RANGE_WORDS, stepFor } from './useOverviewRange';

/** Below `lg` a help icon's 44px target grows away from the link beside it. */
const HELP_BESIDE_LINK =
  'inline-flex max-lg:[&>button]:after:-right-[20px] max-lg:[&>button]:after:left-0';

const TREND_HEIGHT = 32;
const CACHE_COLOR = 'var(--color-series-cache-read)';

/** Straight line through the steps; a step without a figure breaks it. */
function trendPath(
  points: readonly TrafficPoint[],
  value: (point: TrafficPoint) => number | null,
  x: (at: number) => number,
  max: number,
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
      Math.round((TREND_HEIGHT - 1 - (y / max) * (TREND_HEIGHT - 2)) * 10) / 10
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
  status?: LogStatusFilter;
  sub: ReactNode;
  value: (point: TrafficPoint) => number | null;
  format: (value: number, point: TrafficPoint) => string;
  /** The trend's colour; neutral without one. */
  color?: string | undefined;
  /** A share drawn dashed over the trend on its own 0 to 100 % scale. */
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
  const { value, format } = metric;
  const peak = useMemo(
    () =>
      points.reduce<TrafficPoint | null>(
        (top, point) =>
          (value(point) ?? 0) > (top ? (value(top) ?? 0) : 0) ? point : top,
        null,
      ),
    [points, value],
  );
  const highest = peak ? (value(peak) ?? 0) : 0;
  const max = highest > 0 ? highest : 1;
  const share = metric.share;
  const shareAt = cursor && share ? share.value(cursor) : null;
  const span = Math.max(1, end - start);
  const x = (at: number) => ((at - start) / span) * Math.max(0, width - 1.5);
  const at = cursor ? value(cursor) : null;
  return (
    <>
      <p className="mt-3 text-caption text-text-faint tabular-nums">
        {cursor ? (
          <span className="font-medium text-text">
            {at === null || !cursor ? 'No figure' : format(at, cursor)}
            {shareAt === null ? null : `, ${percent(shareAt)} ${share?.label}`}
          </span>
        ) : peak ? (
          `Trend, peak ${format(highest, peak)}`
        ) : (
          'Trend'
        )}
      </p>
      <div ref={ref} className="mt-1" style={{ height: TREND_HEIGHT }}>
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
            d={trendPath(points, value, x, max)}
            fill="none"
            style={{ stroke: metric.color ?? 'var(--color-text-muted)' }}
            strokeWidth={1.25}
            strokeLinejoin="round"
            strokeLinecap="round"
          />
          {share ? (
            <path
              d={trendPath(points, share.value, x, 100)}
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
    </>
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
  compact: (value: number) => string,
): string {
  const perMinute = requests / Math.max(1, secs / 60);
  const [rate, unit] =
    perMinute >= 1 ? [perMinute, 'minute'] : [perMinute * 60, 'hour'];
  const text =
    rate >= 10
      ? compact(Math.round(rate))
      : rate >= 0.1
        ? String(Number(rate.toFixed(1)))
        : '<0.1';
  return `${text} per ${unit}`;
}

function costText(
  totals: TrafficTotals,
  cost: (micros: number) => string,
): string {
  return totals.requests === 0 ||
    isIndeterminatePricing(totals.pricing_completeness)
    ? '—'
    : cost(totals.costMicros);
}

/** The headline figures unrounded, with the tokens split by kind. */
function ExactFigures({
  range,
  provider,
  errors,
}: {
  /** The headline count; usage figures count failures differently. */
  errors: number;
  range: TimePreset;
  /** Every provider without one. */
  provider?: ProviderFamily | undefined;
}) {
  const numbers = useNumbers();
  const usage = useUsage(
    range,
    stepFor(range),
    'provider',
    undefined,
    'totals',
    provider ? { providers: [provider] } : {},
  );
  if (usage.isPending) return <Skeleton className="h-28" />;
  if (!usage.data) {
    return (
      <p role="alert" className="py-3 text-body text-danger-text">
        Exact figures could not be loaded.
      </p>
    );
  }
  const totals = sumTraffic(
    provider
      ? (usage.data.series.find(({ key }) => key === provider)?.buckets ?? [])
      : usage.data.series.flatMap(({ buckets }) => buckets),
  );
  const figures: { label: string; value: string; note?: string }[] = [
    { label: 'Requests', value: numbers.exact(totals.requests) },
    {
      label: 'Errors',
      value:
        totals.requests === 0
          ? '0'
          : `${numbers.exact(errors)} (${((errors / totals.requests) * 100).toFixed(1)}%)`,
    },
    { label: 'Average time', value: numbers.latency(totals.avgMs) },
    { label: 'First response', value: numbers.latency(totals.firstMs) },
    {
      label: 'Cache hit',
      value: totals.cacheHit == null ? '—' : numbers.share(totals.cacheHit),
    },
    { label: 'Uncached input', value: numbers.exact(totals.input_tokens) },
    {
      label: 'Written to cache',
      value: numbers.exact(totals.cache_creation_input_tokens),
    },
    {
      label: 'Read from cache',
      value: numbers.exact(totals.cache_read_input_tokens),
    },
    { label: 'Output tokens', value: numbers.exact(totals.output_tokens) },
    {
      label: 'API-equivalent cost',
      value: costText(totals, numbers.cost),
      note: pricingQualifier(totals) ?? '',
    },
  ];
  return (
    <dl className="grid grid-cols-1 gap-x-8 text-body tabular-nums @md:grid-cols-2 @4xl:grid-cols-5 @4xl:gap-y-4">
      {figures.map(({ label, value, note }) => (
        <div
          key={label}
          className="flex items-baseline justify-between gap-4 border-b border-row py-2 @4xl:block @4xl:border-0 @4xl:py-0"
        >
          <dt className="text-text-muted">{label}</dt>
          <dd className="text-right text-text @4xl:text-left">
            {value}
            {note ? (
              <span className="block text-caption text-text-faint">{note}</span>
            ) : null}
          </dd>
        </div>
      ))}
    </dl>
  );
}

function useStatusCount(
  statusClass: '4xx' | '5xx',
  span: EventsHistogramRange | null,
  providers: readonly ProviderFamily[] | undefined,
): number | null {
  const filters = useMemo(() => ({ status_class: statusClass }), [statusClass]);
  const { data } = useEventsHistogram(filters, span, {
    poll: false,
    providers,
  });
  return data
    ? data.buckets.reduce((sum, bucket) => sum + bucket.total_count, 0)
    : null;
}

const SUB_LINK =
  'inline-flex items-center rounded-sm max-lg:min-h-11 max-lg:min-w-11 hover:text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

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
  range,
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
  const [open, setOpen] = useState(false);
  const tableId = useId();
  const [frameRef, pixelWidth, scale] = useElementWidth<HTMLDivElement>();
  const frameWidth = pixelWidth / scale;
  const summary = useSummary(range, providers ? { providers } : {});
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
  const span = useMemo(() => histogramSpan(data, range), [data, range]);
  const mayOpenLogs = useOrdinaryPermission()('request_events:list');
  const clientErrors = useStatusCount('4xx', span, providers);
  const serverErrors = useStatusCount('5xx', span, providers);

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
  const metrics: Metric[] = [
    {
      id: 'requests',
      label: 'Requests',
      figure: numbers.compact(totals?.request_count),
      exact: numbers.exact(totals?.request_count),
      sub:
        totals && data
          ? rateWords(
              totals.request_count,
              data.window_end_unix_secs - data.window_start_unix_secs,
              numbers.compact,
            )
          : null,
      value: (point) => point.requests,
      format: (value) =>
        `${numbers.compact(value)} ${cursor.active ? (value === 1 ? 'request' : 'requests') : `per ${step}`}`,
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
          <span className="inline-flex items-center gap-1.5">
            <span
              aria-hidden="true"
              className="w-4 border-t-[1.5px] border-dashed"
              style={{ borderColor: CACHE_COLOR }}
            />
            {`${numbers.share(sums.cacheHit)} cache hit`}
          </span>
        )
      ) : null,
      help: 'Cache hit is the share of input tokens the provider read from its prompt cache.',
      value: (point) => point.tokens,
      format: (value) =>
        `${numbers.compact(value)}${cursor.active ? '' : ` per ${step}`}`,
      share: {
        label: 'cache hit',
        color: CACHE_COLOR,
        value: (point) => point.cacheHitPct,
      },
    },
    {
      id: 'cost',
      label: 'API-equivalent cost',
      figure:
        !totals || isIndeterminatePricing(sums?.pricing)
          ? '—'
          : numbers.cost(totals.virtual_cost_micros),
      help: COST_HELP,
      sub: totals
        ? (pricingQualifier({
            ...totals,
            pricing_completeness: sums?.pricing,
          }) ?? 'At list prices')
        : null,
      value: (point) => point.costMicros,
      format: (value) =>
        `${numbers.cost(value)}${cursor.active ? '' : ` per ${step}`}`,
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
      status: 'errors',
      help: `Failed leaves out 401, 403 and 404 responses${
        provider
          ? ', and requests cc-lb refused before it chose an upstream, for example over a cap'
          : ''
      }. The 4xx and 5xx counts come from Logs, which lists those too, so they can add up to more.`,
      figure: !totals
        ? '—'
        : `${((totals.error_count / totals.request_count) * 100).toFixed(1)}%`,
      sub: !totals ? null : (
        <>
          {`${numbers.compact(totals.error_count)} failed`}
          {mayOpenLogs && clientErrors != null && serverErrors != null ? (
            <span className="flex flex-wrap items-center gap-x-1 max-lg:gap-x-4">
              <span className="max-lg:sr-only">In Logs:</span>
              <LogsLink
                target={{ provider, range, status: '4xx' }}
                label={`${numbers.compact(clientErrors)} 4xx responses, open in Logs`}
                className={SUB_LINK}
              >
                {`${numbers.compact(clientErrors)} 4xx`}
              </LogsLink>
              <LogsLink
                target={{ provider, range, status: '5xx' }}
                label={`${numbers.compact(serverErrors)} 5xx responses, open in Logs`}
                className={SUB_LINK}
              >
                {`${numbers.compact(serverErrors)} 5xx`}
              </LogsLink>
            </span>
          ) : null}
        </>
      ),
      value: (point) => point.errorPct,
      format: (value, { requests }) =>
        `${value.toFixed(1)}% of ${numbers.compact(requests)} ${requests === 1 ? 'request' : 'requests'}`,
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
      subtitle={RANGE_WORDS[range].replace('last', 'Last')}
      action={
        <LogsLink target={{ provider, range }} className={SECTION_LINK_CLASS}>
          Open logs
        </LogsLink>
      }
    >
      <div ref={frameRef} />
      {none ? (
        <p className="text-body text-text-muted">
          {`No requests in the ${RANGE_WORDS[range]}.`}
        </p>
      ) : summary.isError && !data ? (
        <Notice
          tone="danger"
          title="Traffic could not be loaded"
          action={<Button onClick={() => void summary.refetch()}>Retry</Button>}
        />
      ) : (
        <div ref={cursor.area} {...cursor.pointer}>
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
                      <LogsLink
                        target={{
                          provider,
                          range,
                          status: metric.status,
                        }}
                        plain={
                          <span className="min-w-0 text-body text-text-muted">
                            {metric.label}
                          </span>
                        }
                        label={`${metric.label}, open in Logs`}
                        className="min-w-0 rounded-sm text-body text-text-muted after:absolute after:inset-0 hover:text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                      >
                        {metric.label}
                      </LogsLink>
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
                      <p
                        className="mt-1 text-figure text-text tabular-nums"
                        title={
                          metric.exact === metric.figure
                            ? undefined
                            : metric.exact
                        }
                      >
                        {metric.figure}
                      </p>
                    ) : null}
                  </div>
                  {data ? (
                    <>
                      <div className="mt-0.5 min-h-8 text-caption text-text-faint tabular-nums">
                        {metric.sub}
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
                      <Skeleton className="mt-2 h-7 w-24 max-w-full" />
                      <Skeleton className="mt-2 h-4 w-28 max-w-full" />
                      <Skeleton className="mt-8 h-8" />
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
              onBlur={() => cursor.setAt(null)}
              className="mt-2 flex min-h-11 items-center lg:min-h-6 justify-between gap-4 rounded-sm text-caption text-text-faint tabular-nums focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            >
              <span>
                {cursor.active ? (
                  <span className="font-medium text-text">
                    {`${numbers.momentLabel(cursor.active.at)}, one ${step}`}
                  </span>
                ) : (
                  `Trends run from ${numbers.momentLabel(start)} to now, one point per ${step}`
                )}
              </span>
            </div>
          ) : null}
        </div>
      )}
      {none || !data ? null : (
        <div>
          <Button
            variant="ghost"
            className="-ml-[13px]"
            aria-expanded={open}
            aria-controls={open ? tableId : undefined}
            onClick={() => setOpen(!open)}
            iconRight={
              <ChevronDown
                aria-hidden="true"
                strokeWidth={1.75}
                className={cx(
                  'transition-transform motion-reduce:transition-none',
                  open && 'rotate-180',
                )}
              />
            }
          >
            Exact figures and tokens
          </Button>
          {open ? (
            <div id={tableId} className="@container mt-2">
              <ExactFigures
                range={range}
                provider={provider}
                errors={data.totals.error_count}
              />
            </div>
          ) : null}
        </div>
      )}
    </PageSection>
  );
}
