import type { LinkProps } from '@tanstack/react-router';
import { ArrowUp, ListFilter } from 'lucide-react';
import type React from 'react';
import { Fragment, memo, useMemo, useRef } from 'react';
import { eventTime } from '../../lib/api';
import {
  displayedSession,
  logicalSessionScope,
} from '../../lib/harnessIdentity';
import { type Numbers, useNumbers } from '../../lib/numbers';
import type { ProviderFamily } from '../../lib/providers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { serviceTierBadgeText } from '../../lib/reasoningTier';
import { useUpstreamType } from '../../lib/upstreamType';
import { scrollParentOf } from '../kit/scrollParent';
import { useElementWidth } from '../kit/useElementWidth';
import { CostCell, costSegments, knownCost } from './CostCell';
import { HelpIcon } from './HelpIcon';
import { LATENCY_RESPONSIBILITY_META } from './latency/computeStageGroups';
import { LatencyCell } from './latency/LatencyCell';
import { ProviderLogo } from './ProviderLogo';
import {
  Button,
  cx,
  EmptyState,
  Hint,
  SkeletonRow,
  Spinner,
} from './primitives';
import { RelativeTime } from './RelativeTime';
import { RequestEventInspector } from './RequestEventDrawer';
import {
  eventIdentity,
  promptTokens,
  providerForEvent,
  RESULT_TONE_CLASS,
  type RequestResult,
  requestResult,
  sessionFilterOf,
  shortModel,
  tookMs,
} from './requestResult';
import { SessionChip } from './SessionChip';
import { StackedBar } from './StackedBar';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
  TableRowLink,
} from './Table';
import { TokenCell, tokenSegments } from './TokenCell';
import { USAGE_CATEGORIES } from './usage/sliceColors';
import { isRequest, useOpenRequest, useRequestInUrl } from './useOpenRequest';

export { providerForEvent } from './requestResult';

export type RequestFilterField =
  'principal_id' | 'upstream_id' | 'session' | 'session_id' | 'model';
export type OnRequestFilter = (
  field: RequestFilterField,
  value: string,
  label: string,
) => void;

type ColumnKey =
  | 'time'
  | 'principal'
  | 'upstream'
  | 'route'
  | 'session'
  | 'model'
  | 'result'
  | 'took'
  | 'tokens'
  | 'cost';

const COLUMNS: Record<ColumnKey, { label: string; numeric?: boolean }> = {
  time: { label: 'Time' },
  principal: { label: 'Principal' },
  upstream: { label: 'Upstream' },
  route: { label: 'Principal, upstream' },
  session: { label: 'Session' },
  model: { label: 'Model' },
  result: { label: 'Status' },
  took: { label: 'Took', numeric: true },
  tokens: { label: 'Tokens', numeric: true },
  cost: { label: 'Cost', numeric: true },
};

/**
 * Rows follow the width of the table's own container. `line` is one line per
 * request with every figure in its own column; where that is too wide it gives
 * up Took, then Session. `double` puts the upstream under the principal.
 * `card` is for phones and narrow panes, without a header.
 */
type Layout = 'line' | 'double' | 'card';

/** Narrowest width in rem, and the width in a full 90rem page. */
type Widths = Partial<Record<ColumnKey, readonly [min: number, wide: number]>>;

/**
 * A larger text size moves on to the next layout earlier, because widths are in
 * rem. They never follow the content: columns stay put while requests come in,
 * and a long name is cut short, so every row keeps one height. Spare room goes
 * to names and status first; figures only need a little.
 */
const LINE: Widths = {
  time: [4, 5.25],
  principal: [6.375, 13],
  upstream: [10.3125, 16.5],
  // The ID, and beside it room for the filter button.
  session: [7.125, 8],
  model: [10.5625, 15.5],
  // "Sign-in rejected 401", the longest a row says.
  result: [8.25, 10],
  tokens: [10.75, 11.75],
  cost: [3.8125, 5.75],
  took: [3.1875, 4.75],
};
const { took: _took, ...LINE_NO_TOOK } = LINE;
const { session: _session, ...LINE_NO_SESSION } = LINE_NO_TOOK;
const DOUBLE: Widths = {
  time: [4, 5.25],
  route: [9, 14],
  model: [10.5625, 15.5],
  // The code goes under the words.
  result: [6.75, 10],
  tokens: [10.75, 11.75],
  cost: [3.8125, 5.75],
};

