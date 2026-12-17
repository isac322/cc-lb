import { CircleAlert, CircleCheck, Unplug } from 'lucide-react';
import type React from 'react';
import { memo, useState } from 'react';
import { eventTime } from '../../lib/api';
import {
  getRequestOutcome,
  type RequestOutcome,
  requestOutcomeTone,
  resolveRequestProtocol,
  STATUS_TONE_TEXT_CLASS,
} from '../../lib/format';
import {
  displayedSession,
  effectiveObservedKind,
  harnessDetectionLabel,
  harnessLabel,
  identifiedHarness,
  logicalSessionScope,
} from '../../lib/harnessIdentity';
import {
  PROVIDER_LABELS,
  type ProviderFamily,
  providersForRequestEventKind,
} from '../../lib/providers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { serviceTierBadgeText } from '../../lib/reasoningTier';
import { CostCell } from './CostCell';
import { LatencyCell } from './latency/LatencyCell';
import { ProviderLogo } from './ProviderLogo';
import {
  Badge,
  cx,
  EmptyState,
  Hint,
  IconButton,
  SkeletonRow,
  Spinner,
} from './primitives';
import { RelativeTime } from './RelativeTime';
import { RequestEventDrawer } from './RequestEventDrawer';
import { RequestKindBadge } from './RequestKindBadge';
import { SessionChip } from './SessionChip';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from './Table';
import { TokenCell } from './TokenCell';

/** = `TableRow`'s `h-10`; loading and empty bodies reserve this per row. */
const RESERVED_ROW_REM = 2.5;

/*
 * Layout follows the table's own wrapper (`@container/events`), not the
 * viewport, so every callsite gets the same rule:
 *
 * - Below 43.25rem (phones and narrow split panes) each row is a three-line
 *   session-and-cache-efficiency card (M4) on a seven-track grid
 *   (`auto / auto / auto / 1fr / auto / auto / auto`):
 *   line 1 holds the session chip, request kind, model, relative time and
 *   status (Logs stacks the harness and role with the session); line 2 holds
 *   the principal and/or upstream on the left and
 *   latency and cost on the right; line 3 spans the full card width with
 *   `in → out tokens`, `N% cache hit`, and the full-width token composition
 *   bar. Cells keep their DOM order and are only placed on the grid.
 * - From 43.25rem (tablets, split panes wide enough for table mode, and
 *   desktops) it is a `table-fixed` table sized by its `<colgroup>`, so no
 *   column width depends on row content. Both 10-column (both entities) and
 *   9-column (single entity) layouts have a 43.25rem floor so switching out of
 *   card mode never overflows the container (`table.scrollWidth <= containerWidth`).
 *   - 10-column tables step through three disjoint tiers:
 *     - 43.25rem–52rem: ultra-compact 12px (`text-caption`) with tight cell
 *       insets, 5.5rem `Tokens` ("hit" omitted), and 4.75rem `Cost`.
 *     - 52rem–64.25rem: compact 14px (`text-body`) with 7.5rem `Tokens` ("hit"
 *       omitted) and 5.875rem `Cost`.
 *     - ≥ 64.25rem: full desktop 14px with 11.25rem `Tokens` ("hit" shown),
 *       6.75rem `Cost`, and extra width split among `Session`, `Principal`,
 *       `Upstream`, and `Model`.
 *   - 9-column tables step through two disjoint tiers:
 *     - 43.25rem–57.5rem: compact 14px with 7.375rem `Tokens` ("hit" omitted)
 *       and 5.875rem `Cost`.
 *     - ≥ 57.5rem: full desktop 14px with 11.25rem `Tokens` ("hit" shown) and
 *       6.75rem `Cost` so split panes on `/principals` and `/upstreams` reach
 *       desktop mode.
 * - Logs gives Harness a separate 5.5rem column at 69.75rem. The other
 *   columns then divide the remaining width using the same desktop floor.
 */
type ColumnKey =
  | 'time'
  | 'principal'
  | 'upstream'
  | 'harness'
  | 'session'
  | 'kind'
  | 'model'
  | 'status'
  | 'latency'
  | 'tokens'
  | 'cost';

interface Column {
  label: string;
  /** Minimum width in rem at 43.25rem (10-col); null = Session, which takes the remainder. */
  rem: number | null;
  /** Minimum width in rem at 43.25rem (9-col); falls back to `rem`. */
  rem9?: number;
  /** Desktop baseline width in rem (reached at 64.25rem for 10-col / 57.5rem for 9-col). */
  remDesktop: number;
  /**
   * Share of the width above the desktop baseline (`--events-desktop-w`).
   * Columns without `grow` cap at `remDesktop`.
   */
  grow?: number;
  numeric?: boolean;
  /** Card placement, every class prefixed `@max-[43.25rem]/events:`. */
  card: string;
  /** Card placement when both principal and upstream are shown. */
  cardBoth?: string;
}

