import { ListFilter } from 'lucide-react';
import type React from 'react';
import { memo, useCallback, useMemo, useRef, useState } from 'react';
import { eventTime } from '../../lib/api';
import {
  displayedSession,
  logicalSessionScope,
} from '../../lib/harnessIdentity';
import { type Numbers, useNumbers } from '../../lib/numbers';
import type { ProviderFamily } from '../../lib/providers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { serviceTierBadgeText } from '../../lib/reasoningTier';
import { useElementWidth } from '../kit/useElementWidth';
import { CostCell } from './CostCell';
import { LATENCY_RESPONSIBILITY_META } from './latency/computeStageGroups';
import { LatencyCell } from './latency/LatencyCell';
import { ProviderLogo } from './ProviderLogo';
import { cx, EmptyState, SkeletonRow, Spinner } from './primitives';
import { RequestEventInspector } from './RequestEventDrawer';
import {
  eventIdentity,
  notableKind,
  promptTokens,
  providerForEvent,
  type RequestResult,
  requestResult,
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
  'principal_id' | 'upstream_id' | 'session' | 'model';
export type OnRequestFilter = (
  field: RequestFilterField,
  value: string,
  label: string,
) => void;

/**
 * Rows follow the width of the table's own container:
 *
 * - `line`: one line per request, every figure in its own column.
 * - `double`: principal over upstream and model over tokens.
 * - `card`: three lines without a header, for phones and narrow panes.
 */
type Layout = 'line' | 'double' | 'card';
const LINE_MIN_PX = 1080;
const DOUBLE_MIN_PX = 640;

type ColumnKey =
  | 'time'
  | 'principal'
  | 'upstream'
  | 'route'
  | 'session'
  | 'model'
  | 'result'
  | 'took'
  | 'in'
  | 'out'
  | 'cached'
  | 'tokens'
  | 'cost';

interface Column {
  label: string;
  /** Fixed width in px, or a share of what the fixed columns leave. */
  px?: number;
  share?: number;
  numeric?: boolean;
}

const COLUMNS: Record<ColumnKey, Column> = {
  time: { label: 'Time', px: 74 },
  principal: { label: 'Principal', share: 1.1 },
  upstream: { label: 'Upstream', share: 1.5 },
  route: { label: 'Route', share: 1.5 },
  session: { label: 'Session', px: 96 },
  model: { label: 'Model', share: 1.25 },
  result: { label: 'Result', share: 1.55 },
  took: { label: 'Took', px: 84, numeric: true },
  in: { label: 'Tokens in', px: 74, numeric: true },
  out: { label: 'Out', px: 60, numeric: true },
  cached: { label: 'Cache hit', px: 74, numeric: true },
  tokens: { label: 'Tokens, cache hit', px: 172, numeric: true },
  cost: { label: 'Cost', px: 76, numeric: true },
};
/** The two-line rows spend less on figures and more on names. */
const DOUBLE_PX: Partial<Record<ColumnKey, number>> = {
  time: 70,
  took: 68,
};
/** Room for "Dec 12, 21:52:04" once a row is not from today. */
const DATED_TIME_PX = 128;

const LINE_COLUMNS: Record<RequestDensity, readonly ColumnKey[]> = {
  quiet: [
    'time',
    'principal',
    'upstream',
    'session',
    'model',
    'result',
    'took',
    'in',
    'out',
    'cached',
    'cost',
  ],
  detailed: [
    'time',
    'principal',
    'upstream',
    'session',
    'model',
    'result',
    'took',
    'tokens',
    'cost',
  ],
};
const DOUBLE_COLUMNS: readonly ColumnKey[] = [
  'time',
  'route',
  'session',
  'model',
  'result',
  'took',
  'cost',
];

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
  /** Two-line rows at any width, inspector over the page. For embedded feeds. */
  compact?: boolean;
  /** `detailed` draws what each figure is made of. `compact` is always quiet. */
  density?: RequestDensity;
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

const TONE_CLASS: Record<RequestResult['tone'], string> = {
  neutral: 'text-text',
  bad: 'text-danger-text',
};

function ResultText({
  result,
  stacked = false,
}: {
  result: RequestResult;
  stacked?: boolean;
}) {
  return (
    <span
      className={cx(
        'inline-flex min-w-0 max-w-full',
        stacked ? 'flex-col' : 'flex-wrap items-baseline gap-x-2',
      )}
    >
      <span
        className={cx(
          'inline-flex min-w-0 items-center gap-1.5',
          TONE_CLASS[result.tone],
        )}
      >
        {result.kind === 'progress' ? (
          <Spinner className="size-3 shrink-0 motion-reduce:animate-none" />
        ) : null}
        <span className="min-w-0 [overflow-wrap:anywhere]">{result.label}</span>
      </span>
      {result.code ? (
        <span className="text-caption tabular-nums text-text-faint">
          {result.code}
        </span>
      ) : null}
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

/** "55.3k in, 928 out". */
function tokenSentence(event: RequestEventWithPhase, n: Numbers): string {
  const { prompt, output } = promptTokens(event);
  if (prompt === 0 && output === 0) return '';
  return `${n.compact(prompt)} in, ${n.compact(output)} out`;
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
  /** Changes at midnight, so a memoised row re-reads "Today". */
  today: string;
  onOpen: (id: string) => void;
  onFilter?: OnRequestFilter;
}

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
  onOpen,
  onFilter,
}: RequestEventRowProps) {
  const result = requestResult(event, provider);
  const at = eventTime(event);
  const atSecs = at == null ? null : at.getTime() / 1000;
  const clock = n.clockTime(atSecs, { seconds: true });
  const day = atSecs == null ? 'Today' : n.dayLabel(atSecs);
  const upstreamName = event.upstream_name ?? null;
  const model = event.model ?? null;
  const kind = notableKind(event);
  const tier = serviceTierBadgeText(event.service_tier);
  const isPartial = event._phase === 'partial';
  const tokens = tokenSentence(event, n);
  const { cached } = promptTokens(event);
  const cachedText = cached == null ? null : `${n.share(cached)} cached`;
  const costText =
    event.cost_usd_micros == null
      ? null
      : `${isPartial ? 'Est. ' : ''}${n.requestCost(event.cost_usd_micros)}`;

  const principalText = principalName ?? <EmptyValue label="No principal" />;
  const upstreamText = upstreamName ?? <EmptyValue label="No upstream" />;
  const session = (
    <SessionChip
      sessionId={displayedSession(event)}
      colorKey={logicalSessionScope(event)?.key}
    />
  );
  const modelText = (
    <span className="flex min-w-0 items-center gap-2">
      {showProviderLogo && provider != null ? (
        <ProviderLogo
          className="shrink-0 text-text-muted"
          provider={provider}
          size={14}
        />
      ) : null}
      <span className="flex min-w-0 flex-wrap items-baseline gap-x-2">
        {model != null ? (
          <span
            className="min-w-0 font-mono text-data [overflow-wrap:anywhere]"
            title={model}
          >
            {shortModel(model)}
          </span>
        ) : (
          <EmptyValue label="No model" />
        )}
        {kind || tier ? (
          <span className="text-caption text-text-faint">
            {[kind, tier].filter(Boolean).join(', ')}
          </span>
        ) : null}
      </span>
    </span>
  );

  // The one-line layout has a token column with its own bar.
  const tokenBar =
    density === 'detailed' && layout !== 'line' && tokens ? (
      <StackedBar size="xs" className="mt-1" segments={tokenSegments(event)} />
    ) : null;

  const rowProps = {
    selected,
    onOpen: () => onOpen(eventKey),
    'data-request-id': eventKey,
  };

  if (layout === 'card') {
    const title = showPrincipal ? principalText : upstreamText;
    return (
      <TableRow
        {...rowProps}
        className={cx('gate-card block h-auto! py-2.5', flash && 'flash-in')}
      >
        <td className="block p-0">
          <span className="flex items-baseline justify-between gap-3">
            <span className="min-w-0 font-medium text-text [overflow-wrap:anywhere]">
              {title}
            </span>
            <span
              className={cx(
                'inline-flex shrink-0 items-center gap-1.5 text-right',
                TONE_CLASS[result.tone],
              )}
            >
              {result.kind === 'progress' ? (
                <Spinner className="size-3 motion-reduce:animate-none" />
              ) : null}
              {result.label}
            </span>
          </span>
          <span className="mt-0.5 flex items-baseline justify-between gap-3 text-text-muted">
            <span className="min-w-0 [overflow-wrap:anywhere]">
              {showPrincipal && showUpstream
                ? upstreamText
                : tokens || result.code}
            </span>
            <span className="shrink-0 tabular-nums">
              {n.latency(tookMs(event))}
              {costText ? `, ${costText}` : ''}
            </span>
          </span>
          <span className="mt-1 flex items-center gap-x-3 text-caption text-text-faint">
            <span className="shrink-0 tabular-nums">
              {day === 'Today' ? clock : `${day}, ${clock}`}
            </span>
            <span className="flex w-20 shrink-0">{session}</span>
            <span className="min-w-0 flex-1 text-right [&>span]:justify-end">
              {modelText}
            </span>
          </span>
          {tokenBar}
        </td>
      </TableRow>
    );
  }

  const cells: Record<ColumnKey, () => React.ReactNode> = {
    time: () => (
      <TableCell
        key="time"
        className="whitespace-nowrap tabular-nums text-text-muted"
      >
        {layout === 'line' ? (
          day === 'Today' ? (
            clock
          ) : (
            `${day}, ${clock}`
          )
        ) : (
          <>
            <span className="block">{clock}</span>
            {day === 'Today' ? null : (
              <span className="block text-caption text-text-faint">{day}</span>
            )}
          </>
        )}
      </TableCell>
    ),
    principal: () => (
      <TableCell
        key="principal"
        className="group/cell relative font-medium [overflow-wrap:anywhere]"
      >
        {principalText}
        <FilterButton
          field="principal_id"
          value={event.principal_id}
          label={principalName}
          onFilter={onFilter}
        />
      </TableCell>
    ),
    upstream: () => (
      <TableCell
        key="upstream"
        className="group/cell relative [overflow-wrap:anywhere]"
      >
        {upstreamText}
        <FilterButton
          field="upstream_id"
          value={event.upstream_id}
          label={upstreamName}
          onFilter={onFilter}
        />
      </TableCell>
    ),
    route: () => (
      <TableCell key="route" className="[overflow-wrap:anywhere]">
        {showPrincipal ? (
          <span className="group/cell relative block font-medium">
            {principalText}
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
            {upstreamText}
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
        {session}
        <FilterButton
          field="session"
          value={event.thread_id}
          label="this session"
          onFilter={onFilter}
        />
      </TableCell>
    ),
    model: () => (
      <TableCell key="model" className="group/cell relative">
        {modelText}
        {layout === 'double' && tokens ? (
          <span className="block text-caption tabular-nums text-text-faint">
            {tokens}
          </span>
        ) : null}
        {tokenBar}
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
    in: () => {
      const { prompt } = promptTokens(event);
      return (
        <TableCell key="in" numeric title={n.exact(prompt)}>
          {prompt > 0 ? n.compact(prompt) : <EmptyValue label="No tokens" />}
        </TableCell>
      );
    },
    out: () => {
      const { output } = promptTokens(event);
      return (
        <TableCell key="out" numeric title={n.exact(output)}>
          {output > 0 ? n.compact(output) : <EmptyValue label="No tokens" />}
        </TableCell>
      );
    },
    cached: () => (
      <TableCell key="cached" numeric>
        {cached == null ? <EmptyValue label="No prompt" /> : n.share(cached)}
      </TableCell>
    ),
    tokens: () => <TokenCell key="tokens" event={event} />,
    cost: () =>
      density === 'detailed' ? (
        <CostCell key="cost" event={event} isPartial={isPartial} />
      ) : (
        <TableCell key="cost" numeric>
          {costText ?? <EmptyValue label="No cost recorded" />}
          {layout === 'double' && cachedText ? (
            <span className="block text-caption text-text-faint">
              {cachedText}
            </span>
          ) : null}
        </TableCell>
      ),
  };

  return (
    <TableRow
      {...rowProps}
      dense={layout === 'line'}
      className={cx(layout === 'double' && 'h-14!', flash && 'flash-in')}
    >
      {visible.map((key) => cells[key]())}
    </TableRow>
  );
});

const LEGEND: readonly {
  label: string;
  items: readonly { label: string; color: string }[];
}[] = [
  {
    label: 'Took',
    items: (
      [
        'downstream',
        'cc-lb',
        'upstream-net',
        'upstream-wait',
        'unattributed',
      ] as const
    ).map((key) => LATENCY_RESPONSIBILITY_META[key]),
  },
  {
    label: 'Tokens and cost',
    // The 5-minute, 30-minute, 1-hour and 12-hour writes share two hues.
    items: [
      USAGE_CATEGORIES[0],
      { ...USAGE_CATEGORIES[1], label: 'Cache write, short' },
      { ...USAGE_CATEGORIES[2], label: 'Cache write, long' },
      ...USAGE_CATEGORIES.slice(-2),
    ],
  },
];

/** What the segment colours of the detailed density stand for. */
function DetailedLegend({ tokensOnly }: { tokensOnly: boolean }) {
  return (
    <div className="mb-2 flex flex-wrap gap-x-8 gap-y-1.5 text-caption text-text-muted">
      {(tokensOnly ? LEGEND.slice(1) : LEGEND).map((group) => (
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

function layoutFor(width: number, compact: boolean): Layout {
  if (width > 0 && width < DOUBLE_MIN_PX) return 'card';
  // Zero is "not measured", e.g. inside a hidden panel.
  return compact || (width > 0 && width < LINE_MIN_PX) ? 'double' : 'line';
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
  density: requestedDensity = 'quiet',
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
  const layout = layoutFor(width, compact);
  const density = compact ? 'quiet' : requestedDensity;
  const visible = useMemo(
    () =>
      (layout === 'line' ? LINE_COLUMNS[density] : DOUBLE_COLUMNS).filter(
        (key) =>
          (key !== 'principal' || showPrincipal) &&
          (key !== 'upstream' || showUpstream),
      ),
    [density, layout, showPrincipal, showUpstream],
  );
  const now = Date.now() / 1000;
  const today = numbers.dayLabel(now - 86_400 * 7);
  const dated =
    layout === 'line' &&
    events.some((event) => {
      const at = eventTime(event);
      return at != null && numbers.dayLabel(at.getTime() / 1000) !== 'Today';
    });
  const fixedPx = (key: ColumnKey) =>
    key === 'time' && dated
      ? DATED_TIME_PX
      : ((layout === 'double' ? DOUBLE_PX[key] : null) ?? COLUMNS[key].px ?? 0);
  const free = Math.max(
    0,
    width - visible.reduce((sum, key) => sum + fixedPx(key), 0),
  );
  const shares = visible.reduce(
    (sum, key) => sum + (COLUMNS[key].share ?? 0),
    0,
  );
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
        : COLUMNS[key].label;

  const table = (
    <div ref={setRoot} className="min-w-0">
      {density === 'detailed' ? (
        <DetailedLegend tokensOnly={layout === 'card'} />
      ) : null}
      <Table
        aria-label="Requests"
        aria-busy={loading || undefined}
        className={cx(
          layout === 'card'
            ? 'block'
            : 'table-fixed [&_td>button]:min-w-0! [&_td>button]:px-0! [&_td>span.block]:min-w-0! [&_td>span.block]:px-0! [&_td]:px-2 [&_th]:px-2 [&_td:first-child]:pl-0 [&_td:last-child]:pr-0 [&_th:first-child]:pl-0 [&_th:last-child]:pr-0',
        )}
      >
        {layout === 'card' ? null : (
          <>
            <colgroup>
              {visible.map((key) => {
                const { share } = COLUMNS[key];
                return (
                  <col
                    key={key}
                    style={{
                      width:
                        share == null
                          ? fixedPx(key)
                          : width > 0
                            ? (free * share) / shares
                            : undefined,
                    }}
                  />
                );
              })}
            </colgroup>
            <TableHead
              sticky={!compact}
              className={cx(!compact && 'top-(--shell-top)!')}
            >
              <tr>
                {visible.map((key) => (
                  <TableHeadCell key={key} numeric={COLUMNS[key].numeric}>
                    {headLabel(key)}
                  </TableHeadCell>
                ))}
              </tr>
            </TableHead>
          </>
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
                  layout === 'card' && 'flex h-[5.25rem] items-center',
                )}
                cellClassNames={
                  layout === 'card' ? ['block flex-1 px-0!'] : undefined
                }
                skeletonClassNames={
                  layout === 'card'
                    ? ['h-10 w-full']
                    : visible.map((key) =>
                        COLUMNS[key].numeric ? 'w-3/5 ml-auto' : 'w-4/5',
                      )
                }
              />
            ))
          ) : events.length > 0 ? (
            events.map((event) => {
              const key = eventIdentity(event);
              return (
                <RequestEventRow
                  key={key}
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
                  today={today}
                  onOpen={select}
                  onFilter={onFilter}
                />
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
