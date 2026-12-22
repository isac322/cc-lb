import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { ArrowDown, ArrowUp, ChevronDown } from 'lucide-react';
import { Fragment, type ReactNode, useId, useMemo, useState } from 'react';
import { useElementWidth } from '../components/kit/useElementWidth';
import { OnboardingLink } from '../components/onboarding/OnboardingLink';
import { HelpIcon } from '../components/ui/HelpIcon';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  INPUT_SM_CLASS,
  Notice,
  SECTION_LINK_CLASS,
  Section,
  SegmentedControl,
  Skeleton,
} from '../components/ui/primitives';
import { StackedBar } from '../components/ui/StackedBar';
import {
  EmptyValue,
  Table,
  TableCell,
  TableEmptyRow,
  TableHead,
  TableHeadCell,
  TableRow,
  TableScroll,
} from '../components/ui/Table';
import {
  type CostComponentMicros,
  costCategorySegments,
  emptyCostComponents,
  sumCostMicros,
} from '../components/ui/usage/costCategories';
import { isPermissionDenied } from '../lib/api';
import { logsLink } from '../lib/links';
import { type Numbers, useNumbers } from '../lib/numbers';
import {
  isIndeterminatePricing,
  type PricingCounts,
  pricingQualifier,
  sumPricingCounts,
} from '../lib/pricingCompleteness';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import {
  usePrincipalNameMap,
  usePrincipalTotalsByProvider,
} from '../lib/queries';
import type { TimePreset } from '../lib/timePresets';
import { ProviderBlocks } from './ProviderBlocks';
import {
  type MergedPrincipalUsage,
  mergePrincipalProviderUsage,
} from './principalMerge';
import { COST_HELP } from './trafficModel';
import { RANGE_WORDS, stepFor } from './useOverviewRange';

type MetricId = 'cost' | 'tokens' | 'requests' | 'hit';

const METRICS: readonly { value: MetricId; label: string }[] = [
  { value: 'cost', label: 'Cost' },
  { value: 'tokens', label: 'Tokens' },
  { value: 'requests', label: 'Requests' },
  { value: 'hit', label: 'Cache hit' },
];
const TOP_ROWS = 10;
const FILTER_FROM = 8;

/** Ink steps, not hues: a provider never has a colour. */
const PROVIDER_INK: Record<ProviderFamily, string> = {
  anthropic: 'var(--color-text)',
  openai: 'color-mix(in oklab, var(--color-text) 66%, var(--color-bg))',
  gemini: 'color-mix(in oklab, var(--color-text) 44%, var(--color-bg))',
  xai: 'color-mix(in oklab, var(--color-text) 27%, var(--color-bg))',
};

const ROW_LINK =
  'touch-target rounded-sm font-medium text-text wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** Lets a name that must wrap do so after its separators, not inside a word. */
function breakable(name: string): ReactNode {
  return name.split(/(?<=[._@-])/).map((part, index) => (
    <Fragment key={index}>
      {index > 0 ? <wbr /> : null}
      {part}
    </Fragment>
  ));
}

/** The figures of one principal, one provider, or their sum. */
interface Figures extends PricingCounts {
  costMicros: number;
  tokens: number;
  requests: number;
  promptTokens: number;
  cacheHitRatio: number | null;
}

function totalOf(parts: readonly Figures[]): Figures {
  const promptTokens = parts.reduce((sum, part) => sum + part.promptTokens, 0);
  return {
    ...sumPricingCounts(
      parts.map((part) => ({
        ...part,
        request_count: part.requests,
        virtual_cost_micros: part.costMicros,
      })),
    ),
    costMicros: parts.reduce((sum, part) => sum + part.costMicros, 0),
    tokens: parts.reduce((sum, part) => sum + part.tokens, 0),
    requests: parts.reduce((sum, part) => sum + part.requests, 0),
    promptTokens,
    cacheHitRatio:
      promptTokens > 0
        ? parts.reduce(
            (sum, part) => sum + (part.cacheHitRatio ?? 0) * part.promptTokens,
            0,
          ) / promptTokens
        : null,
  };
}

/** Null where the figure is unknown; such rows sort last either way. */
function metricValue(figures: Figures, metric: MetricId): number | null {
  switch (metric) {
    case 'cost':
      return isIndeterminatePricing(figures.pricing_completeness)
        ? null
        : figures.costMicros;
    case 'tokens':
      return figures.tokens;
    case 'requests':
      return figures.requests;
    case 'hit':
      return figures.cacheHitRatio;
  }
}

