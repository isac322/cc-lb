import type { LinkProps } from '@tanstack/react-router';
import { ArrowDown, ArrowUp } from 'lucide-react';
import { type ReactNode, useEffect, useRef } from 'react';
import { useNumbers } from '../../../lib/numbers';
import { pricingQualifier } from '../../../lib/pricingCompleteness';
import {
  isOAuthUpstreamKind,
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
} from '../../../lib/providers';
import { compareNames, type UpstreamState } from '../../../lib/upstreamState';
import {
  knownCost,
  NO_USAGE,
  type UsageTotals,
} from '../../../lib/usageTotals';
import { useElementWidth } from '../../kit/useElementWidth';
import { CostValue } from '../../ui/CostValue';
import { LaneKey } from '../../ui/Lane';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { cx, Section, Skeleton } from '../../ui/primitives';
import { hasSelectedText, useLinkHref, wantsNewTab } from '../../ui/rowLink';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
  TableRowLink,
} from '../../ui/Table';
import { UpstreamType } from '../../ui/UpstreamType';
import { WindowSwatch } from '../../ui/WindowSwatch';
import { LimitCell } from './LimitCell';
import { useLimitExtras } from './LimitExtras';
import { FaultMark, faultSentences, shortName } from './UpstreamRow';

const NAME_WIDTH = 200;
const COLUMN_WIDTH = 150;

/** Columns need more room when the reader enlarges the text. */
const textScale = () =>
  Number.parseFloat(getComputedStyle(document.documentElement).fontSize) / 16;

interface Sorting {
  column: string;
  descending: boolean;
}

/** The column sort of the address: `7d` upwards, `-7d` downwards. */
function parseSorting(value: string | undefined): Sorting | null {
  if (!value) return null;
  const descending = value.startsWith('-');
  return { column: descending ? value.slice(1) : value, descending };
}

/** Whether one of the tables has the column an address sorts by. */
export function hasSortColumn(
  states: readonly UpstreamState[],
  value: string | undefined,
): boolean {
  const column = parseSorting(value)?.column;
  if (column === undefined) return false;
  if (column === 'name') return true;
  return states.some(({ upstream, limits }) =>
    isOAuthUpstreamKind(upstream.kind)
      ? limits.some((limit) => limit.window === column)
      : column === 'tokens' || column === 'cost',
  );
}

/** What every table here shares: one sort and one way to open an upstream. */
interface TableContext {
  width: number;
  sorting: Sorting | null;
  onSort: (column: string | undefined) => void;
  linkTo: (id: string) => LinkProps;
  /** `from`: the row that takes focus back, when it is not the opened one. */
  onOpen: (id: string, from?: string) => void;
}

function SortButton({
  column,
  sorting,
  onSort,
  numeric = false,
  announce = false,
  children,
}: Pick<TableContext, 'sorting' | 'onSort'> & {
  column: string;
  numeric?: boolean;
  /** Says the direction itself, where no table head does. */
  announce?: boolean;
  children: ReactNode;
}) {
  const active = sorting?.column === column ? sorting : null;
  // Figures open with the highest first, names with A.
  const opensDescending = column !== 'name';
  // The arrow of an unsorted column is the one its next press gives.
  const descending = active ? active.descending : opensDescending;
  const Arrow = descending ? ArrowDown : ArrowUp;
  return (
    <button
      type="button"
      className={cx(
        'press group inline-flex min-h-11 items-center gap-1 rounded-sm text-left hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-6',
        // The arrow goes first so the words end where the figures end.
        numeric && 'flex-row-reverse',
        announce && active && 'text-text',
      )}
      onClick={() => {
        // Both directions, then back to the order of the page.
        if (active && active.descending !== opensDescending) onSort(undefined);
        else {
          const down = active ? !active.descending : opensDescending;
          onSort(down ? `-${column}` : column);
        }
      }}
    >
      {children}
      {announce && active ? (
        <span className="sr-only">
          , sorted {descending ? 'descending' : 'ascending'}
        </span>
      ) : null}
      <Arrow
        aria-hidden="true"
        strokeWidth={1.75}
        className={cx(
          'size-3 shrink-0',
          !active &&
            (announce
              ? 'opacity-60'
              : 'opacity-0 group-hover:opacity-60 group-focus-visible:opacity-60'),
        )}
      />
    </button>
  );
}

