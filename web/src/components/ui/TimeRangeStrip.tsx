import { ChevronLeft, ChevronRight, Minus, Plus } from 'lucide-react';
import {
  type KeyboardEvent,
  memo,
  type PointerEvent,
  useEffect,
  useRef,
  useState,
} from 'react';
import { type Numbers, useNumbers } from '../../lib/numbers';
import { timeTicks } from '../kit/historyGeometry';
import { useElementWidth } from '../kit/useElementWidth';
import { Button, cx, IconButton } from './primitives';

export interface TimeSpan {
  /** Epoch milliseconds. */
  a: number;
  b: number;
}

/** One bar. The three failure counts exclude each other and are part of `total`. */
export interface StripBucket {
  startMs: number;
  total: number;
  /** 4xx responses. */
  client: number;
  /** 5xx responses. */
  server: number;
  /** Failed after a 2xx response had started. */
  stream: number;
}

export interface TimeRangeStripProps {
  readonly buckets: readonly StripBucket[];
  readonly bucketMs: number;
  /** Rendered domain. */
  readonly view: TimeSpan;
  /** Name the drawn time span above the bars. */
  readonly nameSpan?: boolean;
  /** Committed custom range; null while a preset is chosen. */
  readonly selection: TimeSpan | null;
  readonly loading: boolean;
  readonly failed: boolean;
  /** Says what the failure counts leave out, when they leave something out. */
  readonly coverageNote?: string | null;
  readonly onViewChange: (view: TimeSpan) => void;
  readonly onSelectionCommit: (selection: TimeSpan | null) => void;
  /** The widest view the counts can be asked for. */
  readonly maxSpanMs?: number;
  /** Frames the chosen range again; absent while it is framed. */
  readonly onFit?: () => void;
  readonly onRetry?: () => void;
}

const PLOT_H = 48;
/** Grows with the text size, or large tick labels would be cut off. */
const AXIS_H = '1.25rem';
const EDGE_PX = 8;
/** A drag shorter than this is a click, which clears the selection. */
const MIN_DRAG_PX = 4;
const MIN_VIEW_MS = 60_000;
/** Room for one tick label, and for one of its characters, at normal size. */
const TICK_ROOM_PX = 88;
const CHAR_PX = 7;
/** From this step on ticks name days. */
const DAY_TICK_SECS = 12 * 3600;
const DAY_MS = 86_400_000;
/** One failure still shows beside a tall peak. */
const MIN_BAR_PX = 2;

const ARROW_STEP: Partial<Record<string, number>> = {
  ArrowLeft: -1,
  ArrowRight: 1,
};

const SERIES = [
  {
    key: 'server',
    legend: '5xx responses',
    noun: 'with 5xx',
    fill: 'var(--color-danger)',
  },
  {
    key: 'client',
    legend: '4xx responses',
    noun: 'with 4xx',
    fill: 'var(--color-warn)',
  },
  {
    key: 'stream',
    legend: 'Failed mid-response',
    noun: 'failed mid-response',
    fill: 'color-mix(in oklab, var(--color-danger) 55%, var(--color-bg))',
  },
] as const;

type DragKind = 'new' | 'edge-a' | 'edge-b' | 'move' | 'pan';
interface Drag {
  kind: DragKind;
  startX: number;
  originMs: number;
  selection: TimeSpan;
  view: TimeSpan;
}

function bucketName(ms: number): string {
  const minutes = ms / 60_000;
  if (minutes < 60) return `${minutes}-minute bars`;
  const hours = minutes / 60;
  if (hours < 24) return `${hours}-hour bars`;
  return `${hours / 24}-day bars`;
}

function counts(bucket: StripBucket, n: Numbers): string {
  const parts = [
    `${n.exact(bucket.total)} ${bucket.total === 1 ? 'request' : 'requests'}`,
  ];
  for (const { key, noun } of SERIES) {
    if (bucket[key] > 0) parts.push(`${n.exact(bucket[key])} ${noun}`);
  }
  return parts.join(', ');
}

