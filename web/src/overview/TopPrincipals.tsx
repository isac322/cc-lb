import { Link } from '@tanstack/react-router';
import { ArrowDown, ArrowUp } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { PageSection } from '../components/kit/PageSection';
import { OnboardingLink } from '../components/onboarding/OnboardingLink';
import { BreakdownPopover } from '../components/ui/BreakdownPopover';
import { CostFigure } from '../components/ui/CostFigure';
import { LoadFailure } from '../components/ui/LoadFailure';
import { MetricCell } from '../components/ui/MetricCell';
import { NoMatches } from '../components/ui/NoMatches';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  SECTION_LINK_CLASS,
  Skeleton,
} from '../components/ui/primitives';
import { SearchInput } from '../components/ui/SearchInput';
import { Select } from '../components/ui/Select';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
  TableRowLink,
} from '../components/ui/Table';
import {
  costCategorySegments,
  sumCostMicros,
} from '../components/ui/usage/costCategories';
import { useNumbers } from '../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
} from '../lib/pricingCompleteness';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import type { TimePreset } from '../lib/timePresets';
import { ExactFigure } from './ExactFigure';
import {
  type PrincipalSortKey,
  sortOf,
  sortParam,
  useOverviewParam,
} from './overviewSearch';
import type { PrincipalProviderMetric } from './principalMerge';
import { RANGE_WORDS } from './useOverviewRange';
import { usePrincipalRows } from './usePrincipalRows';

const TOP_ROWS = 10;
const UNSPLIT_NOTE =
  'Some of this cost has no split: unlisted models, server tools, images or old records.';
interface Row {
  id: string;
  name: string;
  use: PrincipalProviderMetric;
}

const knownCost = ({ use }: Row) =>
  isIndeterminatePricing(use.pricing_completeness) ? null : use.costMicros;

const SORT_VALUE: Record<PrincipalSortKey, (row: Row) => number | null> = {
  requests: ({ use }) => use.requests,
  tokens: ({ use }) => use.tokens,
  hit: ({ use }) => use.cacheHitRatio,
  cost: knownCost,
};
const COLUMNS: readonly { key: PrincipalSortKey; label: string }[] = [
  { key: 'requests', label: 'Requests' },
  { key: 'tokens', label: 'Tokens' },
  { key: 'hit', label: 'Cache hit' },
  { key: 'cost', label: 'Cost' },
];

/** Cost over a bar of what it paid for; the split opens on hover or Enter. */
function CostCell({ row: { name, use }, max }: { row: Row; max: number }) {
  const numbers = useNumbers();
  const total = use.costMicros;
  const unknown = isIndeterminatePricing(use.pricing_completeness);
  const qualifier = pricingQualifier(use);
  const unsplit = use.costComponents
    ? Math.max(0, total - sumCostMicros(use.costComponents))
    : 0;
  const segments =
    use.costComponents && !unknown
      ? costCategorySegments(use.costComponents, unsplit)
      : [];
  const notes = [
    use.pricing_completeness === 'partial' ? qualifier : null,
    !unknown && (!use.costComponents || unsplit > 0) ? UNSPLIT_NOTE : null,
  ].filter(Boolean);
  return (
    <MetricCell
      // The room above the figure puts it on the line of the other cells, and
      // a short bar stands under it instead of at the far side.
      className="@4xl/principals:w-36 [&_button]:pt-[0.8125rem]! [&_[data-cell-bar]>*]:ml-auto"
      label={`${name} cost ${unknown ? qualifier : numbers.cost(total)}, show breakdown`}
      popover={
        <>
          <BreakdownPopover
            title="Cost"
            {...(unknown && qualifier ? { note: qualifier } : {})}
            rows={segments.map(({ label, value, color }) => ({
              label,
              value,
              color,
              fmt: numbers.cost,
            }))}
            footer={
              unknown
                ? null
                : { label: 'Total', value: total, fmt: numbers.cost }
            }
          />
          {notes.map((note) => (
            <p key={note} className="max-w-60 text-caption text-text-faint">
              {note}
            </p>
          ))}
        </>
      }
      segments={segments}
      total={total}
      maxTotal={max}
    >
      {unknown ? (
        <EmptyValue label={qualifier ?? 'Unknown cost'} />
      ) : (
        <CostFigure text={numbers.cost(total)} />
      )}
    </MetricCell>
  );
}

