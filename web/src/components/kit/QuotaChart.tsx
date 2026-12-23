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
import { windowLabel } from '../../lib/api';
import {
  SERIES_FILL_OPACITY,
  WINDOW_DURATION_SECS,
  windowColor,
} from '../../lib/colors';
import type { HistorySeries } from '../../lib/hooks/useLimitHistory';
import { useLocale, useTimezone } from '../../lib/locale';
import { formatQuotaPercent } from '../../lib/quotaSeverity';
import { useMediaQuery } from '../layout/useMediaQuery';
import { cx, Skeleton } from '../ui/primitives';
import {
  areaPath,
  hasGap,
  linePath,
  niceCeiling,
  type PlotPoint,
  pointAt,
  timeTicks,
} from './historyGeometry';
import { PHONE_QUERY, useElementWidth } from './useElementWidth';

export interface CreditHistory {
  /** E.g. "Credits". */
  label: string;
  /** `text` keeps the exact decimal the server sent. */
  points: readonly { at: number; value: number | null; text: string | null }[];
}

interface PlotLine {
  id: string;
  label: string;
  /** The complete name, for titles and accessible names. */
  name: string;
  color: string;
  points: readonly PlotPoint[];
  width: number;
  /** Shades the area below the line. */
  filled: boolean;
  /** Values hold until the next reading instead of moving towards it. */
  hold?: boolean;
  format: (point: PlotPoint) => string;
}

const AXIS_WIDTH = 40;
const TIME_AXIS = 24;
/** Room for the stroke at 0 and 100 %. */
const INSET = 1;
const TOOLTIP_WIDTH = 184;
const HEIGHT = 200;
const PHONE_HEIGHT = 150;
const DAY = 86_400;
const COMPACT = new Intl.NumberFormat('en-US', {
  notation: 'compact',
  maximumFractionDigits: 1,
});

function useTimeFormats() {
  const { effective: locale } = useLocale();
  const { effective: timeZone } = useTimezone();
  return useMemo(() => {
    const format = (options: Intl.DateTimeFormatOptions) => {
      const formatter = new Intl.DateTimeFormat(locale, {
        ...options,
        timeZone,
      });
      return (unix: number) => formatter.format(unix * 1000);
    };
    return {
      timeZone,
      clock: format({ hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }),
      day: format({ weekday: 'short', day: 'numeric' }),
      full: format({
        weekday: 'short',
        day: 'numeric',
        month: 'short',
        hour: '2-digit',
        minute: '2-digit',
        hourCycle: 'h23',
      }),
    };
  }, [locale, timeZone]);
}

