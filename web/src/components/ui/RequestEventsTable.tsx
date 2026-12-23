import { ArrowUp, ListFilter } from 'lucide-react';
import type React from 'react';
import { Fragment, memo, useCallback, useMemo, useRef, useState } from 'react';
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
import { useElementWidth } from '../kit/useElementWidth';
import { CostCell, costSegments } from './CostCell';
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
  kindLabel,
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
} from './Table';
import { TokenCell, tokenSegments } from './TokenCell';
import { USAGE_CATEGORIES } from './usage/sliceColors';

export { providerForEvent } from './requestResult';

export type RequestDensity = 'quiet' | 'detailed';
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
  | 'kind'
  | 'model'
  | 'result'
  | 'took'
  | 'cached'
  | 'tokens'
  | 'cost';

const COLUMNS: Record<ColumnKey, { label: string; numeric?: boolean }> = {
  time: { label: 'Time' },
  principal: { label: 'Principal' },
  upstream: { label: 'Upstream' },
  route: { label: 'Principal, upstream' },
  session: { label: 'Session' },
  kind: { label: 'Kind' },
  model: { label: 'Model' },
  result: { label: 'Status' },
  took: { label: 'Took', numeric: true },
  cached: { label: 'Cache hit', numeric: true },
  tokens: { label: 'Tokens in → out', numeric: true },
  cost: { label: 'Cost', numeric: true },
};

/**
 * Rows follow the width of the table's own container. `line` is one line per
 * request with every figure in its own column; where that is too wide it gives
 * up Took, then Session. `double` puts the upstream under the principal and the
 * kind under the model. `card` is for phones and narrow panes, without a header.
 */
type Layout = 'line' | 'double' | 'card';

type Widths = Partial<Record<ColumnKey, number>>;

/**
 * Column widths in rem, so a larger text size moves on earlier. They never
 * follow the content: columns stay put while requests come in, and a long name
 * is cut short, so every row keeps one height.
 */
const LINE: Widths = {
  time: 4,
  principal: 7.5,
  upstream: 10.3125,
  session: 5.625,
  kind: 6,
  model: 10.5625,
  result: 6.75,
  tokens: 6.75,
  cached: 3.875,
  cost: 3.8125,
  took: 3.1875,
};
// A 1280px window has room for every name in full only without slack.
const { took: _took, ...LINE_NO_TOOK } = { ...LINE, kind: 5.5, cost: 3.5 };
const { session: _session, ...LINE_NO_SESSION } = LINE_NO_TOOK;
const DOUBLE: Widths = {
  time: 4,
  route: 8,
  model: 9.5,
  result: 6.75,
  tokens: 6.5,
  cached: 4,
  cost: 4,
};
const STEPS: readonly { layout: Layout; widths: Widths }[] = [
  { layout: 'line', widths: LINE },
  { layout: 'line', widths: LINE_NO_TOOK },
  { layout: 'line', widths: LINE_NO_SESSION },
  { layout: 'double', widths: DOUBLE },
];
const CARD: { layout: Layout; widths: Widths } = { layout: 'card', widths: {} };
/** The detailed token cell states the cache hit itself. */
const DETAILED_TOKENS_REM = 11.75;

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
  /** `detailed` draws what each figure is made of. `compact` is always quiet. */
  density?: RequestDensity;
  /**
   * Rows are in time order, so a heading names each day but today. Otherwise
   * every row carries its own date.
   */
  byDay?: boolean;
  sentinelRef?: React.RefObject<HTMLTableRowElement | null>;
  loadingMore?: boolean;
  hasMore?: boolean;
  /** Offers a filter button on principal, upstream, session and model cells. */
  onFilter?: OnRequestFilter;
  /**
   * The open request when the page places the inspector itself. Without
   * `onSelect` the table keeps the selection and brings its own inspector.
   */
  selectedId?: string | null;
  onSelect?: (id: string | null) => void;
}

/** Characters of a result that fit one line of the two-line rows. */
const ONE_LINE_RESULT = 14;