const HEIGHTS_KEY = 'cclb.topPrincipals.heights';

/** The last height of each provider's list, by the width it had. */
function readHeights(): Record<string, readonly [number, number]> {
  try {
    const stored: unknown = JSON.parse(
      window.localStorage.getItem(HEIGHTS_KEY) ?? '{}',
    );
    return stored && typeof stored === 'object'
      ? (stored as Record<string, readonly [number, number]>)
      : {};
  } catch {
    return {};
  }
}

/**
 * Room for the list while it loads: as much as it took last time, so that the
 * sections below stay where they are when it arrives.
 */
function useReservedHeight(
  provider: ProviderFamily,
  loading: boolean,
  /** Filtered or longer than usual, which says nothing about the next visit. */
  unusual: boolean,
) {
  const body = useRef<HTMLDivElement>(null);
  const [reserved, setReserved] = useState<number>();
  useLayoutEffect(() => {
    if (!loading || !body.current) return;
    const { offsetWidth, offsetHeight } = body.current;
    const last = readHeights()[provider];
    setReserved(last?.[0] === offsetWidth ? last[1] : offsetHeight);
  }, [loading, provider]);
  useEffect(() => {
    if (loading || unusual || !body.current) return;
    const { offsetWidth, offsetHeight } = body.current;
    const heights = readHeights();
    const last = heights[provider];
    if (last?.[0] === offsetWidth && last[1] === offsetHeight) return;
    try {
      window.localStorage.setItem(
        HEIGHTS_KEY,
        JSON.stringify({ ...heights, [provider]: [offsetWidth, offsetHeight] }),
      );
    } catch {
      // Storage can be unavailable; the next visit reserves the usual room.
    }
  });
  return { body, reserved };
}