const STEPS: readonly { layout: Layout; widths: Widths }[] = [
  { layout: 'line', widths: LINE },
  { layout: 'line', widths: LINE_NO_TOOK },
  { layout: 'line', widths: LINE_NO_SESSION },
  { layout: 'double', widths: DOUBLE },
];
const CARD: { layout: Layout; widths: Widths } = { layout: 'card', widths: {} };

const rootFontSize = () =>
  typeof document === 'undefined'
    ? 16
    : Number.parseFloat(getComputedStyle(document.documentElement).fontSize) ||
      16;

const minWidthRem = (
  columns: readonly (readonly [min: number, wide: number])[],
) => columns.reduce((sum, [min]) => sum + min, 0);

/** Narrowest room in pixels where rows with every name still take one line. */
export function oneLineWidth(): number {
  return minWidthRem(Object.values(LINE_NO_SESSION)) * rootFontSize();
}

export interface RequestEventsTableProps {
  events: readonly RequestEventWithPhase[];
  principalNameMap: Map<string, string>;
  loading?: boolean;
  reservedRowCount?: number;
  emptyTitle?: string;
  emptyDescription?: string;
  /** Next step shown under the empty message, e.g. a link to the setup flow. */
  emptyAction?: React.ReactNode;
  /** Heading level of the empty-state title; match the surrounding outline. */
  emptyHeadingLevel?: 2 | 3 | 4;
  liveFlashIds?: Set<string>;
  showProviderLogo?: boolean;
  /**
   * Inventory-derived provider identity stays outside the table to avoid
   * coupling isolated request feeds to the upstream query.
   */
  providerByUpstream?: ReadonlyMap<string, ProviderFamily>;
  /** Active provider lens used to disambiguate shared request kinds. */
  providerScope?: ProviderFamily;
  /** Hide an entity the surrounding page already implies. */
  columns?: { principal?: boolean; upstream?: boolean };
  /** Ticking age instead of the clock, inspector over the page. For embedded feeds. */
  compact?: boolean;
  /** Requests held back while someone reads, offered in the header. */
  held?: { count: number; onShow: () => void };
  /**
   * Rows are in time order, so a heading names each day but today. Otherwise
   * every row carries its own date.
   */
  byDay?: boolean;
  sentinelRef?: React.RefObject<HTMLTableRowElement | null>;
  loadingMore?: boolean;
  hasMore?: boolean;
  /** Closes the list; says the history ends here unless given. */
  endNote?: React.ReactNode;
  /** Requests older than this are not searched yet; `null` when all are. */
  searchedToMs?: number | null;
  searchingOlder?: boolean;
  onSearchOlder?: () => void;
  /** Offers a filter button on principal, upstream, session and model cells. */
  onFilter?: OnRequestFilter;
  /**
   * The open request when the page places the inspector itself. Without
   * `onSelect` the table brings its own inspector and keeps the open request
   * in the URL, so Back closes it.
   */
  selectedId?: string | null;
  onSelect?: (id: string | null) => void;
}

/**
 * The short outcome on one line, with its code after it, or under it in rows
 * of two lines. The full words are for the pointer and assistive technology.
 */
function ResultText({
  result,
  layout,
}: {
  result: RequestResult;
  layout: Layout;
}) {
  // A card has no room for a code that only says all went well.
  const withCode =
    result.code !== null && (layout !== 'card' || result.kind !== 'ok');
  const full = withCode ? `${result.label} ${result.code}` : result.label;
  const row = withCode ? `${result.short} ${result.shortCode}` : result.short;
  const text = (
    <>
      {result.kind === 'progress' ? (
        <Spinner className="mr-1.5 inline-block size-3 align-[-1px] motion-reduce:animate-none" />
      ) : null}
      {result.short}
      {withCode ? (
        <>
          {' '}
          <span
            className={cx(
              'tabular-nums',
              layout !== 'card' && 'text-caption text-text-faint',
              layout === 'double' && 'block',
            )}
          >
            {result.shortCode}
          </span>
        </>
      ) : null}
    </>
  );
  return (
    <span
      className={cx(
        'relative whitespace-nowrap',
        layout === 'double' ? 'block leading-[1.125rem]' : 'leading-4',
        layout === 'card' && 'ml-auto shrink-0',
        RESULT_TONE_CLASS[result.tone],
      )}
      title={full}
    >
      {row === full ? (
        text
      ) : (
        <>
          <span aria-hidden="true">{text}</span>
          <span className="sr-only">{full}</span>
        </>
      )}
    </span>
  );
}