function sumBuckets(
  buckets: readonly StripBucket[],
  bucketMs: number,
  { a, b }: TimeSpan,
): StripBucket {
  const sum = { startMs: a, total: 0, client: 0, server: 0, stream: 0 };
  for (const bucket of buckets) {
    const middle = bucket.startMs + bucketMs / 2;
    if (middle < a || middle >= b) continue;
    sum.total += bucket.total;
    sum.client += bucket.client;
    sum.server += bucket.server;
    sum.stream += bucket.stream;
  }
  return sum;
}

const Bars = memo(function Bars({
  buckets,
  bucketMs,
  view,
  width,
  max,
  active,
}: {
  buckets: readonly StripBucket[];
  bucketMs: number;
  view: TimeSpan;
  width: number;
  max: number;
  active: TimeSpan | null;
}) {
  const scale = width / (view.b - view.a);
  const slot = bucketMs * scale;
  const barWidth = Math.max(1, slot - (slot > 6 ? 2 : slot > 3 ? 1 : 0));
  return buckets.map((bucket) => {
    if (bucket.total === 0) return null;
    const x = (bucket.startMs - view.a) * scale;
    const middle = bucket.startMs + bucketMs / 2;
    const outside = active != null && (middle < active.a || middle >= active.b);
    const height = Math.max(MIN_BAR_PX, (bucket.total / max) * PLOT_H);
    let top = PLOT_H;
    return (
      <g key={bucket.startMs} opacity={outside ? 0.4 : 1}>
        <rect
          x={x}
          y={PLOT_H - height}
          width={barWidth}
          height={height}
          fill="color-mix(in oklab, var(--color-text-faint) 55%, var(--color-bg))"
        />
        {SERIES.map(({ key, fill }) => {
          if (bucket[key] === 0) return null;
          const part = Math.max(MIN_BAR_PX, (bucket[key] / max) * PLOT_H);
          top -= part;
          return (
            <rect
              key={key}
              x={x}
              y={top}
              width={barWidth}
              height={part}
              fill={fill}
            />
          );
        })}
      </g>
    );
  });
});

/**
 * Requests over time on a linear scale, with failures by status class. Drag to
 * choose a range, drag the time axis to move, pinch or Ctrl-scroll to zoom;
 * the buttons and arrow keys do the same.
 */
