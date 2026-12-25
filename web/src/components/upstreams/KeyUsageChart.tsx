import {
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import {
  Area,
  AreaChart,
  CartesianGrid,
  ResponsiveContainer,
  XAxis,
  YAxis,
} from 'recharts';
import type { DashboardUsageResponse, UsageBucket } from '../../lib/api';
import { sumTokens } from '../../lib/format';
import { useTimezone } from '../../lib/locale';
import { useNumbers } from '../../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
  sumBucketPricing,
} from '../../lib/pricingCompleteness';
import type { TimePreset } from '../../lib/timePresets';
import { niceCeiling, timeTicks } from '../kit/historyGeometry';
import { PresetRange } from '../kit/PresetRange';
import { useElementWidth } from '../kit/useElementWidth';
import { CHART_AXIS, CHART_GRID } from '../ui/charts';
import { DetailSection } from '../ui/DetailPane';
import { LoadFailure } from '../ui/LoadFailure';
import { cx, SegmentedControl, Skeleton } from '../ui/primitives';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
  TableScroll,
} from '../ui/Table';

type Metric = 'tokens' | 'cost';

const METRICS = [
  { value: 'tokens', label: 'Tokens' },
  { value: 'cost', label: 'Cost' },
] as const;

const PERIOD: Record<TimePreset, string> = {
  '1h': 'last hour',
  '6h': 'last 6 hours',
  '24h': 'last 24 hours',
  '7d': 'last 7 days',
};

// Model colours share no hue with the quota windows, which keep theirs on every
// page. A model's name picks its colour, whatever else is on the chart.
const MODEL_HUES = [1, 2, 3, 4, 5, 6].map((hue) => `var(--color-model-${hue})`);
const MODEL_COLORS = [
  ...MODEL_HUES,
  ...MODEL_HUES.map(
    (hue) => `color-mix(in oklab, ${hue} 55%, var(--color-text))`,
  ),
];
const FAMILY_HUE: readonly [family: string, hue: number][] = [
  ['opus', 0],
  ['sonnet', 1],
  ['haiku', 2],
  ['fable', 3],
];
/** Colours already given: two names that pick the same one do not share it. */
const givenColors = new Map<string, number>();

/** Half the width of an axis character, rounded up. */
const HALF_CHAR_PX = 3.5;

function colorOf(model: string): string {
  let color = givenColors.get(model);
  if (color === undefined) {
    let hash = 0x811c9dc5;
    for (const char of model) {
      hash = Math.imul(hash ^ (char.codePointAt(0) ?? 0), 0x01000193) >>> 0;
    }
    const family = FAMILY_HUE.find(([name]) =>
      model.toLowerCase().includes(name),
    );
    const count = MODEL_COLORS.length;
    const own = family
      ? family[1] + (hash % 2) * MODEL_HUES.length
      : hash % count;
    const taken = new Set(givenColors.values());
    color = own;
    while (taken.size < count && taken.has(color)) color = (color + 1) % count;
    givenColors.set(model, color);
  }
  return MODEL_COLORS[color] as string;
}

interface Model {
  key: string;
  label: string;
  color: string;
  total: number | null;
  latest: number | null;
  /** "2 of 9 requests unpriced", when the cost is a lower bound. */
  qualifier: string | undefined;
}

/** Where the plot stands in its frame; the cursor lies exactly over it. */
const PLOT = { top: 8, right: 4, bottom: 0, left: 0 };
const VALUE_AXIS = 56;
const TIME_AXIS = 30;
const TOOLTIP_WIDTH = 240;