function metricText(value: number, metric: MetricId, numbers: Numbers) {
  switch (metric) {
    case 'cost':
      return numbers.cost(value);
    case 'hit':
      return numbers.share(value);
    default:
      return numbers.compact(value);
  }
}

function exactText(value: number, metric: MetricId, numbers: Numbers) {
  switch (metric) {
    case 'cost':
      return numbers.requestCost(value);
    case 'hit':
      return `${(value * 100).toFixed(1)}%`;
    default:
      return numbers.exact(value);
  }
}

/** A figure with its qualifier in words; unknown is named, never 0. */
function Figure({
  figures,
  metric,
  exact = false,
}: {
  figures: Figures;
  metric: MetricId;
  exact?: boolean;
}) {
  const numbers = useNumbers();
  const value = metricValue(figures, metric);
  const qualifier = metric === 'cost' ? pricingQualifier(figures) : undefined;
  if (value === null) {
    return (
      <span className="text-text-faint">
        {metric === 'hit' ? 'No input tokens' : (qualifier ?? 'Price unknown')}
      </span>
    );
  }
  return (
    <>
      <span title={exact ? undefined : exactText(value, metric, numbers)}>
        {(exact ? exactText : metricText)(value, metric, numbers)}
      </span>
      {qualifier ? (
        <span className="block text-caption text-text-faint">{qualifier}</span>
      ) : null}
    </>
  );
}

interface Row {
  usage: MergedPrincipalUsage;
  figures: Figures;
}

function UsageBar({
  row,
  metric,
  max,
  providers,
}: {
  row: Row;
  metric: MetricId;
  max: number;
  providers: readonly ProviderFamily[];
}) {
  if (metric === 'hit') {
    const ratio = row.figures.cacheHitRatio;
    if (ratio == null) return null;
    return (
      <div aria-hidden="true" className="h-1.5 bg-progress-track">
        <div
          className="h-full bg-text-muted"
          style={{ width: `${ratio * 100}%` }}
        />
      </div>
    );
  }
  const parts = providers.flatMap((provider) => {
    const part = row.usage.providers[provider];
    const value = part ? (metricValue(part, metric) ?? 0) : 0;
    return value > 0 ? [{ provider, value }] : [];
  });
  const total = parts.reduce((sum, part) => sum + part.value, 0);
  if (total <= 0 || max <= 0) return null;
  return (
    <div
      aria-hidden="true"
      className="flex h-1.5 gap-px"
      style={{ width: `max(3px, ${(total / max) * 100}%)` }}
    >
      {parts.map(({ provider, value }) => (
        <div
          key={provider}
          className="h-full min-w-px"
          style={{
            flexGrow: value,
            flexBasis: 0,
            backgroundColor:
              providers.length > 1
                ? PROVIDER_INK[provider]
                : 'var(--color-text-muted)',
          }}
        />
      ))}
    </div>
  );
}

function ProviderLegend({
  providers,
}: {
  providers: readonly ProviderFamily[];
}) {
  return (
    <ul className="flex flex-wrap items-center gap-x-4 gap-y-1 text-caption text-text-muted">
      {providers.map((provider) => (
        <li key={provider} className="flex items-center gap-1.5">
          <span
            aria-hidden="true"
            className="h-1.5 w-4"
            style={{ backgroundColor: PROVIDER_INK[provider] }}
          />
          {PROVIDER_LABELS[provider]}
        </li>
      ))}
    </ul>
  );
}

function costComponentsOf(usage: MergedPrincipalUsage) {
  const sum = emptyCostComponents();
  let split = false;
  for (const metric of Object.values(usage.providers)) {
    if (!metric?.costComponents) continue;
    split = true;
    for (const key of Object.keys(sum) as (keyof CostComponentMicros)[]) {
      sum[key] += metric.costComponents[key];
    }
  }
  return split ? sum : null;
}

