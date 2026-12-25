import { useQuery } from '@tanstack/react-query';
import { createFileRoute, useNavigate } from '@tanstack/react-router';
import { RefreshCw } from 'lucide-react';
import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import * as z from 'zod';
import {
  AuditInspectorContent,
  type AuditRow,
  rowSeconds,
} from '../components/audit/AuditInspector';
import { AuditSentence } from '../components/audit/AuditSentence';
import {
  AUDIT_TARGET_NOUN,
  AUDIT_TYPE_FILTERS,
  AUDIT_TYPE_LABEL,
  type AuditTarget,
  type AuditTypeFilter,
  auditActorLabel,
  auditTargets,
  type NameMaps,
  parseAuditAction,
} from '../components/audit/auditEntry';
import { auditOutcome, auditSentence } from '../components/audit/auditSentence';
import {
  FilterBar,
  type FilterField,
  type FilterOption,
  type FilterValue,
} from '../components/kit/FilterBar';
import { Inspector, InspectorLookup } from '../components/kit/Inspector';
import { RangeControl, type RangeValue } from '../components/kit/RangeControl';
import { useOpenDetail } from '../components/kit/useOpenDetail';
import { CONSOLE_PANE_CLASS, ConsoleFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  EmptyState,
  IconButton,
  Notice,
  SegmentedControl,
  Skeleton,
  Spinner,
} from '../components/ui/primitives';
import { Table, TableCell, TableRow } from '../components/ui/Table';
import { type AuditEntry, isPermissionDenied } from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import { useNumbers } from '../lib/numbers';
import {
  useAudit,
  useAuditAt,
  useFederationIssuers,
  usePluginRegistry,
  usePrincipalNameMap,
  useUpstreamNameMap,
} from '../lib/queries';
import { RBAC, rbacQueries } from '../lib/rbac';
import {
  TIME_PRESET_OPTIONS_WITH_ALL,
  TIME_PRESET_SECONDS,
  TIME_PRESETS,
  type TimePreset,
} from '../lib/timePresets';
import { MAX_FORMATTABLE_UNIX_SECONDS } from '../lib/timezone';

const unixSecondsSearchParam = z.preprocess((value) => {
  if (value == null || value === '') return undefined;
  const number = Number(value);
  return Number.isSafeInteger(number) &&
    number >= 0 &&
    number <= MAX_FORMATTABLE_UNIX_SECONDS
    ? number
    : undefined;
}, z.number().optional());

const optionalText = z.coerce.string().optional().catch(undefined);

const auditSearchSchema = z
  .object({
    /** The affected principal; the server filters by it. */
    principal_id: optionalText,
    /** Any other affected object, matched against the loaded entries. */
    target_kind: optionalText,
    target_id: optionalText,
    /** Who made the change. The server needs both parts. */
    actor_authority: optionalText,
    actor_subject: optionalText,
    since: unixSecondsSearchParam,
    until: unixSecondsSearchParam,
    /** The open entry, whatever the filters show. */
    entry: optionalText,
    // Omit the default Changes view from the URL.
    type: z.enum(AUDIT_TYPE_FILTERS).optional().catch(undefined),
    // Marks which preset produced `since`; a link may carry it alone.
    range: z.enum(TIME_PRESETS).optional().catch(undefined),
  })
  .transform((filters) => {
    if (
      filters.since != null &&
      filters.until != null &&
      filters.since > filters.until
    ) {
      return {
        ...filters,
        since: undefined,
        until: undefined,
        range: undefined,
      };
    }
    return filters.until != null ? { ...filters, range: undefined } : filters;
  });

export const Route = createFileRoute('/audit')({
  validateSearch: auditSearchSchema,
  component: AuditPage,
});

const TYPE_OPTIONS = AUDIT_TYPE_FILTERS.map((value) => ({
  value,
  label: AUDIT_TYPE_LABEL[value],
}));

const NOUN: Record<AuditTypeFilter, [string, string]> = {
  write: ['change', 'changes'],
  read: ['read', 'reads'],
  auth: ['sign-in event', 'sign-in events'],
  all: ['entry', 'entries'],
};

type Preset = TimePreset | 'all';

const NO_ROWS: readonly AuditRow[] = [];

const targetKey = (kind: string, id: string) => `${kind}:${id}`;