/** Session never shrinks below these floors at the 43.25rem table threshold. */
const SESSION_FLOOR_REM_10 = 2.75;
const SESSION_FLOOR_REM_9 = 3.125;
/** Session baseline width at the desktop threshold before desktop slack. */
const SESSION_DESKTOP_REM = 4.25;

const COLUMNS = {
  time: {
    label: 'Timestamp',
    rem: 4.625,
    rem9: 5.125,
    remDesktop: 5.75,
    card: '@max-[43.25rem]/events:row-start-1 @max-[43.25rem]/events:col-start-6 @max-[43.25rem]/events:justify-self-end @max-[43.25rem]/events:text-caption @max-[43.25rem]/events:text-text-faint',
  },
  principal: {
    label: 'Principal',
    rem: 4.75,
    rem9: 5,
    remDesktop: 6.75,
    grow: 1.6,
    card: '@max-[43.25rem]/events:row-start-2 @max-[43.25rem]/events:col-start-1 @max-[43.25rem]/events:col-span-4 @max-[43.25rem]/events:font-medium @max-[43.25rem]/events:text-text',
    cardBoth:
      '@max-[43.25rem]/events:row-start-2 @max-[43.25rem]/events:col-start-1 @max-[43.25rem]/events:max-w-[42cqw] @max-[43.25rem]/events:font-medium @max-[43.25rem]/events:text-text',
  },
  upstream: {
    label: 'Upstream',
    rem: 4.75,
    rem9: 5,
    remDesktop: 6.75,
    grow: 1.6,
    card: '@max-[43.25rem]/events:row-start-2 @max-[43.25rem]/events:col-start-1 @max-[43.25rem]/events:col-span-4 @max-[43.25rem]/events:font-medium @max-[43.25rem]/events:text-text',
    // Reads "principal → upstream" when both cells are shown.
    cardBoth:
      '@max-[43.25rem]/events:row-start-2 @max-[43.25rem]/events:col-start-2 @max-[43.25rem]/events:col-span-3 @max-[43.25rem]/events:before:content-["→_"] @max-[43.25rem]/events:before:text-text-faint',
  },
  harness: {
    label: 'Harness',
    rem: 0,
    remDesktop: 0,
    card: 'hidden @min-[69.75rem]/events:table-cell',
  },
  session: {
    label: 'Session',
    rem: null,
    remDesktop: SESSION_DESKTOP_REM,
    grow: 1.2,
    card: '@max-[43.25rem]/events:row-start-1 @max-[43.25rem]/events:col-start-1 @max-[43.25rem]/events:col-span-2 @max-[43.25rem]/events:max-w-24',
  },
  kind: {
    label: 'Kind',
    rem: 3.5,
    rem9: 3.75,
    remDesktop: 4.75,
    card: '@max-[43.25rem]/events:row-start-1 @max-[43.25rem]/events:col-start-3 @max-[43.25rem]/events:justify-self-start @max-[43.25rem]/events:max-w-full',
  },
  model: {
    label: 'Model',
    rem: 7,
    rem9: 6.875,
    remDesktop: 10,
    grow: 2.6,
    card: '@max-[43.25rem]/events:row-start-1 @max-[43.25rem]/events:col-start-4 @max-[43.25rem]/events:col-span-2 @max-[43.25rem]/events:text-left @max-[43.25rem]/events:text-caption',
  },
  status: {
    label: 'Status',
    rem: 2.5,
    rem9: 2.75,
    remDesktop: 3.5,
    numeric: true,
    card: '@max-[43.25rem]/events:row-start-1 @max-[43.25rem]/events:col-start-7 @max-[43.25rem]/events:justify-self-end @max-[43.25rem]/events:text-caption',
  },
  latency: {
    label: 'Latency',
    rem: 3.125,
    rem9: 3.375,
    remDesktop: 4.5,
    numeric: true,
    card: '@max-[43.25rem]/events:row-start-2 @max-[43.25rem]/events:col-start-5 @max-[43.25rem]/events:justify-self-end @max-[43.25rem]/events:[&_[data-cell-bar]]:hidden',
  },
  tokens: {
    label: 'Tokens',
    rem: 5.5,
    rem9: 7.375,
    remDesktop: 11.25,
    numeric: true,
    card: '@max-[43.25rem]/events:row-start-3 @max-[43.25rem]/events:col-start-1 @max-[43.25rem]/events:col-span-7 @max-[43.25rem]/events:w-full @max-[43.25rem]/events:text-left',
  },
  cost: {
    label: 'Cost',
    rem: 4.75,
    rem9: 5.875,
    remDesktop: 6.75,
    numeric: true,
    card: '@max-[43.25rem]/events:row-start-2 @max-[43.25rem]/events:col-start-6 @max-[43.25rem]/events:col-span-2 @max-[43.25rem]/events:justify-self-end @max-[43.25rem]/events:font-semibold @max-[43.25rem]/events:text-text @max-[43.25rem]/events:[&_[data-cell-bar]]:hidden',
  },
} satisfies Record<ColumnKey, Column>;