function SortHead({
  numeric = false,
  ...button
}: Omit<Parameters<typeof SortButton>[0], 'announce'>) {
  const { column, sorting } = button;
  return (
    <TableHeadCell
      numeric={numeric}
      className="align-bottom"
      aria-sort={
        sorting?.column === column
          ? sorting.descending
            ? 'descending'
            : 'ascending'
          : 'none'
      }
    >
      <SortButton numeric={numeric} {...button} />
    </TableHeadCell>
  );
}

/** The column heads of a table that is stacked. */
function SortBar({
  columns,
  sorting,
  onSort,
}: Pick<TableContext, 'sorting' | 'onSort'> & {
  columns: readonly (readonly [column: string, label: string])[];
}) {
  return (
    <fieldset className="flex min-w-0 flex-wrap items-center gap-x-4 text-body-sm text-text-muted">
      <legend className="sr-only">Sort by</legend>
      {columns.map(([column, label]) => (
        <SortButton
          key={column}
          announce
          column={column}
          sorting={sorting}
          onSort={onSort}
        >
          {label}
        </SortButton>
      ))}
    </fieldset>
  );
}

/** Another upstream, inside the row of `from`. */
function PeerLink({
  id,
  from,
  label,
  linkTo,
  onOpen,
  children,
}: Pick<TableContext, 'linkTo' | 'onOpen'> & {
  id: string;
  from: string;
  label: string;
  children: ReactNode;
}) {
  const linkHref = useLinkHref();
  return (
    <a
      href={linkHref(linkTo(id))}
      aria-label={label}
      className="press touch-target relative z-10 inline-block min-h-6 rounded-xs text-accent-text wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
      onClick={(event) => {
        if (wantsNewTab(event)) return;
        event.preventDefault();
        onOpen(id, from);
      }}
    >
      {children}
    </a>
  );
}

function sortStates(
  states: readonly UpstreamState[],
  sorting: Sorting | null,
  readValue: (state: UpstreamState, column: string) => number | null,
): readonly UpstreamState[] {
  if (!sorting) return states;
  const { column, descending } = sorting;
  const sign = descending ? -1 : 1;
  return [...states].sort((a, b) => {
    if (column === 'name') return sign * compareNames(a, b);
    const valueA = readValue(a, column);
    const valueB = readValue(b, column);
    // Rows without a figure stay last in both directions.
    if (valueA === null || valueB === null) {
      return Number(valueA === null) - Number(valueB === null);
    }
    return sign * (valueA - valueB) || compareNames(a, b);
  });
}

function NameCell({
  state,
  name = <TableRowLink>{state.upstream.name}</TableRowLink>,
}: {
  state: UpstreamState;
  name?: ReactNode;
}) {
  return (
    <span className="flex min-w-0 items-start gap-2.5">
      <span
        aria-hidden="true"
        className={cx(
          'mt-0.5 flex shrink-0 text-text-muted',
          state.off && 'opacity-50',
        )}
      >
        <ProviderLogo provider={state.provider} size={16} />
      </span>
      <span className="min-w-0">
        <span
          className={cx(
            'block font-medium wrap-anywhere',
            state.off ? 'text-text-faint' : 'text-text',
          )}
        >
          {name}
        </span>
        <UpstreamType upstream={state.upstream} />
        {state.off ? (
          <span className="block text-body-sm text-text-faint">Off</span>
        ) : null}
        {state.faults.length > 0 ? (
          <span className="block text-body-sm" title={faultSentences(state)}>
            <FaultMark state={state} />
          </span>
        ) : null}
      </span>
    </span>
  );
}

/** The subscriptions whose credits pay for an API upstream. */
function payers({ upstream }: UpstreamState) {
  return (upstream.links ?? []).filter((link) => link.direction === 'incoming');
}

/** Limits as columns, in the order of the upstream that has most of them. */
function limitColumns(states: readonly UpstreamState[]) {
  const columns = new Map<string, string>();
  for (const state of [...states].sort(
    (a, b) => b.limits.length - a.limits.length,
  )) {
    for (const { window, name } of state.limits) {
      if (!columns.has(window)) columns.set(window, shortName(window, name));
    }
  }
  return [...columns];
}

