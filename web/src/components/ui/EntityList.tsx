// The one list pane behind Upstreams and Principals: pane header, an
// optional toolbar (search, one filter, one sort) once the list is long
// enough to need it, a result line while filtered, and a single-tab-stop
// list of compact two-line rows. Selection is a neutral fill plus the name
// in full ink (DESIGN.md selection language); never an edge or a stripe.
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
  type KeyboardEvent,
  type ReactNode,
  useCallback,
  useMemo,
  useRef,
  useState,
} from 'react';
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

const MD_QUERY = '(min-width: 768px)';

/** Phones: filter and sort as quiet inline selects sized to their label. */
const PHONE_INLINE_SELECT_CLASS =
  'max-md:h-10 max-md:w-auto max-md:border-transparent max-md:bg-transparent max-md:px-1.5 max-md:text-body-sm max-md:text-text-muted';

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
  caption: ReactNode;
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
  /** The count line under the title; `null` while loading. */
  countLine: ReactNode | null;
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

// `relative` keeps absolutely positioned descendants (sr-only text) inside
// the scrolling pane; without it they escape to the page and scroll it.
export const ENTITY_LIST_ROW_CLASS =
  'relative flex w-full min-h-[52px] flex-col justify-center gap-0.5 rounded-sm px-3 py-2 text-left transition-colors';

function isDesktop(): boolean {
  return (
    typeof window !== 'undefined' &&
    typeof window.matchMedia === 'function' &&
    window.matchMedia(MD_QUERY).matches
  );
}

function RowSkeleton({ testId }: { testId: string }) {
  return (
    <div
      className={ENTITY_LIST_ROW_CLASS}
      data-testid={testId}
      aria-hidden="true"
    >
      <div className="flex items-center justify-between gap-3">
        <Skeleton className="h-4 w-32" />
        <Skeleton className="h-4 w-8" />
      </div>
      <div className="flex items-center justify-between gap-3">
        <Skeleton className="h-3 w-40" />
        <Skeleton className="h-3 w-16" />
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
    <label className="relative block">
      <span className="sr-only">Search {noun}</span>
      <Search
        aria-hidden="true"
        strokeWidth={1.75}
        className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-text-faint"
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
        className={cx(INPUT_SM_CLASS, 'w-full pl-8 max-md:h-10')}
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
        'flex w-full items-center justify-between rounded-sm px-2 py-1.5 text-left text-body-sm transition-colors',
        value === id
          ? 'bg-selected font-medium text-text'
          : 'text-text-muted hover:bg-hover-bg hover:text-text',
      )}
    >
      <span>{label}</span>
      {value === id ? <Check className="size-3.5" aria-hidden="true" /> : null}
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
  children,
}: {
  entity: 'principal' | 'upstream';
  query: string;
  onSearch: (query: string) => void;
  activeLabels: string[];
  onClear: () => void;
  sort: Choices<T> & { label: string };
  children: ReactNode;
}) {
  const upstream = entity === 'upstream';
  const summary = activeLabels.join(' · ');
  return (
    <div
      className="flex flex-col gap-2"
      data-testid={`${entity}-sidebar-toolbar`}
    >
      <EntitySearch noun={`${entity}s`} value={query} onChange={onSearch} />
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <Popover>
            <PopoverTrigger
              type="button"
              data-testid={`${entity}-filter-trigger`}
              className={cx(
                buttonClassName(summary ? 'secondary' : 'ghost', 'sm'),
                'h-7 px-2 max-md:h-10',
              )}
            >
              <SlidersHorizontal className="size-3.5" aria-hidden="true" />
              <span>Filter</span>
            </PopoverTrigger>
            <PopoverContent
              align="start"
              sideOffset={6}
              data-testid={`${entity}-filter-popover`}
              className="glass-strong z-50 w-64 rounded-md p-2.5 shadow-overlay outline-none"
            >
              <div className="space-y-2.5">{children}</div>
            </PopoverContent>
          </Popover>
          {summary ? (
            <span
              data-testid={`${entity}-active-filter-pill`}
              className={cx(
                'inline-flex h-6 items-center gap-1 rounded-sm border border-accent/40 bg-selected pl-2 pr-1 text-caption text-text',
                upstream ? 'max-w-[11rem]' : 'max-w-[9.5rem]',
              )}
              title={summary}
            >
              <span className="truncate">{summary}</span>
              <SdkButton
                type="button"
                aria-label="Clear active filters"
                onClick={() => void onClear()}
                className="inline-flex size-4 shrink-0 items-center justify-center rounded-xs text-text-faint hover:text-text"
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
            className={cx(
              buttonClassName('ghost', 'sm'),
              'h-7 shrink-0 px-2 max-md:h-10',
            )}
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
              'glass-strong z-50 rounded-md p-1.5 shadow-overlay outline-none',
              upstream ? 'w-48' : 'w-44',
            )}
          >
            <Options {...sort} close />
          </PopoverContent>
        </Popover>
      </div>
    </div>
  );
}

