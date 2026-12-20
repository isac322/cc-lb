import { useQueryClient } from '@tanstack/react-query';
import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  ArrowLeft,
  ChevronDown,
  ChevronRight,
  CornerDownRight,
  Terminal,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import type {
  CacheKeepaliveHorizon,
  CacheKeepaliveRow,
  CacheKeepaliveSummary,
} from '../../../lib/cacheKeepaliveApi';
import {
  type Principal,
  qk,
  useCacheKeepaliveSessions,
} from '../../../lib/queries';
import { HelpIcon } from '../../ui/HelpIcon';
import {
  Badge,
  Button,
  cx,
  Drawer,
  EmptyState,
  SegmentedControl,
  type SegmentedOption,
  Skeleton,
} from '../../ui/primitives';
import { mergeLiveSessions } from './liveMergeSessions';
import {
  fmtUsdPlain,
  fmtUsdSigned,
  SessionDetailPane,
} from './SessionDetailPane';
import { type StateTone, sessionStateDisplay } from './sessionStateDisplay';

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  principal: Principal;
}

const HORIZON_OPTIONS: SegmentedOption<CacheKeepaliveHorizon>[] = [
  { value: '1h', label: '1h' },
  { value: '6h', label: '6h' },
  { value: '24h', label: '24h' },
  { value: '7d', label: '7d' },
  { value: 'all', label: 'All time' },
];

export interface SplitUsdParts {
  intPart: string;
  fracDigits: string;
  hasDot: boolean;
}

/**
 * Formats a USD amount, retaining cents from $0.10, and splits at the decimal point `.`
 * so all rows in the same alignment scope align their `.` at the exact same X coordinate.
 */
export function splitUsdNoTrailingZeros(
  val: number | null,
  signed: boolean,
): SplitUsdParts {
  if (val === null) {
    return { intPart: '—', fracDigits: '', hasDot: false };
  }
  if (Math.abs(val) < 0.00005) {
    return { intPart: '$0', fracDigits: '', hasDot: false };
  }
  const formatted = signed || val < 0 ? fmtUsdSigned(val) : fmtUsdPlain(val);
  const fixed = formatted.slice(formatted.indexOf('$') + 1);
  const sign = val > 0 ? (signed ? '+' : '') : '−';
  const dotIdx = fixed.indexOf('.');
  if (dotIdx === -1) {
    return { intPart: `${sign}$${fixed}`, fracDigits: '', hasDot: false };
  }
  return {
    intPart: `${sign}$${fixed.slice(0, dotIdx)}`,
    fracDigits: fixed.slice(dotIdx + 1),
    hasDot: true,
  };
}

function pnlTone(value: number | null): string {
  if (value == null) return 'text-text-muted';
  if (value > 0) return 'text-traffic-success-text';
  if (value < 0) return 'text-warn-text';
  return 'text-text-muted';
}

export function DecimalAlignedUsd({
  value,
  signed = true,
  maxFracDigits,
  scope,
  className,
}: {
  value: number | null;
  signed?: boolean;
  maxFracDigits: number;
  scope: 'group' | 'item';
  className?: string;
}) {
  const { intPart, fracDigits, hasDot } = splitUsdNoTrailingZeros(
    value,
    signed,
  );
  const padRightCh = Math.max(0, maxFracDigits - fracDigits.length);

  return (
    <span
      data-decimal-scope={scope}
      style={padRightCh > 0 ? { paddingRight: `${padRightCh}ch` } : undefined}
      className={cx(
        'inline-flex shrink-0 whitespace-nowrap items-baseline justify-end text-caption tabular-nums',
        pnlTone(value),
        className,
      )}
    >
      {intPart}
      {hasDot ? (
        <span data-decimal-dot={scope}>.</span>
      ) : maxFracDigits > 0 ? (
        <span aria-hidden="true" className="invisible after:content-['.']" />
      ) : null}
      {fracDigits}
    </span>
  );
}

function threadId(id: string): string {
  const threadIdx = id.indexOf('thread:');
  if (threadIdx >= 0) return id.slice(threadIdx + 'thread:'.length);
  return id.slice(id.lastIndexOf('/') + 1);
}