function StackedRow({
  state,
  linkTo,
  onOpen,
  children,
}: Pick<TableContext, 'linkTo' | 'onOpen'> & {
  state: UpstreamState;
  children: ReactNode;
}) {
  const linkHref = useLinkHref();
  const { id, name } = state.upstream;
  return (
    <li className="relative flex flex-col gap-3 rounded-xs border-b border-row py-3 text-body hover:bg-hover-bg">
      <NameCell
        state={state}
        name={
          // The name is the link and covers the row; links inside stand above.
          <a
            href={linkHref(linkTo(id))}
            data-upstream-row={id}
            draggable={false}
            className="outline-none after:absolute after:inset-0 after:rounded-xs focus-visible:after:outline-2 focus-visible:after:outline-accent focus-visible:after:outline-offset-2"
            onClick={(event) => {
              if (wantsNewTab(event)) return;
              event.preventDefault();
              if (!hasSelectedText(event.currentTarget)) onOpen(id);
            }}
          >
            {name}
          </a>
        }
      />
      {children}
    </li>
  );
}

function SubscriptionTable({
  title,
  states,
  width,
  pending,
  legend,
  extrasOf,
  sorting,
  onSort,
  linkTo,
  onOpen,
}: TableContext & {
  title: string;
  states: readonly UpstreamState[];
  pending: boolean;
  /** Carries the key of the lanes, once per page. */
  legend: boolean;
  extrasOf: (state: UpstreamState) => ReactNode;
}) {
  const columns = limitColumns(states);
  const extras = new Map(
    states.map((state) => [state.upstream.id, extrasOf(state)]),
  );
  const hasExtras = [...extras.values()].some((extra) => extra != null);
  const wide =
    width >= NAME_WIDTH + (columns.length + Number(hasExtras)) * COLUMN_WIDTH;
  const sorted = sortStates(
    states,
    sorting,
    (state, column) =>
      state.limits.find((limit) => limit.window === column)?.usedPct ?? null,
  );
  const limitOf = (state: UpstreamState, column: string) =>
    state.limits.find((limit) => limit.window === column);
  return (
    <Section title={title} action={legend ? <LaneKey /> : undefined}>
      {wide ? (
        <Table
          className="-mt-2 table-fixed"
          aria-label={`${title}, all limits`}
        >
          <TableHead sticky={false}>
            <tr>
              <SortHead column="name" sorting={sorting} onSort={onSort}>
                Upstream
              </SortHead>
              {columns.map(([column, label]) => (
                <SortHead
                  key={column}
                  column={column}
                  sorting={sorting}
                  onSort={onSort}
                >
                  <WindowSwatch window={column} />
                  {label}
                </SortHead>
              ))}
              {hasExtras ? (
                <TableHeadCell className="align-bottom">
                  <span className="inline-flex min-h-11 items-center lg:min-h-6">
                    Credits and resets
                  </span>
                </TableHeadCell>
              ) : null}
            </tr>
          </TableHead>
          <tbody>
            {sorted.map((state) => (
              <TableRow
                key={state.upstream.id}
                data-upstream-row={state.upstream.id}
                link={linkTo(state.upstream.id)}
                onOpen={() => onOpen(state.upstream.id)}
              >
                <TableCell className="py-3 align-top">
                  <NameCell state={state} />
                </TableCell>
                {columns.map(([column]) => {
                  const limit = limitOf(state, column);
                  return (
                    <TableCell key={column} className="py-3 align-top">
                      {pending && !limit ? (
                        <Skeleton className="h-4 w-24" />
                      ) : (
                        <LimitCell limits={state.limits} window={column} />
                      )}
                    </TableCell>
                  );
                })}
                {hasExtras ? (
                  <TableCell className="py-3 align-top text-text-muted">
                    {extras.get(state.upstream.id) ?? (
                      <EmptyValue label="None" />
                    )}
                  </TableCell>
                ) : null}
              </TableRow>
            ))}
          </tbody>
        </Table>
      ) : (
        <>
          {states.length > 1 ? (
            <SortBar
              columns={[['name', 'Upstream'], ...columns]}
              sorting={sorting}
              onSort={onSort}
            />
          ) : null}
          <ul className="flex flex-col">
            {sorted.map((state) => {
              const extra = extras.get(state.upstream.id);
              return (
                <StackedRow
                  key={state.upstream.id}
                  state={state}
                  linkTo={linkTo}
                  onOpen={onOpen}
                >
                  <span
                    className={cx(
                      'grid gap-x-6 gap-y-3 pl-6.5',
                      width >= 560 && 'grid-cols-2',
                    )}
                  >
                    {state.limits.map((limit) => (
                      <span key={limit.window} className="block min-w-0">
                        <span className="flex items-center gap-1.5 text-text-muted">
                          <WindowSwatch window={limit.window} />
                          {shortName(limit.window, limit.name)}
                        </span>
                        <LimitCell
                          limits={state.limits}
                          window={limit.window}
                        />
                      </span>
                    ))}
                    {extra ? (
                      <span className="block text-text-muted">{extra}</span>
                    ) : null}
                  </span>
                </StackedRow>
              );
            })}
          </ul>
        </>
      )}
    </Section>
  );
}