const COLUMN_ORDER: readonly ColumnKey[] = [
  'time',
  'principal',
  'upstream',
  'harness',
  'session',
  'kind',
  'model',
  'status',
  'latency',
  'tokens',
  'cost',
];

const CARD_ROW =
  '@max-[43.25rem]/events:grid @max-[43.25rem]/events:h-auto @max-[43.25rem]/events:grid-cols-[auto_auto_auto_minmax(0,1fr)_auto_auto_auto] @max-[43.25rem]/events:items-center @max-[43.25rem]/events:gap-x-1.5 @max-[43.25rem]/events:gap-y-1.5 @max-[43.25rem]/events:px-4 @max-[43.25rem]/events:py-2.5';
// `p-0!` must beat `Table`'s `[&_td:first-child]:pl-4` / `last-child:pr-4`,
// descendant selectors with higher specificity than a plain utility.
const CARD_CELL = '@max-[43.25rem]/events:p-0! @max-[43.25rem]/events:min-w-0';
// Disjoint compact padding tiers keep `Timestamp` and `Cost` aligned with
// `thead` without `!important` conflicts against desktop `last:pr-4`.
const COMPACT_CELL_10 =
  '@min-[43.25rem]/events:@max-[52rem]/events:px-1! @min-[43.25rem]/events:@max-[52rem]/events:first:pl-3! @min-[43.25rem]/events:@max-[52rem]/events:last:pr-2! @min-[52rem]/events:@max-[64.25rem]/events:px-1.5! @min-[52rem]/events:@max-[64.25rem]/events:first:pl-4! @min-[52rem]/events:@max-[64.25rem]/events:last:pr-2.5!';
const COMPACT_CELL_9 =
  '@min-[43.25rem]/events:@max-[57.5rem]/events:px-1.5! @min-[43.25rem]/events:@max-[57.5rem]/events:first:pl-4! @min-[43.25rem]/events:@max-[57.5rem]/events:last:pr-2.5!';
// `MetricCell` puts its horizontal padding and `min-w-18` (72px) on the inner
// `<button>` / `<span>`. Keep `p-0!` on `<td>` across all table widths so
// `Table`'s `[&_td:last-child]:pr-4` never double-pads, and mirror the header's
// right inset on the inner control in each tier.
const COMPACT_METRIC_10 =
  '@min-[43.25rem]/events:p-0! @min-[43.25rem]/events:@max-[52rem]/events:*:min-w-0 @min-[43.25rem]/events:@max-[52rem]/events:*:px-0.5 @min-[43.25rem]/events:@max-[52rem]/events:last:*:pr-2 @min-[52rem]/events:@max-[64.25rem]/events:*:min-w-0 @min-[52rem]/events:@max-[64.25rem]/events:*:px-1.5 @min-[52rem]/events:@max-[64.25rem]/events:last:*:pr-2.5 @min-[64.25rem]/events:last:*:pr-4';
const COMPACT_METRIC_9 =
  '@min-[43.25rem]/events:p-0! @min-[43.25rem]/events:@max-[57.5rem]/events:*:min-w-0 @min-[43.25rem]/events:@max-[57.5rem]/events:*:px-1.5 @min-[43.25rem]/events:@max-[57.5rem]/events:last:*:pr-2.5 @min-[57.5rem]/events:last:*:pr-4';
/*
 * A card's metric button is only its figure and bar; `*:min-w-0` drops the
 * button's 72px floor, and padding pulled back by a negative margin makes the
 * touch target 43px without moving the card's lines.
 */
const CARD_METRIC =
  '@max-[43.25rem]/events:*:p-0 @max-[43.25rem]/events:*:min-w-0 @max-[43.25rem]/events:*:-my-2 @max-[43.25rem]/events:*:py-2';
const CLAUDE_PREFIX_RE = /^claude-/;

/** Radii offered by the per-row time anchor, as [label, seconds either side]. */
const ANCHOR_RADII_SECS: ReadonlyArray<readonly [string, number]> = [
  ['±1m', 60],
  ['±5m', 300],
  ['±30m', 1800],
];

