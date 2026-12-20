import {
  createFileRoute,
  Link,
  useNavigate,
  useRouter,
} from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { RefreshCw, SlidersHorizontal, X } from 'lucide-react';
import {
  type MouseEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import * as z from 'zod';
import { AuditEntryDrawer } from '../components/audit/AuditEntryDrawer';
import {
  AUDIT_CATEGORY_LABEL,
  AUDIT_TYPE_FILTERS,
  AUDIT_TYPE_NOUN,
  type AuditTarget,
  type AuditTypeFilter,
  auditActorLabel,
  auditDetailParts,
  auditTarget,
  humanizeAuditAction,
  type NameMaps,
  type ParsedAction,
  parseAuditAction,
  readableRoute,
} from '../components/audit/auditEntry';
import { ConsoleFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  EmptyState,
  IconButton,
  SegmentedControl,
  SkeletonRow,
  Spinner,
} from '../components/ui/primitives';
import { RelativeTime } from '../components/ui/RelativeTime';
import { Select } from '../components/ui/Select';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../components/ui/Table';
import { TimeRangeBounds } from '../components/ui/TimeRangeBounds';
import { type AuditEntry, eventTime, isPermissionDenied } from '../lib/api';
import { httpStatusTextClass } from '../lib/format';
import { useLocale, useTimezone } from '../lib/locale';
import {
  useAudit,
  usePrincipalNameMap,
  usePrincipals,
  useUpstreamNameMap,
} from '../lib/queries';
import {
  TIME_PRESET_OPTIONS_WITH_ALL,
  TIME_PRESET_SECONDS,
  TIME_PRESETS,
  type TimePreset,
} from '../lib/timePresets';
import { MAX_FORMATTABLE_UNIX_SECONDS } from '../lib/timezone';

type RangePreset = TimePreset;

const unixSecondsSearchParam = z.preprocess((value) => {
  if (value == null || value === '') return undefined;
  const number = Number(value);
  return Number.isSafeInteger(number) &&
    number >= 0 &&
    number <= MAX_FORMATTABLE_UNIX_SECONDS
    ? number
    : undefined;
}, z.number().optional());

const auditSearchSchema = z
  .object({
    principal_id: z.string().optional(),
    since: unixSecondsSearchParam,
    until: unixSecondsSearchParam,
    // Omit the default Writes view from the URL.
    type: z.enum(AUDIT_TYPE_FILTERS).optional().catch(undefined),
    // Marks which preset produced `since`; only used to highlight it.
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
    if (filters.since == null || filters.until != null) {
      return { ...filters, range: undefined };
    }
    return filters;
  });

export const Route = createFileRoute('/audit')({
  validateSearch: auditSearchSchema,
  component: AuditPage,
});

const TYPE_OPTIONS: ReadonlyArray<{ value: AuditTypeFilter; label: string }> = [
  { value: 'write', label: 'Writes' },
  { value: 'read', label: 'Reads' },
  { value: 'auth', label: 'Auth' },
  { value: 'all', label: 'All' },
];

const RANGE_OPTIONS = TIME_PRESET_OPTIONS_WITH_ALL;

// Columns size to the table's own width (container query, so a collapsed
// sidebar counts), not the viewport; the page is capped at PageContainer's
// 90rem, so the table tops out near 85rem. Below 56rem (1024px screens) Action
// is the one flexible column and the change summary rides under it; Target
// still fits a typical `upstream <name>`. From 56rem (1280–1440px screens)
// Action and Target are fixed and a line-clamped Details column appears;
// Details and Request (status + route) are the two flexible columns and split
// the rest evenly, so Details never takes more than half of the leftover and
// its full text stays in the cell title and the entry drawer. From 80rem
// (1920px screens, or 1440px with the rail collapsed) the fixed columns widen
// a step and the actor kind shows. Order: Time, Action, Target, Details,
// Actor, Request.
const AUDIT_COLUMN_CLASS_NAMES = [
  'w-[6rem]',
  '@4xl:w-[12.5rem] @7xl:w-[14rem]',
  'w-[11.5rem] @4xl:w-[12rem] @7xl:w-[15rem]',
  'hidden @4xl:table-cell',
  'w-[8.5rem] @4xl:w-[9.5rem] @7xl:w-[11rem]',
  'w-[4rem] @4xl:w-auto',
] as const;

const AUDIT_SKELETON_CELL_CLASS_NAMES = [
  undefined,
  undefined,
  undefined,
  'hidden @4xl:table-cell',
] as const;

const AUDIT_SKELETON_CLASS_NAMES = [
  'w-14',
  'w-40',
  'w-28',
  'w-48',
  'w-28',
  'w-8 ml-auto @4xl:ml-0 @4xl:w-40',
] as const;

const ENTITY_LINK_CLASS =
  'rounded-sm text-text underline decoration-border-strong underline-offset-2 hover:decoration-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/**
 * The target's name, linked to its page while the entity still exists. Falls
 * back to a plain anchor outside a router (component tests mount bare).
 */
function TargetName({ target, maps }: { target: AuditTarget; maps: NameMaps }) {
  const router = useRouter({ warn: false });
  const list = target.kind === 'upstream' ? maps.upstreams : maps.principals;
  if (!target.resolved || target.id == null || !list.has(target.id)) {
    return (
      <span
        className={
          target.resolved ? 'text-text' : 'font-mono text-data text-text-muted'
        }
      >
        {target.name}
      </span>
    );
  }
  const to = target.kind === 'upstream' ? '/upstreams' : '/principals';
  // The row opens the entry drawer; following the link must not.
  const stop = (event: MouseEvent) => event.stopPropagation();
  return router ? (
    <Link
      to={to}
      search={{ selectedId: target.id }}
      className={ENTITY_LINK_CLASS}
      onClick={stop}
    >
      {target.name}
    </Link>
  ) : (
    <a
      href={`${to}?selectedId=${encodeURIComponent(target.id)}`}
      className={ENTITY_LINK_CLASS}
      onClick={stop}
    >
      {target.name}
    </a>
  );
}

/** Below `md` a segmented control spans the width with equal segments. */
const PHONE_FULL_SEGMENTS =
  'max-md:flex max-md:w-full max-md:[&>button]:flex-1';

function changedFieldsSummary(parsed: ParsedAction): string | null {
  const changed = parsed.params.find(
    ([key]) => key === 'fields' || key === 'slots',
  );
  return changed ? `${changed[0]}: ${changed[1].split(',').join(', ')}` : null;
}

function AuditPage() {
  const filters = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const principals = usePrincipals();
  const typeFilter: AuditTypeFilter = filters.type ?? 'write';
  const audit = useAudit({
    category: typeFilter === 'all' ? undefined : typeFilter,
    principal_id: filters.principal_id,
    since: filters.since?.toString(),
    until: filters.until?.toString(),
  });
  const principalNameMap = usePrincipalNameMap();
  const upstreamNameMap = useUpstreamNameMap();
  const maps: NameMaps = useMemo(
    () => ({ principals: principalNameMap, upstreams: upstreamNameMap }),
    [principalNameMap, upstreamNameMap],
  );
  const { effective: locale } = useLocale();
  const { effective: timezone } = useTimezone();
  const timeFormat = useMemo(
    () =>
      new Intl.DateTimeFormat(locale, {
        month: 'short',
        day: 'numeric',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
        timeZone: timezone,
      }),
    [locale, timezone],
  );
  // Phone rows lead with the time on the action's line, so it drops seconds;
  // the drawer keeps the full timestamp.
  const shortTimeFormat = useMemo(
    () =>
      new Intl.DateTimeFormat(locale, {
        month: 'short',
        day: 'numeric',
        hour: '2-digit',
        minute: '2-digit',
        timeZone: timezone,
      }),
    [locale, timezone],
  );
  const [selected, setSelected] = useState<AuditEntry | null>(null);
  const [mobileFiltersOpen, setMobileFiltersOpen] = useState(false);
  const sentinelRef = useRef<HTMLDivElement>(null);

  const rangeValue =
    filters.range ??
    (filters.since == null && filters.until == null ? 'all' : 'custom');
  const [customRangeOpen, setCustomRangeOpen] = useState(
    rangeValue === 'custom',
  );
  const showDesktopCustomRange = customRangeOpen || rangeValue === 'custom';

  const pages = audit.data?.pages;
  const rows = useMemo(
    () =>
      pages?.flatMap((page, pageIndex) =>
        page.entries.map((entry, rowIndex) => ({
          entry,
          // Request IDs can repeat. Appends do not change an existing position.
          key: `${pageIndex}:${rowIndex}:${entry.request_id}`,
          parsed: parseAuditAction(entry),
        })),
      ) ?? [],
    [pages],
  );
  const {
    fetchNextPage,
    hasNextPage,
    isFetching,
    isFetchingNextPage,
    isFetchNextPageError,
    isPending,
    isRefreshing: refreshing,
    restart: refreshAudit,
  } = audit;

  const loadOlder = useCallback(() => {
    if (hasNextPage && !isFetching) {
      void fetchNextPage({ cancelRefetch: false });
    }
  }, [fetchNextPage, hasNextPage, isFetching]);

  const nextCursor = pages?.at(-1)?.next_cursor;
  useEffect(() => {
    const sentinel = sentinelRef.current;
    if (
      !sentinel ||
      !nextCursor ||
      isFetching ||
      isFetchNextPageError ||
      typeof IntersectionObserver === 'undefined'
    ) {
      return;
    }
    // The viewport clips against the desktop scroll pane and the phone page
    // uses document scroll. Re-observe after appending to fill short viewports.
    let active = true;
    const observer = new IntersectionObserver((entries) => {
      if (active && entries.some((entry) => entry.isIntersecting)) loadOlder();
    });
    observer.observe(sentinel);
    return () => {
      active = false;
      observer.disconnect();
    };
  }, [nextCursor, isFetching, isFetchNextPageError, loadOlder]);

  const serverFilterCount =
    Number(Boolean(filters.principal_id)) +
    Number(filters.since != null || filters.until != null);
  const hasNonDefaultFilters = serverFilterCount > 0 || typeFilter !== 'write';

  const setType = (value: AuditTypeFilter) => {
    navigate({
      search: (prev) => ({
        ...prev,
        type: value === 'write' ? undefined : value,
      }),
    });
  };

  // `resetScroll: false` on range changes: the router's scroll restoration
  // would otherwise snap the page to the top; a range re-scopes the trail in
  // place.
  const setRange = (value: RangePreset | 'all') => {
    navigate({
      search: (prev) =>
        value === 'all'
          ? { ...prev, since: undefined, until: undefined, range: undefined }
          : {
              ...prev,
              since: Math.floor(Date.now() / 1000) - TIME_PRESET_SECONDS[value],
              until: undefined,
              range: value,
            },
      resetScroll: false,
    });
  };

  const [singular, plural] = AUDIT_TYPE_NOUN[typeFilter];
  const count = rows.length;
  const summary = audit.data ? (
    <>
      <span className="font-medium text-text">{count}</span>{' '}
      {count === 1 ? singular : plural} loaded
    </>
  ) : null;

  const formatTime = (entry: AuditEntry) => {
    const date = eventTime(entry);
    return date ? timeFormat.format(date) : '—';
  };

  const clearButton = hasNonDefaultFilters ? (
    <Button
      size="sm"
      variant="ghost"
      iconLeft={<X className="w-3 h-3" aria-hidden="true" />}
      onClick={() => navigate({ search: {} })}
    >
      Reset filters
    </Button>
  ) : null;

  if (isPermissionDenied(audit.error)) {
    return (
      <ConsoleFrame title="Audit">
        <PermissionState />
      </ConsoleFrame>
    );
  }

  let emptyState: ReactNode = null;
  if (audit.isError && !audit.data) {
    emptyState = (
      <EmptyState
        title="Couldn't load the audit trail"
        description={
          audit.error instanceof Error ? audit.error.message : undefined
        }
        action={
          <Button size="sm" onClick={refreshAudit}>
            Retry
          </Button>
        }
      />
    );
  } else if (!isPending && count === 0 && !hasNextPage) {
    emptyState = (
      <EmptyState
        title={typeFilter === 'all' ? 'No audit entries' : `No ${plural}`}
        description="Nothing matches the current filters."
        action={
          typeFilter !== 'all' ? (
            <Button size="sm" onClick={() => setType('all')}>
              Show all entries
            </Button>
          ) : null
        }
      />
    );
  }

  const principalOptions = (principals.data?.principals ?? []).map((p) => ({
    value: p.id,
    label: p.name,
  }));

  return (
    <ConsoleFrame title="Audit">
      {/* Filters sit on the ground; only the entries keep a flat surface.
          Phones lead with the action type across the full width, then one
          toolbar row (Filters disclosure, Refresh); the time range joins the
          principal and custom bounds inside the disclosure. From `md` the
          disclosure is `display: contents`, so every group sits in one row. */}
      <div className="flex shrink-0 flex-col gap-3">
        <div className="flex flex-wrap items-center gap-2 md:flex-nowrap md:gap-2">
          <div className="w-full md:w-auto">
            <SegmentedControl
              ariaLabel="Action type"
              value={typeFilter}
              onChange={setType}
              options={TYPE_OPTIONS}
              className={PHONE_FULL_SEGMENTS}
            />
          </div>
          <div className="flex w-full items-center justify-between gap-2 md:hidden">
            <Button
              aria-expanded={mobileFiltersOpen}
              aria-controls="audit-more-filters"
              iconLeft={<SlidersHorizontal aria-hidden="true" />}
              onClick={() => setMobileFiltersOpen((open) => !open)}
            >
              {serverFilterCount ? `Filters (${serverFilterCount})` : 'Filters'}
            </Button>
            <IconButton
              label={
                refreshing ? 'Refreshing audit trail' : 'Refresh audit trail'
              }
              disabled={refreshing}
              aria-busy={refreshing || undefined}
              onClick={refreshAudit}
            >
              <RefreshCw
                aria-hidden="true"
                className={refreshing ? 'animate-spin' : undefined}
              />
            </IconButton>
          </div>
          <div
            id="audit-more-filters"
            className={cx(
              'w-full flex-col gap-4 md:contents',
              mobileFiltersOpen ? 'flex' : 'hidden',
            )}
          >
            <SegmentedControl
              ariaLabel="Time range"
              value={rangeValue}
              onChange={(value) => {
                if (value !== 'custom') setRange(value);
              }}
              options={RANGE_OPTIONS}
              className={PHONE_FULL_SEGMENTS}
            />
            <div className="w-full min-w-0 md:w-44">
              <Select
                aria-label="Principal"
                size="sm"
                value={filters.principal_id ?? ''}
                options={principalOptions}
                onChange={(value) =>
                  navigate({
                    search: (prev) => ({
                      ...prev,
                      principal_id: value || undefined,
                    }),
                  })
                }
                allLabel="All principals"
                className="w-full"
              />
            </div>
            <Button
              size="md"
              className={cx(
                'max-md:hidden shrink-0',
                showDesktopCustomRange && 'bg-overlay-4',
              )}
              aria-expanded={showDesktopCustomRange}
              onClick={() => setCustomRangeOpen((v) => !v)}
            >
              Custom range
            </Button>
            <div className="flex flex-col gap-3 md:hidden">
              <TimeRangeBounds
                since={filters.since}
                until={filters.until}
                onCommit={({ since, until }) => {
                  navigate({
                    search: (prev) => ({
                      ...prev,
                      since,
                      until,
                      range: undefined,
                    }),
                    resetScroll: false,
                  });
                }}
              />
            </div>
          </div>
          <Button
            data-testid="audit-refresh"
            className="ml-auto shrink-0 max-md:hidden"
            iconLeft={<RefreshCw aria-hidden="true" />}
            loading={refreshing}
            onClick={refreshAudit}
          >
            {refreshing ? 'Refreshing...' : 'Refresh'}
          </Button>
        </div>
        {showDesktopCustomRange ? (
          <div className="hidden md:flex flex-wrap items-end gap-3">
            <TimeRangeBounds
              since={filters.since}
              until={filters.until}
              onCommit={({ since, until }) => {
                navigate({
                  search: (prev) => ({
                    ...prev,
                    since,
                    until,
                    range: undefined,
                  }),
                  resetScroll: false,
                });
              }}
            />
          </div>
        ) : null}
        <div className="flex min-h-7 flex-wrap items-center justify-between gap-2">
          <p
            className="text-caption tabular-nums text-text-muted"
            aria-live="polite"
            data-testid="audit-summary"
          >
            {isPending ? (
              <>
                <span className="sr-only">
                  {refreshing
                    ? 'Refreshing audit trail'
                    : 'Loading audit trail'}
                </span>
                <span
                  aria-hidden="true"
                  className="skeleton inline-block h-3 w-48 align-middle"
                />
              </>
            ) : (
              summary
            )}
          </p>
          {clearButton}
        </div>
      </div>

      {/* The card is as tall as its rows; past the viewport the list scrolls.
          Phones drop the frame: the rows run edge to edge between two rules. */}
      <section
        aria-label="Audit entries"
        className="@container min-h-0 max-md:-mx-4 max-md:border-y max-md:border-row md:glass md:overflow-auto md:rounded-md"
      >
        {/* Desktop table */}
        <div className="hidden md:block">
          <Table className="table-fixed min-w-[45rem]">
            <TableHead>
              <tr>
                <TableHeadCell className={AUDIT_COLUMN_CLASS_NAMES[0]}>
                  Time
                </TableHeadCell>
                <TableHeadCell className={AUDIT_COLUMN_CLASS_NAMES[1]}>
                  Action
                </TableHeadCell>
                <TableHeadCell className={AUDIT_COLUMN_CLASS_NAMES[2]}>
                  Target
                </TableHeadCell>
                <TableHeadCell className={AUDIT_COLUMN_CLASS_NAMES[3]}>
                  Details
                </TableHeadCell>
                <TableHeadCell className={AUDIT_COLUMN_CLASS_NAMES[4]}>
                  Actor
                </TableHeadCell>
                <TableHeadCell
                  className={cx(
                    AUDIT_COLUMN_CLASS_NAMES[5],
                    'text-right @4xl:text-left',
                  )}
                >
                  <span className="@4xl:hidden">Status</span>
                  <span className="hidden @4xl:inline">Request</span>
                </TableHeadCell>
              </tr>
            </TableHead>
            <tbody>
              {isPending ? (
                Array.from({ length: 5 }).map((_, i) => (
                  <SkeletonRow
                    key={i}
                    className="h-10"
                    cols={AUDIT_COLUMN_CLASS_NAMES.length}
                    cellClassNames={AUDIT_SKELETON_CELL_CLASS_NAMES}
                    skeletonClassNames={AUDIT_SKELETON_CLASS_NAMES}
                  />
                ))
              ) : emptyState ? (
                <tr>
                  <td colSpan={AUDIT_COLUMN_CLASS_NAMES.length}>
                    {emptyState}
                  </td>
                </tr>
              ) : (
                rows.map(({ entry, key, parsed }) => {
                  const target = auditTarget(entry, parsed, maps);
                  const changed = changedFieldsSummary(parsed);
                  const details = auditDetailParts(entry, parsed, maps, target);
                  const { category } = entry;
                  const actor = auditActorLabel(entry);
                  const actorKind = entry.actor_kind?.replaceAll('_', ' ');
                  const action = humanizeAuditAction(parsed.name);
                  return (
                    <TableRow
                      key={key}
                      interactive
                      tabIndex={0}
                      className="has-[:focus-visible]:bg-overlay-3 focus-visible:bg-overlay-3 focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
                      onClick={() => setSelected(entry)}
                      onKeyDown={(event) => {
                        if (event.target !== event.currentTarget) return;
                        if (event.key === 'Enter' || event.key === ' ') {
                          event.preventDefault();
                          setSelected(entry);
                        }
                      }}
                    >
                      <TableCell className="whitespace-nowrap pr-4 text-text-muted tabular-nums">
                        <RelativeTime compact ts={eventTime(entry)} />
                      </TableCell>
                      <TableCell>
                        <div className="flex min-w-0 items-baseline gap-2">
                          <span className="truncate text-text">{action}</span>
                          {typeFilter === 'all' && category !== 'write' ? (
                            <span className="shrink-0 text-caption text-text-faint">
                              {AUDIT_CATEGORY_LABEL[category]}
                            </span>
                          ) : null}
                        </div>
                        <div className="flex min-w-0 items-baseline gap-1.5 text-caption text-text-faint">
                          <span
                            className="min-w-0 shrink-0 truncate font-mono text-data @4xl:shrink"
                            title={entry.admin_action ?? undefined}
                          >
                            {parsed.name}
                          </span>
                          {/* From 56rem the Details column carries this. */}
                          {changed ? (
                            <span
                              className="min-w-0 line-clamp-2 break-words @4xl:hidden"
                              title={changed}
                            >
                              · {changed}
                            </span>
                          ) : null}
                        </div>
                      </TableCell>
                      <TableCell>
                        {target ? (
                          <div
                            className="truncate"
                            title={target.id ?? target.name}
                          >
                            <span className="text-text-faint">
                              {target.kind}{' '}
                            </span>
                            <TargetName target={target} maps={maps} />
                          </div>
                        ) : (
                          <EmptyValue label="No target" />
                        )}
                      </TableCell>
                      <TableCell className={AUDIT_COLUMN_CLASS_NAMES[3]}>
                        {details.length > 0 ? (
                          <p
                            className="line-clamp-2 break-words text-caption text-text-muted"
                            title={details
                              .map(({ label, value }) => `${label}: ${value}`)
                              .join(' · ')}
                          >
                            {details.map(({ label, value }, index) => (
                              <span key={`${label}:${value}`}>
                                {index > 0 ? (
                                  <span className="text-text-faint"> · </span>
                                ) : null}
                                <span className="text-text-faint">
                                  {label}:
                                </span>{' '}
                                {value}
                              </span>
                            ))}
                          </p>
                        ) : (
                          <EmptyValue label="No recorded details" />
                        )}
                      </TableCell>
                      <TableCell>
                        <div
                          className="truncate text-text-muted"
                          title={actorKind ? `${actor} (${actorKind})` : actor}
                        >
                          {actor}
                        </div>
                        {actorKind ? (
                          <div className="hidden truncate text-caption text-text-faint @7xl:block">
                            {actorKind}
                          </div>
                        ) : null}
                      </TableCell>
                      <TableCell>
                        <div className="flex min-w-0 items-baseline justify-end gap-2 @4xl:justify-start">
                          {/* A shadow row is recorded at the policy decision,
                          before the handler; it has no response status. */}
                          {entry.admin_action === 'shadow_would_deny' ? null : (
                            <span
                              className={cx(
                                'shrink-0 tabular-nums',
                                httpStatusTextClass(entry.status),
                              )}
                            >
                              {entry.status}
                            </span>
                          )}
                          {/* Every admin route shares `/admin/v1`; the title
                          keeps the full path. */}
                          {entry.route ? (
                            <span
                              className="hidden min-w-0 truncate font-mono text-data text-text-muted @4xl:inline"
                              title={entry.route}
                            >
                              {readableRoute(entry.route, maps).replace(
                                /^\/admin\/v1(?=\/)/,
                                '',
                              )}
                            </span>
                          ) : null}
                        </div>
                      </TableCell>
                    </TableRow>
                  );
                })
              )}
            </tbody>
          </Table>
        </div>

        {/* Mobile cards */}
        <div className="md:hidden">
          {isPending ? (
            <div className="flex flex-col gap-2 p-4" aria-hidden="true">
              {Array.from({ length: 4 }).map((_, i) => (
                <div key={i} className="skeleton h-16 rounded-xs" />
              ))}
            </div>
          ) : emptyState ? (
            emptyState
          ) : (
            <ul className="divide-y divide-row">
              {rows.map(({ entry, key, parsed }) => {
                const target = auditTarget(entry, parsed, maps);
                const changed = changedFieldsSummary(parsed);
                const { category } = entry;
                const date = eventTime(entry);
                return (
                  <li key={key}>
                    {/* Phone row: what happened and when, then what it hit,
                        then who and how it ended. The machine action name and
                        full timestamp live in the drawer. */}
                    <SdkButton
                      type="button"
                      className="flex w-full flex-col gap-1 px-4 py-3 text-left hover:bg-overlay-2 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent"
                      onClick={() => setSelected(entry)}
                    >
                      <span className="flex w-full items-baseline justify-between gap-3">
                        <span className="min-w-0 truncate text-body font-medium text-text">
                          {humanizeAuditAction(parsed.name)}
                          {typeFilter === 'all' && category !== 'write' ? (
                            <span className="ml-2 text-caption font-normal text-text-faint">
                              {AUDIT_CATEGORY_LABEL[category]}
                            </span>
                          ) : null}
                        </span>
                        <span
                          className="shrink-0 text-caption text-text-faint tabular-nums"
                          title={formatTime(entry)}
                        >
                          {date ? shortTimeFormat.format(date) : '—'}
                        </span>
                      </span>
                      {target ? (
                        <span className="truncate text-body-sm text-text-muted">
                          <span className="text-text-faint">
                            {target.kind}{' '}
                          </span>
                          {target.name}
                        </span>
                      ) : null}
                      {changed ? (
                        <span className="line-clamp-2 break-words text-caption text-text-faint">
                          {changed}
                        </span>
                      ) : null}
                      <span className="flex min-w-0 items-baseline gap-1.5 text-caption text-text-faint">
                        <span className="min-w-0 truncate">
                          {auditActorLabel(entry)}
                        </span>
                        {entry.admin_action === 'shadow_would_deny' ? null : (
                          <>
                            <span aria-hidden="true">·</span>
                            <span
                              className={cx(
                                'shrink-0 tabular-nums',
                                httpStatusTextClass(entry.status),
                              )}
                            >
                              {entry.status}
                            </span>
                          </>
                        )}
                      </span>
                    </SdkButton>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
        {audit.data && (hasNextPage || count > 0) ? (
          <div
            ref={sentinelRef}
            className="flex flex-wrap items-center justify-center gap-x-3 gap-y-1 border-t border-row px-4 py-2"
          >
            <div
              role="status"
              className="flex items-center gap-2 text-caption text-text-muted empty:absolute"
            >
              {isFetchNextPageError ? (
                <span className="text-danger-text">
                  Couldn't load older entries.
                </span>
              ) : hasNextPage ? null : (
                'No more entries'
              )}
            </div>
            {hasNextPage ? (
              <Button
                size="sm"
                className="max-md:min-h-11 aria-disabled:control-disabled"
                onClick={loadOlder}
                aria-disabled={isFetching || undefined}
                aria-busy={isFetchingNextPage || undefined}
                aria-live="polite"
                iconLeft={isFetchingNextPage ? <Spinner /> : undefined}
              >
                {isFetchingNextPage
                  ? 'Loading older entries…'
                  : isFetchNextPageError
                    ? 'Retry loading older entries'
                    : 'Load older entries'}
              </Button>
            ) : null}
          </div>
        ) : null}
      </section>

      <AuditEntryDrawer
        entry={selected}
        maps={maps}
        onClose={() => setSelected(null)}
      />
    </ConsoleFrame>
  );
}
