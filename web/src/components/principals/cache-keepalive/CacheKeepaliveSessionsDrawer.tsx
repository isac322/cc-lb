import { useQueryClient } from '@tanstack/react-query';
import { ChevronRight } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import type {
  CacheKeepaliveGroup,
  CacheKeepaliveHorizon,
  CacheKeepaliveRow,
  CacheKeepaliveSummary,
} from '../../../lib/cacheKeepaliveApi';
import { useNumbers } from '../../../lib/numbers';
import {
  type Principal,
  qk,
  useCacheKeepaliveSessions,
} from '../../../lib/queries';
import { useRowNavigation } from '../../kit/useRowNavigation';
import { HelpIcon } from '../../ui/HelpIcon';
import {
  Button,
  cx,
  Drawer,
  EmptyState,
  Notice,
  SegmentedControl,
  type SegmentedOption,
  Skeleton,
  StatusBadge,
} from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import { mergeLiveSessions } from './liveMergeSessions';
import { fmtUsdPlain, fmtUsdSigned, savedDetail, savedHeadline } from './money';
import { BackToSessions, SessionDetailPane } from './SessionDetailPane';
import { sessionStateDisplay } from './sessionStateDisplay';

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  principal: Principal;
  /** The range the page shows; where the drawer starts. */
  range?: CacheKeepaliveHorizon;
}

const HORIZON_OPTIONS: SegmentedOption<CacheKeepaliveHorizon>[] = [
  { value: '1h', label: '1h' },
  { value: '6h', label: '6h' },
  { value: '24h', label: '24h' },
  { value: '7d', label: '7d' },
  { value: 'all', label: 'All time' },
];

const count = (value: number, one: string, many: string) =>
  `${value.toLocaleString('en-US')} ${value === 1 ? one : many}`;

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

const ROW_CLASS =
  'w-full rounded-sm px-2.5 text-left transition-colors focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2';

function SessionRow({
  row,
  label,
  selected,
  onSelect,
}: {
  row: CacheKeepaliveRow;
  label: string;
  selected: boolean;
  onSelect: () => void;
}) {
  const state = sessionStateDisplay(row.state);
  return (
    <button
      type="button"
      data-nav-row={`session:${row.id}`}
      data-session-id={row.id}
      aria-current={selected ? 'true' : undefined}
      onClick={onSelect}
      className={cx(
        ROW_CLASS,
        'gate-quiet grid min-h-14 grid-cols-[minmax(0,1fr)_auto] content-center gap-x-3 gap-y-0.5 py-1.5 tabular-nums',
        !selected && 'hover:bg-hover-bg',
      )}
    >
      <span className="min-w-0 font-mono text-data leading-5 text-text [overflow-wrap:anywhere]">
        {label}
      </span>
      <span className="text-right text-body font-medium text-text">
        {fmtUsdSigned(row.net_pnl)}
      </span>
      <span className="flex min-w-0 flex-wrap items-center gap-x-2 text-body-sm text-text-muted">
        <StatusBadge
          tone={row.error !== null ? 'danger' : state.tone}
          label={state.label}
        />
        <span>
          {count(
            row.retained_renewals ?? row.attempts ?? 0,
            'renewal',
            'renewals',
          )}
        </span>
      </span>
      <span className="text-right text-body-sm text-text-faint">
        <RelativeTime ts={row.last_message_at_ms} compact />
      </span>
    </button>
  );
}

function GroupHeading({
  group,
  collapsed,
  onToggle,
}: {
  group: CacheKeepaliveGroup;
  collapsed: boolean;
  onToggle: () => void;
}) {
  return (
    <button
      type="button"
      data-nav-row={`group:${group.key}`}
      aria-expanded={!collapsed}
      onClick={onToggle}
      className={cx(
        ROW_CLASS,
        'grid min-h-8 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-1.5 py-1 text-caption text-text-muted tabular-nums hover:text-text max-lg:min-h-11',
      )}
    >
      <ChevronRight
        aria-hidden="true"
        strokeWidth={1.75}
        className={cx(
          'size-4 transition-transform motion-reduce:transition-none',
          !collapsed && 'rotate-90',
        )}
      />
      <span className="min-w-0 [overflow-wrap:anywhere]">
        {group.kind === 'tool' ? (
          <>
            After <span className="font-mono text-data">{group.label}</span>
          </>
        ) : (
          group.label
        )}
        , {count(group.sessions, 'session', 'sessions')}
      </span>
      <span>{fmtUsdSigned(group.net_pnl)}</span>
    </button>
  );
}

