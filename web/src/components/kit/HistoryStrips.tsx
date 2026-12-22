import {
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import type { HistorySeries } from '../../lib/hooks/useLimitHistory';
import {
  type LimitName,
  type ReadingSource,
  sourceWords,
} from '../../lib/limitNames';
import { useLocale, useTimezone } from '../../lib/locale';
import { percent } from '../../lib/numbers';
import { HelpIcon } from '../ui/HelpIcon';
import { cx, Skeleton } from '../ui/primitives';
import {
  hasGap,
  linePath,
  niceCeiling,
  type PlotPoint,
  pointAt,
  timeTicks,
} from './historyGeometry';
import { LimitNameText } from './LimitNameText';
import { useElementWidth } from './useElementWidth';

export interface CreditHistoryStrip {
  /** E.g. "Credit balance". */
  label: string;
  /** `text` keeps the exact decimal the server sent. */
  points: readonly { at: number; value: number | null; text: string | null }[];
  note?: ReactNode;
}

/**
 * Holds a help icon that follows a pressable label: below `lg` its 44px target
 * grows away from the label instead of over it.
 */
export const HELP_BESIDE_LINK =
  'inline-flex max-lg:[&>button]:after:-right-[20px] max-lg:[&>button]:after:left-0';

interface Strip {
  id: string;
  /** The full name, for sentences and accessible names. */
  label: string;
  name: LimitName;
  points: readonly PlotPoint[];
  resets: readonly number[];
  max: number;
  maxLabel: string;
  minLabel: string;
  /** Values hold until the next reading instead of moving towards it. */
  hold?: boolean;
  note?: ReactNode;
  /** The reading in force at a moment; null inside a gap. */
  read: (at: number) => Reading | null;
  latest: Reading | null;
}

interface Reading {
  text: string;
  at: number;
}

const LABEL_WIDTH = 136;
const AXIS_WIDTH = 40;
const STRIP_HEIGHT = 64;
const SOLO_HEIGHT = 168;
const RESET_TICK = 5;
/** Room for the 1.5 px stroke at 0 and 100 %. */
const INSET = 1;
const COMPACT = new Intl.NumberFormat('en-US', {
  notation: 'compact',
  maximumFractionDigits: 1,
});

export function formatReading(percent: number): string {
  return `${Number(percent.toFixed(1))}%`;
}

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

function readings<T extends PlotPoint>(
  points: readonly T[],
  text: (point: T) => string,
): Pick<Strip, 'read' | 'latest'> {
  const reading = (point: T | null | undefined): Reading | null =>
    point?.value == null ? null : { text: text(point), at: point.at };
  return {
    read: (at) => reading(pointAt(points, at)),
    latest: reading(points.filter((point) => point.value !== null).at(-1)),
  };
}

function limitStrip(series: HistorySeries): Strip {
  const points = series.points.map(({ at, usedPct }) => ({
    at,
    value: usedPct,
  }));
  return {
    id: series.window,
    label: series.name.full,
    name: series.name,
    points,
    resets: series.resets,
    max: 100,
    maxLabel: '100%',
    minLabel: '0%',
    note: series.note,
    ...readings(points, (point) => formatReading(point.value ?? 0)),
    // At rest it states the live reading, like every other place on the page.
    ...(series.now
      ? {
          latest: { text: percent(series.now.usedPct), at: series.now.at },
        }
      : {}),
  };
}

function creditStrip(credits: CreditHistoryStrip): Strip {
  const max = niceCeiling(
    credits.points.reduce((top, point) => Math.max(top, point.value ?? 0), 0),
  );
  return {
    id: 'credits',
    label: credits.label,
    name: { full: credits.label, short: credits.label },
    points: credits.points,
    resets: [],
    max,
    hold: true,
    maxLabel: COMPACT.format(max),
    minLabel: '0',
    note: credits.note,
    ...readings(
      credits.points,
      (point) => point.text ?? COMPACT.format(point.value ?? 0),
    ),
  };
}

function StripPlot({
  strip,
  start,
  end,
  width,
  height,
  cursor,
}: {
  strip: Strip;
  start: number;
  end: number;
  width: number;
  height: number;
  cursor: number | null;
}) {
  const span = Math.max(1, end - start);
  const x = (at: number) =>
    (Math.min(end, Math.max(start, at)) - start) * (width / span);
  const path = useMemo(() => {
    const plot = height - INSET * 2;
    return linePath(
      strip.points,
      (at) =>
        (Math.min(end, Math.max(start, at)) - start) *
        (width / Math.max(1, end - start)),
      (value) =>
        INSET +
        plot * (1 - Math.min(strip.max, Math.max(0, value)) / strip.max),
      strip.hold,
    );
  }, [strip, start, end, width, height]);
  const reading = cursor === null ? null : pointAt(strip.points, cursor);
  const cursorY =
    reading?.value == null
      ? null
      : INSET +
        (height - INSET * 2) *
          (1 - Math.min(strip.max, Math.max(0, reading.value)) / strip.max);
  return (
    <svg
      aria-hidden="true"
      width={width}
      height={height + RESET_TICK}
      className="block overflow-visible"
    >
      <path
        d={`M0 .5H${width}M0 ${height - 0.5}H${width}`}
        className="stroke-border"
        shapeRendering="crispEdges"
      />
      <path
        d={strip.resets
          .filter((at) => at >= start && at <= end)
          .map((at) => `M${Math.round(x(at)) + 0.5} ${height}v${RESET_TICK}`)
          .join('')}
        className="stroke-text-faint"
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
      {cursor !== null ? (
        <line
          x1={x(cursor)}
          x2={x(cursor)}
          y1={0}
          y2={height + RESET_TICK}
          className="stroke-accent"
        />
      ) : null}
      {/* The dot marks the reading itself, which may be older than the cursor. */}
      {reading && cursorY !== null ? (
        <circle
          cx={x(reading.at)}
          cy={cursorY}
          r={3.5}
          className="fill-accent stroke-bg"
          strokeWidth={1.5}
        />
      ) : null}
    </svg>
  );
}

/** "Latest readings from the usage API", or limit by limit when they differ. */
function sourceSentence(series: readonly HistorySeries[]): string | null {
  const known = series.flatMap(({ name, source }) =>
    source ? [{ name: name.full, source }] : [],
  );
  const [first] = known;
  if (!first) return null;
  const bySource = new Map<ReadingSource, string[]>();
  for (const { name, source } of known) {
    bySource.set(source, [...(bySource.get(source) ?? []), name]);
  }
  if (bySource.size === 1 && known.length === series.length) {
    return `Latest readings ${sourceWords(first.source)}`;
  }
  return [...bySource]
    .map(([source, names]) => `${names.join('; ')} ${sourceWords(source)}`)
    .join('. ');
}

/**
 * One thin line per limit on aligned 0 to 100 % strips with a common time
 * axis. Blank stretches have no reading; ticks under a strip are known
 * resets. Pointer, touch and the axis slider move one cursor that reads the
 * exact value of every strip. A strip's name shows it alone.
 */
export function HistoryStrips({
  series,
  range,
  credits,
  ariaLabel = 'Usage history',
  emptyText = 'No readings in this time range.',
  className,
}: {
  series: readonly HistorySeries[];
  /** Plot bounds in unix seconds. */
  range: { start: number; end: number };
  credits?: CreditHistoryStrip | null;
  /** Names the chart and its cursor, e.g. "Anthropic pool history". */
  ariaLabel?: string;
  emptyText?: ReactNode;
  className?: string;
}) {
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLDivElement>();
  const [cursor, setCursor] = useState<number | null>(null);
  const [solo, setSolo] = useState<string | null>(null);
  const figureRef = useRef<HTMLElement>(null);
  const dragging = useRef(false);
  const formats = useTimeFormats();
  const { start, end } = range;

  const strips = useMemo(
    () => [
      ...series.map(limitStrip),
      ...(credits ? [creditStrip(credits)] : []),
    ],
    [series, credits],
  );
  const soloStrip = strips.find((strip) => strip.id === solo);
  const shown = soloStrip ? [soloStrip] : strips;
  const wide = frameWidth / scale >= 560;
  const axisWidth = AXIS_WIDTH * scale;
  const plotLeft = (wide ? LABEL_WIDTH : 0) + axisWidth;
  const plotWidth = Math.max(0, frameWidth - plotLeft);
  const height = soloStrip ? SOLO_HEIGHT : STRIP_HEIGHT;
  const span = Math.max(1, end - start);
  // A reload can move the range under a resting cursor.
  const at = cursor === null ? null : Math.min(end, Math.max(start, cursor));

  // Touch has no leave event: a tap outside the chart puts the cursor away.
  const hasCursor = cursor !== null;
  useEffect(() => {
    if (!hasCursor) return;
    const onPointerDown = (event: globalThis.PointerEvent) => {
      const figure = figureRef.current;
      if (figure && !figure.contains(event.target as Node)) setCursor(null);
    };
    document.addEventListener('pointerdown', onPointerDown);
    return () => document.removeEventListener('pointerdown', onPointerDown);
  }, [hasCursor]);

  const { ticks, step } = useMemo(
    () =>
      timeTicks(
        start,
        end,
        Math.max(2, Math.floor(plotWidth / (72 * scale))),
        formats.timeZone,
      ),
    [start, end, plotWidth, scale, formats],
  );

  if (!strips.some((strip) => strip.points.some((p) => p.value !== null))) {
    return (
      <p className={cx('py-6 text-body text-text-muted', className)}>
        {emptyText}
      </p>
    );
  }

  const snap = (unix: number) =>
    Math.min(end, Math.max(start, Math.round(unix / 60) * 60));
  const moveTo = (event: PointerEvent<HTMLElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    if (box.width === 0) return;
    setCursor(snap(start + ((event.clientX - box.left) / box.width) * span));
  };
  const pointer = {
    onPointerDown: (event: PointerEvent<HTMLElement>) => {
      dragging.current = true;
      event.currentTarget.setPointerCapture(event.pointerId);
      moveTo(event);
    },
    onPointerMove: (event: PointerEvent<HTMLElement>) => {
      if (event.pointerType === 'mouse' || dragging.current) moveTo(event);
    },
    onPointerUp: () => {
      dragging.current = false;
    },
    onPointerCancel: () => {
      dragging.current = false;
    },
    // A touch reading stays until the next tap; a mouse reading follows it.
    onPointerLeave: (event: PointerEvent<HTMLElement>) => {
      if (event.pointerType === 'mouse' && !dragging.current) setCursor(null);
    },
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

  const spoken =
    at === null
      ? `${formats.full(start)} to ${formats.full(end)}`
      : `${formats.full(at)}: ${shown
          .map(
            (strip) => `${strip.label} ${strip.read(at)?.text ?? 'no reading'}`,
          )
          .join(', ')}`;
  const gaps = shown.some((strip) => hasGap(strip.points, end, span / 100));
  const resets = shown.some((strip) =>
    strip.resets.some((reset) => reset >= start && reset <= end),
  );
  const sources = sourceSentence(
    series.filter(({ window }) => !soloStrip || window === soloStrip.id),
  );
  const atX = at === null ? 0 : ((at - start) / span) * plotWidth;

  return (
    <figure
      ref={figureRef}
      aria-label={ariaLabel}
      className={cx('m-0 min-w-0', className)}
    >
      <div ref={frameRef} />
      {frameWidth === 0 ? null : (
        <>
          <div className={cx('flex flex-col', wide ? 'gap-4' : 'gap-5')}>
            {shown.map((strip) => {
              const reading = at === null ? strip.latest : strip.read(at);
              const age = reading ? (at ?? end) - reading.at : 0;
              const isolated = soloStrip !== undefined;
              return (
                <div
                  key={strip.id}
                  className={wide ? 'flex' : undefined}
                  data-window={strip.id}
                >
                  <div
                    className={
                      wide
                        ? 'flex shrink-0 flex-col items-start pr-3'
                        : 'mb-1.5 flex flex-wrap items-baseline justify-between gap-x-3'
                    }
                    style={wide ? { width: LABEL_WIDTH } : undefined}
                  >
                    <span className="flex items-center gap-1">
                      {strips.length > 1 ? (
                        <button
                          type="button"
                          aria-pressed={isolated}
                          aria-label={`Show only ${strip.label}`}
                          title={
                            isolated
                              ? 'Show all limits'
                              : 'Show only this limit'
                          }
                          className="touch-target rounded-sm text-left text-body-sm text-text-muted hover:text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-6"
                          onClick={() => setSolo(isolated ? null : strip.id)}
                        >
                          <LimitNameText name={strip.name} />
                        </button>
                      ) : (
                        <span className="text-body-sm text-text-muted">
                          <LimitNameText name={strip.name} />
                        </span>
                      )}
                      {strip.note != null ? (
                        <span className={HELP_BESIDE_LINK}>
                          <HelpIcon
                            label={`About ${strip.label}`}
                            text={strip.note}
                          />
                        </span>
                      ) : null}
                    </span>
                    <span
                      className={cx(
                        'text-body font-medium tabular-nums',
                        reading ? 'text-text' : 'text-text-faint',
                      )}
                    >
                      {reading?.text ?? 'No reading'}
                    </span>
                    {wide &&
                    reading &&
                    age >= (at === null ? span / 50 : 60) ? (
                      <span className="text-caption text-text-faint tabular-nums">
                        {`${at === null ? 'read' : 'since'} ${
                          age < 43_200
                            ? formats.clock(reading.at)
                            : formats.full(reading.at)
                        }`}
                      </span>
                    ) : null}
                  </div>
                  <div className="flex min-w-0">
                    <div
                      aria-hidden="true"
                      className="flex shrink-0 flex-col justify-between pr-2 text-right text-caption leading-none text-text-faint tabular-nums"
                      style={{ width: axisWidth, height }}
                    >
                      <span>{strip.maxLabel}</span>
                      <span>{strip.minLabel}</span>
                    </div>
                    <div
                      {...pointer}
                      className="cursor-crosshair touch-pan-y select-none"
                    >
                      <StripPlot
                        strip={strip}
                        start={start}
                        end={end}
                        width={plotWidth}
                        height={height}
                        cursor={at}
                      />
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
          <div
            {...pointer}
            role="slider"
            tabIndex={0}
            aria-label={`${ariaLabel}, time cursor`}
            aria-valuemin={start}
            aria-valuemax={end}
            aria-valuenow={at ?? end}
            aria-valuetext={spoken}
            onKeyDown={onKeyDown}
            onFocus={(event) => {
              if (at === null && event.currentTarget.matches(':focus-visible'))
                setCursor(end);
            }}
            onBlur={() => setCursor(null)}
            className="relative mt-1 h-11 touch-pan-y cursor-ew-resize select-none rounded-sm text-caption text-text-faint tabular-nums focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:h-6"
            style={{ marginLeft: plotLeft, width: plotWidth }}
          >
            {ticks.map((tick) => {
              const left = ((tick - start) / span) * plotWidth;
              if (at !== null && Math.abs(left - atX) < 96 * scale) return null;
              return (
                <span
                  key={tick}
                  aria-hidden="true"
                  className={cx(
                    'absolute top-1 whitespace-nowrap',
                    left < 24 * scale
                      ? undefined
                      : left > plotWidth - 24 * scale
                        ? '-translate-x-full'
                        : '-translate-x-1/2',
                  )}
                  style={{ left }}
                >
                  {step >= 86_400 ? formats.day(tick) : formats.clock(tick)}
                </span>
              );
            })}
            {at !== null ? (
              <span
                aria-hidden="true"
                className="absolute top-0 whitespace-nowrap rounded-sm bg-accent px-1.5 py-1 font-medium text-accent-ink"
                style={{
                  left: atX,
                  transform: `translateX(${-(atX / Math.max(1, plotWidth)) * 100}%)`,
                }}
              >
                {span > 86_400 ? formats.full(at) : formats.clock(at)}
              </span>
            ) : null}
          </div>
          {gaps || resets || soloStrip || sources ? (
            <figcaption
              className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-caption text-text-faint"
              style={{ marginLeft: wide ? plotLeft : 0 }}
            >
              {resets ? (
                <span className="inline-flex items-center gap-1.5">
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-px bg-text-faint"
                  />
                  Limit reset, a new window starts
                </span>
              ) : null}
              {sources ? <span>{sources}</span> : null}
              {gaps ? <span>Blank where there was no reading</span> : null}
              {soloStrip ? (
                <button
                  type="button"
                  className="min-h-11 rounded-sm font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-6"
                  onClick={() => setSolo(null)}
                >
                  {`Show all ${strips.length}`}
                </button>
              ) : null}
            </figcaption>
          ) : null}
        </>
      )}
    </figure>
  );
}

/** Keeps the height of `count` strips while their readings load. */
export function HistoryStripsSkeleton({ count = 2 }: { count?: number }) {
  return (
    <div aria-hidden="true" className="flex flex-col gap-4">
      {Array.from({ length: count }, (_, index) => (
        <Skeleton key={index} className="h-[69px]" />
      ))}
      <div className="h-6" />
    </div>
  );
}