function sessionLabels(
  rows: CacheKeepaliveRow[],
  assigned: Map<string, string>,
) {
  // Labels stay stable, except that a bare prefix becomes ambiguous once a
  // peer sharing it loads; upgrade it so neither row keeps the bare prefix.
  for (const row of rows) {
    const prefix = threadId(row.id).slice(0, 8);
    if (
      assigned.get(row.id) === prefix &&
      threadId(row.id) !== prefix &&
      rows.some(
        (peer) =>
          peer.id !== row.id && threadId(peer.id).slice(0, 8) === prefix,
      )
    )
      assigned.delete(row.id);
  }
  const used = new Set(assigned.values());
  for (const row of rows) {
    if (assigned.has(row.id)) continue;
    const raw = threadId(row.id);
    const prefix = raw.slice(0, 8);
    const peers = rows.filter(
      (peer) => threadId(peer.id).slice(0, 8) === prefix,
    );
    let label = prefix;
    if (peers.length > 1 || used.has(label)) {
      let length = Math.min(6, raw.length);
      while (
        length < raw.length &&
        (peers.some(
          (peer) =>
            peer.id !== row.id &&
            threadId(peer.id).slice(-length) === raw.slice(-length),
        ) ||
          used.has(`${prefix}…${raw.slice(-length)}`))
      )
        length += 1;
      label =
        prefix.length + length >= raw.length
          ? raw
          : `${prefix}…${raw.slice(-length)}`;
      if (used.has(label)) label = row.id;
    }
    assigned.set(row.id, label);
    used.add(label);
  }
  return assigned;
}

function SessionMasterRow({
  row,
  label,
  selected,
  maxItemFracDigits,
  onSelect,
}: {
  row: CacheKeepaliveRow;
  label: string;
  selected: boolean;
  maxItemFracDigits: number;
  onSelect: () => void;
}) {
  const renewals = row.retained_renewals ?? row.attempts ?? 0;
  const renewalLabel = `${renewals.toLocaleString('en-US')} ${renewals === 1 ? 'renewal' : 'renewals'}`;
  const display = sessionStateDisplay(row.state);
  const tone: StateTone = row.error != null ? 'danger' : display.tone;
  const badgeTone = tone === 'live' ? 'accent' : tone;

  return (
    <SdkButton
      type="button"
      data-session-id={row.id}
      title={row.id}
      className={cx(
        'flex w-full items-start justify-between gap-2 rounded-sm pl-5 pr-3.5 py-1.5 text-left transition-colors',
        selected
          ? 'bg-selected text-text'
          : 'text-text-muted hover:bg-overlay-2 hover:text-text',
        'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-[-2px]',
      )}
      aria-current={selected ? 'true' : undefined}
      onClick={onSelect}
    >
      <span className="grid min-w-0 flex-1 grid-cols-[auto_minmax(0,1fr)] items-center gap-x-2 gap-y-1">
        <span aria-hidden="true" className={cx('status-dot shrink-0', tone)} />
        <span className="min-w-0 truncate font-mono text-data text-text">
          {label}
        </span>
        <span className="col-start-2 flex flex-wrap items-center gap-2">
          <span className="shrink-0 text-caption text-text-faint tabular-nums">
            {renewalLabel}
          </span>
          <span
            role="status"
            aria-label={`Session state: ${display.label}`}
            className="shrink-0"
          >
            <Badge tone={badgeTone}>{display.label}</Badge>
          </span>
        </span>
      </span>
      <DecimalAlignedUsd
        value={row.net_pnl}
        signed={row.net_pnl !== null && Math.abs(row.net_pnl) >= 0.00005}
        maxFracDigits={maxItemFracDigits}
        scope="item"
        className="font-medium"
      />
    </SdkButton>
  );
}
function DeletedSessionsRow({
  summary,
  maxFracDigits,
}: {
  summary: CacheKeepaliveSummary;
  maxFracDigits: number;
}) {
  return (
    <div
      className="flex w-full items-start justify-between gap-2 rounded-sm bg-overlay-2 pl-5 pr-3.5 py-1.5 text-left"
      data-testid="cache-keepalive-deleted-sessions"
    >
      <span className="min-w-0">
        <span className="flex items-center gap-1.5 truncate text-label text-text">
          <span>
            Deleted sessions (
            {summary.unlisted_sessions.toLocaleString('en-US')})
          </span>
          <HelpIcon
            label="Deleted sessions retention note"
            text="Session records were removed after retention, but their renewal cost stays in the totals."
          />
        </span>
        <span className="block text-caption text-text-faint">
          {summary.unlisted_renewals.toLocaleString('en-US')} renewals · Spent{' '}
          <span className="whitespace-nowrap">
            {fmtUsdPlain(summary.unlisted_spent)}
          </span>
        </span>
      </span>
      <span className="flex shrink-0 items-baseline gap-1 text-caption text-text-muted">
        Net
        <DecimalAlignedUsd
          value={summary.unlisted_net}
          maxFracDigits={maxFracDigits}
          scope="group"
        />
      </span>
    </div>
  );
}

