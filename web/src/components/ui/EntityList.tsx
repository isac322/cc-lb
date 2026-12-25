// The one list pane behind Upstreams, Principals and Federation: search with the
// action beside it, filter and sort in one quiet row, then two-line rows in
// optional groups. The open row is filled, with an accent mark. The list is
// one Tab stop: arrows move between rows, Enter opens one and hands focus to
// the detail's title, and going back returns focus to the row.

import type { LinkProps } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Popover, PopoverContent, PopoverTrigger } from '@ui-sdk/react/popover';
import { Radio, RadioGroup } from '@ui-sdk/react/radio';
import { ArrowUpDown, Check, SlidersHorizontal, X } from 'lucide-react';
import {
  createContext,
  type FocusEvent,
  Fragment,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useContext,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { focusDetailTitle } from './DetailPane';
import { NoMatches } from './NoMatches';
import { SplitPaneContext } from './PageFrame';
import {
  buttonClassName,
  cx,
  Hint,
  PageHeader,
  Skeleton,
  SteadyLabel,
} from './primitives';
import { hasSelectedText, useLinkHref, wantsNewTab } from './rowLink';
import { SearchInput } from './SearchInput';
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
  const words = toolbar
    ? view.q.toLowerCase().split(/\s+/).filter(Boolean)
    : [];
  const filter = toolbar ? view.filter : config.defaultFilter;
  const keep = config.filters[filter] ?? config.filters[config.defaultFilter];
  const compare = config.sorts[view.sort];
  const visible = items.filter((item) => {
    if (!keep(item)) return false;
    if (words.length === 0) return true;
    const texts = config.searchText(item).map((text) => text?.toLowerCase());
    return words.every((word) => texts.some((text) => text?.includes(word)));
  });
  if (compare) visible.sort(compare);
  return {
    visible,
    narrowed: words.length > 0 || filter !== config.defaultFilter,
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
  /** On hover, what the row does not show itself, such as an address. */
  title?: string;
  /** Additional screen-reader-only state copy. */
  srOnly?: ReactNode;
  /** More about the row, on hover and keyboard focus. */
  hint?: string;
}

export interface EntityListToolbarProps<F extends string, S extends string> {
  view: EntityListView<F, S>;
  filterOptions: readonly { value: F; label: string }[];
  sortOptions: readonly { value: S; label: string }[];
  onViewChange: (next: Partial<EntityListView<F, S>>) => void;
  /** Resets search and filter; sort is a preference and stays. */
  onClear: () => void;
  /** A filter is set, with or without a search; needed with `toolbarSlot`. */
  filtered?: boolean;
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
  /** Shows it from the start, so that what it holds is never mounted twice. */
  toolbarWhileLoading?: boolean;
  getId: (item: T) => string;
  renderRow: (item: T) => EntityListRowContent;
  selectedId: string | undefined;
  /** A plain click or Enter on a row. */
  onSelect: (id: string) => void;
  /** The address of a row, which makes it a real link. */
  rowLink?: (item: T) => LinkProps;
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
        <Skeleton className="h-3.5 w-44 max-w-full" />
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
    <SearchInput
      aria-label={`Search ${noun}`}
      value={value}
      placeholder="Search"
      onValueChange={onChange}
      className="min-w-[min(100%,9rem)] flex-1"
      data-testid="entity-list-search"
    />
  );
}

type Choices<T extends string> = {
  value: T;
  options: readonly { id: T; label: string }[];
  onChange: (value: T) => void;
};

/** One choice of a filter or sort; arrows change it, like any radio group. */
function Options<T extends string>({
  title,
  value,
  options,
  onChange,
  onPick,
}: Choices<T> & {
  title: string;
  /** After a click or Enter, but not while arrowing through. */
  onPick?: () => void;
}) {
  return (
    <RadioGroup
      aria-label={title}
      value={value}
      onValueChange={(next) => {
        const option = options.find(({ id }) => id === next);
        if (option && option.id !== value) onChange(option.id);
      }}
      onKeyDown={(event) => {
        if (event.key === 'Enter') onPick?.();
      }}
      loop
    >
      {options.map(({ id, label }) => (
        <Radio
          key={id}
          value={id}
          onClick={(event: MouseEvent) => {
            if (event.detail > 0) onPick?.();
          }}
          className={cx(
            'press flex min-h-8 w-full cursor-pointer items-center justify-between rounded-sm px-2 py-1.5 text-left text-body transition-colors focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2 max-lg:min-h-11',
            value === id
              ? 'font-medium text-text'
              : 'text-text-muted hover:bg-hover-bg hover:text-text',
          )}
        >
          <span>{label}</span>
          {value === id ? (
            <Check className="size-4" aria-hidden="true" />
          ) : null}
        </Radio>
      ))}
    </RadioGroup>
  );
}