/** What the cost was paid for, in the colours and order Logs uses. */
function CostCategories({ row }: { row: Row }) {
  const numbers = useNumbers();
  const components = costComponentsOf(row.usage);
  const { costMicros } = row.figures;
  if (isIndeterminatePricing(row.figures.pricing_completeness)) return null;
  const segments = components
    ? costCategorySegments(
        components,
        Math.max(0, costMicros - sumCostMicros(components)),
      ).filter(({ value }) => value > 0)
    : [];
  return (
    <div className="min-w-0">
      <h3 className="text-caption font-medium text-text-faint">
        Cost by token type
      </h3>
      {segments.length === 0 ? (
        <p className="mt-2 max-w-prose text-body-sm text-text-muted">
          No split was recorded. This happens for unlisted models, server tools,
          images and older requests.
        </p>
      ) : (
        <>
          <StackedBar className="mt-3" size="sm" segments={segments} />
          <dl className="mt-3 grid grid-cols-[minmax(0,1fr)_auto_auto] gap-x-4 gap-y-1.5 text-body-sm tabular-nums">
            {segments.map((segment) => (
              <Fragment key={segment.key}>
                <dt className="flex min-w-0 items-center gap-2 text-text-muted">
                  <span
                    aria-hidden="true"
                    className="size-2 shrink-0 rounded-xs"
                    style={{ backgroundColor: segment.color }}
                  />
                  {segment.label}
                </dt>
                <dd className="text-right text-text">
                  {numbers.requestCost(segment.value)}
                </dd>
                <dd className="w-10 text-right text-text-faint">
                  {numbers.share(
                    costMicros > 0 ? segment.value / costMicros : 0,
                  )}
                </dd>
              </Fragment>
            ))}
          </dl>
        </>
      )}
    </div>
  );
}

function PrincipalDetail({
  row,
  providers,
  range,
  wide,
}: {
  row: Row;
  providers: readonly ProviderFamily[];
  range: TimePreset;
  wide: boolean;
}) {
  const used = providers.filter((provider) => row.usage.providers[provider]);
  const cells = (figures: Figures) =>
    METRICS.map(({ value }) => (
      <TableCell key={value} numeric className="py-1.5">
        <Figure figures={figures} metric={value} exact />
      </TableCell>
    ));
  return (
    <div className="grid gap-x-12 gap-y-6 pt-1 pb-5 @3xl/who:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
      <div className="min-w-0">
        {wide ? (
          <Table aria-label={`Figures of ${row.usage.name} by provider`}>
            <TableHead sticky={false}>
              <tr>
                <TableHeadCell>Provider</TableHeadCell>
                {METRICS.map(({ value, label }) => (
                  <TableHeadCell key={value} numeric>
                    {label}
                  </TableHeadCell>
                ))}
              </tr>
            </TableHead>
            <tbody>
              {used.map((provider) => {
                const figures = row.usage.providers[provider];
                return figures ? (
                  <tr key={provider} className="border-b border-row">
                    <TableCell className="py-1.5 text-text-muted">
                      {PROVIDER_LABELS[provider]}
                    </TableCell>
                    {cells(figures)}
                  </tr>
                ) : null;
              })}
              {used.length > 1 ? (
                <tr className="font-medium">
                  <TableCell className="py-1.5">Total</TableCell>
                  {cells(row.figures)}
                </tr>
              ) : null}
            </tbody>
          </Table>
        ) : (
          <ProviderBlocks
            blocks={[
              ...used.map((provider) => ({
                id: provider,
                title: PROVIDER_LABELS[provider],
                figures: row.usage.providers[provider],
              })),
              ...(used.length > 1
                ? [{ id: 'total', title: 'Total', figures: row.figures }]
                : []),
            ].flatMap(({ id, title, figures }) =>
              figures
                ? [
                    {
                      id,
                      title,
                      figures: METRICS.map(({ value, label }) => ({
                        label,
                        value: (
                          <Figure figures={figures} metric={value} exact />
                        ),
                      })),
                    },
                  ]
                : [],
            )}
          />
        )}
        <p className="mt-3 flex flex-wrap gap-x-5 gap-y-1">
          <Link
            to="/principals"
            search={{ selectedId: row.usage.id }}
            className={SECTION_LINK_CLASS}
          >
            Open principal
          </Link>
          <Link
            {...logsLink({
              principal: row.usage.id,
              provider: providers.length === 1 ? providers[0] : undefined,
              range,
            })}
            className={SECTION_LINK_CLASS}
          >
            Requests in Logs
          </Link>
        </p>
      </div>
      <CostCategories row={row} />
    </div>
  );
}

