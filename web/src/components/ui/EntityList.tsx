// The one list pane behind Upstreams, Principals and Federation: search with the
// action beside it, filter and sort in one quiet row, then two-line rows in
// optional groups. The open row is filled, with an accent mark. The list is
// one Tab stop: arrows move between rows, Enter opens one and hands focus to
// the detail's title, and going back returns focus to the row.
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import {
  Popover,
  PopoverClose,
  PopoverContent,
  PopoverTrigger,
} from '@ui-sdk/react/popover';
import { ArrowUpDown, Check, Search, SlidersHorizontal, X } from 'lucide-react';
import {
  Fragment,
  type KeyboardEvent,
  type ReactNode,
  useContext,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { focusDetailTitle } from './DetailPane';
import { SplitPaneContext } from './PageFrame';
import {
  Button,
  buttonClassName,
  cx,
  INPUT_SM_CLASS,
  PageHeader,
  Skeleton,
} from './primitives';
import { Select, type SelectOption } from './Select';

/** Lists shorter than this get no toolbar: with a handful of rows it is noise. */
export const ENTITY_LIST_TOOLBAR_MIN_ITEMS = 8;

/** Phones: filter and sort as quiet inline selects sized to their label. */
const PHONE_INLINE_SELECT_CLASS =
  'max-md:w-auto max-md:border-transparent max-md:bg-transparent max-md:px-1.5 max-md:text-text-muted';

export interface EntityListView<F extends string, S extends string> {
  q: string;
  filter: F;
  sort: S;
}

export interface EntityListViewConfig<T, F extends string, S extends string> {
  /** Lower-cased strings the search box matches against (name, id, plan…). */
  searchText: (item: T) => readonly (string | null | undefined)[];
  filters: Record<F, (item: T) => boolean>;
  sorts: Record<S, (a: T, b: T) => number>;
  defaultFilter: F;
  /** Keep the toolbar visible even when the list has fewer than 8 items. */
  alwaysShowToolbar?: boolean;
}

export interface EntityListViewResult<T> {
  visible: readonly T[];
  /** A search or a non-default filter is narrowing the list. */
  narrowed: boolean;
  /** The toolbar shows (the list is long enough to need it). */
  toolbar: boolean;
}

/**
 * Applies search, filter and sort. Search and filter only apply while the
 * toolbar shows, so a short list never hides rows behind controls the
 * operator cannot see; sort always applies (auto-select follows it).
 */
export function applyEntityListView<T, F extends string, S extends string>(
  items: readonly T[],
  view: EntityListView<F, S>,
  config: EntityListViewConfig<T, F, S>,
): EntityListViewResult<T> {
  const toolbar =
    config.alwaysShowToolbar === true ||
    items.length >= ENTITY_LIST_TOOLBAR_MIN_ITEMS;
  const needle = toolbar ? view.q.trim().toLowerCase() : '';
  const filter = toolbar ? view.filter : config.defaultFilter;
  const keep = config.filters[filter] ?? config.filters[config.defaultFilter];
  const compare = config.sorts[view.sort];
  const visible = items.filter(
    (item) =>
      keep(item) &&
      (needle === '' ||
        config
          .searchText(item)
          .some((text) => text?.toLowerCase().includes(needle))),
  );
  if (compare) visible.sort(compare);
  return {
    visible,
    narrowed: needle !== '' || filter !== config.defaultFilter,
    toolbar,
  };
}

/** Memoized `applyEntityListView` for route components. */
export function useEntityListView<T, F extends string, S extends string>(
  items: readonly T[],
  view: EntityListView<F, S>,
  config: EntityListViewConfig<T, F, S>,
): EntityListViewResult<T> {
  const { q, filter, sort } = view;
  return useMemo(
    () => applyEntityListView(items, { q, filter, sort }, config),
    [items, q, filter, sort, config],
  );
}

export interface EntityListRowContent {
  name: string;
  /** Optional leading mark, such as a provider logo. */
  leading?: ReactNode;
  /** Disabled items read muted until selected. */
  muted?: boolean;
  /** Right of the name: one tabular figure. */
  trailing?: ReactNode;
  /** The second line. It wraps; a status is never cut off. */
  caption?: ReactNode;
  /** Right of the caption: compact tabular facts. */
  captionTrailing?: ReactNode;
  /** Put wider fact grids below the caption rather than compressing its text. */
  captionTrailingBelow?: boolean;
  /** Full value for the truncated line(s); defaults to the name. */
  title?: string;
  /** Additional screen-reader-only state copy. */
  srOnly?: ReactNode;
}

export interface EntityListToolbarProps<F extends string, S extends string> {
  view: EntityListView<F, S>;
  filterOptions: readonly { value: F; label: string }[];
  sortOptions: readonly { value: S; label: string }[];
  onViewChange: (next: Partial<EntityListView<F, S>>) => void;
  /** Resets search and filter; sort is a preference and stays. */
  onClear: () => void;
}

export interface EntityListProps<T, F extends string, S extends string> {
  title: string;
  /** Plural noun for copy ("upstreams", "principals"). */
  noun: string;
  /**
   * A line above the search, with the action beside it; `null` while loading.
   * Leave it out to put the action beside the search.
   */
  countLine?: ReactNode | null;
  action: ReactNode;
  /** Render a group label when it changes; caller supplies already-grouped rows. */
  groupLabel?: (item: T) => string;
  loading: boolean;
  /** Every item, before search and filter. */
  totalCount: number;
  result: EntityListViewResult<T>;
  toolbar: EntityListToolbarProps<F, S>;
  /** Optional custom toolbar (e.g. faceted Filter + Sort popovers). */
  toolbarSlot?: ReactNode;
  getId: (item: T) => string;
  renderRow: (item: T) => EntityListRowContent;
  selectedId: string | undefined;
  onSelect: (id: string) => void;
  /** First-run state when there is nothing at all. */
  empty: ReactNode;
  /** Replaces the list and its toolbar when access to the data was denied. */
  unavailable?: ReactNode;
  skeletonTestId: string;
  countSkeletonTestId?: string;
  className?: string;
}

// The gate makes the row `relative`, which also keeps absolutely positioned
// descendants (sr-only text) inside the scrolling pane.
export const ENTITY_LIST_ROW_CLASS =
  'gate-quiet flex w-full min-h-11 gap-2.5 rounded-xs px-3 py-2 text-left transition-colors';

function RowSkeleton({ testId }: { testId: string }) {
  return (
    <div
      className={ENTITY_LIST_ROW_CLASS}
      data-testid={testId}
      aria-hidden="true"
    >
      <Skeleton className="mt-0.5 size-4 shrink-0" />
      <div className="flex min-w-0 flex-1 flex-col gap-1.5 py-0.5">
        <div className="flex items-center justify-between gap-3">
          <Skeleton className="h-4 w-32" />
          <Skeleton className="h-4 w-8" />
        </div>
        <Skeleton className="h-3.5 w-44" />
      </div>
    </div>
  );
}

function EntitySearch({
  noun,
  value,
  onChange,
}: {
  noun: string;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    // Its own row once less than 9rem would be left beside the action.
    <label className="relative block min-w-[min(100%,9rem)] flex-1">
      <span className="sr-only">Search {noun}</span>
      <Search
        aria-hidden="true"
        strokeWidth={1.75}
        className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-text-faint"
      />
      <Input
        type="search"
        value={value}
        placeholder={`Search ${noun}`}
        onValueChange={onChange}
        onKeyDown={(event) => {
          if (event.key === 'Escape' && value) {
            event.preventDefault();
            onChange('');
          }
        }}
        className={cx(INPUT_SM_CLASS, 'pl-8')}
        data-testid="entity-list-search"
      />
    </label>
  );
}

type Choices<T extends string> = {
  value: T;
  options: readonly { id: T; label: string }[];
  onChange: (value: T) => void;
};

function Options<T extends string>({
  value,
  options,
  onChange,
  close,
}: Choices<T> & { close?: boolean }) {
  const Option = close ? PopoverClose : SdkButton;
  return options.map(({ id, label }) => (
    <Option
      key={id}
      type="button"
      onClick={() => void onChange(id)}
      className={cx(
        'flex min-h-8 w-full items-center justify-between rounded-sm px-2 py-1.5 text-left text-body transition-colors max-lg:min-h-11',
        value === id
          ? 'font-medium text-text'
          : 'text-text-muted hover:bg-hover-bg hover:text-text',
      )}
    >
      <span>{label}</span>
      {value === id ? <Check className="size-4" aria-hidden="true" /> : null}
    </Option>
  ));
}

export function EntityFilter<T extends string>({
  title,
  ...choices
}: Choices<T> & { title: string }) {
  return (
    <div className="not-first:border-t not-first:border-row not-first:pt-2">
      <div className="px-2 pb-1 text-overline text-text-faint">{title}</div>
      <Options {...choices} />
    </div>
  );
}

export function EntityToolbar<T extends string>({
  entity,
  query,
  onSearch,
  activeLabels,
  onClear,
  sort,
  action,
  wide = false,
  children,
}: {
  entity: 'principal' | 'upstream';
  query: string;
  onSearch: (query: string) => void;
  activeLabels: string[];
  onClear: () => void;
  sort: Choices<T> & { label: string };
  /** The primary action, beside the search. */
  action?: ReactNode;
  /** One wrapping row for a full-width page instead of the list's two. */
  wide?: boolean;
  children: ReactNode;
}) {
  const upstream = entity === 'upstream';
  const summary = activeLabels.join(' · ');
  return (
    <div
      className={cx('flex gap-2', wide ? 'flex-wrap items-center' : 'flex-col')}
      data-testid={`${entity}-sidebar-toolbar`}
    >
      <div
        className={cx(
          'flex flex-wrap items-center gap-2',
          // Shrinks before the action beside it wraps.
          wide && 'max-w-[26rem] min-w-[min(100%,14rem)] flex-1',
        )}
      >
        <EntitySearch noun={`${entity}s`} value={query} onChange={onSearch} />
        {wide ? null : action}
      </div>
      <div
        className={cx(
          'flex flex-wrap items-center gap-x-2',
          !wide && 'justify-between',
        )}
      >
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          <Popover>
            <PopoverTrigger
              type="button"
              data-testid={`${entity}-filter-trigger`}
              className={cx(
                buttonClassName(summary ? 'secondary' : 'ghost', 'sm'),
                'px-2',
              )}
            >
              <SlidersHorizontal className="size-3.5" aria-hidden="true" />
              <span>Filter</span>
            </PopoverTrigger>
            <PopoverContent
              align="start"
              sideOffset={6}
              data-testid={`${entity}-filter-popover`}
              className="glass-strong z-50 max-h-(--available-height) w-64 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-md p-2.5 outline-none"
            >
              <div className="space-y-2.5">{children}</div>
            </PopoverContent>
          </Popover>
          {summary ? (
            <span
              data-testid={`${entity}-active-filter-pill`}
              className={cx(
                'inline-flex min-h-6 items-center gap-1 rounded-sm bg-raise pl-2 pr-1 text-caption text-text',
                wide
                  ? 'max-w-full'
                  : upstream
                    ? 'max-w-[11rem]'
                    : 'max-w-[9.5rem]',
              )}
              title={summary}
            >
              <span className="truncate">{summary}</span>
              <SdkButton
                type="button"
                aria-label="Clear active filters"
                onClick={() => void onClear()}
                className="touch-target inline-flex size-6 shrink-0 items-center justify-center rounded-xs text-text-faint hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-0"
              >
                <X className="size-3" aria-hidden="true" />
              </SdkButton>
            </span>
          ) : null}
        </div>
        <Popover>
          <PopoverTrigger
            type="button"
            data-testid={`${entity}-sort-trigger`}
            className={cx(buttonClassName('ghost', 'sm'), 'shrink-0 px-2')}
          >
            <ArrowUpDown className="size-3.5" aria-hidden="true" />
            <span className="text-text-muted">
              Sort: <span className="font-medium text-text">{sort.label}</span>
            </span>
          </PopoverTrigger>
          <PopoverContent
            align="end"
            sideOffset={6}
            data-testid={`${entity}-sort-popover`}
            className={cx(
              'glass-strong z-50 max-w-[calc(100vw-2rem)] rounded-md p-1.5 outline-none',
              upstream ? 'w-48' : 'w-44',
            )}
          >
            <Options {...sort} close />
          </PopoverContent>
        </Popover>
      </div>
      {wide ? action : null}
    </div>
  );
}

function Toolbar<F extends string, S extends string>({
  noun,
  toolbar,
  action,
}: {
  noun: string;
  toolbar: EntityListToolbarProps<F, S>;
  action?: ReactNode;
}) {
  const { view, filterOptions, sortOptions, onViewChange } = toolbar;
  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <EntitySearch
          noun={noun}
          value={view.q}
          onChange={(q) => onViewChange({ q })}
        />
        {action}
      </div>
      {/* From md, auto tracks: each select starts at its label's width and
      the two share what is left. On phones they read as one quiet line under
      the search: borderless and sized to their label. */}
      <div className="flex items-center justify-between gap-2 md:grid md:grid-cols-[minmax(0,auto)_minmax(0,auto)] md:justify-normal">
        <Select
          size="sm"
          aria-label={`Filter ${noun}`}
          className={cx('min-w-0', PHONE_INLINE_SELECT_CLASS)}
          value={view.filter}
          options={filterOptions as readonly SelectOption[]}
          onChange={(value) => {
            if (value) onViewChange({ filter: value as F });
          }}
          data-testid="entity-list-filter"
        />
        <Select
          size="sm"
          aria-label={`Sort ${noun}`}
          className={cx('min-w-0', PHONE_INLINE_SELECT_CLASS)}
          value={view.sort}
          options={sortOptions as readonly SelectOption[]}
          onChange={(value) => {
            if (value) onViewChange({ sort: value as S });
          }}
          data-testid="entity-list-sort"
        />
      </div>
    </div>
  );
}