const actorKey = (authority: string, subject: string) =>
  JSON.stringify([authority, subject]);

/** Everything in an entry's key is recorded, so a link finds it again. */
function auditRows(entries: readonly AuditEntry[], maps: NameMaps): AuditRow[] {
  const seen = new Map<string, number>();
  return entries.map((entry) => {
    const parsed = parseAuditAction(entry);
    const row = {
      key: '',
      entry,
      parsed,
      targets: auditTargets(entry, parsed, maps),
    };
    const seconds = rowSeconds(row);
    const id =
      seconds === null
        ? entry.request_id
        : `${entry.request_id}~${Math.floor(seconds)}`;
    // Entries can share a request ID.
    const count = (seen.get(id) ?? 0) + 1;
    seen.set(id, count);
    return { ...row, key: count === 1 ? id : `${id}~${count}` };
  });
}

/** When the entry with this key was recorded, or null when it does not say. */
function keySeconds(key: string): number | null {
  const seconds = Number(/~(\d+)(?:~\d+)?$/.exec(key)?.[1] ?? Number.NaN);
  return seconds <= MAX_FORMATTABLE_UNIX_SECONDS ? seconds : null;
}

/** Names of everything an entry can point at, as far as this session may see. */
function useNameMaps(): NameMaps {
  const can = useOrdinaryPermission();
  const principals = usePrincipalNameMap();
  const upstreams = useUpstreamNameMap();
  const plugins = usePluginRegistry().data?.entries;
  const issuers = useFederationIssuers().data?.issuers;
  const actors = useQuery({
    ...rbacQueries.actors(),
    enabled: can(RBAC.bindingsRead),
  }).data?.actors;
  const roles = useQuery({
    ...rbacQueries.roles(),
    enabled: can(RBAC.rolesRead),
  }).data?.roles;
  return useMemo(
    () => ({
      principals,
      upstreams,
      plugins: new Map(plugins?.map((plugin) => [plugin.id, plugin.name])),
      pluginIdsBySha256: new Map(
        plugins?.map((plugin) => [plugin.sha256_hex, plugin.id]),
      ),
      issuers: new Map(issuers?.map((issuer) => [issuer.id, issuer.name])),
      actors: new Map(
        actors?.map(({ actor }) => [
          actor.id,
          actor.email ?? actor.display_name ?? actor.subject,
        ]),
      ),
      roles: new Map(roles?.map((role) => [role.id, role.name])),
    }),
    [principals, upstreams, plugins, issuers, actors, roles],
  );
}

/** "Changed by" choices: the console's people, then authors in the entries. */
function useActorOptions(rows: readonly AuditRow[]): FilterOption[] {
  const can = useOrdinaryPermission();
  const people = useQuery({
    ...rbacQueries.actors(),
    enabled: can(RBAC.bindingsRead),
  }).data?.actors;
  return useMemo(() => {
    const options = new Map<string, FilterOption>();
    for (const { actor } of people ?? []) {
      const value = actorKey(actor.authority, actor.subject);
      options.set(value, {
        value,
        label: actor.email ?? actor.display_name ?? actor.subject,
        hint: actor.kind === 'service' ? 'Service' : undefined,
      });
    }
    for (const { entry } of rows) {
      if (!entry.actor_authority || !entry.actor_subject) continue;
      const value = actorKey(entry.actor_authority, entry.actor_subject);
      if (options.has(value)) continue;
      options.set(value, { value, label: auditActorLabel(entry) });
    }
    return [...options.values()].sort((a, b) => a.label.localeCompare(b.label));
  }, [people, rows]);
}

/** "Affects" choices: known objects, then deleted ones the entries name. */
function useTargetOptions(
  rows: readonly AuditRow[],
  maps: NameMaps,
): FilterOption[] {
  return useMemo(() => {
    const options = new Map<string, FilterOption>();
    const add = (kind: AuditTarget['kind'], id: string, label: string) => {
      const value = targetKey(kind, id);
      if (options.has(value)) return;
      const noun = AUDIT_TARGET_NOUN[kind];
      options.set(value, {
        value,
        label: kind === 'settings' ? 'Settings' : label,
        hint:
          kind === 'settings'
            ? undefined
            : noun.charAt(0).toUpperCase() + noun.slice(1),
      });
    };
    const named = [
      ['upstream', maps.upstreams],
      ['principal', maps.principals],
      ['plugin', maps.plugins],
      ['issuer', maps.issuers],
      ['role', maps.roles],
      ['actor', maps.actors],
    ] as const;
    add('settings', 'config', 'Settings');
    for (const [kind, names] of named) {
      for (const [id, name] of names ?? []) {
        // The upstream map also holds `name -> name`.
        if (id !== name) add(kind, id, name);
      }
    }
    for (const row of rows) {
      for (const target of row.targets) {
        if (target.id) add(target.kind, target.id, target.name);
      }
    }
    return [...options.values()];
  }, [rows, maps]);
}