interface RequestEventsTableProps {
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
  /** Show harness identity beside Session in Logs. Narrow rows stack the two. */
  showHarness?: boolean;
  /**
   * Model cells lead with the provider mark by default. Detail views can
   * suppress it when the surrounding upstream identity already supplies it.
   * Optional inventory-derived provider identity stays outside the table to
   * avoid coupling isolated request feeds to the upstream query.
   */
  providerByUpstream?: ReadonlyMap<string, ProviderFamily>;
  /** Active provider lens used to disambiguate shared request kinds. */
  providerScope?: ProviderFamily;
  /** Hide an entity column the surrounding page already implies. */
  columns?: {
    principal?: boolean;
    upstream?: boolean;
  };
  sentinelRef?: React.RefObject<HTMLTableRowElement | null>;
  loadingMore?: boolean;
  hasMore?: boolean;
  /** Focus the surrounding time range on a row, in seconds either side. */
  onAnchorRange?: (tsMs: number, radiusSecs: number) => void;
}

/**
 * The status as a bare HTTP number, or an icon whose `Hint` names the outcome
 * when the number alone would mislead. In-flight rows leave it empty; the
 * timestamp's spinner marks them.
 */
function RequestStatusCell({
  outcome,
  compactCellClass,
}: {
  outcome: RequestOutcome;
  compactCellClass: string;
}) {
  const base = cx(CARD_CELL, compactCellClass, COLUMNS.status.card);
  if (outcome.type === 'partial') {
    return (
      <TableCell numeric className={base}>
        <span className="sr-only">In progress</span>
      </TableCell>
    );
  }
  if (outcome.type === 'ws_completed') {
    return (
      <TableCell numeric className={base}>
        <Hint
          openOnFocus={false}
          label={
            <span className="flex flex-col">
              <span>Completed</span>
              <span className="text-text-muted">WebSocket</span>
            </span>
          }
        >
          <IconButton
            label="WebSocket request completed"
            className="-my-1.5 -mr-2 align-middle max-md:-my-3 max-md:-mr-3.5"
          >
            <CircleCheck
              strokeWidth={1.75}
              aria-hidden="true"
              className="text-traffic-success-text"
            />
          </IconButton>
        </Hint>
      </TableCell>
    );
  }
  if (outcome.type === 'completed') {
    return (
      <TableCell
        numeric
        className={cx(
          base,
          STATUS_TONE_TEXT_CLASS[requestOutcomeTone(outcome)],
        )}
      >
        {outcome.status}
      </TableCell>
    );
  }
  const disconnected = outcome.type === 'client_disconnected';
  const title =
    outcome.type === 'client_disconnected'
      ? 'Client disconnected'
      : outcome.label;
  const transportLabel =
    outcome.protocol === 'websocket' ? 'WebSocket' : `HTTP ${outcome.status}`;
  const detail =
    outcome.error_code != null && outcome.error_code !== title
      ? `${transportLabel} · ${outcome.error_code}`
      : transportLabel;
  const Icon = disconnected ? Unplug : CircleAlert;
  return (
    <TableCell numeric className={base}>
      <Hint
        openOnFocus={false}
        label={
          <span className="flex flex-col">
            <span>{title}</span>
            <span className="text-text-muted">{detail}</span>
          </span>
        }
      >
        {/* Tone sits on the glyph: `cx` does not merge, so a `text-*` on the
        button would race `IconButton`'s own `text-text-muted`. */}
        <IconButton
          label={`${title} (${transportLabel})`}
          className="-my-1.5 -mr-2 align-middle max-md:-my-3 max-md:-mr-3.5"
        >
          <Icon
            strokeWidth={1.75}
            aria-hidden="true"
            className={disconnected ? 'text-warn-text' : 'text-danger-text'}
          />
        </IconButton>
      </Hint>
    </TableCell>
  );
}

interface RequestEventRowProps {
  event: RequestEventWithPhase;
  eventKey: string;
  principalName: string | null;
  upstreamName: string | null;
  provider: ProviderFamily | null;
  showProviderLogo: boolean;
  showHarness: boolean;
  showPrincipal: boolean;
  showUpstream: boolean;
  selected: boolean;
  flash: boolean;
  selectEvent: React.Dispatch<React.SetStateAction<string | null>>;
  onAnchorRange?: (tsMs: number, radiusSecs: number) => void;
}

function inferProviderFromModel(
  model: string | null | undefined,
): ProviderFamily | null {
  if (model == null) return null;
  let normalized = model.trim().toLowerCase();
  if (!normalized) return null;
  const slashIndex = normalized.lastIndexOf('/');
  if (slashIndex >= 0) {
    normalized = normalized.slice(slashIndex + 1);
  }
  if (normalized.startsWith('claude')) return 'anthropic';
  if (
    normalized.startsWith('gpt-') ||
    normalized.startsWith('gpt4') ||
    normalized.startsWith('gpt5') ||
    normalized.startsWith('gpt6') ||
    normalized.startsWith('o1') ||
    normalized.startsWith('o3') ||
    normalized.startsWith('o4') ||
    normalized.startsWith('chatgpt') ||
    normalized.startsWith('codex') ||
    normalized.startsWith('text-embedding') ||
    normalized.startsWith('whisper') ||
    normalized.startsWith('tts-') ||
    normalized.startsWith('dall-e')
  ) {
    return 'openai';
  }
  if (
    normalized.startsWith('gemini') ||
    normalized.startsWith('imagen') ||
    normalized.startsWith('veo') ||
    normalized.startsWith('gemma')
  ) {
    return 'gemini';
  }
  if (normalized.startsWith('grok')) return 'xai';
  return null;
}

