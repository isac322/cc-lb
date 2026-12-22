import { createListbox, definePrimitive } from '@ui-sdk/core';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { createParts, usePart, usePrimitive } from '@ui-sdk/react/primitive';
import { Search, X } from 'lucide-react';
import {
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { cx, INPUT_SM_CLASS } from '../ui/primitives';
import type { SettingSearchResult } from './settingRows';

const configSearchList = definePrimitive({
  name: 'config-search-list',
  options: { onActivate: 'callback' },
  state: (_options: { onActivate: (key: string) => void }) => ({
    highlighted: null as string | null,
  }),
  api: (context) => {
    const listbox = createListbox(context, {
      key: 'highlighted',
      focus: 'virtual',
    });
    return {
      listbox,
      activate: (key: string) => context.options().onActivate(key),
      move(step: 1 | -1) {
        const previous = context.store.get().highlighted;
        listbox.move(step);
        const state = context.store.get();
        if (state.highlighted === previous) return;
        const id = listbox.activeId(state);
        // Native nearest scrolling also reveals the option through outer
        // scroll containers, without moving focus or scrolling on hover.
        if (id) {
          document.getElementById(id)?.scrollIntoView?.({ block: 'nearest' });
        }
      },
    };
  },
  slots: (slot) => ({
    root: slot({}),
    list: slot({
      role: 'listbox',
      keys: { none: 'Keyboard navigation stays on the search input.' },
    }),
    option: slot<{ value: string; label: string }>({
      role: 'option',
      focus: 'active-descendant',
      props: { value: 'string', label: 'string' },
      attrs: (state, part) => ({
        ...part.api.listbox.attrs(state, part),
        type: 'button',
        tabindex: '-1',
        'aria-selected': String(state.highlighted === part.key),
      }),
      // Preserve input focus until the result click can navigate.
      on: { mousedown: (event) => event.preventDefault() },
      press: ({ api, key }) => api.activate(key),
      bind: (element, part) => part.api.listbox.bind(element, part),
    }),
  }),
});

const { List: ConfigSearchResults, Option: ConfigSearchOption } = createParts(
  configSearchList,
  { list: 'div', option: 'button' },
);

/**
 * Finds any setting by name, key or section. The results float over the page;
 * Escape, a press outside and leaving the field close them and keep the query.
 */
export function SettingsSearch({
  initialText,
  search,
  onActivate,
}: {
  initialText: string;
  search: (query: string) => SettingSearchResult[];
  onActivate: (result: SettingSearchResult, query: string) => void;
}) {
  const [searchText, onSearchTextChange] = useState(initialText);
  const [open, onOpenChange] = useState(false);
  const wrapperRef = useRef<HTMLDivElement>(null);
  const results = useMemo(() => search(searchText), [search, searchText]);
  useEffect(() => {
    onSearchTextChange(initialText);
  }, [initialText]);
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (
        event.target instanceof Node &&
        !wrapperRef.current?.contains(event.target)
      )
        onOpenChange(false);
    };
    document.addEventListener('pointerdown', onPointerDown);
    return () => document.removeEventListener('pointerdown', onPointerDown);
  }, [open]);
  const hasQuery = Boolean(searchText.trim());
  const showOverlay = open && hasQuery;
  const resultsId = useId();
  const inputRef = useRef<HTMLInputElement | null>(null);
  // Programmatic focus returns (Escape, clear) must not reopen the overlay:
  // the next focus event after one is suppressed exactly once.
  const suppressNextFocusOpenRef = useRef(false);
  const returnFocusToInput = () => {
    const input = inputRef.current;
    if (!input) return;
    // Suppress only when focus actually moves — a no-op focus() emits no
    // focus event, so an unconsumed flag would swallow a later genuine focus.
    if (document.activeElement !== input)
      suppressNextFocusOpenRef.current = true;
    input.focus();
  };
  const searchList = usePrimitive(configSearchList, {
    onActivate: (key) => {
      const result = results.find((candidate) => candidate.key === key);
      if (!result) return;
      onOpenChange(false);
      onActivate(result, searchText.trim());
    },
  });
  const { api, instance } = searchList;
  const { listbox } = api;
  const listState = useSyncExternalStore(
    instance.subscribe,
    instance.get,
    instance.get,
  );
  const reopenStepRef = useRef<1 | -1 | null>(null);
  const activeKey =
    showOverlay &&
    results.some((result) => result.key === listState.highlighted)
      ? listState.highlighted
      : null;
  const activeOptionId =
    activeKey === null ? undefined : listbox.activeId(listState);
  const prevResultsRef = useRef(results);
  useLayoutEffect(() => {
    const resultsChanged = prevResultsRef.current !== results;
    prevResultsRef.current = results;
    if (!showOverlay || resultsChanged) listbox.highlight(null);
    // The ranked inline options bind only once the overlay mounts.
    const reopenStep = reopenStepRef.current;
    reopenStepRef.current = null;
    if (showOverlay && reopenStep !== null) api.move(reopenStep);
  }, [api, listbox, showOverlay, results]);
  const moveActive = (delta: 1 | -1) => {
    if (!hasQuery) return;
    if (!open) {
      reopenStepRef.current = delta;
      onOpenChange(true);
      return;
    }
    api.move(delta);
  };
  const field = (
    <div
      ref={wrapperRef}
      className="relative w-full"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          onOpenChange(false);
          returnFocusToInput();
        }
      }}
      onBlurCapture={(event) => {
        // relatedTarget null means focus went nowhere — only pointer-induced
        // blurs produce it (Tab-out always has a real target, and outside
        // clicks already close via the document pointerdown listener). Keep
        // the overlay mounted so a pending option click can still land.
        if (event.relatedTarget === null) return;
        const next = event.relatedTarget;
        if (!(next instanceof Node && event.currentTarget.contains(next))) {
          onOpenChange(false);
        }
      }}
    >
      <Search
        aria-hidden="true"
        className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-text-faint"
        strokeWidth={1.75}
      />
      <Input
        ref={inputRef}
        type="search"
        role="combobox"
        aria-autocomplete="list"
        aria-haspopup="listbox"
        aria-expanded={showOverlay}
        aria-controls={showOverlay ? resultsId : undefined}
        aria-activedescendant={activeOptionId}
        aria-label="Search settings"
        data-testid="config-search"
        className={cx(
          INPUT_SM_CLASS,
          'pl-8 [&::-webkit-search-cancel-button]:appearance-none',
          hasQuery ? 'pr-9 max-lg:pr-11' : 'pr-2',
        )}
        placeholder="Search settings"
        value={searchText}
        onChange={(event) => {
          onSearchTextChange(event.target.value);
          onOpenChange(Boolean(event.target.value.trim()));
        }}
        onFocus={() => {
          if (suppressNextFocusOpenRef.current) {
            suppressNextFocusOpenRef.current = false;
            return;
          }
          if (hasQuery) onOpenChange(true);
        }}
        onKeyDown={(event) => {
          switch (event.key) {
            case 'ArrowDown':
              event.preventDefault();
              moveActive(1);
              break;
            case 'ArrowUp':
              event.preventDefault();
              moveActive(-1);
              break;
            case 'Enter':
              if (activeKey !== null) {
                event.preventDefault();
                api.activate(activeKey);
              }
              break;
          }
        }}
      />
      {hasQuery ? (
        <SdkButton
          type="button"
          aria-label="Clear search"
          className="absolute right-0.5 top-1/2 flex h-8 w-8 -translate-y-1/2 items-center justify-center rounded-sm text-text-muted transition-colors hover:bg-overlay-5 hover:text-text focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent max-lg:size-11 max-lg:right-0"
          onClick={() => {
            onSearchTextChange('');
            onOpenChange(false);
            requestAnimationFrame(returnFocusToInput);
          }}
        >
          <X aria-hidden="true" className="size-4" strokeWidth={1.75} />
        </SdkButton>
      ) : null}
      {showOverlay ? (
        <div
          role="status"
          className="sr-only"
          data-testid="config-search-status"
        >
          {results.length
            ? `${results.length} ${results.length === 1 ? 'setting matches' : 'settings match'} this search.`
            : 'No settings match this search.'}
        </div>
      ) : null}
      {showOverlay ? (
        <ConfigSearchResults
          id={resultsId}
          aria-label="Search results"
          data-testid="config-search-results"
          className="glass-strong absolute left-0 top-full z-30 mt-1 max-h-80 w-full overflow-y-auto rounded-md p-1 @2xl:w-88"
        >
          {results.length ? (
            results.map((result) => (
              <ConfigSearchOption
                key={result.key}
                value={result.key}
                label={result.label}
                className={cx(
                  'flex min-h-[44px] w-full min-w-0 items-center justify-between gap-3 rounded-sm px-2.5 py-1.5 text-left transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent',
                  result.key === activeKey && 'bg-raise-2 hover:bg-raise-2',
                )}
                onMouseMove={(event) => {
                  if (result.key !== activeKey)
                    listbox.highlight(result.key, {
                      event: event.nativeEvent,
                    });
                }}
              >
                <span className="min-w-0 [overflow-wrap:anywhere]">
                  <span className="block text-body text-text">
                    {result.label}
                  </span>
                  <span className="block text-caption text-text-faint">
                    {result.breadcrumb}
                  </span>
                  {result.path ? (
                    <span className="block font-mono text-[0.75rem] leading-4 text-text-faint">
                      {result.path}
                    </span>
                  ) : null}
                </span>
              </ConfigSearchOption>
            ))
          ) : (
            <div
              role="option"
              aria-selected={false}
              aria-disabled="true"
              className="px-3 py-2 text-body-sm text-text-muted"
              onMouseDown={(event) => event.preventDefault()}
            >
              No settings match this search.
            </div>
          )}
        </ConfigSearchResults>
      ) : null}
    </div>
  );
  return usePart(searchList, 'root', {}, { render: field });
}