function SortHeader({
  active,
  descending,
  onSort,
  children,
  className,
}: {
  active: boolean;
  descending: boolean;
  onSort: () => void;
  children: ReactNode;
  className?: string;
}) {
  const Arrow = descending ? ArrowDown : ArrowUp;
  return (
    <TableHeadCell
      numeric
      className={className}
      aria-sort={active ? (descending ? 'descending' : 'ascending') : 'none'}
    >
      <button
        type="button"
        onClick={onSort}
        className={cx(
          'inline-flex min-h-11 min-w-11 items-center justify-end gap-1 whitespace-nowrap rounded-sm hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8',
          active && 'text-text',
        )}
      >
        {active ? (
          <Arrow aria-hidden="true" className="size-3" strokeWidth={1.75} />
        ) : null}
        {children}
      </button>
    </TableHeadCell>
  );
}

type SortColumn = 'total' | ProviderFamily;

/** Principals ranked by what they use, with the exact figures one click away. */
export function PrincipalUsage({
  range,
  providers,
  scope,
}: {
  range: TimePreset;
  providers: readonly ProviderFamily[];
  scope: ProviderFamily | undefined;
}) {
  const numbers = useNumbers();
  const names = usePrincipalNameMap();
  const usage = usePrincipalTotalsByProvider(range, stepFor(range), providers);
  const [metric, setMetric] = useState<MetricId>('cost');
  const [descending, setDescending] = useState(true);
  const [sortColumn, setSortColumn] = useState<SortColumn>('total');
  const [byProvider, setByProvider] = useState(false);
  const [showAll, setShowAll] = useState(false);
  const [query, setQuery] = useState('');
  const [openId, setOpenId] = useState<string | null>(null);
  const detailId = useId();
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLDivElement>();
  const width = frameWidth / scale;
  const wide = width === 0 || width >= 640;
  // Enlarged text on a small phone: one column, figures under the name.
  const tight = width > 0 && width < 150;
  const legendInHeader = width === 0 || width >= 900;
  const split = providers.length > 1 && metric !== 'hit';

  const byKey = usage.data?.providers;
  const denied =
    isPermissionDenied(usage.error) ||
    providers.some((provider) => {
      const result = byKey?.[provider];
      return result && 'status' in result && result.status === 403;
    });
  const failed = byKey
    ? providers.filter((provider) => {
        const result = byKey[provider];
        return !result || 'error' in result;
      })
    : [];
  const rows = useMemo<Row[]>(() => {
    if (!byKey) return [];
    return mergePrincipalProviderUsage(
      Object.fromEntries(
        Object.entries(byKey).flatMap(([provider, result]) =>
          result && 'data' in result ? [[provider, result.data] as const] : [],
        ),
      ),
      names,
    ).map((entry) => ({
      usage: entry,
      figures: totalOf(
        Object.values(entry.providers).filter((part) => part != null),
      ),
    }));
  }, [byKey, names]);
  const total = useMemo(() => totalOf(rows.map((row) => row.figures)), [rows]);
  const column = byProvider ? sortColumn : 'total';
  const sorted = useMemo(() => {
    const value = (row: Row) => {
      const figures =
        column === 'total' ? row.figures : row.usage.providers[column];
      return figures ? metricValue(figures, metric) : null;
    };
    return [...rows].sort((a, b) => {
      const left = value(a);
      const right = value(b);
      if (left === null || right === null) {
        return (
          Number(left === null) - Number(right === null) ||
          a.usage.name.localeCompare(b.usage.name)
        );
      }
      return (
        (descending ? right - left : left - right) ||
        a.usage.name.localeCompare(b.usage.name)
      );
    });
  }, [rows, column, metric, descending]);
  const max = useMemo(
    () =>
      rows.reduce(
        (top, row) => Math.max(top, metricValue(row.figures, metric) ?? 0),
        0,
      ),
    [rows, metric],
  );

  const needle = query.trim().toLowerCase();
  const matching = needle
    ? sorted.filter((row) => row.usage.name.toLowerCase().includes(needle))
    : sorted;
  const shown =
    needle || showAll || byProvider ? matching : matching.slice(0, TOP_ROWS);
  const idle = Math.max(0, names.size - rows.length);
  const share = (row: Row): number | null => {
    if (metric === 'hit') return null;
    const value = metricValue(row.figures, metric);
    const all = metricValue(total, metric);
    return value === null || !all ? null : value / all;
  };
  const partialCost =
    metric === 'cost' &&
    rows.some(
      ({ figures }) =>
        isIndeterminatePricing(figures.pricing_completeness) ||
        figures.pricing_completeness === 'partial',
    );
  const metricName = METRICS.find(({ value }) => value === metric)?.label;
  const metricLabel =
    metric === 'cost' ? 'API-equivalent cost' : (metricName ?? '');
  const shareLabel = partialCost ? 'Share of known cost' : 'Share';
  const sortBy = (next: SortColumn) => {
    if (next === column) setDescending(!descending);
    else {
      setSortColumn(next);
      setDescending(true);
    }
  };
  const valueHeader = (
    <SortHeader
      active={column === 'total'}
      descending={descending}
      onSort={() => sortBy('total')}
    >
      {byProvider ? `Total, ${metricLabel.toLowerCase()}` : metricLabel}
    </SortHeader>
  );

  let body: ReactNode;
  if (denied) {
    body = <PermissionState headingLevel={3} />;
  } else if (usage.isError && !usage.data) {
    body = (
      <Notice
        tone="danger"
        title="Use by principal could not be loaded"
        action={<Button onClick={() => void usage.refetch()}>Retry</Button>}
      />
    );
  } else if (!usage.data) {
    body = (
      <div role="status" aria-label="Loading use by principal" aria-busy="true">
        {Array.from({ length: 6 }, (_, index) => (
          <div
            key={index}
            className="flex h-12 items-center gap-6 border-b border-row"
          >
            <Skeleton className="h-4 w-32" />
            <Skeleton className="h-1.5 w-1/3" />
            <Skeleton className="ml-auto h-4 w-16" />
          </div>
        ))}
      </div>
    );
  } else if (rows.length === 0 && failed.length === 0) {
    body = (
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 py-2 text-body text-text-muted">
        {names.size === 0 ? (
          <>
            <p>Nobody can send requests yet.</p>
            <OnboardingLink target="new-principal">
              Add principal
            </OnboardingLink>
          </>
        ) : (
          <p>
            {`No requests${scope ? ` through ${PROVIDER_LABELS[scope]} upstreams` : ''} in the ${RANGE_WORDS[range]}. ${numbers.exact(idle)} idle ${idle === 1 ? 'principal' : 'principals'}.`}
          </p>
        )}
      </div>
    );
  } else {
    body = (
      <>
        {failed.length > 0 ? (
          <Notice
            tone="warning"
            title={`${failed.map((provider) => PROVIDER_LABELS[provider]).join(', ')} could not be loaded`}
            action={<Button onClick={() => void usage.refetch()}>Retry</Button>}
          >
            Totals below leave it out.
          </Notice>
        ) : null}
        <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
          <SegmentedControl<MetricId>
            ariaLabel="Rank by"
            value={metric}
            onChange={(next) => {
              setMetric(next);
              setDescending(true);
            }}
            options={METRICS}
          />
          {rows.length > FILTER_FROM ? (
            <Input
              aria-label="Filter principals by name"
              type="search"
              placeholder="Filter by name"
              className={cx(INPUT_SM_CLASS, 'sm:!w-56')}
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key !== 'Escape' || query === '') return;
                event.preventDefault();
                setQuery('');
              }}
            />
          ) : null}
        </div>
        {split && !byProvider && !legendInHeader ? (
          <ProviderLegend providers={providers} />
        ) : null}
        {byProvider ? (
          <TableScroll label="Use by principal and provider">
            <Table>
              <TableHead sticky={false}>
                <tr>
                  <TableHeadCell className="sticky left-0 z-10 bg-bg">
                    Principal
                  </TableHeadCell>
                  {valueHeader}
                  {metric === 'hit' ? null : (
                    <TableHeadCell numeric>{shareLabel}</TableHeadCell>
                  )}
                  {providers.map((provider) => (
                    <SortHeader
                      key={provider}
                      active={column === provider}
                      descending={descending}
                      onSort={() => sortBy(provider)}
                    >
                      {PROVIDER_LABELS[provider]}
                    </SortHeader>
                  ))}
                </tr>
              </TableHead>
              <tbody>
                {shown.length === 0 ? (
                  <TableEmptyRow colSpan={providers.length + 3}>
                    {`No principal matches "${query.trim()}".`}
                  </TableEmptyRow>
                ) : (
                  shown.map((row) => (
                    <TableRow key={row.usage.id}>
                      <TableCell className="sticky left-0 z-10 max-w-40 bg-bg">
                        <Link
                          to="/principals"
                          search={{ selectedId: row.usage.id }}
                          className={ROW_LINK}
                        >
                          {row.usage.name}
                        </Link>
                      </TableCell>
                      <TableCell numeric className="font-medium">
                        <Figure figures={row.figures} metric={metric} />
                      </TableCell>
                      {metric === 'hit' ? null : (
                        <TableCell numeric className="text-text-muted">
                          {numbers.share(share(row))}
                        </TableCell>
                      )}
                      {providers.map((provider) => {
                        const figures = row.usage.providers[provider];
                        return (
                          <TableCell key={provider} numeric>
                            {figures ? (
                              <MatrixFigure figures={figures} metric={metric} />
                            ) : (
                              <EmptyValue label="No requests" />
                            )}
                          </TableCell>
                        );
                      })}
                    </TableRow>
                  ))
                )}
              </tbody>
              <tfoot>
                <tr className="font-medium">
                  <TableCell className="sticky left-0 z-10 bg-bg">
                    Total
                  </TableCell>
                  <TableCell numeric>
                    <Figure figures={total} metric={metric} />
                  </TableCell>
                  {metric === 'hit' ? null : (
                    <TableCell numeric className="text-text-muted">
                      100%
                    </TableCell>
                  )}
                  {providers.map((provider) => {
                    const figures = totalOf(
                      rows.flatMap(
                        (row) => row.usage.providers[provider] ?? [],
                      ),
                    );
                    return (
                      <TableCell key={provider} numeric>
                        {figures.requests > 0 ? (
                          <MatrixFigure figures={figures} metric={metric} />
                        ) : (
                          <EmptyValue label="No requests" />
                        )}
                      </TableCell>
                    );
                  })}
                </tr>
              </tfoot>
            </Table>
          </TableScroll>
        ) : (
          <Table className={wide ? 'table-fixed' : undefined}>
            <TableHead sticky={false}>
              <tr>
                {tight ? null : (
                  <TableHeadCell className={wide ? 'w-[26%]' : undefined}>
                    Principal
                  </TableHeadCell>
                )}
                {wide ? (
                  <TableHeadCell>
                    {split && legendInHeader ? (
                      <ProviderLegend providers={providers} />
                    ) : (
                      <span className="sr-only">{`${metricLabel}, drawn`}</span>
                    )}
                  </TableHeadCell>
                ) : null}
                <SortHeader
                  className={wide ? 'w-44' : undefined}
                  active
                  descending={descending}
                  onSort={() => setDescending(!descending)}
                >
                  {wide ? metricLabel : metricName}
                </SortHeader>
                {wide && metric !== 'hit' ? (
                  <TableHeadCell
                    numeric
                    className={partialCost ? 'w-40' : 'w-24'}
                  >
                    {shareLabel}
                  </TableHeadCell>
                ) : null}
                <TableHeadCell className="w-[44px]">
                  <span className="sr-only">Details</span>
                </TableHeadCell>
              </tr>
            </TableHead>
            <tbody>
              {shown.length === 0 ? (
                <TableEmptyRow colSpan={5}>
                  {`No principal matches "${query.trim()}".`}
                </TableEmptyRow>
              ) : (
                shown.map((row) => {
                  const open = openId === row.usage.id;
                  const toggle = () => setOpenId(open ? null : row.usage.id);
                  const bar = (
                    <UsageBar
                      row={row}
                      metric={metric}
                      max={max}
                      providers={providers}
                    />
                  );
                  const figure = (
                    <>
                      <Figure figures={row.figures} metric={metric} />
                      {!wide && share(row) !== null ? (
                        <span className="block text-caption font-normal text-text-faint">
                          {numbers.share(share(row))}
                        </span>
                      ) : null}
                    </>
                  );
                  return (
                    <Fragment key={row.usage.id}>
                      <TableRow
                        onOpen={toggle}
                        className={open ? 'border-b-0' : undefined}
                      >
                        <TableCell>
                          <Link
                            to="/principals"
                            search={{ selectedId: row.usage.id }}
                            className={ROW_LINK}
                          >
                            {wide ? row.usage.name : breakable(row.usage.name)}
                          </Link>
                          {wide ? null : <div className="mt-2">{bar}</div>}
                          {tight ? (
                            <div className="mt-1 tabular-nums">{figure}</div>
                          ) : null}
                        </TableCell>
                        {wide ? <TableCell>{bar}</TableCell> : null}
                        {tight ? null : (
                          <TableCell numeric className="font-medium">
                            {figure}
                          </TableCell>
                        )}
                        {wide && metric !== 'hit' ? (
                          <TableCell numeric className="text-text-muted">
                            {numbers.share(share(row))}
                          </TableCell>
                        ) : null}
                        <TableCell className="!px-0 text-right">
                          <button
                            type="button"
                            aria-expanded={open}
                            aria-controls={
                              open ? `${detailId}-${row.usage.id}` : undefined
                            }
                            aria-label={`Exact figures of ${row.usage.name}`}
                            onClick={toggle}
                            className="inline-flex size-[44px] items-center justify-center rounded-sm text-text-muted hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:size-8"
                          >
                            <ChevronDown
                              aria-hidden="true"
                              strokeWidth={1.75}
                              className={cx(
                                'size-4 transition-transform motion-reduce:transition-none',
                                open && 'rotate-180',
                              )}
                            />
                          </button>
                        </TableCell>
                      </TableRow>
                      {open ? (
                        <tr
                          id={`${detailId}-${row.usage.id}`}
                          className="border-b border-row"
                        >
                          <td colSpan={5} className="px-0">
                            <PrincipalDetail
                              row={row}
                              providers={providers}
                              range={range}
                              wide={wide}
                            />
                          </td>
                        </tr>
                      ) : null}
                    </Fragment>
                  );
                })
              )}
            </tbody>
            {needle ? null : (
              <tfoot>
                <tr className="h-12 font-medium">
                  <TableCell>
                    Total
                    {tight ? (
                      <div>
                        <Figure figures={total} metric={metric} />
                      </div>
                    ) : null}
                  </TableCell>
                  {wide ? <td /> : null}
                  {tight ? null : (
                    <TableCell numeric>
                      <Figure figures={total} metric={metric} />
                    </TableCell>
                  )}
                  {wide && metric !== 'hit' ? (
                    <TableCell numeric className="font-normal text-text-muted">
                      100%
                    </TableCell>
                  ) : null}
                  <td />
                </tr>
              </tfoot>
            )}
          </Table>
        )}
        <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
          {!byProvider && !needle && sorted.length > TOP_ROWS ? (
            <Button
              variant="ghost"
              className="-ml-[13px]"
              aria-expanded={showAll}
              onClick={() => setShowAll(!showAll)}
            >
              {showAll
                ? `Show top ${TOP_ROWS}`
                : `Show ${sorted.length - TOP_ROWS} more`}
            </Button>
          ) : null}
          {providers.length > 1 ? (
            <Button
              variant="ghost"
              className={cx(
                (byProvider || needle || sorted.length <= TOP_ROWS) &&
                  '-ml-[13px]',
              )}
              onClick={() => setByProvider(!byProvider)}
            >
              {byProvider ? 'Back to the ranking' : 'Compare by provider'}
            </Button>
          ) : null}
          {idle > 0 ? (
            <span className="ml-auto text-caption text-text-faint tabular-nums">
              {`${numbers.exact(idle)} idle ${idle === 1 ? 'principal' : 'principals'} not listed`}
            </span>
          ) : null}
        </div>
      </>
    );
  }

  return (
    <Section
      title="Who is using it"
      titleAddon={
        metric === 'cost' ? (
          <HelpIcon label="About the cost" text={COST_HELP} />
        ) : undefined
      }
      subtitle={RANGE_WORDS[range].replace('last', 'Last')}
      action={
        <Link
          to="/principals"
          search={{ sort: 'active' }}
          className={SECTION_LINK_CLASS}
        >
          All principals
        </Link>
      }
    >
      <div ref={frameRef} className="@container/who flex flex-col gap-3">
        {body}
      </div>
    </Section>
  );
}

/** The chosen figure, with the cache hit named under it. */
function MatrixFigure({
  figures,
  metric,
}: {
  figures: Figures;
  metric: MetricId;
}) {
  const numbers = useNumbers();
  return (
    <>
      <Figure figures={figures} metric={metric} />
      <span className="block text-caption text-text-faint">
        {metric === 'hit'
          ? `${numbers.compact(figures.requests)} requests`
          : figures.cacheHitRatio == null
            ? 'No input tokens'
            : `${numbers.share(figures.cacheHitRatio)} cache hit`}
      </span>
    </>
  );
}