/** Lines over one time axis and one scale, with one cursor for all of them. */
function TimePlot({
  lines: listed,
  range: { start, end },
  max,
  marks,
  isolated = null,
  ariaLabel,
  emptyText,
  height: wantedHeight,
  className,
  children,
}: {
  /** In reading order. */
  lines: readonly PlotLine[];
  range: { start: number; end: number };
  max: number;
  /** Labelled values of the scale, from 0 to `max`. */
  marks: readonly { value: number; label: string }[];
  /** The one line that stands out; the others fade behind it. */
  isolated?: string | null;
  ariaLabel: string;
  emptyText: ReactNode;
  height?: number | undefined;
  className?: string | undefined;
  children?: ReactNode;
}) {
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLDivElement>();
  const phone = useMediaQuery(PHONE_QUERY);
  const [cursor, setCursor] = useState<number | null>(null);
  const plotRef = useRef<HTMLDivElement>(null);
  const dragging = useRef(false);
  const gradientId = useId().replace(/[^a-zA-Z0-9_-]/g, '');
  const formats = useTimeFormats();

  // Thin lines at the back; among equals the first in reading order on top.
  const lines = useMemo(
    () => [...listed].reverse().sort((a, b) => a.width - b.width),
    [listed],
  );
  const height = wantedHeight ?? (phone ? PHONE_HEIGHT : HEIGHT);
  const axisWidth = AXIS_WIDTH * scale;
  const width = Math.max(0, frameWidth - axisWidth);
  const span = Math.max(1, end - start);
  // A reload can move the range under a resting cursor.
  const at = cursor === null ? null : Math.min(end, Math.max(start, cursor));
  const y = (value: number) =>
    INSET +
    (height - INSET * 2) * (1 - Math.min(max, Math.max(0, value)) / max);

  const shapes = useMemo(
    () =>
      lines.map((line) => {
        const stroke = linePath(
          line.points,
          (unix) =>
            (Math.min(end, Math.max(start, unix)) - start) * (width / span),
          (value) =>
            INSET +
            (height - INSET * 2) *
              (1 - Math.min(max, Math.max(0, value)) / max),
          line.hold,
        );
        return { stroke, area: line.filled ? areaPath(stroke, height) : '' };
      }),
    [lines, start, end, span, width, height, max],
  );
  const { ticks, step } = useMemo(
    () =>
      timeTicks(
        start,
        end,
        // Over days, labels are days: never hours between them.
        Math.min(
          Math.max(2, Math.floor(width / (76 * scale))),
          span > 2 * DAY ? Math.ceil(span / DAY) : Number.POSITIVE_INFINITY,
        ),
        formats.timeZone,
      ),
    [start, end, span, width, scale, formats],
  );

  // Touch has no leave event: a tap outside the chart puts the cursor away.
  const hasCursor = cursor !== null;
  useEffect(() => {
    if (!hasCursor) return;
    const onPointerDown = (event: globalThis.PointerEvent) => {
      if (!plotRef.current?.contains(event.target as Node)) setCursor(null);
    };
    document.addEventListener('pointerdown', onPointerDown);
    return () => document.removeEventListener('pointerdown', onPointerDown);
  }, [hasCursor]);

  const empty = !lines.some((line) =>
    line.points.some((point) => point.value !== null),
  );
  const snap = (unix: number) =>
    Math.min(end, Math.max(start, Math.round(unix / 60) * 60));
  const moveTo = (event: PointerEvent<HTMLElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    if (box.width === 0) return;
    setCursor(snap(start + ((event.clientX - box.left) / box.width) * span));
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const from = at ?? end;
    const stride = event.shiftKey
      ? 60
      : Math.max(60, Math.round(span / 200 / 60) * 60);
    const page = Math.max(60, Math.round(span / 12 / 60) * 60);
    const next: Record<string, number> = {
      ArrowLeft: from - stride,
      ArrowDown: from - stride,
      ArrowRight: from + stride,
      ArrowUp: from + stride,
      PageDown: from - page,
      PageUp: from + page,
      Home: start,
      End: end,
    };
    if (event.key === 'Escape' && at !== null) {
      event.preventDefault();
      event.stopPropagation();
      setCursor(null);
      return;
    }
    const target = next[event.key];
    if (target === undefined) return;
    event.preventDefault();
    setCursor(snap(target));
  };

  const readings = useMemo(
    () =>
      at === null
        ? []
        : listed.map((line) => {
            const point = pointAt(line.points, at);
            return point?.value == null
              ? { line, point: null, text: 'No reading' }
              : {
                  line,
                  point: { at: point.at, value: point.value },
                  text: line.format(point),
                };
          }),
    [listed, at],
  );
  const cursorX = at === null ? 0 : ((at - start) / span) * width;
  const tooltipWidth = TOOLTIP_WIDTH * scale;
  const tooltipLeft =
    cursorX + 12 + tooltipWidth <= width
      ? cursorX + 12
      : cursorX - 12 - tooltipWidth >= 0
        ? cursorX - 12 - tooltipWidth
        : Math.max(0, (cursorX / Math.max(1, width)) * (width - tooltipWidth));

  return (
    <figure aria-label={ariaLabel} className={cx('m-0 min-w-0', className)}>
      <div
        ref={frameRef}
        className="relative"
        style={{ height: height + TIME_AXIS * scale }}
      >
        {frameWidth === 0 ? null : (
          <>
            {marks.map(({ value, label }) => (
              <span
                key={value}
                aria-hidden="true"
                className="absolute left-0 -translate-y-1/2 pr-2 text-right text-caption text-text-faint tabular-nums"
                style={{ top: y(value), width: axisWidth }}
              >
                {label}
              </span>
            ))}
            <svg
              aria-hidden="true"
              width={width}
              height={height}
              className="absolute top-0 overflow-visible"
              style={{ left: axisWidth }}
            >
              <defs>
                {lines.map((line) =>
                  line.filled ? (
                    <linearGradient
                      key={line.id}
                      id={`${gradientId}-${line.id}`}
                      x1="0"
                      y1="0"
                      x2="0"
                      y2="1"
                    >
                      <stop
                        offset="0%"
                        style={{
                          stopColor: line.color,
                          stopOpacity: `calc(${SERIES_FILL_OPACITY} * 1.4)`,
                        }}
                      />
                      <stop
                        offset="100%"
                        style={{ stopColor: line.color, stopOpacity: 0 }}
                      />
                    </linearGradient>
                  ) : null,
                )}
              </defs>
              <path
                d={marks
                  .map(
                    ({ value }) => `M0 ${Math.round(y(value)) - 0.5}H${width}`,
                  )
                  .join('')}
                className="stroke-border"
                shapeRendering="crispEdges"
              />
              {lines.map((line, index) =>
                line.filled && (isolated === null || isolated === line.id) ? (
                  <path
                    key={line.id}
                    d={shapes[index]?.area}
                    fill={`url(#${gradientId}-${line.id})`}
                  />
                ) : null,
              )}
              {lines.map((line, index) => (
                <path
                  key={line.id}
                  data-window={line.id}
                  d={shapes[index]?.stroke}
                  fill="none"
                  opacity={
                    isolated === null || isolated === line.id ? undefined : 0.18
                  }
                  style={{ stroke: line.color }}
                  strokeWidth={line.width}
                  strokeLinejoin="round"
                  strokeLinecap="round"
                />
              ))}
              {at === null ? null : (
                <>
                  <line
                    x1={cursorX}
                    x2={cursorX}
                    y1={0}
                    y2={height}
                    className="stroke-text-muted"
                    shapeRendering="crispEdges"
                  />
                  {readings.map(({ line, point }) =>
                    point === null ||
                    (isolated !== null && isolated !== line.id) ? null : (
                      <circle
                        key={line.id}
                        cx={cursorX}
                        cy={y(point.value)}
                        r={3.5}
                        className="stroke-bg"
                        style={{ fill: line.color }}
                        strokeWidth={1.5}
                      />
                    ),
                  )}
                </>
              )}
            </svg>
            {ticks.map((tick) => {
              const left = ((tick - start) / span) * width;
              return (
                <span
                  key={tick}
                  aria-hidden="true"
                  className="absolute -translate-x-1/2 whitespace-nowrap text-caption text-text-faint tabular-nums"
                  style={{
                    left:
                      axisWidth +
                      Math.min(width - 19 * scale, Math.max(0, left)),
                    top: height + 6,
                  }}
                >
                  {step >= DAY ? formats.day(tick) : formats.clock(tick)}
                </span>
              );
            })}
            {empty ? (
              <p
                className="absolute inset-0 flex items-center justify-center text-body text-text-muted"
                style={{ left: axisWidth, height }}
              >
                {emptyText}
              </p>
            ) : (
              <div
                ref={plotRef}
                role="slider"
                tabIndex={0}
                aria-label={`${ariaLabel}, time cursor`}
                aria-valuemin={start}
                aria-valuemax={end}
                aria-valuenow={at ?? end}
                aria-valuetext={
                  at === null
                    ? `${formats.full(start)} to ${formats.full(end)}`
                    : `${formats.full(at)}: ${readings
                        .map(({ line, text }) => `${line.name} ${text}`)
                        .join(', ')}`
                }
                onKeyDown={onKeyDown}
                onFocus={(event) => {
                  if (
                    at === null &&
                    event.currentTarget.matches(':focus-visible')
                  ) {
                    setCursor(end);
                  }
                }}
                onBlur={() => setCursor(null)}
                onPointerDown={(event) => {
                  dragging.current = true;
                  event.currentTarget.setPointerCapture(event.pointerId);
                  moveTo(event);
                }}
                onPointerMove={(event) => {
                  if (event.pointerType === 'mouse' || dragging.current) {
                    moveTo(event);
                  }
                }}
                onPointerUp={() => {
                  dragging.current = false;
                }}
                onPointerCancel={() => {
                  dragging.current = false;
                }}
                // A touch reading stays until the next tap; a mouse reading
                // follows the pointer.
                onPointerLeave={(event) => {
                  if (event.pointerType === 'mouse' && !dragging.current) {
                    setCursor(null);
                  }
                }}
                className="absolute top-0 touch-pan-y cursor-crosshair select-none rounded-xs focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                style={{ left: axisWidth, width, height }}
              />
            )}
            {at === null ? null : (
              <div
                aria-hidden="true"
                data-testid="quota-chart-tooltip"
                className="glass-strong pointer-events-none absolute top-1 z-10 rounded-md px-3 py-2 text-caption text-text"
                style={{ left: axisWidth + tooltipLeft, width: tooltipWidth }}
              >
                <p className="mb-1 text-text-muted tabular-nums">
                  {formats.full(at)}
                </p>
                {readings.map(({ line, point, text }) => (
                  <p
                    key={line.id}
                    className="flex items-center gap-2 py-0.5"
                    data-window={line.id}
                  >
                    <span
                      className="size-2.5 shrink-0 rounded-xs"
                      style={{ backgroundColor: line.color }}
                    />
                    <span className="min-w-0 text-text-muted">
                      {line.label}
                    </span>
                    <span
                      className={cx(
                        'ml-auto whitespace-nowrap tabular-nums',
                        point === null && 'text-text-faint',
                      )}
                    >
                      {text}
                    </span>
                  </p>
                ))}
              </div>
            )}
          </>
        )}
      </div>
      {children}
    </figure>
  );
}