function SheetSummaryHeader({
  horizon,
  summary,
  isLoading,
  onHorizonChange,
  showHorizon,
}: {
  horizon: CacheKeepaliveHorizon;
  summary: CacheKeepaliveSummary | undefined;
  isLoading: boolean;
  onHorizonChange: (h: CacheKeepaliveHorizon) => void;
  showHorizon: boolean;
}) {
  const effectiveCostSaved = summary?.cost_saved ?? null;
  const effectiveTotalAvoided = summary?.total_avoided ?? null;
  const qualification = summary
    ? [
        effectiveCostSaved === null
          ? 'Price unknown'
          : summary.evidence_status !== 'observed'
            ? `Follow-up ${summary.evidence_status}`
            : null,
        summary.not_needed_cycles > 0
          ? `${summary.not_needed_cycles} not needed`
          : null,
      ]
        .filter(Boolean)
        .join(' · ')
    : null;

  return (
    <header
      className="shrink-0 border-b border-subtle px-4 py-3"
      data-testid="cache-keepalive-pnl-equation"
    >
      <div className="flex flex-col gap-3 md:flex-row md:flex-wrap md:items-center md:justify-between">
        <div className="order-2 min-w-0 md:order-1 md:flex-1">
          {isLoading ? (
            <Skeleton className="h-5 w-52" />
          ) : summary ? (
            <>
              <dl className="grid grid-cols-3 gap-x-5 tabular-nums md:flex md:gap-x-6">
                <div>
                  <dt className="text-caption text-text-faint">Net</dt>
                  <dd
                    className={cx(
                      'text-body font-medium',
                      pnlTone(effectiveCostSaved),
                    )}
                  >
                    {fmtUsdSigned(effectiveCostSaved)}
                  </dd>
                </div>
                <div>
                  <dt className="text-caption text-text-faint">Saved</dt>
                  <dd className="text-body text-text">
                    {fmtUsdPlain(effectiveTotalAvoided)}
                  </dd>
                </div>
                <div>
                  <dt className="text-caption text-text-faint">Spent</dt>
                  <dd className="text-body text-text">
                    {fmtUsdPlain(summary.total_spent)}
                  </dd>
                </div>
              </dl>
              {qualification ? (
                <p className="mt-1 text-caption text-text-faint">
                  {qualification}
                </p>
              ) : null}
            </>
          ) : (
            <span className="text-caption text-text-faint">
              No summary available
            </span>
          )}
        </div>

        {showHorizon ? (
          <div className="order-1 flex min-w-0 flex-wrap items-center justify-between gap-x-3 gap-y-2 md:order-2 md:justify-end">
            <SegmentedControl
              ariaLabel="Time range"
              size="sm"
              value={horizon}
              onChange={onHorizonChange}
              options={HORIZON_OPTIONS}
              className="max-md:w-full max-md:[&>button]:flex-1"
            />
          </div>
        ) : null}
      </div>
    </header>
  );
}

function SessionListSkeleton() {
  return (
    <div className="divide-y divide-row px-2 py-2" aria-hidden="true">
      {Array.from({ length: 5 }).map((_, i) => (
        <div
          key={i}
          data-testid="cache-keepalive-session-skeleton-row"
          className="flex items-center justify-between gap-2 px-2 py-2"
        >
          <Skeleton className="h-4 w-28" />
          <Skeleton className="h-4 w-14" />
        </div>
      ))}
    </div>
  );
}

const horizonByPrincipal = new Map<string, CacheKeepaliveHorizon>();