export function providerForEvent(
  event: RequestEventWithPhase,
  providerByUpstream?: ReadonlyMap<string, ProviderFamily>,
  providerScope?: ProviderFamily,
): ProviderFamily | null {
  const upstreamProvider =
    event.upstream_id == null
      ? undefined
      : providerByUpstream?.get(event.upstream_id);
  if (upstreamProvider != null) return upstreamProvider;
  const inferred = providersForRequestEventKind(event.event_kind);
  if (inferred.length === 1) return inferred[0];
  if (providerScope != null) return providerScope;
  return inferProviderFromModel(event.model);
}

const RequestEventRow = memo(function RequestEventRow({
  event,
  eventKey,
  principalName,
  upstreamName,
  provider,
  showProviderLogo,
  showHarness,
  showPrincipal,
  showUpstream,
  selected,
  flash,
  selectEvent,
  onAnchorRange,
}: RequestEventRowProps) {
  const isPartial = event._phase === 'partial';
  const protocol = resolveRequestProtocol(event);
  const outcome = getRequestOutcome(
    isPartial,
    event._phase === 'final' ? event.status : 0,
    event._phase === 'final' ? event.error_code : undefined,
    event._phase === 'final' ? event.upstream_error_type : undefined,
    protocol,
  );
  const tone = requestOutcomeTone(outcome);
  const tierBadge = serviceTierBadgeText(event.service_tier);
  const modelName = event.model?.replace(CLAUDE_PREFIX_RE, '') ?? null;
  // Keep the model family and version visible before optional badges.
  const modelFloorCh = modelName == null ? 0 : Math.min(modelName.length, 11);
  const at = eventTime(event);
  const bothEntities = showPrincipal && showUpstream;
  const compactCellClass = bothEntities ? COMPACT_CELL_10 : COMPACT_CELL_9;
  const compactMetricClass = bothEntities
    ? COMPACT_METRIC_10
    : COMPACT_METRIC_9;
  const harness = showHarness ? identifiedHarness(event) : null;
  const detection = event.harness_identity?.detection;
  const harnessName = harness
    ? harnessLabel(harness)
    : harnessDetectionLabel(detection);
  const version = harness ? event.harness_identity?.version : null;
  const session = showHarness ? displayedSession(event) : null;
  const scope = showHarness ? logicalSessionScope(event) : null;
  const sessionId = showHarness
    ? (session?.id ?? null)
    : (event.thread_id ?? null);
  const role = session?.role?.replaceAll('_', ' ');
  const harnessNameAndVersion = version
    ? `${harnessName} ${version}`
    : harnessName;

  return (
    <TableRow
      interactive
      selected={selected}
      className={cx(
        'focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent',
        flash && 'flash-in',
        // Pulse the cells, not the row: `flash-in` owns the row's `animation`.
        isPartial && 'motion-safe:*:animate-pulse',
        CARD_ROW,
      )}
      onClick={() => selectEvent(eventKey)}
      tabIndex={0}
      onKeyDown={(keyboardEvent) => {
        // Keys pressed on a control inside the row (metric breakdowns, time
        // anchors, the status icon) belong to that control, not to the row.
        if (keyboardEvent.target !== keyboardEvent.currentTarget) return;
        if (keyboardEvent.key === 'Enter' || keyboardEvent.key === ' ') {
          keyboardEvent.preventDefault();
          selectEvent(eventKey);
        }
      }}
      aria-selected={selected}
      aria-label={`View request ${eventKey}`}
    >
      <TableCell
        className={cx(
          'group/ts relative text-text-muted tabular-nums',
          CARD_CELL,
          compactCellClass,
          COLUMNS.time.card,
        )}
      >
        {/* Errors and in-flight rows get a marker in the cell's leading inset,
        so the time text stays aligned with its header whether or not one
        shows. Successful rows carry none. */}
        {tone !== 'ok' && (
          <span
            aria-hidden="true"
            className={cx(
              'absolute top-1/2 left-0.5 flex size-3 -translate-y-1/2 items-center justify-center @max-[43.25rem]/events:-left-3.5 @max-[43.25rem]/events:size-3.5',
              bothEntities &&
                '@min-[43.25rem]/events:@max-[52rem]/events:left-px @min-[43.25rem]/events:@max-[52rem]/events:size-2.5',
            )}
          >
            {outcome.type === 'partial' ? (
              <Spinner className="size-full text-text motion-reduce:animate-none" />
            ) : (
              <span className={cx('status-dot', tone)} />
            )}
          </span>
        )}
        <RelativeTime compact ts={at} className="block truncate" />
        {onAnchorRange != null && at != null && (
          <span className="absolute inset-y-0 left-0 z-1 flex items-center gap-0.5 whitespace-nowrap bg-bg-sub pl-[inherit] pr-1 opacity-0 transition-opacity group-hover/ts:opacity-100 group-focus-within/ts:opacity-100 @max-[43.25rem]/events:right-0 @max-[43.25rem]/events:left-auto">
            {ANCHOR_RADII_SECS.map(([label, radius]) => (
              <button
                key={label}
                type="button"
                className="rounded-sm px-1 text-caption text-text-muted transition-colors hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent"
                aria-label={`Show ${label} around this request`}
                title={`Show ${label} around this request`}
                onClick={(clickEvent) => {
                  clickEvent.stopPropagation();
                  onAnchorRange(at.getTime(), radius);
                }}
              >
                {label}
              </button>
            ))}
          </span>
        )}
      </TableCell>
      {showPrincipal && (
        <TableCell
          className={cx(
            'truncate',
            CARD_CELL,
            compactCellClass,
            bothEntities ? COLUMNS.principal.cardBoth : COLUMNS.principal.card,
          )}
          title={principalName ?? undefined}
        >
          {principalName ?? <EmptyValue label="No principal" />}
        </TableCell>
      )}
      {showUpstream && (
        <TableCell
          className={cx(
            'truncate',
            CARD_CELL,
            compactCellClass,
            bothEntities ? COLUMNS.upstream.cardBoth : COLUMNS.upstream.card,
          )}
          title={upstreamName ?? undefined}
        >
          {upstreamName ?? <EmptyValue label="No upstream" />}
        </TableCell>
      )}
      {showHarness && (
        <TableCell
          className={cx(COLUMNS.harness.card, 'py-0!')}
          title={harnessNameAndVersion}
        >
          <span
            className={cx(
              'block truncate text-caption',
              !harness && 'text-text-faint',
            )}
          >
            {harnessName}
          </span>
          {version ? (
            <span className="block truncate text-caption text-text-faint">
              {version}
            </span>
          ) : null}
        </TableCell>
      )}
      <TableCell
        className={cx(
          'overflow-hidden',
          CARD_CELL,
          compactCellClass,
          bothEntities && '@min-[43.25rem]/events:@max-[52rem]/events:px-0.5!',
          showHarness && 'py-0!',
          COLUMNS.session.card,
        )}
      >
        {showHarness && detection ? (
          <span
            className="block text-caption text-text-faint @min-[69.75rem]/events:hidden"
            title={harnessNameAndVersion}
          >
            <span className="block truncate">{harnessName}</span>
            {version ? <span className="block truncate">{version}</span> : null}
          </span>
        ) : null}
        <SessionChip
          sessionId={sessionId}
          colorKey={scope?.key}
          compactVariant={bothEntities ? '10col' : '9col'}
        />
        {role ? (
          <span
            className="block truncate text-caption text-text-faint"
            title={role}
          >
            {role}
          </span>
        ) : null}
      </TableCell>
      <TableCell
        className={cx(
          'overflow-hidden',
          CARD_CELL,
          compactCellClass,
          COLUMNS.kind.card,
        )}
      >
        <RequestKindBadge
          requestKind={
            showHarness ? effectiveObservedKind(event) : event.request_kind
          }
        />
      </TableCell>
      <TableCell
        className={cx(
          'overflow-hidden text-text-muted',
          CARD_CELL,
          compactCellClass,
          COLUMNS.model.card,
        )}
      >
        <span className="flex min-w-0 items-center gap-2">
          {showProviderLogo && provider != null ? (
            <ProviderLogo
              className="shrink-0 text-text-muted"
              provider={provider}
              title={`${PROVIDER_LABELS[provider]} provider`}
            />
          ) : null}
          {event.model != null && modelName != null ? (
            // Name first, whole badges only. The name keeps 11 characters (or
            // its whole text when shorter); its shrink weight of 100 makes it
            // absorb nearly all overflow until it freezes at that floor. The
            // badge group then shrinks. A flex line always places its first
            // item even when it overflows, so a zero-width spacer leads the
            // visible line: a badge that doesn't fit beside it wraps onto the
            // clipped second line whole, never a partial pill. `-ml-2` cancels
            // the spacer's gap. The drawer shows metadata even when clipped here.
            <span
              className="min-w-0 shrink-[100] truncate font-mono text-data"
              style={{ minWidth: `${modelFloorCh}ch` }}
              title={event.model}
              aria-label={event.model}
            >
              {modelName}
            </span>
          ) : (
            <EmptyValue label="No model" />
          )}
          {tierBadge != null && (
            <span className="-ml-2 flex h-5 min-w-0 flex-wrap gap-x-2 overflow-hidden">
              <span aria-hidden="true" className="h-5 w-0" />
              <Badge tone="neutral" className="shrink-0">
                {tierBadge}
              </Badge>
            </span>
          )}
        </span>
      </TableCell>
      <RequestStatusCell
        outcome={outcome}
        compactCellClass={compactCellClass}
      />
      <LatencyCell
        event={event}
        className={cx(CARD_METRIC, compactMetricClass, COLUMNS.latency.card)}
      />
      <TokenCell
        event={event}
        compactVariant={bothEntities ? '10col' : '9col'}
        className={cx(CARD_METRIC, compactMetricClass, COLUMNS.tokens.card)}
      />
      <CostCell
        event={event}
        isPartial={isPartial}
        className={cx(CARD_METRIC, compactMetricClass, COLUMNS.cost.card)}
      />
    </TableRow>
  );
});