const PERCENT_MARKS = [100, 75, 50, 25, 0].map((value) => ({
  value,
  label: `${value}%`,
}));

/**
 * Every window of one pool or upstream over the same time and one 0 to 100 %
 * scale, each in its own colour. Resets show as drops; a line stops where
 * readings stopped. The cursor reads all windows at one minute.
 */
export function QuotaChart({
  series,
  range,
  isolated = null,
  ariaLabel,
  emptyText = 'No readings in this time range.',
  height,
  className,
}: {
  /** In reading order. */
  series: readonly HistorySeries[];
  /** Plot bounds in unix seconds. */
  range: { start: number; end: number };
  /** A window that stands out; the others fade behind it. */
  isolated?: string | null;
  /** E.g. "Anthropic pool history". */
  ariaLabel: string;
  emptyText?: ReactNode;
  height?: number;
  className?: string;
}) {
  const { start, end } = range;
  const lines = useMemo(
    () =>
      series.map(({ window, name, points }): PlotLine => {
        // Short windows refill many times a week. Drawn thin and behind,
        // they do not hide the slow lines that decide the week.
        const short = (WINDOW_DURATION_SECS[window] ?? DAY) < DAY;
        return {
          id: window,
          label: windowLabel(window),
          name: name.full,
          color: windowColor(window),
          points: points.map(({ at, usedPct }) => ({ at, value: usedPct })),
          width: short ? 1.25 : 2,
          filled: !short,
          format: ({ value }) => formatQuotaPercent(value),
        };
      }),
    [series],
  );
  const gaps = lines.some((line) =>
    hasGap(line.points, end, Math.max(1, end - start) / 100),
  );
  return (
    <TimePlot
      lines={lines}
      range={range}
      max={100}
      marks={PERCENT_MARKS}
      isolated={lines.some((line) => line.id === isolated) ? isolated : null}
      ariaLabel={ariaLabel}
      emptyText={emptyText}
      height={height}
      className={className}
    >
      {gaps ? (
        <figcaption className="mt-1 text-caption text-text-faint">
          A line stops where there was no reading.
        </figcaption>
      ) : null}
    </TimePlot>
  );
}