function DeletedSessions({ summary }: { summary: CacheKeepaliveSummary }) {
  return (
    <div
      className="mt-2 grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 border-t border-subtle px-2.5 pt-3 text-body-sm text-text-muted tabular-nums"
      data-testid="cache-keepalive-deleted-sessions"
    >
      <span className="flex items-center gap-1.5 text-text">
        {count(
          summary.unlisted_sessions,
          'deleted session',
          'deleted sessions',
        )}
        <HelpIcon
          label="Deleted sessions help"
          text="Session records are removed after the retention period, but their renewal cost stays in the totals."
        />
      </span>
      <span className="text-right text-text">
        {fmtUsdSigned(summary.unlisted_net)}
      </span>
      <span className="col-span-2">
        {count(summary.unlisted_renewals, 'renewal', 'renewals')},{' '}
        {fmtUsdPlain(summary.unlisted_spent)} spent
      </span>
    </div>
  );
}

function DrawerSummary({
  horizon,
  summary,
  loading,
  onHorizonChange,
}: {
  horizon: CacheKeepaliveHorizon;
  summary: CacheKeepaliveSummary | undefined;
  loading: boolean;
  onHorizonChange: (horizon: CacheKeepaliveHorizon) => void;
}) {
  const numbers = useNumbers();
  return (
    <header
      className="flex shrink-0 flex-wrap items-start justify-between gap-x-6 gap-y-3 border-b border-subtle px-4 py-4"
      data-testid="cache-keepalive-pnl-equation"
    >
      <div className="min-w-0 flex-1 basis-80 tabular-nums">
        {loading ? (
          <>
            <Skeleton className="h-6 w-44" />
            <Skeleton className="mt-2 h-4 w-72 max-w-full" />
          </>
        ) : summary ? (
          <>
            <p className="text-body text-text-muted">
              <span className="text-title-page text-text">
                {savedHeadline(summary.cost_saved, numbers)}
              </span>{' '}
              {horizon === 'all' ? 'in all recorded time' : `in ${horizon}`}
            </p>
            <p className="mt-0.5 max-w-[70ch] text-body text-text-muted">
              {savedDetail(summary, numbers)}
            </p>
          </>
        ) : (
          <p className="text-body text-text-muted">No summary available</p>
        )}
      </div>
      <SegmentedControl
        ariaLabel="Time range"
        value={horizon}
        onChange={onHorizonChange}
        options={HORIZON_OPTIONS}
      />
    </header>
  );
}

