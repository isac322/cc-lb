import { ListFilter } from 'lucide-react';
import type React from 'react';
import {
  Fragment,
  memo,
  useCallback,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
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
import { CostCell, costSegments } from './CostCell';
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
 *
 * Columns take their width from their content, so names stay on one line and
 * every row of a layout has the same height. A layout whose content does not
 * fit gives way to the next one.
 */
type Layout = 'line' | 'double' | 'card';
/** In rem, so a larger text size moves on earlier. */
const MIN_REM: Record<Layout, number> = { line: 67.5, double: 40, card: 0 };
/** From here the two-line rows have room for a session column of its own. */
const SESSION_COLUMN_REM = 56;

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

const COLUMNS: Record<ColumnKey, { label: string; numeric?: boolean }> = {
  time: { label: 'Time' },
  principal: { label: 'Principal' },
  upstream: { label: 'Upstream' },
  route: { label: 'Route' },
  session: { label: 'Session' },
  model: { label: 'Model' },
  result: { label: 'Result' },
  took: { label: 'Took', numeric: true },
  in: { label: 'Tokens in', numeric: true },
  out: { label: 'Out', numeric: true },
  cached: { label: 'Cache hit', numeric: true },
  tokens: { label: 'Tokens, cache hit', numeric: true },
  cost: { label: 'Cost', numeric: true },
};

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

const TONE_CLASS: Record<RequestResult['tone'], string> = {
  neutral: 'text-text',
  bad: 'text-danger-text',
};

/**
 * Text that stays on one line up to `cap`; only a longer name wraps, wherever
 * it has to, instead of at its first hyphen.
 */
function OneLine({
  cap,
  children,
}: {
  cap: string;
  children: React.ReactNode;
}) {
  return (
    <span
      className={cx(
        'inline-block w-max align-top [overflow-wrap:anywhere]',
        cap,
      )}
    >
      {children}
    </span>
  );
}

/** Characters of a result that fit one line of the two-line rows. */
const ONE_LINE_RESULT = 18;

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
    <span className={TONE_CLASS[result.tone]}>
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
  if (stacked) {
    return (
      <OneLine cap="max-w-36">
        {text}
        {inline ? ' ' : null}
        {code}
      </OneLine>
    );
  }
  return (
    <span className="flex flex-wrap items-baseline gap-x-2">
      <OneLine cap="max-w-48">{text}</OneLine>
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
  const notes = [kind, tier].filter(Boolean).join(', ');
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
      {model != null ? (
        <span
          className={cx(
            'font-mono text-data [overflow-wrap:anywhere]',
            layout === 'card' ? 'min-w-0' : 'w-max max-w-44',
          )}
          title={model}
        >
          {shortModel(model)}
        </span>
      ) : (
        <EmptyValue label="No model" />
      )}
      {notes ? (
        <span className="shrink-0 whitespace-nowrap text-caption text-text-faint">
          {notes}
        </span>
      ) : null}
    </span>
  );
  // The one-line layout has a token column with its own bar.
  const tokenBar =
    density === 'detailed' && layout === 'double' && tokens ? (
      <StackedBar
        size="xs"
        className="mt-0.5"
        segments={tokenSegments(event)}
      />
    ) : null;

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
            <span className={cx('ml-auto text-right', TONE_CLASS[result.tone])}>
              {result.kind === 'progress' ? (
                <Spinner className="mr-1.5 inline-block size-3 align-[-1px] motion-reduce:animate-none" />
              ) : null}
              {result.label}
            </span>
          </span>
          <span className="mt-0.5 flex flex-wrap items-baseline justify-between gap-x-3 text-text-muted">
            <span className="min-w-0 [overflow-wrap:anywhere]">
              {both ? upstreamText : tokens || result.code}
            </span>
            <span className="ml-auto tabular-nums">
              {n.latency(tookMs(event))}
              {costText ? `, ${costText}` : ''}
            </span>
          </span>
          <span className="mt-1 flex flex-wrap items-baseline gap-x-3 text-caption text-text-faint">
            <span className="tabular-nums">
              {date ? `${date}, ${clock}` : clock}
            </span>
            <span className="flex w-20">{session}</span>
            <span className="ml-auto min-w-0">{modelText}</span>
          </span>
          {detailed && (tokens || cachedText) ? (
            <span className="mt-1 block text-caption tabular-nums text-text-muted">
              {[both ? tokens : null, cachedText].filter(Boolean).join(', ')}
            </span>
          ) : null}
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
        className="whitespace-nowrap tabular-nums text-text-muted"
      >
        {date ? `${date}, ${clock}` : clock}
        {layout === 'double' && !visible.includes('session') ? (
          <span className="group/cell relative flex w-20">
            {session}
            <FilterButton
              field="session"
              value={event.thread_id}
              label="this session"
              onFilter={onFilter}
            />
          </span>
        ) : null}
      </TableCell>
    ),
    principal: () => (
      <TableCell key="principal" className="group/cell relative font-medium">
        <OneLine cap="max-w-52">{principalText}</OneLine>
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
        <OneLine cap="max-w-52">{upstreamText}</OneLine>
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
            <OneLine cap="max-w-44">{principalText}</OneLine>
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
            <OneLine cap="max-w-44">{upstreamText}</OneLine>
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
          <span className="block whitespace-nowrap text-caption tabular-nums text-text-faint">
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

  // What the content of a layout turned out to need, in px. Kept, so a row
  // that scrolls out of the list does not switch the layout back and forth.
  const [needs, setNeeds] = useState<Partial<Record<string, number>>>({});
  const rem =
    typeof document === 'undefined'
      ? 16
      : Number.parseFloat(
          getComputedStyle(document.documentElement).fontSize,
        ) || 16;
  const fits = (candidate: Layout) =>
    // Zero is "not measured", e.g. inside a hidden panel.
    width === 0 ||
    width >=
      Math.max(MIN_REM[candidate] * rem, needs[`${candidate}:${density}`] ?? 0);
  const layout: Layout =
    !compact && fits('line') ? 'line' : fits('double') ? 'double' : 'card';
  const sessionColumn = width >= SESSION_COLUMN_REM * rem;
  const visible = useMemo(
    () =>
      (layout === 'line' ? LINE_COLUMNS[density] : DOUBLE_COLUMNS).filter(
        (key) =>
          (key !== 'principal' || showPrincipal) &&
          (key !== 'upstream' || showUpstream) &&
          (key !== 'session' || layout === 'line' || sessionColumn),
      ),
    [density, layout, sessionColumn, showPrincipal, showUpstream],
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: the listed rows decide the width of the table that is measured.
  useLayoutEffect(() => {
    const needed = rootRef.current?.querySelector('table')?.offsetWidth ?? 0;
    if (layout === 'card' || width === 0 || needed <= width + 1) return;
    setNeeds((known) => ({ ...known, [`${layout}:${density}`]: needed }));
  }, [density, events, layout, visible, width]);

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
        : key === 'time' && layout === 'double' && !visible.includes('session')
          ? 'Time, session'
          : COLUMNS[key].label;

  const table = (
    <div ref={setRoot} className="min-w-0">
      {density === 'detailed' ? (
        <DetailedLegend events={events} tokensOnly={layout === 'card'} />
      ) : null}
      <Table
        aria-label="Requests"
        aria-busy={loading || undefined}
        className={cx(
          layout === 'card'
            ? 'block'
            : '[&_td]:py-0 [&_td>button]:min-w-0! [&_td>button]:px-0! [&_td>span.block]:min-w-0! [&_td>span.block]:px-0! [&_td]:px-1.5 [&_th]:px-1.5 [&_td:first-child]:pl-0 [&_td:last-child]:pr-0 [&_th:first-child]:pl-0 [&_th:last-child]:pr-0',
        )}
      >
        {layout === 'card' ? null : (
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