/** Reads one bucket at a time, by pointer or arrow keys. */
function BucketCursor({
  times,
  endsAt,
  width,
  textScale,
  spoken,
  children,
}: {
  /** The start of every bucket, oldest first. */
  times: readonly number[];
  endsAt: number;
  width: number;
  textScale: number;
  spoken: (index: number) => string;
  children: (index: number) => ReactNode;
}) {
  const [cursor, setCursor] = useState<number | null>(null);
  const plotRef = useRef<HTMLDivElement>(null);
  const last = times.length - 1;
  const start = times[0] ?? 0;
  const span = Math.max(1, endsAt - start);
  // The bucket the cursor stands in: the one before the first later start.
  const later = times.findIndex((time) => cursor !== null && time > cursor);
  const index =
    cursor === null ? null : Math.max(0, later === -1 ? last : later - 1);

  // Touch has no leave event: a tap elsewhere puts the cursor away.
  const shown = index !== null;
  useEffect(() => {
    if (!shown) return;
    const away = (event: globalThis.PointerEvent) => {
      if (!plotRef.current?.contains(event.target as Node)) setCursor(null);
    };
    document.addEventListener('pointerdown', away);
    return () => document.removeEventListener('pointerdown', away);
  }, [shown]);

  const move = (event: PointerEvent<HTMLElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    if (box.width === 0) return;
    const ratio = (event.clientX - box.left) / box.width;
    setCursor(start + Math.min(1, Math.max(0, ratio)) * span);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === 'Escape' && shown) {
      event.preventDefault();
      event.stopPropagation();
      setCursor(null);
      return;
    }
    const from = index ?? last;
    const page = Math.max(1, Math.round(times.length / 12));
    const targets: Record<string, number> = {
      ArrowLeft: from - 1,
      ArrowDown: from - 1,
      ArrowRight: from + 1,
      ArrowUp: from + 1,
      PageDown: from - page,
      PageUp: from + page,
      Home: 0,
      End: last,
    };
    const target = targets[event.key];
    if (target === undefined) return;
    event.preventDefault();
    setCursor(times[Math.min(last, Math.max(0, target))] ?? null);
  };

  const x = (unix: number) => ((unix - start) / span) * width;
  const from = index === null ? 0 : x(times[index] ?? start);
  const to = index === null ? 0 : x(times[index + 1] ?? endsAt);
  const tooltip = Math.min(TOOLTIP_WIDTH * textScale, width);
  const left =
    to + 8 + tooltip <= width
      ? to + 8
      : from - 8 - tooltip >= 0
        ? from - 8 - tooltip
        : (from / Math.max(1, width)) * (width - tooltip);
  return (
    <div
      className="absolute"
      style={{
        left: VALUE_AXIS,
        top: PLOT.top,
        width: Math.max(0, width),
        bottom: TIME_AXIS,
      }}
    >
      {index === null ? null : (
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-y-0 border-x border-border-strong bg-overlay-5"
          style={{ left: from, width: Math.max(1, to - from) }}
        />
      )}
      <div
        ref={plotRef}
        role="slider"
        tabIndex={0}
        aria-label="Usage by model, time cursor"
        aria-valuemin={start}
        aria-valuemax={times[last] ?? start}
        aria-valuenow={times[index ?? last] ?? start}
        aria-valuetext={spoken(index ?? last)}
        onKeyDown={onKeyDown}
        onFocus={(event) => {
          if (index === null && event.currentTarget.matches(':focus-visible')) {
            setCursor(times[last] ?? null);
          }
        }}
        onBlur={() => setCursor(null)}
        onPointerDown={move}
        onPointerMove={move}
        onPointerLeave={(event) => {
          if (event.pointerType === 'mouse') setCursor(null);
        }}
        className="absolute inset-0 touch-pan-y cursor-crosshair rounded-xs focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
      />
      {index === null ? null : (
        <div
          aria-hidden="true"
          data-testid="usage-chart-tooltip"
          className="glass-strong pointer-events-none absolute top-1 z-10 rounded-md px-3 py-2 text-body-sm"
          style={{ left, width: tooltip }}
        >
          {children(index)}
        </div>
      )}
    </div>
  );
}