export function CacheKeepaliveSessionsDrawer({
  open,
  onOpenChange,
  principal,
}: Props) {
  const queryClient = useQueryClient();
  const labelsByPrincipal = useRef(new Map<string, Map<string, string>>());
  const [collapsedTriggers, setCollapsedTriggers] = useState<
    Record<string, boolean>
  >({});
  const [horizon, setHorizon] = useState<CacheKeepaliveHorizon>(
    () => horizonByPrincipal.get(principal.id) ?? '24h',
  );
  const [selectedSessionId, setSelectedSessionId] = useState<string | null>(
    null,
  );

  useEffect(() => {
    setSelectedSessionId(null);
    setCollapsedTriggers({});
    setHorizon(horizonByPrincipal.get(principal.id) ?? '24h');
  }, [principal.id]);

  const handleHorizonChange = (next: CacheKeepaliveHorizon) => {
    horizonByPrincipal.set(principal.id, next);
    setHorizon(next);
  };

  const enabled = principal.cache_keepalive?.enabled ?? false;
  const query = useCacheKeepaliveSessions(
    principal.id,
    {
      horizon,
      status: enabled ? 'visible' : 'all',
    },
    open,
  );

  const groups = query.data?.pages[0]?.groups ?? [];
  const loadedRows = useMemo(
    () =>
      mergeLiveSessions(
        query.data?.pages.flatMap((page) => page.rows ?? []) ?? [],
      ),
    [query.data],
  );
  let assignedLabels = labelsByPrincipal.current.get(principal.id);
  if (!assignedLabels) {
    assignedLabels = new Map();
    labelsByPrincipal.current.set(principal.id, assignedLabels);
  }
  const labels = sessionLabels(loadedRows, assignedLabels);
  const loadedRowsByGroup = useMemo(() => {
    const byGroup = new Map<string, CacheKeepaliveRow[]>();
    for (const row of loadedRows) {
      const rows = byGroup.get(row.group_key) ?? [];
      rows.push(row);
      byGroup.set(row.group_key, rows);
    }
    return byGroup;
  }, [loadedRows]);

  const pagesComplete =
    !query.isLoading && !query.hasNextPage && !query.isFetchingNextPage;

  useEffect(() => {
    const overviewSummary = query.data?.pages[0]?.summary;
    if (open && horizon === '24h' && overviewSummary) {
      // The summary query stores the list response and selects `.summary`.
      queryClient.setQueryData(qk.cacheKeepaliveSummary(principal.id), {
        summary: overviewSummary,
        groups: null,
        rows: [],
        next_cursor: null,
      });
    }
  }, [horizon, open, principal.id, query.data, queryClient]);

  // Group totals come from the overview response, not from the loaded page subset.
  const maxGroupFracDigits = useMemo(
    () =>
      groups.reduce((max, group) => {
        const { fracDigits } = splitUsdNoTrailingZeros(
          group.net_pnl,
          group.net_pnl !== null && Math.abs(group.net_pnl) >= 0.00005,
        );
        return Math.max(max, fracDigits.length);
      }, 0),
    [groups],
  );

  const maxItemFracDigits = useMemo(
    () =>
      loadedRows.reduce((max, row) => {
        const { fracDigits } = splitUsdNoTrailingZeros(
          row.net_pnl,
          row.net_pnl !== null && Math.abs(row.net_pnl) >= 0.00005,
        );
        return Math.max(max, fracDigits.length);
      }, 0),
    [loadedRows],
  );

  const hasSelection = selectedSessionId !== null;
  // A selected row can sit on a page that is not loaded. Only claim it left
  // the list once every page is loaded and it is still absent.
  const selectedSessionHidden =
    hasSelection &&
    pagesComplete &&
    !loadedRows.some((row) => row.id === selectedSessionId);
  const desktopSessionId = hasSelection
    ? selectedSessionHidden
      ? null
      : selectedSessionId
    : (loadedRows[0]?.id ?? null);
  const selectedDetailRow = loadedRows.find(
    (row) => row.id === desktopSessionId,
  );
  const detailRowFingerprint = selectedDetailRow
    ? JSON.stringify([
        selectedDetailRow.generation,
        selectedDetailRow.is_active,
        selectedDetailRow.state,
        selectedDetailRow.evidence_status,
        selectedDetailRow.net_pnl,
        selectedDetailRow.total_spent,
        selectedDetailRow.total_avoided,
        selectedDetailRow.retained_renewals ?? null,
      ])
    : null;
  const showMobileDetail = hasSelection;
  const summary = query.data?.pages[0]?.summary ?? undefined;
  const hasSplitContent =
    !query.isLoading &&
    !(query.isError && !query.data) &&
    (groups.length > 0 || (summary?.unlisted_sessions ?? 0) > 0);
  const totalSessions = groups.reduce(
    (total, group) => total + group.sessions,
    0,
  );

  const handleOpenChange = (nextOpen: boolean) => {
    if (!nextOpen) setSelectedSessionId(null);
    onOpenChange(nextOpen);
  };

  return (
    <Drawer
      open={open}
      onOpenChange={handleOpenChange}
      title="Cache keepalive sessions"
      description={principal.name}
      width="xl"
      bodyScroll={false}
    >
      <div
        className="flex h-full min-h-0 flex-col"
        data-testid="cache-keepalive-sessions-body"
      >
        <SheetSummaryHeader
          horizon={horizon}
          summary={summary}
          isLoading={query.isLoading}
          onHorizonChange={handleHorizonChange}
          showHorizon
        />

        {query.isError && query.data ? (
          <div
            className="flex items-center justify-between gap-3 border-b border-subtle bg-danger/8 px-4 py-2 text-caption"
            role="alert"
          >
            <span className="text-danger-text">
              Could not refresh sessions. Showing the last successful read.
            </span>
            <Button variant="ghost" size="sm" onClick={() => query.refetch()}>
              Retry
            </Button>
          </div>
        ) : null}

        {!enabled ? (
          <p
            className="shrink-0 border-b border-subtle px-4 py-2.5 text-body-sm text-text-muted"
            data-testid="cache-keepalive-sessions-off"
          >
            Keepalive is off — showing historical sessions only.
          </p>
        ) : null}

        <div
          className={cx(
            'min-h-0 flex-1 overflow-y-auto',
            hasSplitContent && 'md:overflow-hidden',
          )}
          data-testid="cache-keepalive-session-list-region"
          aria-busy={query.isLoading}
        >
          {query.isLoading ? (
            <SessionListSkeleton />
          ) : query.isError && !query.data ? (
            <div
              className="flex min-h-[340px] flex-col items-center justify-center gap-3 px-4 text-center"
              role="alert"
            >
              <p className="text-body text-danger-text">
                Unable to load cache keepalive sessions.
              </p>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => query.refetch()}
              >
                Retry sessions
              </Button>
            </div>
          ) : !enabled &&
            groups.length === 0 &&
            (summary?.unlisted_sessions ?? 0) === 0 ? (
            <EmptyState title="No sessions recorded" />
          ) : groups.length === 0 && (summary?.unlisted_sessions ?? 0) === 0 ? (
            <EmptyState title="No sessions in this range" />
          ) : (
            <div className="min-h-full md:grid md:h-full md:min-h-0 md:grid-cols-[248px_minmax(0,1fr)] md:divide-x md:divide-subtle lg:grid-cols-[272px_minmax(0,1fr)]">
              {/* Left Pane: Collapsible Trigger groups + Decimal-aligned USD columns */}
              <div
                className={cx(
                  showMobileDetail ? 'hidden md:block' : 'block',
                  'min-h-0 divide-y divide-row px-2 py-2 md:h-full md:overflow-y-auto',
                )}
              >
                {groups.map((group) => {
                  const loadedGroupRows =
                    loadedRowsByGroup.get(group.key) ?? [];
                  const isCollapsed = collapsedTriggers[group.key] ?? false;
                  return (
                    <div
                      key={group.key}
                      data-trigger-group={group.key}
                      className="py-1.5 first:pt-0 last:pb-0"
                    >
                      <SdkButton
                        type="button"
                        aria-expanded={!isCollapsed}
                        onClick={() =>
                          setCollapsedTriggers((prev) => ({
                            ...prev,
                            [group.key]: !prev[group.key],
                          }))
                        }
                        className="flex w-full items-center justify-between gap-2 rounded-sm px-2 py-1 text-left transition-colors hover:bg-overlay-2 focus-visible:outline-2 focus-visible:outline-accent"
                      >
                        <span className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
                          {isCollapsed ? (
                            <ChevronRight
                              aria-hidden="true"
                              strokeWidth={1.75}
                              className="h-3.5 w-3.5 shrink-0 text-text-faint"
                            />
                          ) : (
                            <ChevronDown
                              aria-hidden="true"
                              strokeWidth={1.75}
                              className="h-3.5 w-3.5 shrink-0 text-text-faint"
                            />
                          )}
                          {group.kind === 'tool' ? (
                            <>
                              <Terminal
                                aria-hidden="true"
                                strokeWidth={1.75}
                                className="h-3.5 w-3.5 shrink-0 text-text-faint"
                              />
                              <span
                                title={group.label}
                                className="min-w-0 truncate rounded-sm bg-overlay-4 px-1.5 py-0.5 font-mono text-data text-text"
                              >
                                {group.label}
                              </span>
                            </>
                          ) : (
                            <>
                              <CornerDownRight
                                aria-hidden="true"
                                strokeWidth={1.75}
                                className="h-3.5 w-3.5 shrink-0 text-text-faint"
                              />
                              <span
                                title={group.label}
                                className="min-w-0 truncate text-label text-text-muted"
                              >
                                {group.label}
                              </span>
                            </>
                          )}
                          <span className="shrink-0 text-caption text-text-faint tabular-nums">
                            ({group.sessions})
                          </span>
                        </span>
                        <DecimalAlignedUsd
                          value={group.net_pnl}
                          signed={
                            group.net_pnl !== null &&
                            Math.abs(group.net_pnl) >= 0.00005
                          }
                          maxFracDigits={maxGroupFracDigits}
                          scope="group"
                        />
                      </SdkButton>

                      {!isCollapsed ? (
                        <div className="mt-0.5 space-y-0.5">
                          {loadedGroupRows.map((row) => (
                            <SessionMasterRow
                              key={row.id}
                              row={row}
                              label={labels.get(row.id) ?? threadId(row.id)}
                              selected={row.id === desktopSessionId}
                              maxItemFracDigits={maxItemFracDigits}
                              onSelect={() => setSelectedSessionId(row.id)}
                            />
                          ))}
                        </div>
                      ) : null}
                    </div>
                  );
                })}
                {summary && summary.unlisted_sessions > 0 ? (
                  <DeletedSessionsRow
                    summary={summary}
                    maxFracDigits={maxGroupFracDigits}
                  />
                ) : null}
                {query.isFetchingNextPage ? (
                  <p
                    className="px-2 py-2 text-caption text-text-muted"
                    data-testid="cache-keepalive-loading-sessions"
                  >
                    Loading sessions… ({loadedRows.length} loaded)
                  </p>
                ) : query.hasNextPage ? (
                  <div className="flex flex-wrap items-center justify-between gap-2 px-2 py-2">
                    <p
                      className="text-caption text-text-muted"
                      data-testid="cache-keepalive-session-count"
                    >
                      {loadedRows.length} of {totalSessions} sessions shown
                    </p>
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => void query.fetchNextPage()}
                    >
                      Load more sessions
                    </Button>
                  </div>
                ) : null}
              </div>

              {/* Right Pane: Single compact context bar + D3 Proportional Time-Rail */}
              <div
                className={cx(
                  showMobileDetail ? 'block' : 'hidden',
                  'min-h-0 min-w-0 md:block md:h-full md:overflow-y-auto',
                )}
              >
                {selectedSessionHidden ? (
                  <div
                    className="flex h-full min-h-[340px] flex-col items-center justify-center gap-3 p-6 text-center"
                    data-testid="cache-keepalive-session-no-longer-listed"
                  >
                    <p className="text-body-sm text-text-muted">
                      This session is no longer in this list.
                    </p>
                    <Button
                      variant="ghost"
                      size="sm"
                      className="min-h-11"
                      iconLeft={
                        <ArrowLeft aria-hidden="true" strokeWidth={1.75} />
                      }
                      onClick={() => setSelectedSessionId(null)}
                    >
                      Back to sessions
                    </Button>
                  </div>
                ) : desktopSessionId ? (
                  <SessionDetailPane
                    principalId={principal.id}
                    sessionId={desktopSessionId}
                    rowLifecycle={selectedDetailRow}
                    horizon={horizon}
                    rowFingerprint={detailRowFingerprint}
                    onClose={() => setSelectedSessionId(null)}
                  />
                ) : null}
              </div>
            </div>
          )}
        </div>
      </div>
    </Drawer>
  );
}