export function TimeRangeStrip({
  buckets,
  bucketMs,
  view,
  nameSpan = false,
  selection,
  loading,
  failed,
  coverageNote,
  onViewChange,
  onSelectionCommit,
  maxSpanMs = Number.POSITIVE_INFINITY,
  onFit,
  onRetry,
}: TimeRangeStripProps) {
  const n = useNumbers();
  const [frameRef, width, scale] = useElementWidth<HTMLDivElement>();
  const plotRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<Drag | null>(null);
  const [draft, setDraft] = useState<TimeSpan | null>(null);
  const [cursorMs, setCursorMs] = useState<number | null>(null);
  /** Where a Shift+arrow selection started. */
  const anchorRef = useRef<number | null>(null);

  const span = Math.max(1, view.b - view.a);
  const active = draft ?? selection;
  const toX = (ms: number) => ((ms - view.a) / span) * width;
  const toMs = (x: number) => view.a + (x / Math.max(1, width)) * span;
  const nowSecs = Date.now() / 1000;
  // The bars up to now are the last there are.
  const endsNow = view.b >= nowSecs * 1000 - bucketMs / 2;
  const moment = (ms: number) => n.momentLabel(ms / 1000, nowSecs);

  const zoom = (factor: number, aroundMs = (view.a + view.b) / 2) => {
    const next = Math.max(MIN_VIEW_MS, span * factor);
    const a = aroundMs - ((aroundMs - view.a) / span) * next;
    onViewChange({ a: Math.max(0, a), b: a + next });
  };
  const pan = (share: number) =>
    onViewChange({ a: view.a + span * share, b: view.b + span * share });

  // React attaches wheel listeners as passive, so zooming needs its own.
  const onWheelRef = useRef<(event: WheelEvent) => void>(() => {});
  onWheelRef.current = (event) => {
    const sideways = Math.abs(event.deltaX) > Math.abs(event.deltaY);
    if (event.ctrlKey || event.metaKey) {
      event.preventDefault();
      const left = plotRef.current?.getBoundingClientRect().left ?? 0;
      zoom(event.deltaY < 0 ? 1 / 1.25 : 1.25, toMs(event.clientX - left));
    } else if (sideways) {
      event.preventDefault();
      pan(event.deltaX / Math.max(1, width));
    }
    // A plain vertical scroll belongs to the page.
  };
  useEffect(() => {
    const plot = plotRef.current;
    if (!plot) return;
    const onWheel = (event: WheelEvent) => onWheelRef.current(event);
    plot.addEventListener('wheel', onWheel, { passive: false });
    return () => plot.removeEventListener('wheel', onWheel);
  }, []);

  const hit = (x: number, y: number): DragKind => {
    if (y > PLOT_H) return 'pan';
    if (selection) {
      const xa = toX(selection.a);
      const xb = toX(selection.b);
      if (Math.abs(x - xa) <= EDGE_PX) return 'edge-a';
      if (Math.abs(x - xb) <= EDGE_PX) return 'edge-b';
      if (x > xa && x < xb) return 'move';
    }
    return 'new';
  };
  const pointAt = (event: PointerEvent<HTMLElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    return { x: event.clientX - rect.left, y: event.clientY - rect.top };
  };

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    const { x, y } = pointAt(event);
    event.currentTarget.setPointerCapture(event.pointerId);
    const at = toMs(x);
    dragRef.current = {
      kind: hit(x, y),
      startX: x,
      originMs: at,
      selection: selection ?? { a: at, b: at },
      view,
    };
  };
  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    const { x, y } = pointAt(event);
    const drag = dragRef.current;
    if (!drag) {
      setCursorMs(y <= PLOT_H ? toMs(x) : null);
      event.currentTarget.style.cursor = {
        'edge-a': 'ew-resize',
        'edge-b': 'ew-resize',
        move: 'grab',
        pan: 'grab',
        new: 'crosshair',
      }[hit(x, y)];
      return;
    }
    if (drag.kind === 'pan') {
      const shift = ((drag.startX - x) / Math.max(1, width)) * span;
      if (drag.view.a + shift >= 0) {
        onViewChange({ a: drag.view.a + shift, b: drag.view.b + shift });
      }
      return;
    }
    if (Math.abs(x - drag.startX) < MIN_DRAG_PX && !draft) return;
    const at = toMs(Math.min(width, Math.max(0, x)));
    const { selection: from, originMs } = drag;
    if (drag.kind === 'new') {
      setDraft({ a: Math.min(originMs, at), b: Math.max(originMs, at) });
    } else if (drag.kind === 'edge-a') {
      setDraft({ a: Math.min(at, from.b - 1000), b: from.b });
    } else if (drag.kind === 'edge-b') {
      setDraft({ a: from.a, b: Math.max(at, from.a + 1000) });
    } else {
      const shift = at - originMs;
      setDraft({ a: from.a + shift, b: from.b + shift });
    }
  };
  const endDrag = (event: PointerEvent<HTMLDivElement>, commit: boolean) => {
    const drag = dragRef.current;
    dragRef.current = null;
    setDraft(null);
    if (!drag || !commit || drag.kind === 'pan') return;
    // A tap reads its bar, as pointing at it does; the reading stays.
    if (event.pointerType !== 'mouse') {
      const { x, y } = pointAt(event);
      setCursorMs(!draft && y <= PLOT_H ? toMs(x) : null);
    }
    if (!draft) {
      // A click outside the selection clears it; inside it does nothing.
      if (drag.kind === 'new' && selection) onSelectionCommit(null);
      return;
    }
    // Letting go at the right edge means "up to the end of what I can see".
    const { x } = pointAt(event);
    onSelectionCommit({
      a: Math.round(draft.a),
      b: Math.round(
        x >= width - EDGE_PX && drag.kind !== 'edge-a' ? view.b : draft.b,
      ),
    });
  };

  const cursorIndex =
    cursorMs == null
      ? -1
      : buckets.findIndex(
          (bucket) =>
            cursorMs >= bucket.startMs && cursorMs < bucket.startMs + bucketMs,
        );
  const cursorBucket = buckets[cursorIndex];

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.target !== event.currentTarget) return;
    const last = buckets.length - 1;
    const from = cursorIndex < 0 ? last : cursorIndex;
    const step = ARROW_STEP[event.key];
    if (event.key === 'Escape') {
      if (!draft && !selection) return;
      if (draft) setDraft(null);
      else onSelectionCommit(null);
      anchorRef.current = null;
    } else if (event.key === 'Enter' && draft) {
      onSelectionCommit(draft);
      setDraft(null);
      anchorRef.current = null;
    } else if (event.key === '+' || event.key === '=') zoom(0.5);
    else if (event.key === '-') zoom(2);
    else if (event.key === 'PageUp') pan(-0.5);
    else if (event.key === 'PageDown') pan(0.5);
    else if (step || event.key === 'Home' || event.key === 'End') {
      const index = step
        ? Math.min(last, Math.max(0, from + step))
        : event.key === 'Home'
          ? 0
          : last;
      const next = buckets[index];
      if (!next) return;
      setCursorMs(next.startMs + bucketMs / 2);
      if (event.shiftKey) {
        anchorRef.current ??= buckets[from]?.startMs ?? next.startMs;
        setDraft({
          a: Math.min(anchorRef.current, next.startMs),
          b: Math.max(anchorRef.current, next.startMs) + bucketMs,
        });
      }
    } else return;
    event.preventDefault();
    event.stopPropagation();
  };

  const max = buckets.reduce((top, bucket) => Math.max(top, bucket.total), 0);
  // The figures belong to the chosen span, like the list below.
  const totals = sumBuckets(
    buckets,
    bucketMs,
    active ?? { a: Number.NEGATIVE_INFINITY, b: Number.POSITIVE_INFINITY },
  );
  // Names both days unless they are the same, and "now" for a long view that
  // runs up to it.
  const spanLabel = ({ a, b }: TimeSpan): string => {
    const [from, to] = [a, b].map((ms) => ({
      day: n.dayLabel(ms / 1000, nowSecs),
      clock: n.clockTime(ms / 1000),
    }));
    if (from.day === to.day) {
      return from.day === 'Today'
        ? `${from.clock} to ${to.clock}`
        : `${from.day}, ${from.clock} to ${to.clock}`;
    }
    return `${from.day}, ${from.clock} to ${
      b >= nowSecs * 1000 - bucketMs ? 'now' : `${to.day}, ${to.clock}`
    }`;
  };
  // Over days up to now the hour of the first day says nothing.
  const viewLabel =
    span >= 2 * 86_400_000 && view.b >= nowSecs * 1000 - bucketMs
      ? `${n.dayLabel(view.a / 1000, nowSecs)} to now`
      : spanLabel(view);
  const caption = draft
    ? `${spanLabel(draft)}, about ${counts(sumBuckets(buckets, bucketMs, draft), n)}`
    : cursorBucket
      ? `${moment(cursorBucket.startMs)}, ${counts(cursorBucket, n)}`
      : `${nameSpan ? `${viewLabel}, ` : ''}${bucketName(bucketMs)}${max > 0 ? `, highest ${n.exact(max)}` : ''}`;

  // The first tick of a day names it, the others their time.
  const room = Math.max(1, Math.floor(width / (TICK_ROOM_PX * scale)));
  const { ticks, step } = timeTicks(
    view.a / 1000,
    view.b / 1000,
    // Over days, labels are days: never hours between them.
    span > 2 * DAY_MS ? Math.min(room, Math.ceil(span / DAY_MS)) : room,
    n.context.timeZone,
  );
  // Months of weekly ticks still need thinning.
  const every = Math.ceil(ticks.length / (room + 1));
  const labels =
    width === 0
      ? []
      : ticks.flatMap((tick, index) => {
          if (index % every !== 0) return [];
          const day = n.dayLabel(tick, nowSecs);
          const text =
            step >= DAY_TICK_SECS && day !== n.dayLabel(tick - step, nowSecs)
              ? day
              : n.clockTime(tick);
          const x = toX(tick * 1000);
          const labelWidth = text.length * CHAR_PX * scale;
          if (x + labelWidth <= width) return [{ tick, text, x }];
          // A label that would run past the right edge is dropped, not cut. An
          // only one stands before its tick instead.
          return ticks.length === 1 && x >= labelWidth
            ? [{ tick, text, x: x - labelWidth }]
            : [];
        });

  const edgeKeys =
    (edge: 'a' | 'b') => (event: KeyboardEvent<HTMLButtonElement>) => {
      const step = ARROW_STEP[event.key];
      if (!step || !selection) return;
      event.preventDefault();
      const moved =
        selection[edge] + step * bucketMs * (event.shiftKey ? 5 : 1);
      onSelectionCommit(
        edge === 'a'
          ? { a: Math.min(moved, selection.b - bucketMs), b: selection.b }
          : { a: selection.a, b: Math.max(moved, selection.a + bucketMs) },
      );
    };

  return (
    <section aria-label="Requests over time" className="select-none">
      <div className="flex min-h-8 flex-wrap items-center justify-between gap-x-6 gap-y-1 text-caption tabular-nums text-text-faint">
        <span className="min-w-0 first-letter:uppercase inline-block">
          {caption}
        </span>
        <span className="flex flex-wrap items-center gap-x-4 gap-y-1 max-sm:w-full">
          {SERIES.map(({ key, legend, fill }) =>
            totals[key] > 0 ? (
              <span key={key} className="inline-flex items-center gap-1.5">
                <span
                  aria-hidden="true"
                  className="size-2 forced-color-adjust-none"
                  style={{ backgroundColor: fill }}
                />
                {legend} {n.exact(totals[key])}
              </span>
            ) : null,
          )}
          {coverageNote ? <span>{coverageNote}</span> : null}
          {onFit ? (
            <Button
              variant="ghost"
              size="sm"
              className="px-2! text-caption!"
              onClick={onFit}
            >
              Reset view
            </Button>
          ) : null}
          {selection ? (
            <Button
              variant="ghost"
              size="sm"
              className="px-2! text-caption!"
              onClick={() => onSelectionCommit(null)}
            >
              Clear range
            </Button>
          ) : null}
          <span className="-mr-2 flex max-sm:-mr-3 max-sm:ml-auto">
            {(
              [
                ['Earlier', ChevronLeft, view.a > 0, () => pan(-0.5)],
                ['Later', ChevronRight, !endsNow, () => pan(0.5)],
                ['Zoom out', Minus, span < maxSpanMs, () => zoom(2)],
                ['Zoom in', Plus, span > MIN_VIEW_MS, () => zoom(0.5)],
              ] as const
            ).map(([label, Icon, possible, onClick]) => (
              <IconButton
                key={label}
                label={label}
                aria-disabled={!possible || undefined}
                // Phones pan by dragging the time axis.
                className={cx(
                  'lg:size-7!',
                  !label.startsWith('Zoom') && 'max-sm:hidden',
                  !possible && 'control-disabled',
                )}
                onClick={possible ? onClick : undefined}
              >
                <Icon aria-hidden="true" strokeWidth={1.75} />
              </IconButton>
            ))}
          </span>
        </span>
      </div>
      <div ref={frameRef} className="relative">
        <div
          ref={plotRef}
          role="slider"
          tabIndex={0}
          aria-label="Requests over time. Arrow keys read the bars, Shift and arrow keys choose a range, Enter applies it, plus and minus zoom."
          aria-valuemin={0}
          aria-valuemax={Math.max(0, buckets.length - 1)}
          aria-valuenow={cursorIndex < 0 ? buckets.length - 1 : cursorIndex}
          aria-valuetext={caption}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={(event) => endDrag(event, true)}
          onPointerCancel={(event) => endDrag(event, false)}
          onPointerLeave={(event) => {
            if (!dragRef.current && event.pointerType === 'mouse') {
              setCursorMs(null);
            }
          }}
          onDoubleClick={() => {
            if (!selection) return;
            const pad = (selection.b - selection.a) * 0.3;
            onViewChange({
              a: Math.max(0, selection.a - pad),
              b: selection.b + pad,
            });
          }}
          onKeyDown={onKeyDown}
          onBlur={() => {
            setCursorMs(null);
            setDraft(null);
            anchorRef.current = null;
          }}
          className="relative touch-pan-y overflow-hidden rounded-xs focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
          style={{ height: `calc(${PLOT_H}px + ${AXIS_H})` }}
        >
          <svg
            aria-hidden="true"
            width={width}
            height={PLOT_H + 1}
            className="absolute inset-x-0 top-0 block forced-color-adjust-none"
          >
            {width > 0 && max > 0 ? (
              <Bars
                buckets={buckets}
                bucketMs={bucketMs}
                view={view}
                width={width}
                max={max}
                active={active}
              />
            ) : null}
            {cursorBucket && !draft ? (
              <rect
                x={toX(cursorBucket.startMs)}
                y={0}
                width={Math.max(1, (bucketMs / span) * width)}
                height={PLOT_H}
                fill="var(--color-overlay-5)"
              />
            ) : null}
            <line
              x1={0}
              x2={width}
              y1={PLOT_H + 0.5}
              y2={PLOT_H + 0.5}
              stroke="var(--color-border)"
            />
          </svg>
          {labels.map(({ tick, text, x }) => (
            <span
              key={tick}
              aria-hidden="true"
              className="absolute text-caption whitespace-nowrap tabular-nums text-text-faint"
              style={{ left: x, top: PLOT_H + 4 }}
            >
              {text}
            </span>
          ))}
          {active ? (
            <span
              aria-hidden="true"
              className="absolute top-0 border-x-[1.5px] border-text bg-accent/8"
              style={{
                left: toX(active.a),
                width: Math.max(2, toX(active.b) - toX(active.a)),
                height: PLOT_H,
              }}
            />
          ) : null}
        </div>
        {selection && !draft
          ? (['a', 'b'] as const).map((edge) => {
              const x = toX(selection[edge]);
              if (x < -1 || x > width + 1) return null;
              return (
                <button
                  key={edge}
                  type="button"
                  role="slider"
                  aria-label={edge === 'a' ? 'Range start' : 'Range end'}
                  aria-valuemin={Math.round(view.a / 1000)}
                  aria-valuemax={Math.round(view.b / 1000)}
                  aria-valuenow={Math.round(selection[edge] / 1000)}
                  aria-valuetext={moment(selection[edge])}
                  onKeyDown={edgeKeys(edge)}
                  className="pointer-events-none absolute w-1.5 -translate-x-1/2 rounded-xs bg-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                  style={{ left: x, top: PLOT_H / 2 - 8, height: 16 }}
                />
              );
            })
          : null}
        {failed ? (
          <div
            data-testid="time-range-strip-error"
            className="absolute inset-x-0 top-0 flex items-center gap-2 bg-bg text-body-sm text-danger-text"
            style={{ height: PLOT_H }}
          >
            Could not load the chart.
            {onRetry ? (
              <Button size="sm" onClick={onRetry}>
                Retry
              </Button>
            ) : null}
          </div>
        ) : null}
        {loading && !failed ? (
          <div
            data-testid="time-range-strip-loading"
            aria-hidden="true"
            className="skeleton absolute inset-x-0 top-0 h-12 w-full"
          />
        ) : null}
      </div>
    </section>
  );
}