/**
 * Pointer shortcut on a hovered cell. Keyboard and touch users filter from the
 * inspector, so it takes no Tab or arrow stop.
 */
function FilterButton({
  field,
  value,
  label,
  onFilter,
}: {
  field: RequestFilterField;
  value: string | null | undefined;
  label: string | null | undefined;
  onFilter?: OnRequestFilter;
}) {
  if (!onFilter || !value) return null;
  const text = `Filter by ${label ?? value}`;
  return (
    <button
      type="button"
      tabIndex={-1}
      aria-label={text}
      title={text}
      onClick={() => onFilter(field, value, label ?? value)}
      className="absolute top-1/2 right-0 hidden size-6 -translate-y-1/2 items-center justify-center rounded-sm bg-raise-2 text-text-muted hover:text-text [@media(hover:hover)]:group-hover/cell:flex"
    >
      <ListFilter aria-hidden="true" className="size-3.5" strokeWidth={1.75} />
    </button>
  );
}

/** A hovered name is cut shorter instead of running under its filter button. */
const FILTER_ROOM = '[@media(hover:hover)]:group-hover/cell:pr-6';

interface RequestEventRowProps {
  event: RequestEventWithPhase;
  eventKey: string;
  layout: Layout;
  visible: readonly ColumnKey[];
  principalName: string | null;
  provider: ProviderFamily | null;
  showProviderLogo: boolean;
  showPrincipal: boolean;
  showUpstream: boolean;
  selected: boolean;
  flash: boolean;
  numbers: Numbers;
  /** Show the request's age, ticking, instead of the clock. */
  relative: boolean;
  /** "Claude Ultra", "API key"; null when unknown. */
  upstreamType: string | null;
  /** The date to print in the row, when no day heading gives it. */
  date: string | null;
  onOpen: (id: string) => void;
  onFilter?: OnRequestFilter;
}

const ROW_HEIGHT: Record<Layout, string> = {
  line: 'h-10!',
  double: 'h-14!',
  card: '',
};

/**
 * Text starts at the very edge of a row, so the focus outline reaches into the
 * gutter like the selected fill. An outline of the row itself would touch it.
 */
const ROW_FOCUS =
  "focus-visible:outline-none! [&:focus-visible>:first-child]:after:pointer-events-none [&:focus-visible>:first-child]:after:absolute [&:focus-visible>:first-child]:after:inset-y-0 [&:focus-visible>:first-child]:after:-left-2 [&:focus-visible>:first-child]:after:w-[calc(var(--row-width)+1rem)] [&:focus-visible>:first-child]:after:rounded-xs [&:focus-visible>:first-child]:after:outline-2 [&:focus-visible>:first-child]:after:-outline-offset-2 [&:focus-visible>:first-child]:after:outline-accent [&:focus-visible>:first-child]:after:content-['']";