export function EntityFilter<T extends string>({
  title,
  ...choices
}: Choices<T> & { title: string }) {
  return (
    <div className="not-first:border-t not-first:border-row not-first:pt-2">
      <div
        aria-hidden="true"
        className="px-2 pb-1 text-overline text-text-faint"
      >
        {title}
      </div>
      <Options title={title} {...choices} />
    </div>
  );
}

/** "Showing 3 of 16", from the list to the toolbar that shares its line. */
const ListCount = createContext<ReactNode>(null);

export interface ActiveFilter {
  label: string;
  onRemove: () => void;
}

export function EntityToolbar<T extends string>({
  entity,
  query,
  onSearch,
  activeFilters,
  sort,
  action,
  wide = false,
  children,
}: {
  entity: 'principal' | 'upstream';
  query: string;
  onSearch: (query: string) => void;
  /** Each filter that is set; its chip removes that one. */
  activeFilters: readonly ActiveFilter[];
  sort: Choices<T> & { label: string };
  /** The primary action, beside the search. */
  action?: ReactNode;
  /** One wrapping row for a full-width page instead of the list's rows. */
  wide?: boolean;
  children: ReactNode;
}) {
  const upstream = entity === 'upstream';
  const count = useContext(ListCount);
  const [sortOpen, setSortOpen] = useState(false);
  const filterRef = useRef<HTMLButtonElement>(null);
  const chips = activeFilters.map(({ label, onRemove }) => (
    <span
      key={label}
      data-testid={`${entity}-active-filter-pill`}
      className="inline-flex min-h-6 max-w-full items-center gap-1 rounded-sm bg-raise pl-2 text-caption text-text"
    >
      <span className="min-w-0 wrap-anywhere">{label}</span>
      <SdkButton
        type="button"
        aria-label={`Clear filter: ${label}`}
        onClick={() => {
          // The chip goes away with its filter.
          filterRef.current?.focus();
          onRemove();
        }}
        className="press inline-flex size-6 shrink-0 items-center justify-center rounded-xs text-text-faint hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-0 max-lg:size-11"
      >
        <X className="size-3" aria-hidden="true" />
      </SdkButton>
    </span>
  ));
  return (
    <div
      className={cx('flex gap-2', wide ? 'flex-wrap items-center' : 'flex-col')}
      data-testid={`${entity}-sidebar-toolbar`}
    >
      <div
        className={cx(
          'flex flex-wrap items-center gap-2',
          // Shrinks before the action beside it wraps.
          wide && 'max-w-form min-w-[min(100%,14rem)] flex-1',
        )}
      >
        <EntitySearch noun={`${entity}s`} value={query} onChange={onSearch} />
        {action}
      </div>
      <div
        className={cx(
          'flex flex-wrap items-center justify-between gap-x-2',
          // Takes its own row where it does not fit beside the search.
          wide && 'max-w-full shrink-0 grow',
        )}
      >
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          <Popover>
            <PopoverTrigger
              ref={filterRef}
              type="button"
              data-testid={`${entity}-filter-trigger`}
              className={cx(
                buttonClassName(
                  activeFilters.length > 0 ? 'secondary' : 'ghost',
                  'sm',
                ),
                'px-2',
                // The words start on the column, not the empty button.
                activeFilters.length === 0 && !wide && '-ml-2',
              )}
            >
              <SlidersHorizontal className="size-3.5" aria-hidden="true" />
              <span>Filter</span>
            </PopoverTrigger>
            <PopoverContent
              align="start"
              sideOffset={6}
              aria-label={`Filter ${entity}s`}
              data-testid={`${entity}-filter-popover`}
              className="glass-strong z-50 max-h-(--available-height) w-64 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-md p-2.5 outline-none"
            >
              <div className="space-y-2.5">{children}</div>
            </PopoverContent>
          </Popover>
          {wide ? chips : null}
        </div>
        <Popover open={sortOpen} onOpenChange={setSortOpen}>
          <PopoverTrigger
            type="button"
            data-testid={`${entity}-sort-trigger`}
            className={cx(
              buttonClassName('ghost', 'sm'),
              '-mr-2 ml-auto shrink-0 px-2',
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
            aria-label={`Sort ${entity}s`}
            data-testid={`${entity}-sort-popover`}
            className={cx(
              'glass-strong z-50 max-w-[calc(100vw-2rem)] rounded-md p-1.5 outline-none',
              upstream ? 'w-48' : 'w-44',
            )}
          >
            <Options
              title={`Sort ${entity}s`}
              {...sort}
              onPick={() => setSortOpen(false)}
            />
          </PopoverContent>
        </Popover>
      </div>
      {wide ? null : (
        // The line is always there, so the first filter moves no row.
        <div className="flex min-h-6 flex-wrap items-center gap-x-2 gap-y-1">
          {count}
          {chips}
        </div>
      )}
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
  toolbarWhileLoading = false,
  getId,
  renderRow,
  selectedId,
  onSelect,
  rowLink,
  empty,
  unavailable,
  skeletonTestId,
  countSkeletonTestId,
  className,
}: EntityListProps<T, F, S>) {
  const panes = useContext(SplitPaneContext);
  const linkHref = useLinkHref();
  const rowRefs = useRef(new Map<string, HTMLElement>());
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

  // A focused row that leaves the list hands focus to the one in its place.
  const held = useRef<{ id: string; index: number } | null>(null);
  useLayoutEffect(() => {
    const before = held.current;
    if (before && !ids.includes(before.id)) {
      const active = document.activeElement;
      if (!active || active === document.body) {
        const next = ids[Math.min(before.index, ids.length - 1)];
        if (next) rowRefs.current.get(next)?.focus();
      }
    }
    const index = focusId === null ? -1 : ids.indexOf(focusId);
    held.current =
      focusId !== null && index >= 0 ? { id: focusId, index } : null;
  }, [ids, focusId]);

  // A row opened from elsewhere (a link, Back, a new object) comes into view,
  // and stays there while figures that arrive later make the rows above it
  // taller, until the reader scrolls. One that was clicked is in view already.
  const openedHere = useRef<string | null>(null);
  const listRef = useRef<HTMLElement>(null);
  const present = selectedId !== undefined && ids.includes(selectedId);
  useLayoutEffect(() => {
    if (!present || openedHere.current === selectedId) return;
    openedHere.current = null;
    const show = () =>
      rowRefs.current.get(selectedId)?.scrollIntoView?.({ block: 'nearest' });
    show();
    const list = listRef.current;
    const rows = list?.querySelector('[data-entity-rows]');
    if (!list || !rows || typeof ResizeObserver === 'undefined') return;
    const sizes = new ResizeObserver(show);
    sizes.observe(rows);
    const reader = new AbortController();
    const stop = () => {
      sizes.disconnect();
      reader.abort();
    };
    for (const type of ['wheel', 'touchmove', 'pointerdown', 'keydown']) {
      list.addEventListener(type, stop, {
        passive: true,
        signal: reader.signal,
      });
    }
    return stop;
  }, [present, selectedId]);

  const openRow = (id: string) => {
    openedHere.current = id;
    focusDetailTitle(id);
    onSelect(id);
  };

  // From the search, Down steps into the rows and Enter opens the first one.
  const onSearchKeyDown = (event: KeyboardEvent) => {
    const { target, key } = event;
    if (
      !(target instanceof HTMLInputElement) ||
      target.type !== 'search' ||
      event.nativeEvent.isComposing
    ) {
      return;
    }
    const first = ids[0];
    if (first === undefined || loading) return;
    if (key === 'ArrowDown') {
      event.preventDefault();
      rowRefs.current.get(first)?.focus();
    } else if (key === 'Enter' && target.value.trim() !== '') {
      event.preventDefault();
      openRow(first);
    }
  };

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

  const showToolbar = result.toolbar && (!loading || toolbarWhileLoading);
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
    const props = {
      ref: (node: HTMLElement | null) => {
        if (node) rowRefs.current.set(id, node);
        else rowRefs.current.delete(id);
      },
      tabIndex: id === stopId ? 0 : -1,
      onFocus: () => setFocusId(id),
      onBlur: (event: FocusEvent<HTMLElement>) => {
        const next = event.relatedTarget;
        const list = event.currentTarget.closest('[data-entity-rows]');
        if (!(next instanceof Node) || !list?.contains(next)) {
          setFocusId(null);
        }
      },
      onKeyDown: (event: KeyboardEvent) => onRowKeyDown(event, id),
      'aria-current': selected ? ('true' as const) : undefined,
      title: row.hint || row.title === row.name ? undefined : row.title,
      'data-entity-id': id,
      className: cx(
        ENTITY_LIST_ROW_CLASS,
        'scroll-my-8 hover:bg-hover-bg focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2',
      ),
    };
    const content = (
      <>
        {row.leading != null ? (
          <span className="flex h-5 shrink-0 items-center text-text-muted">
            {row.leading}
          </span>
        ) : null}
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex min-w-0 items-baseline justify-between gap-3">
            <SteadyLabel
              text={row.name}
              className={cx(
                'min-w-0 text-body wrap-anywhere',
                selected ? 'font-semibold' : 'font-medium',
                row.muted && !selected ? 'text-text-faint' : 'text-text',
              )}
            />
            {row.trailing != null ? (
              <span className="shrink-0 text-body font-medium text-text tabular-nums">
                {row.trailing}
              </span>
            ) : null}
          </span>
          {row.caption != null ? (
            <span className="block min-w-0 text-body-sm text-text-faint wrap-anywhere">
              {row.caption}
            </span>
          ) : null}
        </span>
        {row.srOnly != null ? (
          <span className="sr-only">{row.srOnly}</span>
        ) : null}
      </>
    );
    const button = rowLink ? (
      <a
        {...props}
        href={linkHref(rowLink(item))}
        // A drag selects the text instead of moving the link.
        draggable={false}
        className={cx(props.className, 'select-text')}
        onClick={(event) => {
          if (wantsNewTab(event)) return;
          event.preventDefault();
          // Enter opens the row whatever is selected in it.
          if (event.detail === 0 || !hasSelectedText(event.currentTarget)) {
            openRow(id);
          }
        }}
      >
        {content}
      </a>
    ) : (
      <SdkButton {...props} type="button" onClick={() => openRow(id)}>
        {content}
      </SdkButton>
    );
    return (
      <li key={id}>
        {row.hint ? (
          <Hint label={row.hint} side="right">
            {button}
          </Hint>
        ) : (
          button
        )}
      </li>
    );
  };

  const countText = (
    <span
      role="status"
      data-testid="entity-list-result-line"
      className="text-caption text-text-muted tabular-nums"
    >
      {narrowed
        ? `Showing ${visible.length} of ${totalCount}`
        : `${totalCount} ${totalCount === 1 ? noun.replace(/s$/, '') : noun}`}
    </span>
  );

  return (
    <aside
      ref={listRef}
      aria-label={`${title} list`}
      onKeyDown={onSearchKeyDown}
      className={cx(
        'flex min-h-0 flex-col overflow-y-auto',
        paneClass,
        className,
      )}
    >
      <div className="flex shrink-0 flex-col gap-2 px-4 pt-4 pb-2 md:px-6">
        <PageHeader
          title={title}
          description={
            countLine === undefined ? undefined : (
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
            )
          }
          actions={actionInToolbar && showToolbar ? undefined : action}
        />
        {showToolbar ? (
          toolbarSlot !== undefined ? (
            <ListCount.Provider value={countText}>
              {toolbarSlot}
            </ListCount.Provider>
          ) : (
            <Toolbar
              noun={noun}
              toolbar={toolbar}
              action={actionInToolbar ? action : undefined}
            />
          )
        ) : null}
      </div>
      {showToolbar && narrowed && toolbarSlot === undefined ? (
        <div className="shrink-0 px-4 py-1 md:px-6">{countText}</div>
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
          <div className="px-3" data-testid="entity-list-no-match">
            <NoMatches
              noun={noun}
              query={query}
              filtered={toolbar.filtered}
              onClear={clear}
            />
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