/** "$1.00 at list price", with what is missing, or only the reason. */
function stackedCost(
  used: UsageTotals,
  cost: (micros: number) => string,
): string | undefined {
  const known = knownCost(used);
  const qualifier = pricingQualifier(used.pricing);
  if (known === null) return qualifier;
  const partly =
    used.pricing.pricing_completeness === 'partial'
      ? ` (${qualifier?.toLowerCase()})`
      : '';
  return `${cost(known)} at list price${partly}`;
}

function KeyTable({
  states,
  width,
  usage,
  sorting,
  onSort,
  linkTo,
  onOpen,
}: TableContext & {
  states: readonly UpstreamState[];
  usage: ReadonlyMap<string, UsageTotals> | undefined;
}) {
  const { cost, compact, exact } = useNumbers();
  const hasPayers = states.some((state) => payers(state).length > 0);
  const spent = (id: string) =>
    usage === undefined ? null : (usage.get(id) ?? NO_USAGE);
  const sorted = sortStates(states, sorting, ({ upstream }, column) => {
    const used = spent(upstream.id);
    if (!used) return null;
    // A column of another table leaves these rows in the order of the page.
    return column === 'cost'
      ? knownCost(used)
      : column === 'tokens'
        ? used.input + used.output
        : null;
  });
  return (
    <Section title="API keys and workload identities">
      {width >= 560 ? (
        <Table aria-label="API keys and workload identities">
          <TableHead sticky={false}>
            <tr>
              <SortHead column="name" sorting={sorting} onSort={onSort}>
                Upstream
              </SortHead>
              {hasPayers ? (
                <TableHeadCell className="align-bottom">
                  <span className="inline-flex min-h-11 items-center lg:min-h-6">
                    Credits from
                  </span>
                </TableHeadCell>
              ) : null}
              <SortHead
                numeric
                column="tokens"
                sorting={sorting}
                onSort={onSort}
              >
                Tokens, 7 days
              </SortHead>
              <SortHead numeric column="cost" sorting={sorting} onSort={onSort}>
                Cost at list price, 7 days
              </SortHead>
            </tr>
          </TableHead>
          <tbody>
            {sorted.map((state) => {
              const used = spent(state.upstream.id);
              return (
                <TableRow
                  key={state.upstream.id}
                  data-upstream-row={state.upstream.id}
                  link={linkTo(state.upstream.id)}
                  onOpen={() => onOpen(state.upstream.id)}
                >
                  <TableCell className="py-3 align-top">
                    <NameCell state={state} />
                  </TableCell>
                  {hasPayers ? (
                    <TableCell className="py-3 align-top">
                      {payers(state).length > 0 ? (
                        payers(state).map((link) => (
                          <div key={link.peer_id}>
                            <PeerLink
                              id={link.peer_id}
                              from={state.upstream.id}
                              label={`Credits from ${link.peer_name}, open it`}
                              linkTo={linkTo}
                              onOpen={onOpen}
                            >
                              {link.peer_name}
                            </PeerLink>
                            <UpstreamType upstream={link.peer_id} />
                          </div>
                        ))
                      ) : (
                        <EmptyValue label="No linked subscription" />
                      )}
                    </TableCell>
                  ) : null}
                  <TableCell
                    numeric
                    className="py-3 align-top"
                    title={used ? exact(used.input + used.output) : undefined}
                  >
                    {used ? compact(used.input + used.output) : <EmptyValue />}
                  </TableCell>
                  <TableCell numeric className="py-3 align-top">
                    {used ? (
                      <CostValue micros={used.cost} pricing={used.pricing} />
                    ) : (
                      <EmptyValue />
                    )}
                  </TableCell>
                </TableRow>
              );
            })}
          </tbody>
        </Table>
      ) : (
        <>
          {states.length > 1 ? (
            <SortBar
              columns={[
                ['name', 'Upstream'],
                ['tokens', 'Tokens'],
                ['cost', 'Cost'],
              ]}
              sorting={sorting}
              onSort={onSort}
            />
          ) : null}
          <ul className="flex flex-col">
            {sorted.map((state) => {
              const used = spent(state.upstream.id);
              return (
                <StackedRow
                  key={state.upstream.id}
                  state={state}
                  linkTo={linkTo}
                  onOpen={onOpen}
                >
                  <span className="flex flex-col gap-0.5 pl-6.5 text-text-muted tabular-nums">
                    {used ? (
                      <span>
                        {stackedCost(used, cost)},{' '}
                        {compact(used.input + used.output)} tokens in 7 days
                      </span>
                    ) : null}
                    {payers(state).map((link) => (
                      <span key={link.peer_id} className="wrap-anywhere">
                        Credits from{' '}
                        <PeerLink
                          id={link.peer_id}
                          from={state.upstream.id}
                          label={`Credits from ${link.peer_name}, open it`}
                          linkTo={linkTo}
                          onOpen={onOpen}
                        >
                          {link.peer_name}
                        </PeerLink>
                      </span>
                    ))}
                  </span>
                </StackedRow>
              );
            })}
          </ul>
        </>
      )}
    </Section>
  );
}