export function EntityList<T, F extends string, S extends string>({
  title,
  noun,
  countLine,
  action,
  groupLabel,
  loading,
  totalCount,
  result,
  toolbar,
  toolbarSlot,
  getId,
  renderRow,
  selectedId,
  onSelect,
  empty,
  unavailable,
  skeletonTestId,
  countSkeletonTestId,
  className,
}: EntityListProps<T, F, S>) {
  const panes = useContext(SplitPaneContext);
  const rowRefs = useRef(new Map<string, HTMLButtonElement>());
  // Where the arrow keys are; the Tab stop falls back to the open row, then
  // to the first one.
  const [focusId, setFocusId] = useState<string | null>(null);
  const { visible, narrowed } = result;
  const ids = useMemo(() => visible.map(getId), [getId, visible]);
  const stopId =
    [focusId, selectedId].find((id) => id != null && ids.includes(id)) ??
    ids[0];

  // Closing the detail, or losing the open row, hands focus back to that row
  // or to the one that took its place, but only when nothing else holds it.
  const open = useRef<{ id: string; index: number } | null>(null);
  useLayoutEffect(() => {
    const previous = open.current;
    const index = selectedId ? ids.indexOf(selectedId) : -1;
    if (previous && (!selectedId || !ids.includes(previous.id))) {
      const active = document.activeElement;
      if (!active || active === document.body) {
        const target = ids.includes(previous.id)
          ? previous.id
          : ids[Math.min(previous.index, ids.length - 1)];
        if (target) rowRefs.current.get(target)?.focus();
      }
    }
    open.current = selectedId && index >= 0 ? { id: selectedId, index } : null;
  }, [ids, selectedId]);

  const onRowKeyDown = (event: KeyboardEvent, id: string) => {
    const index = ids.indexOf(id);
    let next: number;
    switch (event.key) {
      case 'ArrowDown':
        next = Math.min(ids.length - 1, index + 1);
        break;
      case 'ArrowUp':
        next = Math.max(0, index - 1);
        break;
      case 'Home':
        next = 0;
        break;
      case 'End':
        next = ids.length - 1;
        break;
      default:
        return;
    }
    event.preventDefault();
    const target = ids[next];
    if (target) rowRefs.current.get(target)?.focus();
  };

  const showToolbar = result.toolbar && !loading;
  const actionInToolbar = countLine === undefined;
  const clear = toolbar.onClear;
  const query = toolbar.view.q.trim();
  // Beside the detail the toolbar stays put and the rows scroll, unless a short
  // window leaves the rows under 10rem. Alone, the whole list scrolls, so a
  // tall toolbar (phone, large text) never covers the rows.
  const alone = panes !== null && !panes.sideBySide;
  const paneClass = panes
    ? alone
      ? cx('w-full', panes.detailOpen && 'hidden')
      : 'w-[348px] shrink-0 border-r border-subtle'
    : undefined;

  if (unavailable) {
    return (
      <aside
        aria-label={`${title} list`}
        className="flex w-full min-w-0 flex-col px-4 pt-4 md:px-6 lg:px-7"
      >
        <PageHeader title={title} />
        {unavailable}
      </aside>
    );
  }

  const groups: { label: string | undefined; items: T[] }[] = [];
  for (const item of visible) {
    const label = groupLabel?.(item);
    const last = groups.at(-1);
    if (last && last.label === label) last.items.push(item);
    else groups.push({ label, items: [item] });
  }

  const renderItem = (item: T) => {
    const id = getId(item);
    const row = renderRow(item);
    const selected = id === selectedId;
    return (
      <li key={id}>
        <SdkButton
          ref={(node) => {
            if (node) rowRefs.current.set(id, node);
            else rowRefs.current.delete(id);
          }}
          type="button"
          tabIndex={id === stopId ? 0 : -1}
          onFocus={() => setFocusId(id)}
          onBlur={(event) => {
            const next = event.relatedTarget;
            const list = event.currentTarget.closest('[data-entity-rows]');
            if (!(next instanceof Node) || !list?.contains(next)) {
              setFocusId(null);
            }
          }}
          onKeyDown={(event) => onRowKeyDown(event, id)}
          onClick={() => {
            focusDetailTitle(id);
            onSelect(id);
          }}
          aria-current={selected ? 'true' : undefined}
          title={row.title}
          data-entity-id={id}
          className={cx(
            ENTITY_LIST_ROW_CLASS,
            'scroll-my-8 hover:bg-hover-bg focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2',
          )}
        >
          {row.leading != null ? (
            <span className="flex h-5 shrink-0 items-center text-text-muted">
              {row.leading}
            </span>
          ) : null}
          <span className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="flex min-w-0 items-baseline justify-between gap-3">
              <span
                className={cx(
                  'min-w-0 text-body font-medium wrap-anywhere',
                  row.muted && !selected ? 'text-text-faint' : 'text-text',
                )}
              >
                {row.name}
              </span>
              {row.trailing != null ? (
                <span className="shrink-0 text-body font-medium text-text tabular-nums">
                  {row.trailing}
                </span>
              ) : null}
            </span>
            {row.captionTrailing != null ? (
              <span
                className={cx(
                  'flex min-w-0 text-body-sm text-text-faint',
                  row.captionTrailingBelow
                    ? 'flex-col items-stretch gap-1'
                    : 'flex-wrap items-center justify-between gap-x-3',
                )}
              >
                <span className="flex min-w-0 flex-wrap items-center gap-x-1.5">
                  {row.caption}
                </span>
                <span
                  className={cx(
                    'shrink-0 tabular-nums',
                    !row.captionTrailingBelow && 'ml-auto',
                  )}
                >
                  {row.captionTrailing}
                </span>
              </span>
            ) : row.caption != null ? (
              <span className="block min-w-0 text-body-sm text-text-faint wrap-anywhere">
                {row.caption}
              </span>
            ) : null}
          </span>
          {row.srOnly != null ? (
            <span className="sr-only">{row.srOnly}</span>
          ) : null}
        </SdkButton>
      </li>
    );
  };

  return (
    <aside
      aria-label={`${title} list`}
      className={cx(
        'flex min-h-0 flex-col overflow-y-auto',
        paneClass,
        className,
      )}
    >
      <div className="flex shrink-0 flex-col gap-2 px-4 pt-4 pb-2 md:px-3">
        <PageHeader
          title={title}
          description={
            countLine === undefined ? undefined : (
              <span className="flex h-4 items-center pl-3 text-caption text-text-faint max-md:pl-0">
                {countLine === null ? (
                  <span
                    className="skeleton inline-block h-3 w-24"
                    data-testid={countSkeletonTestId}
                    aria-hidden="true"
                  />
                ) : (
                  countLine
                )}
              </span>
            )
          }
          actions={actionInToolbar && showToolbar ? undefined : action}
        />
        {showToolbar ? (
          toolbarSlot !== undefined ? (
            toolbarSlot
          ) : (
            <Toolbar
              noun={noun}
              toolbar={toolbar}
              action={actionInToolbar ? action : undefined}
            />
          )
        ) : null}
      </div>
      {showToolbar && narrowed ? (
        <div
          className="flex shrink-0 items-center justify-between gap-2 px-4 text-caption text-text-muted md:pr-3 md:pl-6"
          data-testid="entity-list-result-line"
        >
          <span role="status" className="tabular-nums">
            Showing {visible.length} of {totalCount}
          </span>
          <Button size="sm" variant="ghost" onClick={clear}>
            Clear
          </Button>
        </div>
      ) : null}
      <div
        className={cx(
          'px-1 pb-8 md:px-3',
          !alone && 'min-h-40 flex-1 overflow-y-auto',
        )}
      >
        {loading ? (
          <div className="flex flex-col pt-2">
            {Array.from({ length: 6 }).map((_, i) => (
              <RowSkeleton key={i} testId={skeletonTestId} />
            ))}
          </div>
        ) : totalCount === 0 ? (
          <div className="px-3">{empty}</div>
        ) : visible.length === 0 ? (
          <div
            className="flex flex-col items-start gap-3 px-3 py-6"
            data-testid="entity-list-no-match"
          >
            <p className="text-body text-text-muted">
              {query
                ? `No ${noun} match "${query}"`
                : `No ${noun} match this filter`}
            </p>
            <Button size="sm" onClick={clear}>
              Clear filters
            </Button>
          </div>
        ) : (
          <div data-entity-rows="">
            {groups.map((group, index) => {
              const list = (
                <ul
                  key={index}
                  aria-label={
                    group.label === undefined
                      ? title
                      : `${title}: ${group.label}`
                  }
                  className="flex flex-col"
                >
                  {group.items.map((item) => renderItem(item))}
                </ul>
              );
              return group.label === undefined ? (
                <Fragment key={index}>{list}</Fragment>
              ) : (
                <section key={`${index}:${group.label}`}>
                  <h2 className="px-3 pt-4 pb-1.5 text-caption text-text-faint">
                    {group.label}
                  </h2>
                  {list}
                </section>
              );
            })}
          </div>
        )}
      </div>
    </aside>
  );
}