/** Who uses one provider: requests, tokens, cache hit and cost side by side. */
export function TopPrincipals({
  range: chosenRange,
  provider,
}: {
  range: TimePreset;
  provider: ProviderFamily;
}) {
  const numbers = useNumbers();
  const scope = useMemo(() => [provider], [provider]);
  const { rows, range, denied, isError, isPending, known, error, refetch } =
    usePrincipalRows(chosenRange, scope);
  const [sort, setSort] = useOverviewParam('sort');
  const { key: sortKey, descending } = sortOf(sort);
  const [showAll, setShowAll] = useState(false);
  const [query = '', setQuery] = useOverviewParam('q');
  const field = useRef<HTMLInputElement>(null);
  const box = useRef<HTMLDivElement>(null);
  // The height the short list had, kept while it is longer or filtered.
  // The list itself ends half a row earlier, so a cut row says it scrolls.
  const [height, setHeight] = useState<{ all: number; peek: number } | null>(
    null,
  );

  const all = useMemo(
    () =>
      rows.flatMap(({ id, name, providers }): Row[] => {
        const use = providers[provider];
        return use ? [{ id, name, use }] : [];
      }),
    [rows, provider],
  );
  const sorted = useMemo(() => {
    const value = SORT_VALUE[sortKey];
    return [...all].sort((a, b) => {
      const left = value(a);
      const right = value(b);
      const order =
        left === null || right === null
          ? Number(left === null) - Number(right === null)
          : (left - right) * (descending ? -1 : 1);
      return (
        order ||
        b.use.costMicros - a.use.costMicros ||
        a.name.localeCompare(b.name)
      );
    });
  }, [all, sortKey, descending]);
  const costs = all.map((row) => knownCost(row) ?? 0);
  const totalCost = costs.reduce((sum, cost) => sum + cost, 0);
  const maxCost = Math.max(0, ...costs);
  const partial = all.some(
    ({ use }) =>
      isIndeterminatePricing(use.pricing_completeness) ||
      use.pricing_completeness === 'partial',
  );
  const searchable = sorted.length > TOP_ROWS;
  const needle = searchable ? query.trim().toLowerCase() : '';
  const shown = needle
    ? sorted.filter(({ name }) => name.toLowerCase().includes(needle))
    : showAll
      ? sorted
      : sorted.slice(0, TOP_ROWS);
  const keepHeight = () => {
    // Only the short list has the height to keep.
    if (height !== null || needle || showAll || !box.current) return;
    const all = box.current.offsetHeight;
    const row = box.current.querySelector<HTMLElement>('tbody tr:last-child');
    setHeight({ all, peek: (row?.offsetHeight ?? 0) / 2 });
  };
  const fixed = searchable && (showAll || needle !== '');
  const { body, reserved } = useReservedHeight(provider, isPending, fixed);

  return (
    <PageSection
      title="Top principals"
      tools={
        isPending || all.length > 1 ? (
          <div className="flex gap-2 max-sm:w-full">
            {searchable ? (
              <SearchInput
                ref={field}
                aria-label="Filter principals by name"
                placeholder="Filter by name"
                className="min-w-0 flex-1 sm:w-56 sm:flex-none"
                value={query}
                onValueChange={(next) => {
                  keepHeight();
                  setQuery(next || undefined);
                }}
              />
            ) : null}
            {/* Phones have no room for the column headers that sort. */}
            <div className="min-w-0 flex-1 sm:hidden">
              <Select
                aria-label="Sort principals"
                value={sortKey}
                options={COLUMNS.map(({ key, label }) => ({
                  value: key,
                  label,
                }))}
                onChange={(next) => {
                  const column = COLUMNS.find(({ key }) => key === next);
                  if (column) setSort(sortParam(column.key, true));
                }}
              />
            </div>
          </div>
        ) : undefined
      }
      action={
        <Link
          to="/principals"
          search={{ sort: 'cost' }}
          className={SECTION_LINK_CLASS}
        >
          View all<span className="max-sm:sr-only"> principals</span>
        </Link>
      }
    >
      {denied ? (
        <PermissionState headingLevel={3} />
      ) : isError ? (
        <LoadFailure what="principal usage" error={error} onRetry={refetch} />
      ) : isPending ? (
        <div
          ref={body}
          role="status"
          aria-label="Loading principals"
          aria-busy="true"
          className="overflow-hidden"
          style={reserved === undefined ? undefined : { height: reserved }}
        >
          {Array.from({ length: TOP_ROWS }, (_, index) => (
            <div
              key={index}
              className="flex h-12 items-center gap-6 border-b border-row"
            >
              <Skeleton className="h-4 w-32" />
              <Skeleton className="ml-auto h-4 w-48" />
            </div>
          ))}
        </div>
      ) : all.length === 0 ? (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-body text-text-muted">
          {known === 0 ? (
            <>
              <p>Nobody can send requests yet.</p>
              <OnboardingLink target="new-principal">
                Add principal
              </OnboardingLink>
            </>
          ) : (
            <p>
              {`No requests through ${PROVIDER_LABELS[provider]} upstreams in the ${RANGE_WORDS[range]}.`}
            </p>
          )}
        </div>
      ) : (
        <div
          style={
            // A shorter list keeps the room it was given; a very short one would
            // leave a hole.
            all.length >= TOP_ROWS / 2 ? { minHeight: reserved } : undefined
          }
        >
          <div ref={body} className="@container/principals flex flex-col gap-2">
            <div
              ref={box}
              {...(fixed
                ? {
                    role: 'region',
                    'aria-label': 'Top principals',
                    tabIndex: 0,
                  }
                : {})}
              className={cx(
                fixed &&
                  '-mx-3 overflow-y-auto rounded-xs px-3 focus-visible:outline-2 focus-visible:outline-accent',
              )}
              style={
                fixed && height !== null
                  ? {
                      height: height.all - height.peek,
                      marginBottom: height.peek,
                    }
                  : undefined
              }
            >
              {shown.length === 0 ? (
                <NoMatches
                  headingLevel={3}
                  noun="principals"
                  query={query}
                  clearLabel="Clear search"
                  onClear={() => {
                    setQuery(undefined);
                    field.current?.focus();
                  }}
                />
              ) : (
                <Table className="@4xl/principals:table-fixed">
                  <TableHead sticky={fixed}>
                    <tr>
                      <TableHeadCell>Principal</TableHeadCell>
                      {COLUMNS.map(({ key, label }) => {
                        const active = key === sortKey;
                        const Arrow = descending ? ArrowDown : ArrowUp;
                        return (
                          <TableHeadCell
                            key={key}
                            numeric
                            aria-sort={
                              active
                                ? descending
                                  ? 'descending'
                                  : 'ascending'
                                : 'none'
                            }
                            className={cx(
                              '@4xl/principals:w-36',
                              key !== 'cost' && 'max-sm:hidden',
                            )}
                          >
                            <button
                              type="button"
                              onClick={() => {
                                setSort(
                                  sortParam(key, active ? !descending : true),
                                );
                              }}
                              className={cx(
                                'press inline-flex min-h-11 items-center gap-1 rounded-sm hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8',
                                active && 'text-text',
                              )}
                            >
                              {active ? (
                                <Arrow
                                  aria-hidden="true"
                                  className="size-3"
                                  strokeWidth={1.75}
                                />
                              ) : null}
                              {label}
                            </button>
                          </TableHeadCell>
                        );
                      })}
                      <TableHeadCell
                        numeric
                        className={cx(
                          '@max-[20rem]/principals:hidden',
                          partial
                            ? '@4xl/principals:w-36'
                            : '@4xl/principals:w-24',
                        )}
                      >
                        {partial ? 'Known-cost share' : 'Share'}
                      </TableHeadCell>
                    </tr>
                  </TableHead>
                  <tbody>
                    {shown.map((row) => {
                      const { id, name, use } = row;
                      const hit =
                        use.cacheHitRatio === null
                          ? null
                          : numbers.share(use.cacheHitRatio);
                      const cost = knownCost(row);
                      return (
                        <TableRow
                          key={id}
                          link={{
                            to: '/principals',
                            search: { selectedId: id },
                          }}
                          data-testid="top-principal-row"
                        >
                          <TableCell>
                            <TableRowLink className="inline-flex items-center font-medium text-text wrap-anywhere hover:underline lg:min-h-6">
                              {name}
                            </TableRowLink>
                            <span className="block text-caption text-text-faint sm:hidden">
                              {`${numbers.exact(use.requests)} ${use.requests === 1 ? 'request' : 'requests'}, `}
                              <ExactFigure
                                inRow
                                text={numbers.compact(use.tokens)}
                                exact={numbers.exact(use.tokens)}
                              />
                              {' tokens, '}
                              {hit === null
                                ? 'no input tokens'
                                : `${hit} cache hit`}
                              {cost === null || totalCost === 0 ? null : (
                                <span className="@min-[20rem]/principals:hidden">
                                  {`, ${numbers.share(cost / totalCost)} of cost`}
                                </span>
                              )}
                            </span>
                          </TableCell>
                          <TableCell numeric className="max-sm:hidden">
                            {numbers.exact(use.requests)}
                          </TableCell>
                          <TableCell numeric className="max-sm:hidden">
                            <ExactFigure
                              inRow
                              text={numbers.compact(use.tokens)}
                              exact={numbers.exact(use.tokens)}
                            />
                          </TableCell>
                          <TableCell numeric className="max-sm:hidden">
                            {hit ?? <EmptyValue label="No input tokens" />}
                          </TableCell>
                          <CostCell row={row} max={maxCost} />
                          <TableCell
                            numeric
                            className="text-text-muted @max-[20rem]/principals:hidden"
                          >
                            {cost === null || totalCost === 0 ? (
                              <EmptyValue label="Not known" />
                            ) : (
                              numbers.share(cost / totalCost)
                            )}
                          </TableCell>
                        </TableRow>
                      );
                    })}
                  </tbody>
                </Table>
              )}
            </div>
            {searchable ? (
              <Button
                variant="ghost"
                // A filter already shows every match; the button keeps its room.
                className={cx('-mr-3 self-end', needle && 'invisible')}
                aria-expanded={showAll}
                onClick={() => {
                  keepHeight();
                  if (showAll && box.current) box.current.scrollTop = 0;
                  setShowAll(!showAll);
                }}
              >
                {showAll
                  ? `Show top ${TOP_ROWS}`
                  : `Show all ${numbers.exact(sorted.length)} principals`}
              </Button>
            ) : null}
          </div>
        </div>
      )}
    </PageSection>
  );
}