function ResultText({
  result,
  stacked,
}: {
  result: RequestResult;
  stacked: boolean;
}) {
  // A label that needs two lines takes the code along on its second.
  const inline = !stacked || result.label.length > ONE_LINE_RESULT;
  const text = (
    <span className={RESULT_TONE_CLASS[result.tone]}>
      {result.kind === 'progress' ? (
        <Spinner className="mr-1.5 inline-block size-3 align-[-1px] motion-reduce:animate-none" />
      ) : null}
      {result.label}
    </span>
  );
  const code = result.code ? (
    <span
      className={cx(
        'whitespace-nowrap text-caption tabular-nums text-text-faint',
        !inline && 'block',
      )}
    >
      {result.code}
    </span>
  ) : null;
  return (
    // As many lines as the row's fixed height holds.
    <span
      className={cx(
        '[overflow-wrap:anywhere]',
        stacked ? 'line-clamp-3 leading-[1.125rem]' : 'line-clamp-2 leading-4',
      )}
      title={result.code ? `${result.label} ${result.code}` : result.label}
    >
      {text}
      {inline ? ' ' : null}
      {code}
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

/** "55.3k → 928", the arrow in one column over all rows. */
function TokenFigures({
  event,
  numbers: n,
  className,
}: {
  event: RequestEventWithPhase;
  numbers: Numbers;
  className?: string;
}) {
  const { prompt, output } = promptTokens(event);
  if (prompt + output === 0) return <EmptyValue label="No tokens" />;
  return (
    <span
      className={cx('tabular-nums', className)}
      title={`${n.exact(prompt)} in, ${n.exact(output)} out`}
    >
      {n.compact(prompt)}
      <span aria-hidden="true" className="px-1 text-text-faint">
        →
      </span>
      <span className="sr-only"> in, </span>
      <span className="inline-block min-w-[4.5ch]">{n.compact(output)}</span>
      <span className="sr-only"> out</span>
    </span>
  );
}

/** Duration over a bar on the scale all listed rows share. */
function TookFigure({
  event,
  maxMs,
  numbers,
}: {
  event: RequestEventWithPhase;
  maxMs: number;
  numbers: Numbers;
}) {
  const ms = tookMs(event);
  return (
    <span className="relative block">
      <span className="block leading-5">
        {ms == null ? <EmptyValue label="Not recorded" /> : numbers.latency(ms)}
      </span>
      <span
        aria-hidden="true"
        data-cell-bar=""
        className="absolute inset-x-0 -bottom-1 flex h-[3px] justify-end"
      >
        {ms != null && maxMs > 0 ? (
          <span
            className="block h-full min-w-px rounded-xs bg-text-faint/60 forced-colors:bg-[CanvasText]"
            style={{ width: `${Math.min(100, (ms / maxMs) * 100)}%` }}
          />
        ) : null}
      </span>
    </span>
  );
}

interface RequestEventRowProps {
  event: RequestEventWithPhase;
  eventKey: string;
  layout: Layout;
  density: RequestDensity;
  visible: readonly ColumnKey[];
  principalName: string | null;
  provider: ProviderFamily | null;
  showProviderLogo: boolean;
  showPrincipal: boolean;
  showUpstream: boolean;
  selected: boolean;
  flash: boolean;
  maxTookMs: number;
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

const ROW_HEIGHT: Record<RequestDensity, Record<Layout, string>> = {
  quiet: { line: 'h-10!', double: 'h-14!', card: '' },
  detailed: { line: 'h-10!', double: 'h-16!', card: '' },
};

const RequestEventRow = memo(function RequestEventRow({
  event,
  eventKey,
  layout,
  density,
  visible,
  principalName,
  provider,
  showProviderLogo,
  showPrincipal,
  showUpstream,
  selected,
  flash,
  maxTookMs,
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
  const kind = kindLabel(event);
  const tier = serviceTierBadgeText(event.service_tier);
  const isPartial = event._phase === 'partial';
  const { prompt, output, cached } = promptTokens(event);
  const hasTokens = prompt + output > 0;
  const costText =
    event.cost_usd_micros == null
      ? null
      : `${isPartial ? 'Est. ' : ''}${n.requestCost(event.cost_usd_micros)}`;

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
      <span className={cx('block truncate', layout === 'line' && 'leading-10')}>
        {upstreamText}
      </span>
    </Hint>
  );
  const time = relative ? (
    <RelativeTime compact ts={at} className="cursor-[inherit]!" />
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
  const kindText = kind ?? <EmptyValue label="No kind recorded" />;
  const modelText = (
    <span
      className={cx(
        'flex min-w-0 items-baseline gap-2',
        layout === 'card' && 'justify-end',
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
    onOpen: () => onOpen(eventKey),
    'data-request-id': eventKey,
  };

  if (layout === 'card') {
    const both = showPrincipal && showUpstream;
    const detailed = density === 'detailed';
    const mixes = detailed
      ? [
          { label: 'Token mix', segments: tokenSegments(event) },
          { label: 'Cost mix', segments: costSegments(event) },
        ].filter(({ segments }) => segments.some(({ value }) => value > 0))
      : [];
    return (
      <TableRow
        {...rowProps}
        className={cx(
          'gate-card block h-auto! scroll-my-24 py-2.5',
          flash && 'flash-in',
        )}
      >
        <td className="block p-0">
          <span className="flex flex-wrap items-baseline justify-between gap-x-3">
            <span className="min-w-0 font-medium text-text [overflow-wrap:anywhere]">
              {showPrincipal ? principalText : upstreamText}
            </span>
            <span
              className={cx(
                'ml-auto text-right',
                RESULT_TONE_CLASS[result.tone],
              )}
            >
              {result.kind === 'progress' ? (
                <Spinner className="mr-1.5 inline-block size-3 align-[-1px] motion-reduce:animate-none" />
              ) : null}
              {result.label}
              {result.kind === 'ok' || !result.code ? null : ` ${result.code}`}
            </span>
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
            <span className="mt-0.5 flex flex-wrap items-baseline justify-between gap-x-3">
              <span className="flex flex-wrap items-baseline gap-x-3">
                <TokenFigures event={event} numbers={n} />
                {cached == null ? null : (
                  <span className="tabular-nums">
                    {n.share(cached)}
                    <span className="text-text-muted"> cache hit</span>
                  </span>
                )}
              </span>
              <span className="ml-auto tabular-nums">
                {costText ?? <EmptyValue label="No cost recorded" />}
              </span>
            </span>
          ) : null}
          <span className="mt-1 flex flex-wrap items-baseline gap-x-3 text-caption text-text-faint">
            <span className="tabular-nums">{time}</span>
            <span>{kindText}</span>
            <span className="flex w-20">{session}</span>
            <span className="ml-auto tabular-nums">
              {n.latency(tookMs(event))}
            </span>
          </span>
          {mixes.map(({ label, segments }) => (
            <span
              key={label}
              className="mt-1 grid grid-cols-[4.5rem_minmax(0,1fr)] items-center text-caption text-text-faint"
            >
              {label}
              <StackedBar
                size="xs"
                segments={segments}
                ariaLabel={`${label}: ${segments
                  .filter(({ value }) => value > 0)
                  .map(({ label: name }) => name)
                  .join(', ')}`}
              />
            </span>
          ))}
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
        {time}
      </TableCell>
    ),
    principal: () => (
      <TableCell key="principal" className="group/cell relative font-medium">
        <span className="block truncate" title={principalName ?? undefined}>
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
            <span className="block truncate" title={principalName ?? undefined}>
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
    kind: () => (
      <TableCell key="kind" className="text-text-muted">
        {kindText}
      </TableCell>
    ),
    model: () => (
      <TableCell key="model" className="group/cell relative">
        {modelText}
        {layout === 'double' ? (
          <span className="block text-caption text-text-faint">{kindText}</span>
        ) : null}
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
        <ResultText result={result} stacked={layout === 'double'} />
      </TableCell>
    ),
    took: () =>
      density === 'detailed' && !isPartial ? (
        <LatencyCell key="took" event={event} />
      ) : (
        <TableCell key="took" numeric>
          <TookFigure event={event} maxMs={maxTookMs} numbers={n} />
        </TableCell>
      ),
    cached: () => (
      <TableCell key="cached" numeric>
        {cached == null ? <EmptyValue label="No prompt" /> : n.share(cached)}
      </TableCell>
    ),
    tokens: () =>
      density === 'detailed' ? (
        <TokenCell key="tokens" event={event} />
      ) : (
        <TableCell key="tokens" numeric>
          <TokenFigures event={event} numbers={n} />
        </TableCell>
      ),
    cost: () =>
      density === 'detailed' ? (
        <CostCell key="cost" event={event} isPartial={isPartial} />
      ) : (
        <TableCell key="cost" numeric className="whitespace-normal!">
          {costText ?? <EmptyValue label="No cost recorded" />}
        </TableCell>
      ),
  };

  return (
    <TableRow
      {...rowProps}
      dense={layout === 'line'}
      className={cx(
        ROW_HEIGHT[density][layout],
        // Clear of the pinned header and day above, the phone bar below.
        'scroll-mt-[calc(var(--shell-top)+4rem)] scroll-mb-[calc(var(--shell-bottom)+0.5rem)]',
        flash && 'flash-in',
      )}
    >
      {visible.map((key) => cells[key]())}
    </TableRow>
  );
});

const TOOK_LEGEND = [
  ...(['downstream', 'cc-lb', 'upstream-net', 'upstream-wait'] as const).map(
    (key) => LATENCY_RESPONSIBILITY_META[key],
  ),
  {
    ...LATENCY_RESPONSIBILITY_META.unattributed,
    label: 'Response body or not measured',
  },
];
const ALWAYS_IN_LEGEND = new Set(['Cache read', 'Input', 'Output']);

/**
 * What the segment colours of the detailed density stand for. Kinds of cache
 * write share two hues, so it lists the ones these rows have, under the names
 * their breakdowns use.
 */
function DetailedLegend({
  events,
  tokensOnly,
}: {
  events: readonly RequestEventWithPhase[];
  tokensOnly: boolean;
}) {
  const usage = useMemo(() => {
    const items = new Map<string, { label: string; color: string }>(
      USAGE_CATEGORIES.map((category) => [category.label, category]),
    );
    const present = new Set(ALWAYS_IN_LEGEND);
    for (const event of events) {
      for (const segment of tokenSegments(event)) {
        if (segment.value <= 0) continue;
        items.set(segment.label, segment);
        present.add(segment.label);
      }
    }
    return [...items.values()].filter((item) => present.has(item.label));
  }, [events]);
  const groups = [
    ...(tokensOnly ? [] : [{ label: 'Took', items: TOOK_LEGEND }]),
    {
      label: tokensOnly ? 'Token and cost mix' : 'Tokens and cost',
      items: usage,
    },
  ];
  return (
    <div className="mb-2 flex flex-wrap gap-x-8 gap-y-1.5 text-caption text-text-muted">
      {groups.map((group) => (
        <dl
          key={group.label}
          className="m-0 flex flex-wrap items-center gap-x-3 gap-y-1"
        >
          <dt className="text-text-faint">{group.label}</dt>
          {group.items.map((item) => (
            <dd key={item.label} className="m-0 flex items-center gap-1.5">
              <span
                aria-hidden="true"
                className={cx(
                  'size-2 rounded-xs forced-color-adjust-none',
                  item.color.startsWith('bg-') && item.color,
                )}
                style={
                  item.color.startsWith('bg-')
                    ? undefined
                    : { backgroundColor: item.color }
                }
              />
              {item.label}
            </dd>
          ))}
        </dl>
      ))}
    </div>
  );
}

export const RequestEventsTable = memo(function RequestEventsTable({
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
  density: requestedDensity = 'quiet',
  byDay = true,
  sentinelRef,
  loadingMore,
  hasMore,
  providerByUpstream,
  providerScope,
  onFilter,
  selectedId: controlledId,
  onSelect,
}: RequestEventsTableProps) {
  const numbers = useNumbers();
  const typeOf = useUpstreamType();
  const [frameRef, width] = useElementWidth<HTMLDivElement>();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const setRoot = useCallback(
    (node: HTMLDivElement | null) => {
      rootRef.current = node;
      return frameRef(node);
    },
    [frameRef],
  );
  const [ownId, setOwnId] = useState<string | null>(null);
  // Closing clears the selection first, so focus needs the last open request.
  const lastOpenRef = useRef(ownId);
  if (ownId) lastOpenRef.current = ownId;
  const selectedId = onSelect ? (controlledId ?? null) : ownId;
  const select = onSelect ?? setOwnId;

  const showPrincipal = columns?.principal ?? true;
  const showUpstream = columns?.upstream ?? true;
  const density = compact ? 'quiet' : requestedDensity;

  const rem =
    typeof document === 'undefined'
      ? 16
      : Number.parseFloat(
          getComputedStyle(document.documentElement).fontSize,
        ) || 16;
  // Not measured yet, e.g. inside a hidden panel: the full set.
  const widthRem = width === 0 ? Number.POSITIVE_INFINITY : width / rem;
  const { layout, visible, widths } = useMemo(() => {
    const own = ({ widths: all }: (typeof STEPS)[number]) =>
      (Object.entries(all) as [ColumnKey, number][]).flatMap(
        ([key, value]): [ColumnKey, number][] => {
          if (key === 'principal' && !showPrincipal) return [];
          if (key === 'upstream' && !showUpstream) return [];
          if (density === 'quiet') return [[key, value]];
          if (key === 'cached') return [];
          return [[key, key === 'tokens' ? DETAILED_TOKENS_REM : value]];
        },
      );
    const step =
      STEPS.find(
        (candidate) =>
          own(candidate).reduce((sum, [, value]) => sum + value, 0) <= widthRem,
      ) ?? CARD;
    const columnWidths = own(step);
    return {
      layout: step.layout,
      visible: columnWidths.map(([key]) => key),
      widths: columnWidths,
    };
  }, [density, showPrincipal, showUpstream, widthRem]);

  const dayOf = (event: RequestEventWithPhase): string => {
    const at = eventTime(event);
    return at == null ? 'Today' : numbers.dayLabel(at.getTime() / 1000);
  };
  const maxTookMs = events.reduce(
    (max, event) => Math.max(max, tookMs(event) ?? 0),
    0,
  );
  const nameOf = (event: RequestEventWithPhase): string | null =>
    (event.principal_id && principalNameMap.get(event.principal_id)) ||
    event.principal_id ||
    null;
  const colSpan = layout === 'card' ? 1 : visible.length;
  const headLabel = (key: ColumnKey): string =>
    key === 'route' && !showPrincipal
      ? 'Upstream'
      : key === 'route' && !showUpstream
        ? 'Principal'
        : key === 'tokens' && density === 'detailed'
          ? 'Tokens in → out, cache hit'
          : key === 'model' && layout === 'double'
            ? 'Model, kind'
            : COLUMNS[key].label;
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

  const table = (
    <div ref={setRoot} className="min-w-0">
      {density === 'detailed' ? (
        <DetailedLegend events={events} tokensOnly={layout === 'card'} />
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
                  {(key === 'time' && showHeld) || headLabel(key)}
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
                    density={density}
                    visible={visible}
                    principalName={nameOf(event)}
                    provider={providerForEvent(
                      event,
                      providerByUpstream,
                      providerScope,
                    )}
                    showProviderLogo={showProviderLogo}
                    showPrincipal={showPrincipal}
                    showUpstream={showUpstream}
                    selected={
                      selectedId != null &&
                      (selectedId === key || selectedId === event.request_id)
                    }
                    flash={liveFlashIds?.has(key) ?? false}
                    maxTookMs={maxTookMs}
                    numbers={numbers}
                    relative={compact}
                    upstreamType={
                      event.upstream_id ? typeOf(event.upstream_id) : null
                    }
                    date={byDay || day === 'Today' ? null : day}
                    onOpen={select}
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
                <EmptyState
                  title={emptyTitle}
                  description={emptyDescription}
                  action={emptyAction}
                  headingLevel={emptyHeadingLevel}
                />
              </td>
            </tr>
          )}
          {events.length > 0 && sentinelRef ? (
            <tr ref={sentinelRef} className={cx(layout === 'card' && 'block')}>
              <td
                colSpan={colSpan}
                className={cx(
                  'py-4 text-caption text-text-faint',
                  layout === 'card' && 'block',
                )}
              >
                {loadingMore ? 'Loading' : hasMore ? '' : 'No older requests'}
              </td>
            </tr>
          ) : null}
        </tbody>
      </Table>
    </div>
  );

  if (onSelect) return table;

  const at = events.findIndex((event) => eventIdentity(event) === ownId);
  const selected = events[at] ?? null;
  return (
    <RequestEventInspector
      event={selected}
      principalName={selected ? nameOf(selected) : null}
      providerByUpstream={providerByUpstream}
      providerScope={providerScope}
      onClose={() => setOwnId(null)}
      onStep={(direction) => {
        const next = events[at + direction];
        if (next) setOwnId(eventIdentity(next));
      }}
      canStep={{
        previous: at > 0,
        next: at >= 0 && at < events.length - 1,
      }}
      returnFocus={() => findRequestRow(rootRef.current, lastOpenRef.current)}
      alwaysDrawer={compact}
    >
      {table}
    </RequestEventInspector>
  );
});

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