const RequestEventRow = memo(function RequestEventRow({
  event,
  eventKey,
  layout,
  visible,
  principalName,
  provider,
  showProviderLogo,
  showPrincipal,
  showUpstream,
  selected,
  flash,
  numbers: n,
  relative,
  upstreamType,
  date,
  onOpen,
  onFilter,
}: RequestEventRowProps) {
  const result = requestResult(event, provider);
  const at = eventTime(event);
  const atSecs = at == null ? null : at.getTime() / 1000;
  const clock = n.clockTime(atSecs, { seconds: true });
  const upstreamName = event.upstream_name ?? null;
  const model = event.model ?? null;
  const tier = serviceTierBadgeText(event.service_tier);
  const isPartial = event._phase === 'partial';
  const { prompt, output, cached } = promptTokens(event);
  const hasTokens = prompt + output > 0;
  const cost = knownCost(event);
  const costText =
    cost === null
      ? null
      : `${isPartial ? 'Est. ' : ''}${cost.partial ? '+' : ''}${n.requestCost(cost.micros)}`;

  const principalText = principalName ?? <EmptyValue label="No principal" />;
  const upstreamText = upstreamName ?? <EmptyValue label="No upstream" />;
  // The whole width answers to the pointer, and a click still opens the row.
  const upstreamCell = (
    <Hint
      label={
        upstreamName === null ? null : (
          <>
            <span className="block">{upstreamName}</span>
            <span className="block text-text-muted">{upstreamType}</span>
          </>
        )
      }
      stopClickPropagation={false}
    >
      <span
        className={cx(
          layout === 'line'
            ? 'block truncate leading-10'
            : // Two lines still fit the fixed height of a two-line row.
              'line-clamp-2 leading-4 [overflow-wrap:anywhere]',
          onFilter && layout !== 'card' && FILTER_ROOM,
        )}
      >
        {upstreamText}
      </span>
    </Hint>
  );
  const time = relative ? (
    <RelativeTime ts={at} className="cursor-[inherit]!" />
  ) : date ? (
    `${date}, ${clock}`
  ) : (
    clock
  );
  const sessionFilter = sessionFilterOf(event);
  const session = (
    <SessionChip
      sessionId={displayedSession(event)}
      colorKey={logicalSessionScope(event)?.key}
    />
  );
  const modelText = (
    <span
      className={cx(
        'flex min-w-0 items-baseline gap-2',
        layout === 'card' ? 'justify-end' : onFilter && FILTER_ROOM,
      )}
    >
      {showProviderLogo && provider != null ? (
        <ProviderLogo
          className="shrink-0 self-center text-text-muted"
          provider={provider}
          size={14}
        />
      ) : null}
      <span
        className={
          layout === 'card'
            ? 'min-w-0 [overflow-wrap:anywhere]'
            : 'min-w-0 truncate'
        }
        title={[model, tier].filter(Boolean).join(', ') || undefined}
      >
        {model != null ? (
          <span className="font-mono text-data">{shortModel(model)}</span>
        ) : (
          <EmptyValue label="No model" />
        )}
        {tier ? (
          <span className="text-caption text-text-faint"> {tier}</span>
        ) : null}
      </span>
    </span>
  );

  const rowProps = {
    selected,
    link: { to: '/logs', search: { request: eventKey } } as LinkProps,
    onOpen: () => onOpen(eventKey),
    'data-request-id': eventKey,
  };

  if (layout === 'card') {
    const both = showPrincipal && showUpstream;
    return (
      <TableRow
        {...rowProps}
        className={cx(
          ROW_FOCUS,
          'gate-card block h-auto! scroll-my-24! py-2.5',
          flash && 'flash-in',
        )}
      >
        <td className="block p-0">
          <span className="flex items-baseline gap-x-3">
            <span
              className="min-w-0 truncate font-medium text-text"
              title={
                (showPrincipal ? principalName : upstreamName) ?? undefined
              }
            >
              {showPrincipal ? principalText : upstreamText}
            </span>
            <ResultText result={result} layout={layout} />
          </span>
          <span className="mt-0.5 flex flex-wrap items-baseline justify-between gap-x-3 text-text-muted">
            {both ? (
              <span className="min-w-0 [overflow-wrap:anywhere]">
                {upstreamText}
              </span>
            ) : null}
            <span className={cx('min-w-0', both && 'ml-auto')}>
              {modelText}
            </span>
          </span>
          {hasTokens || costText ? (
            <span className="mt-0.5 grid grid-cols-[minmax(0,1fr)_max-content] gap-x-6">
              <span className="min-w-0">
                <span className="flex flex-wrap items-baseline gap-x-3 tabular-nums">
                  {hasTokens ? (
                    <span>
                      {n.compact(prompt)}
                      <span aria-hidden="true" className="px-1 text-text-faint">
                        →
                      </span>
                      <span className="sr-only"> tokens in, </span>
                      {n.compact(output)}
                      <span className="sr-only"> out</span>
                    </span>
                  ) : (
                    <EmptyValue label="No tokens" />
                  )}
                  {cached == null ? null : (
                    <span>
                      {n.share(cached)}
                      <span className="text-text-muted"> cache hit</span>
                    </span>
                  )}
                </span>
                <StackedBar
                  size="xs"
                  className="mt-0.5"
                  segments={tokenSegments(event)}
                />
              </span>
              <span className="min-w-16 text-right tabular-nums">
                {costText ?? <EmptyValue label="No cost recorded" />}
                <StackedBar
                  size="xs"
                  className="mt-0.5"
                  segments={costSegments(event)}
                />
              </span>
            </span>
          ) : null}
          <span className="mt-1 flex flex-wrap items-baseline gap-x-3 text-caption text-text-faint">
            <TableRowLink className="tabular-nums">{time}</TableRowLink>
            <span className="flex w-20">{session}</span>
            <span className="ml-auto tabular-nums">
              {n.latency(tookMs(event))}
            </span>
          </span>
        </td>
      </TableRow>
    );
  }

  const cells: Record<ColumnKey, () => React.ReactNode> = {
    time: () => (
      <TableCell
        key="time"
        className={cx(
          'tabular-nums text-text-muted',
          date ? 'leading-4' : 'whitespace-nowrap',
        )}
      >
        <TableRowLink>{time}</TableRowLink>
      </TableCell>
    ),
    principal: () => (
      <TableCell key="principal" className="group/cell relative font-medium">
        <span
          className={cx('block truncate', onFilter && FILTER_ROOM)}
          title={principalName ?? undefined}
        >
          {principalText}
        </span>
        <FilterButton
          field="principal_id"
          value={event.principal_id}
          label={principalName}
          onFilter={onFilter}
        />
      </TableCell>
    ),
    upstream: () => (
      <TableCell key="upstream" className="group/cell relative">
        {upstreamCell}
        <FilterButton
          field="upstream_id"
          value={event.upstream_id}
          label={upstreamName}
          onFilter={onFilter}
        />
      </TableCell>
    ),
    route: () => (
      <TableCell key="route">
        {showPrincipal ? (
          <span className="group/cell relative block font-medium">
            <span
              className={cx('block truncate', onFilter && FILTER_ROOM)}
              title={principalName ?? undefined}
            >
              {principalText}
            </span>
            <FilterButton
              field="principal_id"
              value={event.principal_id}
              label={principalName}
              onFilter={onFilter}
            />
          </span>
        ) : null}
        {showUpstream ? (
          <span
            className={cx(
              'group/cell relative block',
              showPrincipal
                ? 'text-caption text-text-faint'
                : 'font-medium text-text',
            )}
          >
            {upstreamCell}
            <FilterButton
              field="upstream_id"
              value={event.upstream_id}
              label={upstreamName}
              onFilter={onFilter}
            />
          </span>
        ) : null}
      </TableCell>
    ),
    session: () => (
      <TableCell key="session" className="group/cell relative">
        <span className="flex w-20">{session}</span>
        <FilterButton
          field={sessionFilter?.field ?? 'session'}
          value={sessionFilter?.value}
          label="this session"
          onFilter={onFilter}
        />
      </TableCell>
    ),
    model: () => (
      <TableCell key="model" className="group/cell relative">
        {modelText}
        <FilterButton
          field="model"
          value={model}
          label={model}
          onFilter={onFilter}
        />
      </TableCell>
    ),
    result: () => (
      <TableCell key="result">
        <ResultText result={result} layout={layout} />
      </TableCell>
    ),
    took: () =>
      isPartial ? (
        <TableCell key="took" numeric>
          {n.latency(tookMs(event))}
        </TableCell>
      ) : (
        <LatencyCell key="took" event={event} />
      ),
    tokens: () => <TokenCell key="tokens" event={event} />,
    cost: () => <CostCell key="cost" event={event} isPartial={isPartial} />,
  };

  return (
    <TableRow
      {...rowProps}
      dense={layout === 'line'}
      className={cx(
        ROW_FOCUS,
        ROW_HEIGHT[layout],
        // Clear of the pinned header and day above, the phone bar below.
        'scroll-mt-[calc(var(--shell-top)+4rem)]! scroll-mb-[calc(var(--shell-bottom)+0.5rem)]!',
        flash && 'flash-in',
      )}
    >
      {visible.map((key) => cells[key]())}
    </TableRow>
  );
});