function ListSkeleton() {
  return (
    <div role="status" aria-busy="true" aria-label="Loading audit entries">
      <Skeleton className="my-3 h-4 w-20" />
      {['w-3/5', 'w-2/5', 'w-1/2', 'w-3/5', 'w-1/3', 'w-1/2', 'w-2/5'].map(
        (width, index) => (
          <div
            key={index}
            className="flex h-12 items-center gap-6 border-t border-row"
          >
            <Skeleton className="h-4 w-10 shrink-0" />
            <Skeleton className={cx('h-4', width)} />
          </div>
        ),
      )}
    </div>
  );
}

function AuditPage() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { clockTime, dayLabel, momentLabel, exact } = useNumbers();
  const maps = useNameMaps();
  const selectedKey = search.entry ?? null;
  // Closing clears the URL first, so focus needs the last open entry.
  const lastKeyRef = useRef(selectedKey);
  if (selectedKey) lastKeyRef.current = selectedKey;
  const listRef = useRef<HTMLDivElement>(null);
  const toolbarRef = useRef<HTMLDivElement>(null);
  // The open row and where it stood before the inspector docked or undocked.
  const anchor = useRef<{ key: string; top: number } | null>(null);
  const rowElement = (key: string) =>
    listRef.current?.querySelector<HTMLElement>(
      `[data-entry="${CSS.escape(key)}"]`,
    );
  // The list scrolls in its own pane, in a low window with the page.
  const moveBack = ({ key, top }: { key: string; top: number }) => {
    const row = rowElement(key);
    if (!row || !listRef.current) return;
    listRef.current.scrollTop += row.getBoundingClientRect().top - top;
    const rest = row.getBoundingClientRect().top - top;
    if (Math.abs(rest) >= 1)
      window.scrollBy({ top: rest, behavior: 'instant' });
  };
  const openEntry = useOpenDetail(
    selectedKey,
    (id, options) => {
      void navigate({
        ...options,
        search: (previous) => ({ ...previous, entry: id ?? undefined }),
      });
    },
    () => {
      const row = selectedKey ? rowElement(selectedKey) : null;
      if (!selectedKey || !row) return () => {};
      const place = { key: selectedKey, top: row.getBoundingClientRect().top };
      return () => moveBack(place);
    },
  );
  // Docking narrows the list, so sentences above the row wrap differently.
  // Keep the row under the pointer.
  const select = (key: string | null) => {
    const kept = key ?? selectedKey;
    const element = kept ? rowElement(kept) : null;
    anchor.current =
      kept && element && (key === null || selectedKey === null)
        ? { key: kept, top: element.getBoundingClientRect().top }
        : null;
    openEntry(key);
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs once the new layout is in place.
  useLayoutEffect(() => {
    const kept = anchor.current;
    anchor.current = null;
    if (kept) moveBack(kept);
  }, [selectedKey]);
  const sentinelRef = useRef<HTMLDivElement>(null);

  const type = search.type ?? 'write';
  // A link may carry the preset alone; it counts back from when it opened.
  const [openedAt] = useState(() => Math.floor(Date.now() / 1000));
  const since =
    search.since ??
    (search.range ? openedAt - TIME_PRESET_SECONDS[search.range] : undefined);

  const hasActor =
    search.actor_authority != null && search.actor_subject != null;
  const target =
    search.target_kind && search.target_id
      ? { kind: search.target_kind, id: search.target_id }
      : search.principal_id
        ? { kind: 'principal', id: search.principal_id }
        : null;
  // The server takes one of the two: the author, or the affected principal.
  // Every other target is matched here, against the entries loaded so far.
  const serverPrincipal =
    !hasActor && target?.kind === 'principal' ? target.id : undefined;
  const localTarget = serverPrincipal === undefined ? target : null;

  const auditFilters = {
    category: type === 'all' ? undefined : type,
    principal_id: serverPrincipal,
    actor_authority: hasActor ? search.actor_authority : undefined,
    actor_subject: hasActor ? search.actor_subject : undefined,
    since: since?.toString(),
    until: search.until?.toString(),
  };
  const audit = useAudit(auditFilters);
  const {
    fetchNextPage,
    hasNextPage,
    isFetching,
    isFetchingNextPage,
    isFetchNextPageError,
    isRecovering,
    isRefreshing,
    restart,
  } = audit;
  const isPending = audit.isPending && !isRecovering;
  const pages = audit.data?.pages;

  const loaded = useMemo<AuditRow[]>(
    () => auditRows(pages?.flatMap((page) => page.entries) ?? [], maps),
    [pages, maps],
  );
  const localKind = localTarget?.kind;
  const localId = localTarget?.id;
  const rows = useMemo(
    () =>
      localKind === undefined
        ? loaded
        : loaded.filter((row) =>
            row.targets.some(
              (item) => item.kind === localKind && item.id === localId,
            ),
          ),
    [loaded, localKind, localId],
  );

  const loadOlder = useCallback(() => {
    if (hasNextPage && !isFetching)
      void fetchNextPage({ cancelRefetch: false });
  }, [fetchNextPage, hasNextPage, isFetching]);

  // Scrolling loads older entries. With a target matched here the next page
  // may hold no match, so that search only goes on when asked.
  const autoLoad = localTarget === null && hasNextPage && !isFetchNextPageError;
  useEffect(() => {
    const sentinel = sentinelRef.current;
    if (
      !sentinel ||
      !autoLoad ||
      isFetching ||
      typeof IntersectionObserver === 'undefined'
    ) {
      return;
    }
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) loadOlder();
    });
    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [autoLoad, isFetching, loadOlder]);

  const actorOptions = useActorOptions(loaded);
  const targetOptions = useTargetOptions(loaded, maps);
  const fields = useMemo<FilterField[]>(
    () => [
      {
        id: 'actor',
        label: 'Changed by',
        options: actorOptions,
      },
      {
        id: 'target',
        label: 'Affects',
        description: 'An upstream, principal, plugin, role or settings',
        options: targetOptions,
      },
    ],
    [actorOptions, targetOptions],
  );
  const filters: FilterValue[] = [];
  if (hasActor) {
    const value = actorKey(
      search.actor_authority ?? '',
      search.actor_subject ?? '',
    );
    filters.push({
      field: 'actor',
      value,
      label:
        actorOptions.find((option) => option.value === value)?.label ??
        search.actor_subject ??
        '',
    });
  }
  if (target) {
    const value = targetKey(target.kind, target.id);
    filters.push({
      field: 'target',
      value,
      label:
        targetOptions.find((option) => option.value === value)?.label ??
        `${AUDIT_TARGET_NOUN[target.kind as AuditTarget['kind']] ?? target.kind} ${target.id.slice(0, 8)}`,
    });
  }

  const setTarget = (kind: string | undefined, id: string | undefined) => ({
    principal_id: kind === 'principal' ? id : undefined,
    target_kind: kind === 'principal' ? undefined : kind,
    target_id: kind === 'principal' ? undefined : id,
  });
  const applyFilters = (next: FilterValue[]) => {
    const actor = next.find((item) => item.field === 'actor')?.value;
    const affected = next.find((item) => item.field === 'target')?.value;
    const [authority, subject]: [string?, string?] = actor
      ? JSON.parse(actor)
      : [];
    const split = affected?.indexOf(':') ?? -1;
    void navigate({
      search: (previous) => ({
        ...previous,
        entry: undefined,
        actor_authority: authority,
        actor_subject: subject,
        ...setTarget(affected?.slice(0, split), affected?.slice(split + 1)),
      }),
    });
  };
  const setType = (value: AuditTypeFilter) => {
    void navigate({
      search: (previous) => ({
        ...previous,
        entry: undefined,
        type: value === 'write' ? undefined : value,
      }),
    });
  };
  const setRange = (value: RangeValue<Preset>) => {
    void navigate({
      search: (previous) => ({
        ...previous,
        entry: undefined,
        ...(typeof value !== 'string'
          ? { since: value.since, until: value.until, range: undefined }
          : value === 'all'
            ? { since: undefined, until: undefined, range: undefined }
            : {
                since:
                  Math.floor(Date.now() / 1000) - TIME_PRESET_SECONDS[value],
                until: undefined,
                range: value,
              }),
      }),
      resetScroll: false,
    });
  };
  const range: RangeValue<Preset> =
    search.range ??
    (search.since == null && search.until == null
      ? 'all'
      : { since: search.since, until: search.until });

  const days = useMemo(() => {
    const groups: { label: string; rows: AuditRow[] }[] = [];
    for (const row of rows) {
      const seconds = rowSeconds(row);
      const label = seconds === null ? 'Time not recorded' : dayLabel(seconds);
      const last = groups.at(-1);
      if (last?.label === label) last.rows.push(row);
      else groups.push({ label, rows: [row] });
    }
    return groups;
  }, [rows, dayLabel]);

  // An entry opened by a link may be older than the loaded ones.
  const loadedRow = loaded.find((row) => row.key === selectedKey);
  const lookup = useAuditAt(
    auditFilters,
    selectedKey === null || loadedRow || isPending
      ? null
      : keySeconds(selectedKey),
  );
  const selected =
    loadedRow ??
    auditRows(lookup.data?.entries ?? [], maps).find(
      (row) => row.key === selectedKey,
    ) ??
    null;
  const lookupKey = selected ? null : selectedKey;

  // The failure stays on screen while the page keeps trying by itself.
  const lastFailure = useRef<string | null>(null);
  if (audit.error) lastFailure.current = audit.error.message;

  if (isPermissionDenied(audit.error)) {
    return (
      <ConsoleFrame title="Audit">
        <PermissionState />
      </ConsoleFrame>
    );
  }

  const lookupState = !lookupKey
    ? null
    : isPermissionDenied(lookup.error)
      ? 'denied'
      : lookup.isError
        ? 'failed'
        : isPending || lookup.isLoading
          ? 'loading'
          : 'missing';
  const step = (direction: 1 | -1) => {
    const at = rows.findIndex((row) => row.key === selectedKey);
    const next = rows[at + direction];
    if (at < 0 || !next) return;
    openEntry(next.key);
    rowElement(next.key)?.scrollIntoView({ block: 'nearest' });
  };

  const [singular, plural] = NOUN[type];
  const noun = (count: number) => (count === 1 ? singular : plural);
  // The last column exists only while some entry has something to say there.
  const hasNotes =
    type === 'all' || rows.some((row) => auditOutcome(row.entry) !== null);
  const oldest = loaded.at(-1);
  const oldestSeconds = oldest ? rowSeconds(oldest) : null;
  const targetLabel = filters.find((item) => item.field === 'target')?.label;
  const isDefault = filters.length === 0 && range === 'all' && type === 'write';
  const searched = hasNextPage
    ? `Searched ${exact(loaded.length)} ${noun(loaded.length)}${oldestSeconds === null ? '' : ` back to ${momentLabel(oldestSeconds)}`}.`
    : `Searched all ${exact(loaded.length)} ${noun(loaded.length)}${range === 'all' ? '' : ' in this range'}.`;

  const clearAll = () => {
    // The root keeps `range` across pages unless it is named here.
    void navigate({ search: { range: undefined } });
    // The pressed button goes away with the filters.
    toolbarRef.current
      ?.querySelector<HTMLElement>('input[role="combobox"], button')
      ?.focus();
  };
  const exhausted = audit.data && rows.length === 0 && !hasNextPage;

  // An empty result has the button beside its text instead.
  const offersClear = !isDefault && !exhausted;

  const count = `${exact(rows.length)} ${noun(rows.length)}`;
  // A complete list speaks for itself; only a partial count can mislead.
  let summary: ReactNode = null;
  if (audit.data && rows.length > 0) {
    summary = !hasNextPage ? (
      <span className="sr-only">{count}</span>
    ) : localTarget ? (
      `${exact(rows.length)} found. ${searched}`
    ) : (
      `${count} loaded`
    );
  }

  let body: ReactNode;
  if (!audit.data && (audit.isError || isRecovering)) {
    body = (
      <Notice
        tone="danger"
        title="Could not load the audit entries"
        action={<Button onClick={restart}>Retry</Button>}
      >
        {lastFailure.current}
      </Notice>
    );
  } else if (isPending) {
    body = <ListSkeleton />;
  } else if (rows.length === 0) {
    body = hasNextPage ? (
      <EmptyState
        headingLevel={2}
        title={`Nothing about ${targetLabel} so far`}
        description={`${searched} Older entries may still match.`}
        action={
          <Button loading={isFetchingNextPage} onClick={loadOlder}>
            Search older
          </Button>
        }
      />
    ) : (
      <EmptyState
        headingLevel={2}
        title={
          isDefault ? 'No changes yet' : `No ${plural} match these filters`
        }
        description={localTarget ? searched : undefined}
        action={
          isDefault ? undefined : (
            <div className="flex flex-wrap gap-2">
              {type !== 'all' ? (
                <Button onClick={() => setType('all')}>Show all types</Button>
              ) : null}
              <Button
                variant={type !== 'all' ? 'ghost' : 'secondary'}
                onClick={clearAll}
              >
                Clear all filters
              </Button>
            </div>
          )
        }
      />
    );
  } else {
    body = (
      <>
        <Table aria-label="Audit entries" className="table-fixed">
          <colgroup>
            <col className="w-[3.75rem] sm:w-[4.75rem]" />
            <col />
            {hasNotes ? <col className="w-20 max-sm:w-0" /> : null}
          </colgroup>
          <thead className="sr-only">
            <tr>
              <th scope="col">Time</th>
              <th scope="col">What happened</th>
              {hasNotes ? <th scope="col">Result or type</th> : null}
            </tr>
          </thead>
          {days.map((day) => (
            <tbody key={`${day.label}:${day.rows[0]?.key}`}>
              <tr>
                <th
                  scope="rowgroup"
                  colSpan={hasNotes ? 3 : 2}
                  className="sticky top-[var(--shell-top,0px)] z-10 border-b border-row bg-bg pt-4 pb-2 text-left text-body font-semibold text-text tall:top-0"
                >
                  {day.label}
                </th>
              </tr>
              {day.rows.map((row) => {
                const { entry, parsed } = row;
                const outcome = auditOutcome(entry);
                const note =
                  outcome?.text ??
                  (type === 'all' && entry.category !== 'write'
                    ? entry.category === 'read'
                      ? 'Read'
                      : 'Sign-in'
                    : null);
                return (
                  <TableRow
                    key={row.key}
                    data-entry={row.key}
                    // Clear of the sticky day while stepping through rows.
                    className="scroll-mt-12"
                    selected={row.key === selectedKey}
                    onOpen={() => select(row.key)}
                  >
                    <TableCell className="py-3 align-top tabular-nums text-text-muted">
                      {clockTime(rowSeconds(row))}
                    </TableCell>
                    <TableCell className="py-3 align-top text-text-muted wrap-anywhere">
                      <AuditSentence
                        parts={auditSentence(entry, parsed, maps)}
                      />
                      {note ? (
                        <span
                          className={cx(
                            'block text-body-sm sm:hidden',
                            outcome?.tone === 'bad'
                              ? 'text-danger-text'
                              : 'text-text-faint',
                          )}
                        >
                          {note}
                        </span>
                      ) : null}
                    </TableCell>
                    {hasNotes ? (
                      <TableCell
                        className={cx(
                          'py-3 text-right align-top text-body-sm leading-5 whitespace-nowrap max-sm:hidden',
                          outcome?.tone === 'bad'
                            ? 'text-danger-text'
                            : 'text-text-faint',
                        )}
                      >
                        {note}
                      </TableCell>
                    ) : null}
                  </TableRow>
                );
              })}
            </tbody>
          ))}
        </Table>
        <div
          ref={sentinelRef}
          className="flex min-h-14 flex-wrap items-center gap-x-4 gap-y-2 py-3 text-body text-text-muted"
        >
          {isFetchNextPageError ? (
            <>
              <span role="alert" className="text-danger-text">
                Could not load older entries.
              </span>
              <Button loading={isFetching} onClick={loadOlder}>
                Retry
              </Button>
            </>
          ) : hasNextPage ? (
            <Button loading={isFetchingNextPage} onClick={loadOlder}>
              {localTarget ? 'Search older' : 'Load older entries'}
            </Button>
          ) : null}
        </div>
      </>
    );
  }

  return (
    <ConsoleFrame title="Audit">
      <div ref={toolbarRef} className="flex shrink-0 flex-col gap-3">
        <FilterBar
          fields={fields}
          value={filters}
          onChange={applyFilters}
          placeholder="Filter by who changed it or what it affects"
          ariaLabel="Filter audit entries"
          trailing={
            <div className="flex items-center gap-1">
              <RangeControl<Preset>
                value={range}
                presets={TIME_PRESET_OPTIONS_WITH_ALL}
                onChange={setRange}
                allowCustom
              />
              <IconButton
                label={isRefreshing ? 'Refreshing audit' : 'Refresh audit'}
                data-testid="audit-refresh"
                aria-disabled={isRefreshing || undefined}
                onClick={() => {
                  if (isRefreshing) return;
                  if (selectedKey !== null) select(null);
                  restart();
                }}
              >
                {isRefreshing ? (
                  <Spinner className="size-4" />
                ) : (
                  <RefreshCw aria-hidden="true" strokeWidth={1.75} />
                )}
              </IconButton>
            </div>
          }
        />
        <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-1">
          <SegmentedControl
            ariaLabel="Type"
            value={type}
            onChange={setType}
            options={TYPE_OPTIONS}
          />
          <div className="flex min-w-0 flex-wrap items-center">
            <p
              role="status"
              className={cx(
                'text-body text-text-faint',
                hasNextPage && offersClear && 'mr-4',
              )}
            >
              {isPending ? (
                <span className="sr-only">Loading audit entries</span>
              ) : (
                summary
              )}
            </p>
            {offersClear ? (
              <Button
                variant="ghost"
                className="-mr-3 max-sm:-ml-3"
                onClick={clearAll}
              >
                Clear all filters
              </Button>
            ) : null}
          </div>
        </div>
      </div>
      {/* 12px side gutters leave room for the mark of the open row. The
          docked panel is as tall as this pane, not as the window. */}
      <div
        ref={listRef}
        className="-mx-3 min-h-0 flex-1 px-3 md:overflow-y-auto md:[container-type:size] md:[&_aside]:top-0! md:[&_aside]:max-h-[calc(100cqh-1rem)]!"
      >
        <Inspector
          open={selectedKey !== null}
          onClose={() => select(null)}
          onStep={step}
          ariaLabel="Audit entry"
          title={
            selected ? (
              <span className="font-medium text-text-muted">
                <AuditSentence
                  links={maps}
                  parts={auditSentence(selected.entry, selected.parsed, maps)}
                />
              </span>
            ) : (
              'Audit entry'
            )
          }
          returnFocus={() =>
            lastKeyRef.current ? rowElement(lastKeyRef.current) : null
          }
          content={
            selected ? (
              <AuditInspectorContent
                key={selected.key}
                row={selected}
                // Beside the loaded entries an older one has no place yet.
                rows={loadedRow ? loaded : NO_ROWS}
                maps={maps}
                onSelect={openEntry}
                onFilterTarget={
                  target
                    ? undefined
                    : (item) => {
                        void navigate({
                          search: (previous) => ({
                            ...previous,
                            entry: undefined,
                            ...setTarget(item.kind, item.id ?? undefined),
                          }),
                        });
                      }
                }
                onFilterActor={
                  !hasActor &&
                  selected.entry.actor_authority &&
                  selected.entry.actor_subject
                    ? () => {
                        const {
                          actor_authority: authority,
                          actor_subject: subject,
                        } = selected.entry;
                        void navigate({
                          search: (previous) => ({
                            ...previous,
                            entry: undefined,
                            actor_authority: authority ?? undefined,
                            actor_subject: subject ?? undefined,
                          }),
                        });
                      }
                    : undefined
                }
              />
            ) : lookupKey && lookupState ? (
              <InspectorLookup
                noun="entry"
                id={lookupKey.replace(/~\d+(?:~\d+)?$/, '')}
                state={lookupState}
                onRetry={() => void lookup.refetch()}
              />
            ) : null
          }
        >
          {body}
        </Inspector>
      </div>
    </ConsoleFrame>
  );
}