/** Every upstream with all its limits side by side, one table per provider. */
export function UpstreamsTable({
  states,
  pending,
  usage,
  returnTo,
  column,
  onSort,
  linkTo,
  onOpen,
}: Pick<TableContext, 'onSort' | 'linkTo' | 'onOpen'> & {
  /** In the order the page sorts them. */
  states: readonly UpstreamState[];
  pending: boolean;
  usage: ReadonlyMap<string, UsageTotals> | undefined;
  /** The row a detail was opened from; it takes focus back. */
  returnTo: string | null;
  /** The column sort of the address. */
  column: string | undefined;
}) {
  const [frameRef, frameWidth] = useElementWidth<HTMLDivElement>();
  const width = frameWidth / textScale();
  const measured = width > 0;
  const pendingFocus = useRef(returnTo);
  useEffect(() => {
    const id = pendingFocus.current;
    if (!measured || id === null) return;
    pendingFocus.current = null;
    document
      .querySelector<HTMLElement>(`[data-upstream-row="${CSS.escape(id)}"]`)
      ?.focus();
  }, [measured]);
  const extrasOf = useLimitExtras(states, ({ upstream }, link) => (
    <PeerLink
      id={link.peer_id}
      from={upstream.id}
      label={`Credits for ${link.peer_name}, open it`}
      linkTo={linkTo}
      onOpen={onOpen}
    >
      {link.peer_name}
    </PeerLink>
  ));
  const subscriptions = states.filter(({ upstream }) =>
    isOAuthUpstreamKind(upstream.kind),
  );
  const keys = states.filter(
    ({ upstream }) => !isOAuthUpstreamKind(upstream.kind),
  );
  const providers = PROVIDER_FAMILIES.filter((provider) =>
    subscriptions.some((state) => state.provider === provider),
  );
  const shared = {
    width,
    sorting: parseSorting(column),
    onSort,
    linkTo,
    onOpen,
  };
  return (
    <div ref={frameRef} className="flex min-w-0 flex-col gap-10">
      {/* The width decides between table and stacked rows, so wait for it. */}
      {(measured ? providers : []).map((provider, index) => {
        const own = subscriptions.filter(
          (state) => state.provider === provider,
        );
        return (
          <SubscriptionTable
            key={provider}
            {...shared}
            title={PROVIDER_LABELS[provider]}
            states={own}
            pending={pending}
            extrasOf={extrasOf}
            legend={index === 0}
          />
        );
      })}
      {measured && keys.length > 0 ? (
        <KeyTable {...shared} states={keys} usage={usage} />
      ) : null}
    </div>
  );
}