const TOOK_LEGEND = [
  ...(
    [
      'downstream',
      'cc-lb',
      'upstream-net',
      'upstream-wait',
      'live-session',
    ] as const
  ).map((key) => LATENCY_RESPONSIBILITY_META[key]),
  {
    ...LATENCY_RESPONSIBILITY_META.unattributed,
    label: 'Response body or not measured',
  },
];
// Writes of any length share two colours, so two names cover them.
const USAGE_LEGEND = [
  ...USAGE_CATEGORIES.filter(({ key }) => !key.startsWith('cache_write')),
];

/** What the colours of the bars stand for, once per table. */
function BarLegend({ withTook }: { withTook: boolean }) {
  const groups = [
    { label: 'Tokens in → out, and cost', items: USAGE_LEGEND },
    ...(withTook ? [{ label: 'Took', items: TOOK_LEGEND }] : []),
  ];
  return (
    <HelpIcon
      label="Bar colours"
      text={groups.map((group) => (
        <span key={group.label} className="block not-first:mt-2">
          <span className="block font-medium">{group.label}</span>
          {group.items.map(({ label, color }) => (
            <span key={label} className="flex items-center gap-2">
              <span
                aria-hidden="true"
                className={cx(
                  'size-2 shrink-0 rounded-xs forced-color-adjust-none',
                  color.startsWith('bg-') && color,
                )}
                style={
                  color.startsWith('bg-')
                    ? undefined
                    : { backgroundColor: color }
                }
              />
              {label}
            </span>
          ))}
        </span>
      ))}
    />
  );
}