function SessionListSkeleton() {
  return (
    <div className="flex flex-col gap-1 px-4 py-3" aria-hidden="true">
      {Array.from({ length: 6 }).map((_, i) => (
        <div
          key={i}
          data-testid="cache-keepalive-session-skeleton-row"
          className="flex min-h-14 items-center justify-between gap-4"
        >
          <div className="flex flex-col gap-2">
            <Skeleton className="h-4 w-24" />
            <Skeleton className="h-3 w-36" />
          </div>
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
  range = '24h',
}: Props) {
  const queryClient = useQueryClient();
  const labelsByPrincipal = useRef(new Map<string, Map<string, string>>());
  const [collapsedTriggers, setCollapsedTriggers] = useState<
    Record<string, boolean>
  >({});
  const [horizon, setHorizon] = useState<CacheKeepaliveHorizon>(
    () => horizonByPrincipal.get(principal.id) ?? range,
  );
  const [selectedSessionId, setSelectedSessionId] = useState<string | null>(
    null,
  );

  useEffect(() => {
    setSelectedSessionId(null);
    setCollapsedTriggers({});
  }, [principal.id]);

  // Until a range is chosen here, the drawer opens with the page's.
  useEffect(() => {
    setHorizon(horizonByPrincipal.get(principal.id) ?? range);
  }, [principal.id, range]);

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
    if (open && overviewSummary) {
      // The summary query stores the list response and selects `.summary`.
      queryClient.setQueryData(
        qk.cacheKeepaliveSummary(principal.id, horizon),
        {
          summary: overviewSummary,
          groups: null,
          rows: [],
          next_cursor: null,
        },
      );
    }
  }, [horizon, open, principal.id, query.data, queryClient]);

  const listRef = useRef<HTMLDivElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const hasSelection = selectedSessionId !== null;
  // A selected row can sit on a page that is not loaded. Only claim it left
  // the list once every page is loaded and it is still absent.
  const selectionGone =
    hasSelection &&
    pagesComplete &&
    !loadedRows.some((row) => row.id === selectedSessionId);
  const shownSessionId = hasSelection
    ? selectionGone
      ? null
      : selectedSessionId
    : (loadedRows[0]?.id ?? null);
  const shownRow = loadedRows.find((row) => row.id === shownSessionId);
  const rowFingerprint = shownRow
    ? JSON.stringify([
        shownRow.generation,
        shownRow.is_active,
        shownRow.state,
        shownRow.evidence_status,
        shownRow.net_pnl,
        shownRow.total_spent,
        shownRow.total_avoided,
        shownRow.retained_renewals ?? null,
      ])
    : null;

  const summary = query.data?.pages[0]?.summary ?? undefined;
  const hasContent = groups.length > 0 || (summary?.unlisted_sessions ?? 0) > 0;
  const failed = query.isError && !query.data;
  const totalSessions = groups.reduce((sum, group) => sum + group.sessions, 0);

  // On narrow screens the detail replaces the list, so focus follows it.
  const select = (id: string) => {
    setSelectedSessionId(id);
    requestAnimationFrame(() => {
      if (listRef.current?.offsetParent === null) titleRef.current?.focus();
    });
  };
  const back = () => {
    const id = selectedSessionId;
    setSelectedSessionId(null);
    requestAnimationFrame(() => {
      const rows =
        listRef.current?.querySelectorAll<HTMLElement>('[data-nav-row]');
      const row = Array.from(rows ?? []).find(
        (item) => item.dataset.sessionId === id,
      );
      (row ?? rows?.[0])?.focus();
    });
  };
  const toggleGroup = (key: string, collapsed: boolean) =>
    setCollapsedTriggers((current) => ({ ...current, [key]: collapsed }));
  const navigation = useRowNavigation({
    onActivate: (rowId) => {
      const [kind, key] = [
        rowId.slice(0, rowId.indexOf(':')),
        rowId.slice(rowId.indexOf(':') + 1),
      ];
      if (kind === 'session') select(key);
      else toggleGroup(key, !(collapsedTriggers[key] ?? false));
    },
    onExpand: (rowId, expanded) =>
      toggleGroup(rowId.slice(rowId.indexOf(':') + 1), !expanded),
  });

  return (
    <Drawer
      open={open}
      onOpenChange={(next) => {
        if (!next) setSelectedSessionId(null);
        onOpenChange(next);
      }}
      title="Cache keepalive sessions"
      description={
        enabled
          ? principal.name
          : `${principal.name}. Keepalive is off, so these are past sessions.`
      }
      width="xl"
      bodyScroll={false}
    >
      <div
        className="flex h-full min-h-0 flex-col max-md:overflow-y-auto [@media(max-height:500px)]:overflow-y-auto"
        data-testid="cache-keepalive-sessions-body"
      >
        <div className={cx('shrink-0', hasSelection && 'max-md:hidden')}>
          <DrawerSummary
            horizon={horizon}
            summary={summary}
            loading={query.isLoading}
            onHorizonChange={handleHorizonChange}
          />
        </div>
        {query.isError && query.data ? (
          <div className="shrink-0 px-4 pt-3">
            <Notice
              tone="danger"
              variant="banner"
              title="Refresh failed."
              action={<Button onClick={() => query.refetch()}>Retry</Button>}
            >
              Showing the sessions read before.
            </Notice>
          </div>
        ) : null}
        <div
          className="md:min-h-0 md:flex-1"
          data-testid="cache-keepalive-session-list-region"
          aria-busy={query.isLoading}
        >
          {query.isLoading ? (
            <SessionListSkeleton />
          ) : failed ? (
            <div className="p-4">
              <Notice
                tone="danger"
                title="The sessions could not be loaded"
                action={
                  <Button onClick={() => query.refetch()}>
                    Retry sessions
                  </Button>
                }
              >
                {query.error?.message}
              </Notice>
            </div>
          ) : !hasContent ? (
            <div className="px-4">
              {enabled ? (
                <EmptyState
                  title="No sessions in this range"
                  description="A session appears once a client goes idle and its prompt cache can be renewed. Try a longer range."
                />
              ) : (
                <EmptyState
                  title={
                    horizon === 'all'
                      ? 'No sessions recorded'
                      : 'No past sessions in this range'
                  }
                  description={`Turn cache keepalive on for ${principal.name} to record sessions.`}
                />
              )}
            </div>
          ) : (
            <div className="md:grid md:h-full md:grid-cols-[18rem_minmax(0,1fr)] md:divide-x md:divide-subtle lg:grid-cols-[20rem_minmax(0,1fr)]">
              <div
                ref={listRef}
                className={cx(
                  'min-h-0 px-2 py-3 md:h-full md:overflow-y-auto',
                  hasSelection && 'max-md:hidden',
                )}
              >
                <div {...navigation} role="group" aria-label="Sessions">
                  {groups.map((group) => {
                    const collapsed = collapsedTriggers[group.key] ?? false;
                    return (
                      <div
                        key={group.key}
                        data-trigger-group={group.key}
                        className="not-first:mt-3"
                      >
                        <GroupHeading
                          group={group}
                          collapsed={collapsed}
                          onToggle={() => toggleGroup(group.key, !collapsed)}
                        />
                        {collapsed
                          ? null
                          : (loadedRowsByGroup.get(group.key) ?? []).map(
                              (row) => (
                                <SessionRow
                                  key={row.id}
                                  row={row}
                                  label={labels.get(row.id) ?? threadId(row.id)}
                                  selected={row.id === shownSessionId}
                                  onSelect={() => select(row.id)}
                                />
                              ),
                            )}
                      </div>
                    );
                  })}
                </div>
                {summary && summary.unlisted_sessions > 0 ? (
                  <DeletedSessions summary={summary} />
                ) : null}
                {query.isFetchingNextPage ? (
                  <p
                    role="status"
                    className="px-2.5 py-3 text-body-sm text-text-muted"
                    data-testid="cache-keepalive-loading-sessions"
                  >
                    Loading more, {loadedRows.length} so far
                  </p>
                ) : query.hasNextPage ? (
                  <div className="flex flex-wrap items-center justify-between gap-2 px-2.5 py-3">
                    <p
                      className="text-body-sm text-text-muted"
                      data-testid="cache-keepalive-session-count"
                    >
                      {loadedRows.length} of {totalSessions} sessions shown
                    </p>
                    <Button onClick={() => void query.fetchNextPage()}>
                      Load more sessions
                    </Button>
                  </div>
                ) : null}
              </div>

              <div
                className={cx(
                  'min-w-0 md:h-full md:overflow-y-auto',
                  !hasSelection && 'max-md:hidden',
                )}
              >
                {selectionGone ? (
                  <div
                    className="px-4 py-6 md:px-6"
                    data-testid="cache-keepalive-session-no-longer-listed"
                  >
                    <p className="text-body text-text-muted">
                      This session is no longer in this list. It may be outside
                      the chosen range.
                    </p>
                    <BackToSessions onClick={back} className="mt-3 -ml-3" />
                  </div>
                ) : shownSessionId ? (
                  <SessionDetailPane
                    principalId={principal.id}
                    sessionId={shownSessionId}
                    rowLifecycle={shownRow}
                    horizon={horizon}
                    rowFingerprint={rowFingerprint}
                    onClose={back}
                    titleRef={titleRef}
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
