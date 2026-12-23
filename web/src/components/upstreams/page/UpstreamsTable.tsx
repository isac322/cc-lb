import { ArrowDown, ArrowUp } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { duration, percent, useNumbers } from '../../../lib/numbers';
import {
  isOAuthUpstreamKind,
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
} from '../../../lib/providers';
import {
  compareNames,
  type LimitView,
  type UpstreamState,
} from '../../../lib/upstreamState';
import { limitRowOf, UsedPercent } from '../../kit/LimitRows';
import { useElementWidth } from '../../kit/useElementWidth';
import { Lane, LaneKey } from '../../ui/Lane';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { cx, Section, Skeleton } from '../../ui/primitives';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../../ui/Table';
import { WindowSwatch } from '../../ui/WindowSwatch';
import { useLimitExtras } from './LimitExtras';
import { planOrKind } from './listModel';
import { FaultText } from './UpstreamRow';
import type { Usage7d } from './usage7d';

const NAME_WIDTH = 200;
const COLUMN_WIDTH = 150;

/** Columns need more room when the reader enlarges the text. */
const textScale = () =>
  Number.parseFloat(getComputedStyle(document.documentElement).fontSize) / 16;

interface Sorting {
  column: string;
  descending: boolean;
}

function SortHead({
  column,
  sorting,
  onSort,
  numeric = false,
  children,
}: {
  column: string;
  sorting: Sorting | null;
  onSort: (sorting: Sorting) => void;
  numeric?: boolean;
  children: ReactNode;
}) {
  const active = sorting?.column === column ? sorting : null;
  const Arrow = active?.descending ? ArrowDown : ArrowUp;
  return (
    <TableHeadCell
      numeric={numeric}
      className="align-bottom"
      aria-sort={
        active ? (active.descending ? 'descending' : 'ascending') : 'none'
      }
    >
      <button
        type="button"
        className={cx(
          'group inline-flex min-h-11 items-center gap-1 rounded-sm text-left hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-6',
          // The arrow goes first so the words end where the figures end.
          numeric && 'flex-row-reverse',
        )}
        onClick={() =>
          onSort({
            column,
            // Figures open with the highest first, names with A.
            descending: active ? !active.descending : column !== 'name',
          })
        }
      >
        {children}
        <Arrow
          aria-hidden="true"
          strokeWidth={1.75}
          className={cx(
            'size-3 shrink-0',
            !active &&
              'opacity-0 group-hover:opacity-60 group-focus-visible:opacity-60',
          )}
        />
      </button>
    </TableHeadCell>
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
  mayReadAccount,
}: {
  state: UpstreamState;
  mayReadAccount: boolean;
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
          {state.upstream.name}
        </span>
        <span className="block text-body-sm text-text-faint wrap-anywhere">
          {planOrKind(state, mayReadAccount)}
          {state.off ? ', off' : ''}
        </span>
        {state.faults.length > 0 ? (
          <span className="block text-body-sm wrap-anywhere">
            <FaultText state={state} />
          </span>
        ) : null}
      </span>
    </span>
  );
}

function LimitCell({ limit }: { limit: LimitView }) {
  const { usedPct, resetsAt, verdict } = limit;
  const left = resetsAt == null ? null : resetsAt - Date.now() / 1000;
  return (
    <span className="block min-w-0">
      {usedPct == null ? null : (
        <span className="flex h-5 items-center gap-2.5">
          <Lane
            window={limit.window}
            size="sm"
            usedPct={usedPct}
            pacePct={verdict.pacePct}
            label={limit.name.full}
            valueText={
              verdict.pacePct === null
                ? `${percent(usedPct)} used`
                : `${percent(usedPct)} used, even pace ${percent(verdict.pacePct)}`
            }
          />
          <UsedPercent
            usedPct={usedPct}
            severity={limitRowOf(limit).severity}
          />
        </span>
      )}
      {/* Says why a reading is missing or old; a current one speaks itself. */}
      {verdict.pacePct === null && verdict.kind !== 'full' ? (
        <span className="block text-body-sm text-text-muted">
          {verdict.title}
        </span>
      ) : null}
      {left == null ? null : (
        <span className="block text-body-sm text-text-faint tabular-nums">
          {left > 0 ? `Resets in ${duration(left)}` : 'Reset time passed'}
        </span>
      )}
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
      if (!columns.has(window)) columns.set(window, name.full);
    }
  }
  return [...columns];
}

