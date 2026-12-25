import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { ArrowDown, ArrowUp } from 'lucide-react';
import {
  Fragment,
  memo,
  type ReactNode,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { useElementWidth } from '../components/kit/useElementWidth';
import { NoMatches } from '../components/ui/NoMatches';
import { cx, Skeleton } from '../components/ui/primitives';
import {
  Table,
  TableCell,
  TableEmptyRow,
  TableHead,
  TableHeadCell,
  TableRow,
  TableRowLink,
} from '../components/ui/Table';
import { share, useNumbers } from '../lib/numbers';
import {
  isIndeterminatePricing,
  type PricingCounts,
  pricingQualifier,
  sumPricingCounts,
} from '../lib/pricingCompleteness';
import {
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
} from '../lib/providers';
import type {
  MergedPrincipalUsage,
  PrincipalProviderMetric,
} from './principalMerge';

// Inherit the row's opaque, transitioning fill so sticky and scrolling cells
// paint the same surface at every point in the hover transition.
const PRINCIPAL_BODY_CELL_CLASS = 'bg-inherit';

function CostValue({
  micros,
  pricing,
}: {
  micros: number;
  pricing: PricingCounts;
}) {
  const numbers = useNumbers();
  const indeterminate = isIndeterminatePricing(pricing.pricing_completeness);
  const qualifier = pricingQualifier(pricing);
  const text = indeterminate ? '—' : numbers.cost(micros);

  return (
    <span
      className={
        indeterminate ? 'tabular-nums text-text-faint' : 'tabular-nums'
      }
      title={qualifier}
      aria-label={qualifier ? `${text} (${qualifier})` : undefined}
    >
      {text}
      {qualifier ? <span className="sr-only">{` (${qualifier})`}</span> : null}
    </span>
  );
}
function fmtCache(value: number | null): string {
  return value == null ? '—' : share(value);
}
type ProviderMetric = Omit<PrincipalProviderMetric, 'costComponents'>;

function ProviderFigures({
  metric,
  column = false,
}: {
  metric: ProviderMetric | undefined;
  /** In a column the cache part has one width, so the amounts line up. */
  column?: boolean;
}) {
  if (!metric) return <span className="text-text-faint">—</span>;
  return (
    <>
      <CostValue micros={metric.costMicros} pricing={metric} />
      <span
        className={cx(
          'ml-1 text-caption text-text-muted',
          column && 'inline-block w-9.5 text-right',
        )}
      >
        / {fmtCache(metric.cacheHitRatio)}
        <span className="sr-only"> cache hit</span>
      </span>
    </>
  );
}

/** The provider columns as one wrapping line, where they have no room. */
function ProviderLine({
  providers,
  metrics,
}: {
  providers: readonly ProviderFamily[];
  metrics: Partial<Record<ProviderFamily, ProviderMetric>>;
}) {
  return (
    <ul className="flex flex-wrap gap-x-4 gap-y-1 text-body-sm">
      {providers.map((provider) => (
        <li key={provider} className="whitespace-nowrap">
          <span className="text-text-muted">{PROVIDER_LABELS[provider]} </span>
          <ProviderFigures metric={metrics[provider]} />
        </li>
      ))}
    </ul>
  );
}

function aggregateProviderMetrics(
  rows: readonly MergedPrincipalUsage[],
  provider: ProviderFamily,
): Omit<PrincipalProviderMetric, 'costComponents'> {
  const metrics = rows
    .map((row) => row.providers[provider])
    .filter((metric): metric is PrincipalProviderMetric => metric != null);
  const promptTokens = metrics.reduce(
    (sum, metric) => sum + metric.promptTokens,
    0,
  );
  return {
    ...sumPricingCounts(
      metrics.map((metric) => ({
        ...metric,
        request_count: metric.requests,
        virtual_cost_micros: metric.costMicros,
      })),
    ),
    costMicros: metrics.reduce((sum, metric) => sum + metric.costMicros, 0),
    cacheHitRatio:
      promptTokens > 0
        ? metrics.reduce(
            (sum, metric) =>
              sum + (metric.cacheHitRatio ?? 0) * metric.promptTokens,
            0,
          ) / promptTokens
        : null,
    requests: metrics.reduce((sum, metric) => sum + metric.requests, 0),
    tokens: metrics.reduce((sum, metric) => sum + metric.tokens, 0),
    promptTokens,
  };
}

/** Cost at the left and its share at the right, under the principal's name. */
function StackedCost({ cost, share }: { cost: ReactNode; share: string }) {
  return (
    <div className="flex flex-wrap justify-between gap-x-4 tabular-nums">
      {cost}
      <span className="text-text-muted">{share}</span>
    </div>
  );
}

export const PrincipalProviderTable = memo(function PrincipalProviderTable({
  providers,
  rows,
  loading,
  ascending = false,
  onSort,
  filter = '',
  onClearFilter = () => {},
}: {
  providers: readonly ProviderFamily[];
  rows: readonly MergedPrincipalUsage[];
  loading: boolean;
  /** The cheapest first. */
  ascending?: boolean;
  onSort: () => void;
  /** Part of a name; the totals stay those of everyone. */
  filter?: string;
  onClearFilter?: () => void;
}) {
  const descending = !ascending;
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLDivElement>();
  const width = frameWidth / scale;
  const activeProviders = useMemo(
    () => PROVIDER_FAMILIES.filter((provider) => providers.includes(provider)),
    [providers],
  );
  // What the columns need: each provider's figures, then the fixed ones.
  const wide = width === 0 || width >= 380 + activeProviders.length * 120;
  const narrow = !wide && width < 248 + activeProviders.length * 108;
  const medium = !wide && !narrow;
  // Large text on a phone: not even the fixed columns fit side by side.
  const stacked = width > 0 && width < 300;
  const columnProviders = narrow ? [] : activeProviders;
  const sortedRows = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    return [...rows]
      .filter((row) => !needle || row.name.toLowerCase().includes(needle))
      .sort((left, right) => {
        const leftUnknown = isIndeterminatePricing(left.pricing_completeness);
        const rightUnknown = isIndeterminatePricing(right.pricing_completeness);
        if (leftUnknown || rightUnknown)
          return (
            Number(leftUnknown) - Number(rightUnknown) ||
            left.name.localeCompare(right.name)
          );
        const difference = left.totalCostMicros - right.totalCostMicros;
        return (
          (descending ? -1 : 1) * difference ||
          left.name.localeCompare(right.name)
        );
      });
  }, [descending, filter, rows]);
  const providerTotals = useMemo(
    () =>
      Object.fromEntries(
        activeProviders.map((provider) => [
          provider,
          aggregateProviderMetrics(rows, provider),
        ]),
      ) as Record<
        ProviderFamily,
        Omit<PrincipalProviderMetric, 'costComponents'>
      >,
    [activeProviders, rows],
  );
  const totalCostMicros = activeProviders.reduce(
    (sum, provider) => sum + providerTotals[provider].costMicros,
    0,
  );
  const totalPricing = sumPricingCounts(
    activeProviders.map((provider) => ({
      ...providerTotals[provider],
      request_count: providerTotals[provider].requests,
      virtual_cost_micros: providerTotals[provider].costMicros,
    })),
  );
  const hasDeterminateCost = rows.some(
    (row) => !isIndeterminatePricing(row.pricing_completeness),
  );
  const hasIncompleteCost = rows.some(
    (row) =>
      isIndeterminatePricing(row.pricing_completeness) ||
      row.pricing_completeness === 'partial',
  );
  const Arrow = descending ? ArrowDown : ArrowUp;
  const sortButton = (
    <SdkButton
      className="press inline-flex min-h-10 max-lg:min-h-11 items-center gap-1 whitespace-nowrap hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
      onClick={onSort}
      type="button"
    >
      <Arrow aria-hidden="true" className="size-3" strokeWidth={1.75} />
      Total cost
    </SdkButton>
  );
  // A filter leaves rows out, but the sum is still everyone's.
  const totalLabel = filter.trim() ? 'All principals' : 'Total';
  const shareLabel = hasIncompleteCost
    ? 'Share of known cost'
    : 'Share of cost';

  const scrollRef = useRef<HTMLElement>(null);
  const [scrolls, setScrolls] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: what is in the table decides its width.
  useLayoutEffect(() => {
    const box = scrollRef.current;
    setScrolls(box !== null && box.scrollWidth > box.clientWidth);
  }, [width, sortedRows, columnProviders.length]);

  if (loading)
    return (
      <div className="space-y-3 p-4" aria-busy="true">
        {Array.from({ length: 5 }, (_, index) => (
          <Skeleton className="h-8 w-full" key={index} />
        ))}
      </div>
    );

  if (sortedRows.length === 0 && filter.trim())
    return (
      <div ref={frameRef} className="min-w-0">
        <NoMatches
          headingLevel={3}
          noun="principals"
          query={filter}
          clearLabel="Clear search"
          onClear={onClearFilter}
        />
      </div>
    );
  if (stacked)
    return (
      <div ref={frameRef} className="min-w-0 text-body">
        <div className="flex flex-wrap items-center justify-between gap-x-2 border-b border-border text-label text-text-muted">
          {sortButton}
          <span>{shareLabel}</span>
        </div>
        <ul aria-label="Principal usage by provider">
          {sortedRows.length === 0 ? (
            <li className="py-3 text-text-muted">
              No principals in this range
            </li>
          ) : null}
          {sortedRows.map((row) => (
            <li
              key={row.id}
              data-testid="multi-provider-principal-row"
              className="flex flex-col gap-1 border-b border-row py-3"
            >
              <Link
                className="touch-target self-start rounded-sm text-text wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                search={{ selectedId: row.id }}
                to="/principals"
              >
                {row.name}
              </Link>
              <StackedCost
                cost={<CostValue micros={row.totalCostMicros} pricing={row} />}
                share={row.sharePct == null ? '—' : share(row.sharePct / 100)}
              />
              <ProviderLine
                providers={activeProviders.filter(
                  (provider) => row.providers[provider],
                )}
                metrics={row.providers}
              />
            </li>
          ))}
          <li className="flex flex-col gap-1 py-3">
            <span className="text-label text-text">{totalLabel}</span>
            <StackedCost
              cost={
                <CostValue micros={totalCostMicros} pricing={totalPricing} />
              }
              share={hasDeterminateCost ? '100%' : '—'}
            />
            <ProviderLine
              providers={activeProviders}
              metrics={providerTotals}
            />
          </li>
        </ul>
      </div>
    );
  return (
    <div ref={frameRef} className="min-w-0">
      <section
        ref={scrollRef}
        aria-label="Principal usage by provider"
        // Only a box that scrolls needs the keyboard.
        tabIndex={scrolls ? 0 : undefined}
        className="min-w-0 overflow-x-auto overscroll-x-contain rounded-xs focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
      >
        <Table
          className={cx(
            'w-full table-auto',
            medium &&
              '[&_td]:px-1.5 [&_th]:px-1.5 [&_td:first-child]:pl-0 [&_td:last-child]:pr-0 [&_th:first-child]:pl-0 [&_th:last-child]:pr-0',
          )}
        >
          <TableHead className="bg-bg">
            <tr>
              <TableHeadCell className="sticky left-0 z-20 w-40 min-w-32 bg-bg max-md:w-32 shadow-[inset_0_-1px_0_var(--color-border)]">
                Principal
              </TableHeadCell>
              <TableHeadCell
                aria-sort={descending ? 'descending' : 'ascending'}
                numeric
              >
                {sortButton}
              </TableHeadCell>
              <TableHeadCell numeric={!wide}>{shareLabel}</TableHeadCell>
              {columnProviders.map((provider) => (
                <TableHeadCell key={provider} numeric>
                  {PROVIDER_LABELS[provider]}
                </TableHeadCell>
              ))}
            </tr>
          </TableHead>
          <tbody>
            {sortedRows.length === 0 ? (
              <TableEmptyRow colSpan={3 + columnProviders.length}>
                No principals in this range
              </TableEmptyRow>
            ) : (
              sortedRows.map((row) => {
                const used = activeProviders.filter(
                  (provider) => row.providers[provider],
                );
                const link = {
                  to: '/principals',
                  search: { selectedId: row.id },
                } as const;
                return (
                  <Fragment key={row.id}>
                    <TableRow
                      link={link}
                      // Opaque fill instead of the shared translucent `interactive`
                      // hover: the inheriting cells would stack the translucency
                      // and the sticky cell would show scrolled content through it.
                      className={cx(
                        'group bg-bg hover:bg-row-hover-solid',
                        // Both lines of a principal light up together.
                        narrow &&
                          'h-10! max-lg:h-11! border-b-0! [&:has(+tr:hover)]:bg-row-hover-solid',
                      )}
                      data-testid="multi-provider-principal-row"
                    >
                      <TableCell
                        title={row.name}
                        className={`sticky left-0 z-10 w-40 min-w-32 max-w-40 max-md:w-32 ${PRINCIPAL_BODY_CELL_CLASS}`}
                      >
                        <TableRowLink className="block min-w-0 truncate hover:underline">
                          {row.name}
                        </TableRowLink>
                      </TableCell>
                      <TableCell className={PRINCIPAL_BODY_CELL_CLASS} numeric>
                        <CostValue micros={row.totalCostMicros} pricing={row} />
                      </TableCell>
                      <TableCell
                        className={PRINCIPAL_BODY_CELL_CLASS}
                        numeric={!wide}
                      >
                        {row.sharePct == null ? (
                          <span className="text-text-faint">—</span>
                        ) : !wide ? (
                          share(row.sharePct / 100)
                        ) : (
                          <div className="flex min-w-24 items-center gap-2">
                            <span className="h-1.5 min-w-0 flex-1 bg-progress-track">
                              <span
                                className="block h-full bg-text-muted"
                                style={{
                                  width: `${Math.min(100, Math.max(0, row.sharePct))}%`,
                                }}
                              />
                            </span>
                            <span className="w-9 shrink-0 text-right text-caption tabular-nums text-text-muted">
                              {share(row.sharePct / 100)}
                            </span>
                          </div>
                        )}
                      </TableCell>
                      {columnProviders.map((provider) => (
                        <TableCell
                          className={PRINCIPAL_BODY_CELL_CLASS}
                          numeric
                          key={provider}
                        >
                          <ProviderFigures
                            column
                            metric={row.providers[provider]}
                          />
                        </TableCell>
                      ))}
                    </TableRow>
                    {narrow ? (
                      <TableRow
                        link={link}
                        // The line above is the stop for both.
                        tabIndex={-1}
                        className="h-auto! bg-bg hover:bg-row-hover-solid [tr:hover+&]:bg-row-hover-solid"
                      >
                        <TableCell colSpan={3} className="pt-0! pb-3!">
                          <ProviderLine
                            providers={used}
                            metrics={row.providers}
                          />
                        </TableCell>
                      </TableRow>
                    ) : null}
                  </Fragment>
                );
              })
            )}
          </tbody>
          <tfoot>
            <TableRow
              className={cx(
                'border-t border-subtle bg-bg',
                narrow && 'h-10! max-lg:h-11! border-b-0!',
              )}
            >
              <TableCell
                className={`${PRINCIPAL_BODY_CELL_CLASS} sticky left-0 z-10 w-40 min-w-32 text-label text-text max-md:w-32`}
              >
                {totalLabel}
              </TableCell>
              <TableCell className={PRINCIPAL_BODY_CELL_CLASS} numeric>
                <CostValue micros={totalCostMicros} pricing={totalPricing} />
              </TableCell>
              <TableCell className={PRINCIPAL_BODY_CELL_CLASS} numeric>
                {hasDeterminateCost ? '100%' : '—'}
              </TableCell>
              {columnProviders.map((provider) => (
                <TableCell
                  className={PRINCIPAL_BODY_CELL_CLASS}
                  numeric
                  key={provider}
                >
                  <ProviderFigures column metric={providerTotals[provider]} />
                </TableCell>
              ))}
            </TableRow>
            {narrow ? (
              <TableRow className="h-auto! bg-bg">
                <TableCell colSpan={3} className="pt-0! pb-3!">
                  <ProviderLine
                    providers={activeProviders}
                    metrics={providerTotals}
                  />
                </TableCell>
              </TableRow>
            ) : null}
          </tfoot>
        </Table>
      </section>
    </div>
  );
});