export const RequestEventsTable = memo(function RequestEventsTable({
  events,
  principalNameMap,
  loading,
  reservedRowCount = 5,
  emptyTitle = 'No requests',
  emptyDescription,
  emptyAction,
  emptyHeadingLevel,
  liveFlashIds,
  showProviderLogo = true,
  showHarness = false,
  columns,
  sentinelRef,
  loadingMore,
  hasMore,
  providerByUpstream,
  providerScope,
  onAnchorRange,
}: RequestEventsTableProps) {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const selected = selectedId
    ? (events.find((e) => (e.event_id ?? e.request_id) === selectedId) ?? null)
    : null;
  const showPrincipal = columns?.principal ?? true;
  const showUpstream = columns?.upstream ?? true;
  const bothEntities = showPrincipal && showUpstream;
  const compactCellClass = bothEntities ? COMPACT_CELL_10 : COMPACT_CELL_9;
  const visible = COLUMN_ORDER.filter(
    (k) =>
      (k !== 'principal' || showPrincipal) &&
      (k !== 'upstream' || showUpstream) &&
      (k !== 'harness' || showHarness),
  );
  const colCount = visible.length;
  const minColWidth = (column: Column): number =>
    bothEntities ? (column.rem ?? 0) : (column.rem9 ?? column.rem ?? 0);
  const sessionFloorRem = bothEntities
    ? SESSION_FLOOR_REM_10
    : SESSION_FLOOR_REM_9;
  // Both 9-column and 10-column layouts keep a 43.25rem floor so table mode
  // never overflows its container at any width >= 43.25rem.
  const minWidthRem = visible.reduce(
    (sum, k) => sum + (COLUMNS[k].rem == null ? 0 : minColWidth(COLUMNS[k])),
    sessionFloorRem,
  );
  const desktopWidthRem = visible.reduce(
    (sum, k) => sum + COLUMNS[k].remDesktop,
    0,
  );
  const tabletSpanRem = desktopWidthRem - minWidthRem;
  const totalGrow = visible.reduce(
    (sum, k) => sum + ((COLUMNS[k] as Column).grow ?? 0),
    0,
  );
  const reservedBodyStyle =
    loading || events.length === 0
      ? { height: `${reservedRowCount * RESERVED_ROW_REM}rem` }
      : undefined;

  return (
    <>
      <div className="@container/events">
        <Table
          className={cx(
            'table-fixed @min-[43.25rem]/events:min-w-(--events-min-w) @max-[43.25rem]/events:block',
            showHarness && '@min-[69.75rem]/events:[--events-harness-w:5.5rem]',
            bothEntities
              ? '@min-[43.25rem]/events:@max-[52rem]/events:text-caption @min-[52rem]/events:@max-[64.25rem]/events:[--events-tokens-w:7.5rem] @min-[64.25rem]/events:[--events-tokens-w:11.25rem] @min-[52rem]/events:@max-[64.25rem]/events:[--events-cost-w:5.875rem] @min-[64.25rem]/events:[--events-cost-w:6.75rem]'
              : '@min-[57.5rem]/events:[--events-tokens-w:11.25rem] @min-[57.5rem]/events:[--events-cost-w:6.75rem]',
          )}
          style={
            {
              '--events-min-w': `${minWidthRem}rem`,
              '--events-desktop-w': `${desktopWidthRem}rem`,
              '--events-tablet-span': `${tabletSpanRem}rem`,
            } as React.CSSProperties
          }
        >
          <colgroup className="@max-[43.25rem]/events:hidden">
            {visible.map((k) => {
              const column: Column = COLUMNS[k];
              if (column.rem == null) return <col key={k} />;
              if (k === 'harness') {
                return (
                  <col
                    key={k}
                    className="hidden @min-[69.75rem]/events:table-column"
                    style={{ width: 'var(--events-harness-w)' }}
                  />
                );
              }
              const minRem = minColWidth(column);
              if (k === 'tokens') {
                return (
                  <col
                    key={k}
                    style={{ width: `var(--events-tokens-w, ${minRem}rem)` }}
                  />
                );
              }
              if (k === 'cost') {
                return (
                  <col
                    key={k}
                    style={{ width: `var(--events-cost-w, ${minRem}rem)` }}
                  />
                );
              }
              const tabletShare = (column.remDesktop - minRem) / tabletSpanRem;
              const desktopShare =
                totalGrow > 0 ? (column.grow ?? 0) / totalGrow : 0;
              const availableWidth = '100cqw - var(--events-harness-w, 0rem)';
              const tabletWidth = `clamp(0rem, ${availableWidth} - var(--events-min-w), var(--events-tablet-span))`;
              const desktopWidth = `max(0rem, ${availableWidth} - var(--events-desktop-w))`;
              const width =
                desktopShare > 0
                  ? `calc(${minRem}rem + ${tabletWidth} * ${tabletShare} + ${desktopWidth} * ${desktopShare})`
                  : `calc(${minRem}rem + ${tabletWidth} * ${tabletShare})`;
              return <col key={k} style={{ width }} />;
            })}
          </colgroup>
          <TableHead className="@max-[43.25rem]/events:hidden">
            <tr>
              {visible.map((k) => {
                const column: Column = COLUMNS[k];
                return (
                  <TableHeadCell
                    key={k}
                    numeric={column.numeric}
                    className={cx(
                      compactCellClass,
                      k === 'harness' && column.card,
                    )}
                  >
                    {column.label}
                  </TableHeadCell>
                );
              })}
            </tr>
          </TableHead>
          <tbody
            style={reservedBodyStyle}
            className="@max-[43.25rem]/events:block"
          >
            {loading ? (
              Array.from({ length: reservedRowCount }).map((_, i) => (
                <SkeletonRow
                  key={i}
                  cols={colCount}
                  // In the card arrangement the placeholder is one line of the
                  // first three cells.
                  className="h-10 @max-[43.25rem]/events:flex @max-[43.25rem]/events:items-center @max-[43.25rem]/events:px-1"
                  cellClassNames={visible.map((key, index) =>
                    key === 'harness'
                      ? COLUMNS.harness.card
                      : index < 3
                        ? '@max-[43.25rem]/events:flex-1'
                        : '@max-[43.25rem]/events:hidden',
                  )}
                  skeletonClassNames={visible.map((k) => {
                    const column: Column = COLUMNS[k];
                    return column.numeric ? 'w-3/4 ml-auto' : 'w-3/4';
                  })}
                />
              ))
            ) : events.length ? (
              events.map((event) => {
                const eventKey = event.event_id ?? event.request_id;
                return (
                  <RequestEventRow
                    key={eventKey}
                    event={event}
                    eventKey={eventKey}
                    principalName={
                      (event.principal_id &&
                        principalNameMap.get(event.principal_id)) ??
                      event.principal_id ??
                      null
                    }
                    upstreamName={event.upstream_name ?? null}
                    provider={providerForEvent(
                      event,
                      providerByUpstream,
                      providerScope,
                    )}
                    showProviderLogo={showProviderLogo}
                    showHarness={showHarness}
                    showPrincipal={showPrincipal}
                    showUpstream={showUpstream}
                    selected={selectedId === eventKey}
                    flash={liveFlashIds?.has(eventKey) ?? false}
                    selectEvent={setSelectedId}
                    onAnchorRange={onAnchorRange}
                  />
                );
              })
            ) : (
              <tr className="h-full">
                <td colSpan={colCount} className="px-4 align-middle">
                  <EmptyState
                    title={emptyTitle}
                    description={emptyDescription}
                    action={emptyAction}
                    headingLevel={emptyHeadingLevel}
                  />
                </td>
              </tr>
            )}
            {events.length > 0 && sentinelRef && (
              <tr ref={sentinelRef}>
                <td
                  colSpan={colCount}
                  className="px-3 py-4 text-center text-caption text-text-faint"
                >
                  {loadingMore ? 'Loading…' : hasMore ? '' : 'No more entries'}
                </td>
              </tr>
            )}
          </tbody>
        </Table>
      </div>
      <RequestEventDrawer
        event={selected}
        principalName={
          selected?.principal_id
            ? (principalNameMap.get(selected.principal_id) ?? null)
            : null
        }
        providerByUpstream={providerByUpstream}
        providerScope={providerScope}
        onClose={() => setSelectedId(null)}
      />
    </>
  );
});