const principalNameOf = (
  event: RequestEventWithPhase | null,
  names: ReadonlyMap<string, string>,
): string | null =>
  (event?.principal_id && names.get(event.principal_id)) ||
  event?.principal_id ||
  null;

const RequestRows = memo(function RequestRows({
  events,
  principalNameMap,
  loading = false,
  reservedRowCount = 5,
  emptyTitle = 'No requests',
  emptyDescription,
  emptyAction,
  emptyHeadingLevel,
  liveFlashIds,
  showProviderLogo = true,
  columns,
  compact = false,
  held,
  byDay = true,
  sentinelRef,
  loadingMore,
  hasMore,
  endNote = 'No older requests',
  searchedToMs = null,
  searchingOlder = false,
  onSearchOlder,
  providerByUpstream,
  providerScope,
  onFilter,
  selectedId = null,
  onSelect,
}: RequestEventsTableProps & {
  onSelect: NonNullable<RequestEventsTableProps['onSelect']>;
}) {
  const numbers = useNumbers();
  const typeOf = useUpstreamType();
  const [frameRef, width] = useElementWidth<HTMLDivElement>();
  const showPrincipal = columns?.principal ?? true;
  const showUpstream = columns?.upstream ?? true;

  // Not measured yet, e.g. inside a hidden panel: the full set.
  const widthRem =
    width === 0 ? Number.POSITIVE_INFINITY : width / rootFontSize();
  const { layout, visible, widths } = useMemo(() => {
    const own = ({ widths: all }: (typeof STEPS)[number]) =>
      (Object.entries(all) as [ColumnKey, readonly [number, number]][]).filter(
        ([key]) =>
          (key !== 'principal' || showPrincipal) &&
          (key !== 'upstream' || showUpstream),
      );
    const step =
      STEPS.find(
        (candidate) =>
          minWidthRem(own(candidate).map(([, range]) => range)) <= widthRem,
      ) ?? CARD;
    const columns = own(step);
    let spare = widthRem;
    let growth = 0;
    for (const [, [min, wide]] of columns) {
      spare -= min;
      growth += wide - min;
    }
    const grown = Number.isFinite(spare) ? spare / growth : 0;
    return {
      layout: step.layout,
      visible: columns.map(([key]) => key),
      widths: columns.map(
        ([key, [min, wide]]) => [key, min + (wide - min) * grown] as const,
      ),
    };
  }, [showPrincipal, showUpstream, widthRem]);

  const dayOf = (event: RequestEventWithPhase): string => {
    const at = eventTime(event);
    return at == null ? 'Today' : numbers.dayLabel(at.getTime() / 1000);
  };
  const colSpan = layout === 'card' ? 1 : visible.length;
  const headLabel = (key: ColumnKey): string =>
    key === 'route' && !showPrincipal
      ? 'Upstream'
      : key === 'route' && !showUpstream
        ? 'Principal'
        : COLUMNS[key].label;
  const searchedTo =
    searchedToMs === null ? null : (
      <time
        dateTime={new Date(searchedToMs).toISOString()}
        className="tabular-nums"
      >
        {numbers.momentLabel(searchedToMs / 1000)}
      </time>
    );
  const searchOlder = (
    <Button loading={searchingOlder} onClick={onSearchOlder}>
      Search older
    </Button>
  );
  const showHeld =
    held && held.count > 0 ? (
      <Button
        className={cx(
          'touch-target -ml-1 h-7! min-h-7! gap-1! px-1.5! text-body-sm! whitespace-nowrap!',
          layout === 'card' && 'pointer-events-auto shadow-overlay',
        )}
        aria-label={`${held.count} new ${held.count === 1 ? 'request' : 'requests'}, show`}
        onClick={held.onShow}
      >
        {/* Two digits need the arrow's room. */}
        {layout === 'double' || held.count > 9 ? null : (
          <ArrowUp aria-hidden="true" className="size-3.5!" strokeWidth={2} />
        )}
        {`${held.count > 99 ? '99+' : held.count} new`}
      </Button>
    ) : null;

  return (
    <div
      ref={frameRef}
      data-rows={layout === 'card' ? 'cards' : 'lines'}
      className="min-w-0"
      style={{ '--row-width': `${width}px` } as React.CSSProperties}
    >
      {layout === 'card' && events.length > 0 ? (
        // Above the first row, which would cover the lower half of the target.
        <div
          className={cx(
            'relative z-10 flex items-center justify-end gap-1 pr-1 text-caption text-text-faint',
            // The box of an embedded feed cuts the target off above.
            compact && 'max-lg:min-h-11',
          )}
        >
          Bar colours
          <BarLegend withTook={false} />
        </div>
      ) : null}
      {layout === 'card' && showHeld ? (
        <div className="pointer-events-none sticky top-[calc(var(--shell-top)+0.5rem)] z-20 flex h-0 justify-center">
          {showHeld}
        </div>
      ) : null}
      <Table
        aria-label="Requests"
        aria-busy={loading || undefined}
        className={cx(
          layout === 'card'
            ? 'block'
            : 'table-fixed [&_td]:py-0 [&_td>button]:min-w-0! [&_td>button]:px-0! [&_td>span.block]:min-w-0! [&_td>span.block]:px-0! [&_td]:px-[5px] [&_th]:px-[5px] [&_td:first-child]:pl-0 [&_td:last-child]:pr-0 [&_th:first-child]:pl-0 [&_th:last-child]:pr-0',
        )}
      >
        {layout === 'card' ? null : (
          <colgroup>
            {widths.map(([key, value]) => (
              <col key={key} style={{ width: `${value}rem` }} />
            ))}
          </colgroup>
        )}
        {layout === 'card' ? null : (
          <TableHead className="top-(--shell-top)!">
            <tr>
              {visible.map((key) => (
                <TableHeadCell key={key} numeric={COLUMNS[key].numeric}>
                  {key === 'tokens' ? (
                    <span className="inline-flex items-center gap-1">
                      <BarLegend withTook={visible.includes('took')} />
                      {headLabel(key)}
                    </span>
                  ) : (
                    (key === 'time' && showHeld) || headLabel(key)
                  )}
                </TableHeadCell>
              ))}
            </tr>
          </TableHead>
        )}
        <tbody className={cx(layout === 'card' && 'block')}>
          {loading ? (
            Array.from({ length: reservedRowCount }, (_, index) => (
              <SkeletonRow
                key={index}
                cols={colSpan}
                className={cx(
                  layout === 'line' && 'h-10',
                  layout === 'double' && 'h-14',
                  layout === 'card' && 'flex h-28 items-center',
                )}
                cellClassNames={
                  layout === 'card' ? ['block flex-1 px-0!'] : undefined
                }
                skeletonClassNames={
                  layout === 'card'
                    ? ['h-16 w-full']
                    : visible.map((key) =>
                        COLUMNS[key].numeric ? 'w-3/5 ml-auto' : 'w-4/5',
                      )
                }
              />
            ))
          ) : events.length > 0 ? (
            events.map((event, index) => {
              const key = eventIdentity(event);
              const day = dayOf(event);
              const newDay =
                byDay &&
                (index === 0
                  ? day !== 'Today'
                  : day !== dayOf(events[index - 1]));
              return (
                <Fragment key={key}>
                  {newDay ? (
                    <tr
                      className={cx(
                        layout === 'card' && 'block',
                        // Stays under the header until the next day replaces it.
                        !compact &&
                          (layout === 'card'
                            ? 'sticky top-(--shell-top) z-[9]'
                            : 'sticky top-[calc(var(--shell-top)+2rem)] z-[9]'),
                      )}
                    >
                      <th
                        scope="colgroup"
                        colSpan={colSpan}
                        className={cx(
                          'h-7 bg-bg px-0! text-left text-caption font-medium text-text-muted',
                          layout === 'card' && 'block py-1.5',
                        )}
                      >
                        {day}
                      </th>
                    </tr>
                  ) : null}
                  <RequestEventRow
                    event={event}
                    eventKey={key}
                    layout={layout}
                    visible={visible}
                    principalName={principalNameOf(event, principalNameMap)}
                    provider={providerForEvent(
                      event,
                      providerByUpstream,
                      providerScope,
                    )}
                    showProviderLogo={showProviderLogo}
                    showPrincipal={showPrincipal}
                    showUpstream={showUpstream}
                    selected={isRequest(event, selectedId)}
                    flash={liveFlashIds?.has(key) ?? false}
                    numbers={numbers}
                    relative={compact}
                    upstreamType={
                      event.upstream_id ? typeOf(event.upstream_id) : null
                    }
                    date={byDay || day === 'Today' ? null : day}
                    onOpen={onSelect}
                    onFilter={onFilter}
                  />
                </Fragment>
              );
            })
          ) : (
            <tr className={cx(layout === 'card' && 'block')}>
              <td
                colSpan={colSpan}
                className={cx(layout === 'card' && 'block')}
              >
                {searchedTo === null ? (
                  <EmptyState
                    title={emptyTitle}
                    description={emptyDescription}
                    action={emptyAction}
                    headingLevel={emptyHeadingLevel}
                  />
                ) : (
                  <EmptyState
                    title={
                      <span role="status">No matches since {searchedTo}</span>
                    }
                    action={searchOlder}
                    headingLevel={emptyHeadingLevel}
                  />
                )}
              </td>
            </tr>
          )}
          {events.length > 0 && (sentinelRef || searchedTo !== null) ? (
            <tr ref={sentinelRef} className={cx(layout === 'card' && 'block')}>
              <td
                colSpan={colSpan}
                className={cx(
                  'py-4 text-caption text-text-faint',
                  layout === 'card' && 'block',
                )}
              >
                {searchedTo !== null ? (
                  <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
                    <span role="status">Searched back to {searchedTo}</span>
                    {searchOlder}
                  </div>
                ) : loadingMore ? (
                  'Loading'
                ) : hasMore ? (
                  ''
                ) : (
                  endNote
                )}
              </td>
            </tr>
          ) : null}
        </tbody>
      </Table>
    </div>
  );
});

