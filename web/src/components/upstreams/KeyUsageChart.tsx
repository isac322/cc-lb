import { useMemo, useState } from 'react';
import {
  Area,
  AreaChart,
  CartesianGrid,
  ResponsiveContainer,
  Tooltip,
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
import { TIME_PRESET_OPTIONS, type TimePreset } from '../../lib/timePresets';
import { niceCeiling, timeTicks } from '../kit/historyGeometry';
import { RangeControl } from '../kit/RangeControl';
import { useElementWidth } from '../kit/useElementWidth';
import { CHART_AXIS, CHART_CURSOR, CHART_GRID } from '../ui/charts';
import { DetailSection } from '../ui/DetailPane';
import {
  Button,
  cx,
  Notice,
  SegmentedControl,
  Skeleton,
} from '../ui/primitives';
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
// page. A family always starts from its own; its newest model claims it first
// and the others take free ones, so a model keeps its colour when the range
// changes and no two rows share a swatch.
const MODEL_COLORS = [
  'var(--color-model-1)',
  'var(--color-model-2)',
  'var(--color-model-3)',
  'var(--color-model-4)',
  'var(--color-model-5)',
  'var(--color-model-6)',
] as const;
const FAMILY_COLOR: readonly [family: string, color: number][] = [
  ['opus', 0],
  ['sonnet', 1],
  ['haiku', 2],
  ['fable', 3],
];

/** Half the width of an axis character, rounded up. */
const HALF_CHAR_PX = 3.5;

function seriesColors(models: readonly string[]): string[] {
  const chosen = new Map<string, number>();
  const taken = new Set<number>();
  const newestFirst = [...models].sort((a, b) =>
    b.localeCompare(a, 'en', { numeric: true }),
  );
  const claim = (model: string, color: number) => {
    chosen.set(model, color);
    taken.add(color);
  };
  for (const model of newestFirst) {
    const own = FAMILY_COLOR.find(([family]) =>
      model.toLowerCase().includes(family),
    )?.[1];
    if (own !== undefined && !taken.has(own)) claim(model, own);
  }
  for (const [index, model] of newestFirst.entries()) {
    if (chosen.has(model)) continue;
    const free = MODEL_COLORS.findIndex((_, color) => !taken.has(color));
    claim(model, free === -1 ? index % MODEL_COLORS.length : free);
  }
  return models.map((model) => MODEL_COLORS[chosen.get(model) ?? 0] as string);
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
  const { rows, models, latestAt } = useMemo(() => {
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
    // Anthropic reports usage without a model as "".
    const labels = series.map(({ key }) => key || 'Other');
    // One series needs no hue to tell it apart.
    const colors =
      series.length === 1 ? ['var(--color-text-muted)'] : seriesColors(labels);
    const list = series.map(({ buckets }, index): Model => {
      const pricing = sumBucketPricing(buckets);
      return {
        key: `m${index}`,
        label: labels[index] as string,
        color: colors[index] as string,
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
    };
  }, [data, estimated, metric]);

  const active = models.some((model) => model.key === solo) ? solo : null;
  const [frameRef, frameWidth] = useElementWidth<HTMLDivElement>();
  const { effective: timeZone } = useTimezone();
  const { ticks, step } = useMemo(
    () =>
      timeTicks(
        rows[0]?.at ?? 0,
        rows.at(-1)?.at ?? 0,
        Math.max(2, Math.floor((frameWidth - 60) / 80)),
        timeZone,
      ),
    [rows, frameWidth, timeZone],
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
          <RangeControl
            value={range}
            presets={TIME_PRESET_OPTIONS}
            onChange={(next) => {
              if (typeof next === 'string') onRangeChange(next);
            }}
          />
        </>
      }
    >
      {loading ? (
        <Skeleton className="h-56 w-full" />
      ) : failed ? (
        <Notice
          title="Usage could not be loaded"
          action={
            <Button aria-label="Retry usage by model" onClick={onRetry}>
              Retry
            </Button>
          }
        />
      ) : rows.length === 0 ? (
        <p className="py-6 text-body text-text-muted">
          No usage in the {PERIOD[range]}.
        </p>
      ) : (
        <>
          {plotted ? (
            <div ref={frameRef} className="h-56 w-full" aria-hidden="true">
              <ResponsiveContainer width="100%" height="100%">
                <AreaChart
                  data={rows}
                  accessibilityLayer={false}
                  margin={{ top: 8, right: 4, left: 0, bottom: 0 }}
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
                  />
                  <YAxis
                    {...CHART_AXIS}
                    tickFormatter={(value: number) => short(value)}
                    domain={[0, top]}
                    ticks={[0, top / 2, top]}
                    width={56}
                  />
                  <Tooltip
                    cursor={CHART_CURSOR}
                    isAnimationActive={false}
                    content={({ active: shown, payload, label }) =>
                      shown && payload?.length ? (
                        <div className="glass-strong min-w-48 rounded-md px-3 py-2 text-body-sm">
                          <div className="mb-1 text-text-muted">
                            {momentLabel(Number(label))}
                          </div>
                          {models
                            .filter((model) =>
                              payload.some(
                                (entry) => entry.dataKey === model.key,
                              ),
                            )
                            .map((model) => {
                              const value = payload.find(
                                (entry) => entry.dataKey === model.key,
                              )?.value;
                              return (
                                <div
                                  key={model.key}
                                  className="flex items-center justify-between gap-4 py-px"
                                >
                                  <span className="flex items-center gap-1.5 text-text-muted">
                                    <Swatch color={model.color} />
                                    {model.label}
                                  </span>
                                  <span className="text-text tabular-nums">
                                    {value == null ? '—' : long(Number(value))}
                                  </span>
                                </div>
                              );
                            })}
                        </div>
                      ) : null
                    }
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