/** Token or cost use per model over the chosen range. */
export function KeyUsageChart({
  data,
  loading,
  failed,
  onRetry,
  estimated,
  range,
  onRangeChange,
  metric,
  onMetricChange,
}: {
  data: DashboardUsageResponse | undefined;
  loading: boolean;
  /** No figures arrived, which is not the same as no usage. */
  failed: boolean;
  onRetry: () => void;
  /** Figures come from cc-lb's own traffic, so some may have no price. */
  estimated: boolean;
  range: TimePreset;
  onRangeChange: (range: TimePreset) => void;
  metric: Metric;
  onMetricChange: (metric: Metric) => void;
}) {
  const { compact, exact, cost, clockTime, dayLabel, momentLabel } =
    useNumbers();
  const [solo, setSolo] = useState<string | null>(null);
  const { rows, models, latestAt, endsAt } = useMemo(() => {
    const readValue = (buckets: readonly UsageBucket[]): number | null => {
      if (metric === 'tokens') {
        return buckets.reduce((sum, bucket) => sum + sumTokens(bucket), 0);
      }
      const { pricing_completeness } = sumBucketPricing(buckets);
      return estimated && isIndeterminatePricing(pricing_completeness)
        ? null
        : buckets.reduce((sum, bucket) => sum + bucket.virtual_cost_micros, 0);
    };
    const series = data?.series ?? [];
    const byTime = new Map<number, Record<string, number>>();
    // Buckets without use are left out of the answer. Draw them as none, or
    // the last figure would stretch over the quiet hours after it.
    const step = data?.step === 'minute' ? 60 : 3_600;
    const quiet = Object.fromEntries(
      series.map((_, index) => [`m${index}`, 0]),
    );
    if (data && series.length > 0) {
      const end = Math.min(data.window_end_unix_secs, Date.now() / 1000);
      for (let at = data.window_start_unix_secs; at < end; at += step) {
        byTime.set(at, { ...quiet, at });
      }
    }
    for (const [index, { buckets }] of series.entries()) {
      for (const bucket of buckets) {
        const at = bucket.bucket_start_unix_secs;
        let row = byTime.get(at);
        if (!row) {
          row = { ...quiet, at };
          byTime.set(at, row);
        }
        const value = readValue([bucket]);
        if (value === null) delete row[`m${index}`];
        else row[`m${index}`] = value;
      }
    }
    const sorted = [...byTime.values()].sort(
      (a, b) => (a.at ?? 0) - (b.at ?? 0),
    );
    const last = sorted.at(-1)?.at;
    // The newest figure covers its hour or minute as the others do, up to now.
    const until = Math.min(
      (last ?? 0) + step,
      Math.max(
        (last ?? 0) + 1,
        Math.min(
          data?.window_end_unix_secs ?? Number.POSITIVE_INFINITY,
          Date.now() / 1000,
        ),
      ),
    );
    // Anthropic reports usage without a model as "".
    const labels = series.map(({ key }) => key || 'Other');
    // In the order of their names, so the size of a share decides nothing.
    for (const label of [...labels].sort()) colorOf(label);
    const list = series.map(({ buckets }, index): Model => {
      const pricing = sumBucketPricing(buckets);
      return {
        key: `m${index}`,
        label: labels[index] as string,
        color: colorOf(labels[index] as string),
        total: readValue(buckets),
        latest: readValue(
          buckets.filter((bucket) => bucket.bucket_start_unix_secs === last),
        ),
        qualifier:
          metric === 'cost' && estimated
            ? pricingQualifier(pricing)
            : undefined,
      };
    });
    list.sort((a, b) => (b.total ?? -1) - (a.total ?? -1));
    return {
      rows: list.some((model) => model.total !== 0) ? sorted : [],
      models: list,
      latestAt: last,
      endsAt: until,
    };
  }, [data, estimated, metric]);

  const active = models.some((model) => model.key === solo) ? solo : null;
  const [frameRef, frameWidth, textScale] = useElementWidth<HTMLDivElement>();
  const { effective: timeZone } = useTimezone();
  const drawn = useMemo(
    () => (rows.length > 0 ? [...rows, { ...rows.at(-1), at: endsAt }] : rows),
    [rows, endsAt],
  );
  const { ticks, step } = useMemo(
    () =>
      timeTicks(
        rows[0]?.at ?? 0,
        endsAt,
        Math.max(2, Math.floor((frameWidth - 60) / 80)),
        timeZone,
      ),
    [rows, endsAt, frameWidth, timeZone],
  );
  const top = useMemo(() => {
    const shown = active === null ? models.map((model) => model.key) : [active];
    return niceCeiling(
      rows.reduce(
        (max, row) =>
          Math.max(
            max,
            shown.reduce((sum, key) => sum + (row[key] ?? 0), 0),
          ),
        0,
      ),
    );
  }, [rows, models, active]);

  // Without one known amount there is no scale to draw.
  const plotted = rows.some((row) =>
    models.some((model) => (row[model.key] ?? 0) > 0),
  );
  const short = metric === 'cost' ? cost : compact;
  const long = metric === 'cost' ? cost : exact;
  const readings = models.filter(
    ({ key }) => active === null || active === key,
  );
  const latestLabel = `Latest ${data?.step === 'minute' ? 'minute' : 'hour'}`;
  return (
    <DetailSection
      title="Usage by model"
      action={
        <>
          <SegmentedControl<Metric>
            ariaLabel="Metric"
            value={metric}
            onChange={onMetricChange}
            options={METRICS}
          />
          <PresetRange range={range} onChange={onRangeChange} />
        </>
      }
    >
      {loading ? (
        <Skeleton className="h-56 w-full" />
      ) : failed ? (
        <LoadFailure what="usage" error={null} onRetry={onRetry} />
      ) : rows.length === 0 ? (
        <p className="py-6 text-body text-text-muted">
          No usage in the {PERIOD[range]}.
        </p>
      ) : (
        <>
          {plotted ? (
            <div ref={frameRef} className="relative h-56 w-full">
              <div aria-hidden="true" className="h-full">
                <ResponsiveContainer width="100%" height="100%">
                  <AreaChart
                    data={drawn}
                    accessibilityLayer={false}
                    margin={PLOT}
                  >
                    <CartesianGrid {...CHART_GRID} />
                    <XAxis
                      {...CHART_AXIS}
                      dataKey="at"
                      type="number"
                      domain={['dataMin', 'dataMax']}
                      tick={({ x, y, payload }) => {
                        const at = Number(payload.value);
                        const text =
                          step >= 86_400 ? dayLabel(at) : clockTime(at);
                        // A label that would leave the plot ends at its edge.
                        const clipped =
                          Number(x) + text.length * HALF_CHAR_PX > frameWidth;
                        return (
                          <text
                            x={clipped ? frameWidth : x}
                            y={y}
                            dy="0.71em"
                            textAnchor={clipped ? 'end' : 'middle'}
                            {...CHART_AXIS.tick}
                          >
                            {text}
                          </text>
                        );
                      }}
                      ticks={ticks}
                      interval={0}
                      height={TIME_AXIS}
                    />
                    <YAxis
                      {...CHART_AXIS}
                      tickFormatter={(value: number) => short(value)}
                      domain={[0, top]}
                      ticks={[0, top / 2, top]}
                      width={VALUE_AXIS}
                    />
                    {models.map((model) => (
                      <Area
                        key={model.key}
                        type="stepAfter"
                        dataKey={model.key}
                        name={model.label}
                        stackId="models"
                        hide={active !== null && active !== model.key}
                        stroke="none"
                        fill={model.color}
                        fillOpacity={1}
                        connectNulls={false}
                        isAnimationActive={false}
                        activeDot={false}
                      />
                    ))}
                  </AreaChart>
                </ResponsiveContainer>
              </div>
              <BucketCursor
                times={rows.map((row) => row.at ?? 0)}
                endsAt={endsAt}
                width={frameWidth - VALUE_AXIS - PLOT.right}
                textScale={textScale}
                spoken={(index) =>
                  `${momentLabel(rows[index]?.at)}: ${readings
                    .map(({ key, label }) => {
                      const value = rows[index]?.[key];
                      return `${label} ${value === undefined ? 'unknown' : long(value)}`;
                    })
                    .join(', ')}`
                }
              >
                {(index) => (
                  <>
                    <div className="mb-1 text-text-muted">
                      {momentLabel(rows[index]?.at)}
                    </div>
                    {readings.map(({ key, label, color }) => {
                      const value = rows[index]?.[key];
                      return (
                        <div
                          key={key}
                          className="flex items-center justify-between gap-4 py-px"
                        >
                          <span className="flex min-w-0 items-center gap-1.5 text-text-muted">
                            <Swatch color={color} />
                            <span className="min-w-0 wrap-anywhere">
                              {label}
                            </span>
                          </span>
                          <span className="text-text tabular-nums">
                            {value === undefined ? '—' : long(value)}
                          </span>
                        </div>
                      );
                    })}
                  </>
                )}
              </BucketCursor>
            </div>
          ) : null}
          <TableScroll label={`Usage by model, ${PERIOD[range]}`}>
            <Table
              aria-label={`Usage by model, ${PERIOD[range]}`}
              data-testid="api-usage-legend-slot"
            >
              <TableHead sticky={false}>
                <tr>
                  <TableHeadCell>Model</TableHeadCell>
                  <TableHeadCell numeric>Total</TableHeadCell>
                  <TableHeadCell numeric>
                    {latestLabel}
                    {latestAt === undefined ? '' : `, ${clockTime(latestAt)}`}
                  </TableHeadCell>
                </tr>
              </TableHead>
              <tbody>
                {models.map((model) => (
                  <TableRow key={model.key} dense>
                    <TableCell>
                      <button
                        type="button"
                        aria-pressed={active === model.key}
                        title={
                          active === model.key
                            ? 'Show all models'
                            : 'Show only this model'
                        }
                        className={cx(
                          'inline-flex min-h-11 items-center gap-2 rounded-xs text-left whitespace-nowrap hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-6',
                          active !== null &&
                            active !== model.key &&
                            'text-text-faint',
                        )}
                        onClick={() =>
                          setSolo(active === model.key ? null : model.key)
                        }
                      >
                        <Swatch color={model.color} />
                        {model.label}
                      </button>
                    </TableCell>
                    <TableCell numeric title={model.qualifier}>
                      {model.total === null ? (
                        <EmptyValue label="Price unknown" />
                      ) : (
                        long(model.total)
                      )}
                      {model.qualifier ? (
                        <span className="block text-caption text-text-faint">
                          {model.qualifier}
                        </span>
                      ) : null}
                    </TableCell>
                    <TableCell numeric className="text-text-muted">
                      {model.latest === null ? (
                        <EmptyValue label="Price unknown" />
                      ) : (
                        long(model.latest)
                      )}
                    </TableCell>
                  </TableRow>
                ))}
                {models.length > 1 ? (
                  <tr className="h-10 font-medium">
                    <TableCell>Total</TableCell>
                    <TableCell numeric>
                      <Sum
                        values={models.map((model) => model.total)}
                        format={long}
                      />
                    </TableCell>
                    <TableCell numeric>
                      <Sum
                        values={models.map((model) => model.latest)}
                        format={long}
                      />
                    </TableCell>
                  </tr>
                ) : null}
              </tbody>
            </Table>
          </TableScroll>
        </>
      )}
    </DetailSection>
  );
}

/** A sum of what is known; nothing known is no sum, not zero. */
function Sum({
  values,
  format,
}: {
  values: readonly (number | null)[];
  format: (value: number) => string;
}) {
  const known = values.filter((value) => value !== null);
  if (known.length === 0) return <EmptyValue label="Price unknown" />;
  const sum = format(known.reduce((total, value) => total + value, 0));
  return known.length < values.length ? `at least ${sum}` : sum;
}

function Swatch({ color }: { color: string }) {
  return (
    <span
      aria-hidden="true"
      className="size-2.5 shrink-0 rounded-xs"
      style={{ backgroundColor: color }}
    />
  );
}