function Toolbar<F extends string, S extends string>({
  noun,
  toolbar,
}: {
  noun: string;
  toolbar: EntityListToolbarProps<F, S>;
}) {
  const { view, filterOptions, sortOptions, onViewChange } = toolbar;
  return (
    <div className="flex flex-col gap-2">
      <EntitySearch
        noun={noun}
        value={view.q}
        onChange={(q) => onViewChange({ q })}
      />
      {/* From md, auto tracks: each select starts at its label's width and
      the two share what is left, so "Needs attention first" fits a 360px
      pane. On phones they read as one quiet line under the search, filter
      on the left and sort on the right: borderless, 40px tall and sized to
      their label, so the view controls never outweigh the list. */}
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
  const rowRefs = useRef(new Map<string, HTMLButtonElement>());
  // Phones keep the list on screen while arrowing: the arrow keys move a
  // highlight and Enter opens the detail. From md they move the selection.
  const [highlightId, setHighlightId] = useState<string | null>(null);
  const { visible, narrowed } = result;
  const ids = useMemo(() => visible.map(getId), [getId, visible]);

  const scrollToRow = useCallback((id: string) => {
    rowRefs.current.get(id)?.scrollIntoView?.({ block: 'nearest' });
  }, []);

  const onListKeyDown = (event: KeyboardEvent<HTMLUListElement>) => {
    if (ids.length === 0) return;
    const desktop = isDesktop();
    const currentId = desktop ? selectedId : (highlightId ?? selectedId);
    const index = currentId ? ids.indexOf(currentId) : -1;
    let next: number;
    switch (event.key) {
      case 'ArrowDown':
        next = index < 0 ? 0 : Math.min(ids.length - 1, index + 1);
        break;
      case 'ArrowUp':
        next = index < 0 ? 0 : Math.max(0, index - 1);
        break;
      case 'Home':
        next = 0;
        break;
      case 'End':
        next = ids.length - 1;
        break;
      case 'Enter':
      case ' ':
        if (!desktop && highlightId && ids.includes(highlightId)) {
          event.preventDefault();
          onSelect(highlightId);
        }
        return;
      default:
        return;
    }
    event.preventDefault();
    const id = ids[next];
    if (desktop) {
      if (id !== selectedId) onSelect(id);
    } else {
      setHighlightId(id);
    }
    scrollToRow(id);
  };

  const showToolbar = result.toolbar && !loading;
  const clear = toolbar.onClear;
  const query = toolbar.view.q.trim();

  if (unavailable) {
    return (
      <aside className="flex w-full min-w-0 flex-col pt-4">
        <PageHeader title={title} />
        {unavailable}
      </aside>
    );
  }

  return (
    <aside className={cx('flex min-h-0 flex-col', className)}>
      {/* The pane's outer edge follows PageContainer's gutter (16 / 32 / 40)
      so list content lines up with every other page's content edge. The
      pane title sits in the top bar, so the header is the count line with
      the action on the same row. */}
      <div className="flex shrink-0 flex-col gap-3 border-b border-subtle py-3 pl-4 pr-4 md:pl-8 lg:pl-10 [&>header]:mb-0 [&>header]:flex-row [&>header]:items-center [&>header]:justify-between">
        <PageHeader
          title={title}
          description={
            <span className="flex h-4 items-center text-caption text-text-faint">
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
          }
          actions={action}
        />
        {showToolbar ? (
          toolbarSlot !== undefined ? (
            toolbarSlot
          ) : (
            <Toolbar noun={noun} toolbar={toolbar} />
          )
        ) : null}
      </div>
      {showToolbar && narrowed ? (
        <div
          className="flex shrink-0 items-center justify-between gap-2 pt-2 pl-4 pr-4 md:pl-8 lg:pl-10 text-caption text-text-muted"
          data-testid="entity-list-result-line"
        >
          <span role="status" className="tabular-nums">
            Showing {visible.length} of {totalCount}
          </span>
          <Button
            size="sm"
            variant="ghost"
            className="max-md:h-10"
            onClick={clear}
          >
            Clear
          </Button>
        </div>
      ) : null}
      <div className="min-h-0 flex-1 overflow-y-auto p-2 pb-8 md:pl-8 lg:pl-10">
        {loading ? (
          <div className="flex flex-col gap-0.5">
            {Array.from({ length: 4 }).map((_, i) => (
              <RowSkeleton key={i} testId={skeletonTestId} />
            ))}
          </div>
        ) : totalCount === 0 ? (
          empty
        ) : visible.length === 0 ? (
          <div
            className="flex flex-col items-center gap-3 px-4 py-8 text-center"
            data-testid="entity-list-no-match"
          >
            <p className="text-body-sm text-text-muted">
              {query
                ? `No ${noun} match "${query}"`
                : `No ${noun} match this filter`}
            </p>
            <Button size="sm" onClick={clear}>
              Clear filters
            </Button>
          </div>
        ) : (
          <ul
            aria-label={title}
            // One tab stop: the rows are reached with the arrow keys.
            tabIndex={0}
            onKeyDown={onListKeyDown}
            onBlur={(e) => {
              if (!e.currentTarget.contains(e.relatedTarget as Node | null))
                setHighlightId(null);
            }}
            className="flex flex-col gap-0.5 rounded-sm outline-none focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
          >
            {visible.map((item, index) => {
              const id = getId(item);
              const row = renderRow(item);
              const selected = id === selectedId;
              const highlighted = id === highlightId && !selected;
              const group = groupLabel?.(item);
              const startsGroup =
                group !== undefined &&
                (index === 0 || groupLabel?.(visible[index - 1]) !== group);
              return (
                <li key={id}>
                  {startsGroup ? (
                    <h2 className="px-3 pb-1 pt-4 text-label text-text-muted">
                      {group}
                    </h2>
                  ) : null}
                  <SdkButton
                    ref={(node) => {
                      if (node) rowRefs.current.set(id, node);
                      else rowRefs.current.delete(id);
                    }}
                    type="button"
                    tabIndex={-1}
                    onClick={() => {
                      setHighlightId(null);
                      onSelect(id);
                    }}
                    aria-current={selected ? 'true' : undefined}
                    title={row.title ?? row.name}
                    data-entity-id={id}
                    className={cx(
                      ENTITY_LIST_ROW_CLASS,
                      selected ? 'bg-selected' : 'hover:bg-overlay-2',
                      highlighted &&
                        'bg-overlay-2 outline-2 outline-accent -outline-offset-2',
                    )}
                  >
                    <span className="flex min-w-0 items-baseline justify-between gap-3">
                      <span className="flex min-w-0 items-center gap-2">
                        {row.leading != null ? (
                          <span className="shrink-0 text-text-muted">
                            {row.leading}
                          </span>
                        ) : null}
                        <span
                          className={cx(
                            'min-w-0 truncate text-body',
                            selected
                              ? 'font-medium text-text'
                              : row.muted
                                ? 'text-text-muted'
                                : 'text-text',
                          )}
                        >
                          {row.name}
                        </span>
                      </span>
                      {row.trailing != null ? (
                        <span className="shrink-0 text-body tabular-nums">
                          {row.trailing}
                        </span>
                      ) : null}
                    </span>
                    <span
                      className={cx(
                        'flex min-w-0 text-caption',
                        row.captionTrailingBelow
                          ? 'flex-col items-stretch gap-1'
                          : 'items-center justify-between gap-3',
                      )}
                    >
                      <span
                        className={cx(
                          'flex min-w-0 items-center gap-1.5 truncate text-text-faint',
                          row.captionTrailingBelow && 'shrink-0',
                        )}
                      >
                        {row.caption}
                      </span>
                      {row.captionTrailing != null ? (
                        <span className="shrink-0 tabular-nums">
                          {row.captionTrailing}
                        </span>
                      ) : null}
                    </span>
                    {row.srOnly != null ? (
                      <span className="sr-only">{row.srOnly}</span>
                    ) : null}
                  </SdkButton>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </aside>
  );
}