/** The rows with an inspector of their own; the open request is in the URL. */
function InspectedRequestRows(props: RequestEventsTableProps) {
  const { events, loading = false, compact = false, principalNameMap } = props;
  const rootRef = useRef<HTMLDivElement>(null);
  const [openId, open] = useRequestInUrl(() => {
    const boxes = new Set([
      scrollParentOf(rootRef.current),
      scrollParentOf(null),
    ]);
    const places = [...boxes].map((box) => [box, box.scrollTop] as const);
    return () => {
      for (const [box, top] of places) box.scrollTop = top;
    };
  });
  const { event, lookup, retryLookup } = useOpenRequest(
    openId,
    events,
    loading,
  );
  // Closing clears the URL first, so focus needs the last open request.
  const lastOpenRef = useRef<string | null>(null);
  if (openId) lastOpenRef.current = event ? eventIdentity(event) : openId;
  const at = events.findIndex((row) => isRequest(row, openId));
  return (
    <RequestEventInspector
      event={event}
      lookup={lookup}
      onRetryLookup={retryLookup}
      principalName={principalNameOf(event, principalNameMap)}
      providerByUpstream={props.providerByUpstream}
      providerScope={props.providerScope}
      onClose={() => open(null)}
      onStep={(direction) => {
        const next = events[at + direction];
        if (at >= 0 && next) open(eventIdentity(next));
      }}
      canStep={{
        previous: at > 0,
        next: at >= 0 && at < events.length - 1,
      }}
      returnFocus={() => findRequestRow(rootRef.current, lastOpenRef.current)}
      minMain={compact ? Number.POSITIVE_INFINITY : oneLineWidth()}
    >
      <div ref={rootRef}>
        <RequestRows {...props} selectedId={openId} onSelect={open} />
      </div>
    </RequestEventInspector>
  );
}

/** Requests as rows. See `selectedId` for who shows the open one. */
export function RequestEventsTable(props: RequestEventsTableProps) {
  const { onSelect } = props;
  return onSelect ? (
    <RequestRows {...props} onSelect={onSelect} />
  ) : (
    <InspectedRequestRows {...props} />
  );
}

/** The row of a request inside `root`, to hand focus back to it. */
export function findRequestRow(
  root: HTMLElement | null,
  id: string | null,
): HTMLElement | null {
  if (!root || !id) return null;
  return root.querySelector<HTMLElement>(
    `[data-request-id="${CSS.escape(id)}"]`,
  );
}