/** A credit balance over time: another unit, so never on the 0 to 100 % scale. */
export function CreditChart({
  credits,
  range,
  ariaLabel = 'Credit history',
  height = 96,
  className,
}: {
  credits: CreditHistory;
  range: { start: number; end: number };
  ariaLabel?: string;
  height?: number;
  className?: string;
}) {
  const max = useMemo(
    () =>
      niceCeiling(
        credits.points.reduce(
          (top, point) => Math.max(top, point.value ?? 0),
          0,
        ),
      ),
    [credits],
  );
  const lines = useMemo((): PlotLine[] => {
    const text = new Map(
      credits.points.map((point) => [point.at, point.text] as const),
    );
    return [
      {
        id: 'credits',
        label: credits.label,
        name: credits.label,
        color: 'var(--color-text-muted)',
        points: credits.points,
        width: 1.5,
        filled: false,
        hold: true,
        format: ({ at, value }) => text.get(at) ?? COMPACT.format(value ?? 0),
      },
    ];
  }, [credits]);
  return (
    <TimePlot
      lines={lines}
      range={range}
      max={max}
      marks={[
        { value: max, label: COMPACT.format(max) },
        { value: 0, label: '0' },
      ]}
      ariaLabel={ariaLabel}
      emptyText="No balance in this time range."
      height={height}
      className={className}
    />
  );
}

/** Keeps the height of a chart while its readings load. */
export function QuotaChartSkeleton({ height }: { height?: number }) {
  const phone = useMediaQuery(PHONE_QUERY);
  return (
    <Skeleton
      style={{
        height: (height ?? (phone ? PHONE_HEIGHT : HEIGHT)) + TIME_AXIS,
      }}
    />
  );
}