function StackedRow({
  state,
  mayReadAccount,
  onOpen,
  children,
}: {
  state: UpstreamState;
  mayReadAccount: boolean;
  onOpen: (id: string) => void;
  children: ReactNode;
}) {
  return (
    <li className="border-b border-row">
      <button
        type="button"
        data-upstream-row={state.upstream.id}
        className="flex w-full flex-col gap-3 rounded-xs py-3 text-left text-body hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        onClick={() => onOpen(state.upstream.id)}
      >
        <NameCell state={state} mayReadAccount={mayReadAccount} />
        {children}
      </button>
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
  mayReadAccount,
  onOpen,
}: {
  title: string;
  states: readonly UpstreamState[];
  width: number;
  pending: boolean;
  /** Carries the key of the lanes, once per page. */
  legend: boolean;
  extrasOf: (state: UpstreamState) => ReactNode;
  mayReadAccount: boolean;
  onOpen: (id: string) => void;
}) {
  const [sorting, setSorting] = useState<Sorting | null>(null);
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
              <SortHead column="name" sorting={sorting} onSort={setSorting}>
                Upstream
              </SortHead>
              {columns.map(([column, label]) => (
                <SortHead
                  key={column}
                  column={column}
                  sorting={sorting}
                  onSort={setSorting}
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
                onOpen={() => onOpen(state.upstream.id)}
              >
                <TableCell className="py-3 align-top">
                  <NameCell state={state} mayReadAccount={mayReadAccount} />
                </TableCell>
                {columns.map(([column]) => {
                  const limit = limitOf(state, column);
                  return (
                    <TableCell key={column} className="py-3 align-top">
                      {limit ? (
                        <LimitCell limit={limit} />
                      ) : pending ? (
                        <Skeleton className="h-4 w-24" />
                      ) : (
                        <EmptyValue label="Not reported" />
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
        <ul className="flex flex-col">
          {sorted.map((state) => {
            const extra = extras.get(state.upstream.id);
            return (
              <StackedRow
                key={state.upstream.id}
                state={state}
                mayReadAccount={mayReadAccount}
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
                        {limit.name.full}
                      </span>
                      <LimitCell limit={limit} />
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
      )}
    </Section>
  );
}

function KeyTable({
  states,
  width,
  usage,
  mayReadAccount,
  onOpen,
}: {
  states: readonly UpstreamState[];
  width: number;
  usage: ReadonlyMap<string, Usage7d> | undefined;
  mayReadAccount: boolean;
  onOpen: (id: string) => void;
}) {
  const { cost, compact, exact } = useNumbers();
  const hasPayers = states.some((state) => payers(state).length > 0);
  const [sorting, setSorting] = useState<Sorting | null>(null);
  const spent = (id: string) =>
    usage === undefined
      ? null
      : (usage.get(id) ?? { cost_usd_micros: 0, tokens: 0 });
  const sorted = sortStates(states, sorting, ({ upstream }, column) => {
    const used = spent(upstream.id);
    if (!used) return null;
    return column === 'cost' ? used.cost_usd_micros : used.tokens;
  });
  return (
    <Section
      title="API keys and workload identities"
      subtitle="billed by use, without a subscription limit"
    >
      {width >= 560 ? (
        <Table aria-label="API keys and workload identities">
          <TableHead sticky={false}>
            <tr>
              <SortHead column="name" sorting={sorting} onSort={setSorting}>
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
                onSort={setSorting}
              >
                Tokens, 7 days
              </SortHead>
              <SortHead
                numeric
                column="cost"
                sorting={sorting}
                onSort={setSorting}
              >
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
                  onOpen={() => onOpen(state.upstream.id)}
                >
                  <TableCell className="py-3 align-top">
                    <NameCell state={state} mayReadAccount={mayReadAccount} />
                  </TableCell>
                  {hasPayers ? (
                    <TableCell className="py-3 align-top">
                      {payers(state).length > 0 ? (
                        payers(state).map((link) => (
                          <button
                            key={link.peer_id}
                            type="button"
                            aria-label={`Credits from ${link.peer_name}, open it`}
                            className="touch-target block rounded-xs text-left text-accent-text wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                            onClick={() => onOpen(link.peer_id)}
                          >
                            {link.peer_name}
                          </button>
                        ))
                      ) : (
                        <EmptyValue label="No linked subscription" />
                      )}
                    </TableCell>
                  ) : null}
                  <TableCell
                    numeric
                    className="py-3 align-top"
                    title={used ? exact(used.tokens) : undefined}
                  >
                    {used ? compact(used.tokens) : <EmptyValue />}
                  </TableCell>
                  <TableCell numeric className="py-3 align-top">
                    {used ? cost(used.cost_usd_micros) : <EmptyValue />}
                  </TableCell>
                </TableRow>
              );
            })}
          </tbody>
        </Table>
      ) : (
        <ul className="flex flex-col">
          {sorted.map((state) => {
            const used = spent(state.upstream.id);
            return (
              <StackedRow
                key={state.upstream.id}
                state={state}
                mayReadAccount={mayReadAccount}
                onOpen={onOpen}
              >
                <span className="flex flex-col gap-0.5 pl-6.5 text-text-muted tabular-nums">
                  {used ? (
                    <span>
                      {cost(used.cost_usd_micros)}, {compact(used.tokens)}{' '}
                      tokens in 7 days
                    </span>
                  ) : null}
                  {payers(state).map((link) => (
                    <span key={link.peer_id} className="wrap-anywhere">
                      Credits from {link.peer_name}
                    </span>
                  ))}
                </span>
              </StackedRow>
            );
          })}
        </ul>
      )}
    </Section>
  );
}

/** Every upstream with all its limits side by side, one table per provider. */
export function UpstreamsTable({
  states,
  pending,
  usage,
  mayReadAccount,
  returnTo,
  onOpen,
}: {
  /** In the order the page sorts them. */
  states: readonly UpstreamState[];
  pending: boolean;
  usage: ReadonlyMap<string, Usage7d> | undefined;
  mayReadAccount: boolean;
  /** The row a detail was opened from; it takes focus back. */
  returnTo: string | null;
  onOpen: (id: string) => void;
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
  const extrasOf = useLimitExtras(states);
  const subscriptions = states.filter(({ upstream }) =>
    isOAuthUpstreamKind(upstream.kind),
  );
  const keys = states.filter(
    ({ upstream }) => !isOAuthUpstreamKind(upstream.kind),
  );
  const providers = PROVIDER_FAMILIES.filter((provider) =>
    subscriptions.some((state) => state.provider === provider),
  );
  const shared = { width, mayReadAccount, onOpen };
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
