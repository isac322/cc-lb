import {
  type ChangeDetails,
  createChange,
  createRovingFocus,
  definePrimitive,
} from '@ui-sdk/core';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { createParts } from '@ui-sdk/react/primitive';
import {
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from 'react';
import { cx } from './primitives';

/**
 * Canonical styling for a cross-route trailing link in a page-level `Tabs` bar.
 * Matches the tab row height exactly (`h-10 md:h-9`, i.e. 40px / 36px) without
 * colliding with `SECTION_LINK_CLASS`'s `max-md:min-h-11`.
 */
export const TAB_TRAILING_LINK_CLASS =
  'inline-flex h-10 md:h-9 items-center gap-1 whitespace-nowrap rounded-sm text-body-sm font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

export interface TabItem<T extends string> {
  value: T;
  label: ReactNode;
  /** Trailing adornment after the label: a count or status dots. */
  trailing?: ReactNode;
  /** Extra accessible text (e.g. "2 modified"), read after the label. */
  srDescription?: string;
  disabled?: boolean;
}

type TabActivation = 'automatic' | 'manual';
type TabChangeReason = 'item-press' | 'list-navigation';

interface TabListOptions {
  value: string;
  initialStop?: string;
  activation: TabActivation;
  onValueChange: (
    value: string,
    details: ChangeDetails<TabChangeReason>,
  ) => void;
}

interface TabPartProps {
  value: string;
  disabled?: boolean;
  idPrefix?: string;
}

// Panels live in their routes, and native disabled tabs must stay out of the
// arrow path. Compose SDK focus and press behavior without owning the panels.
const tabList = definePrimitive({
  name: 'document-tabs',
  options: {
    value: 'string',
    initialStop: 'string',
    activation: 'string',
    onValueChange: 'callback',
  },
  controlled: ['value'],
  state: (options: TabListOptions) => ({
    value: options.value,
    initialStop: options.initialStop,
    stop: null as string | null,
  }),
  sync: (options) => ({
    value: options.value,
    initialStop: options.initialStop,
  }),
  api: (context) => {
    const change = createChange(context);
    const roving = createRovingFocus(context, {
      slot: 'tab',
      key: 'stop',
      orientation: () => 'horizontal',
      loop: () => true,
      remember: false,
      disabled: (tab) => Boolean(tab.props.disabled),
      focusable: (tab) => !tab.props.disabled,
      preferred: (tab) => tab.key === context.store.get().value,
      claims: (state, tab) => tab.key === state.initialStop,
    });

    return {
      roving,
      select(value: string, event?: Event) {
        change('value', value, { reason: 'item-press', event });
      },
      keydown(event: KeyboardEvent) {
        if (!(event.target instanceof HTMLElement)) return;
        const moved = roving.keydown(event, event.target);
        if (
          moved &&
          moved.key !== moved.from &&
          context.options().activation === 'automatic'
        ) {
          change('value', moved.key, { reason: 'list-navigation', event });
        }
      },
    };
  },
  slots: (slot) => ({
    list: slot({
      role: 'tablist',
      keys: ['ArrowLeft', 'ArrowRight', 'Home', 'End'],
      attrs: () => ({ 'aria-orientation': 'horizontal' }),
      on: { keydown: (event, { api }) => api.keydown(event) },
    }),
    tab: slot<TabPartProps>({
      role: 'tab',
      focus: 'roving',
      props: { value: 'string', disabled: 'boolean', idPrefix: 'string' },
      attrs: (state, part) => ({
        id: part.props.idPrefix
          ? `${part.props.idPrefix}-tab-${part.key}`
          : undefined,
        type: 'button',
        disabled: part.props.disabled ? '' : undefined,
        tabindex: part.api.roving.tabIndex(state, part),
        'aria-selected': String(state.value === part.key),
        'aria-controls': part.props.idPrefix
          ? `${part.props.idPrefix}-panel-${part.key}`
          : undefined,
      }),
      press({ api, key, props }, event) {
        if (!props.disabled) api.select(key, event);
      },
      bind: (el, part) => part.api.roving.bind(el, part),
    }),
  }),
});

const {
  Root: TabRoot,
  List: TabList,
  Tab,
} = createParts(tabList, {
  list: 'div',
  tab: 'button',
});

/**
 * Underline tabs: 14/500 labels, 36px row (40px on phones, for touch), a
 * square 2px accent rule under the active item, one horizontally scrolling
 * line with an edge fade — never a grid of bordered cells and never wrapping.
 *
 * - `mode="tabs"` (default): an ARIA tablist with roving focus (arrows,
 *   Home/End). With `idPrefix`, tab `i` is `${idPrefix}-tab-${value}` and
 *   controls `${idPrefix}-panel-${value}` — see `tabPanelProps`.
 * - `mode="nav"`: navigation between views; items are plain buttons with
 *   `aria-current="page"` inside a labelled `<nav>`.
 */
export function Tabs<T extends string>({
  items,
  value,
  onChange,
  ariaLabel,
  mode = 'tabs',
  activation = 'automatic',
  idPrefix,
  trailing,
  className,
  'data-testid': testId,
}: {
  items: readonly TabItem<T>[];
  value: T;
  onChange: (value: T) => void;
  ariaLabel: string;
  mode?: 'tabs' | 'nav';
  /** Whether arrow-key focus also selects the tab (tabs mode only). */
  activation?: TabActivation;
  idPrefix?: string;
  /** Optional bar-level trailing control (kept outside tablist/nav, sharing the bottom rule). */
  trailing?: ReactNode;
  className?: string;
  'data-testid'?: string;
}) {
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const activeRef = useRef<HTMLButtonElement | null>(null);
  const [fade, setFade] = useState({ start: false, end: false });

  const updateFade = useCallback(() => {
    const el = scrollerRef.current;
    if (!el) return;
    const start = el.scrollLeft > 1;
    const end = el.scrollLeft + el.clientWidth < el.scrollWidth - 1;
    setFade((prev) =>
      prev.start === start && prev.end === end ? prev : { start, end },
    );
  }, []);

  // Category items can arrive after the first render; their count is the
  // content-size trigger that re-measures the edge fade.
  // biome-ignore lint/correctness/useExhaustiveDependencies: items.length is the intentional async content re-measure trigger.
  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    updateFade();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(updateFade);
    observer.observe(el);
    return () => observer.disconnect();
  }, [items.length, updateFade]);

  const activeIndex = items.findIndex((item) => item.value === value);

  const reveal = useCallback(
    (node: HTMLButtonElement) => {
      const el = scrollerRef.current;
      if (!el) return;
      const left = node.offsetLeft;
      const right = left + node.offsetWidth;
      if (left < el.scrollLeft) {
        el.scrollLeft = Math.max(0, left - 24);
      } else if (right > el.scrollLeft + el.clientWidth) {
        el.scrollLeft = right - el.clientWidth + 24;
      }
      updateFade();
    },
    [updateFade],
  );

  // Deep links and item reordering may move the selection without moving focus.
  // biome-ignore lint/correctness/useExhaustiveDependencies: value and activeIndex track the selected item's identity and position.
  useEffect(() => {
    if (activeRef.current) reveal(activeRef.current);
  }, [value, activeIndex, reveal]);

  const isTabs = mode === 'tabs';

  const mask =
    fade.start || fade.end
      ? `linear-gradient(to right, ${fade.start ? 'transparent 0, black 24px' : 'black 0'}, ${fade.end ? 'black calc(100% - 24px), transparent 100%' : 'black 100%'})`
      : undefined;

  const listProps = {
    ref: scrollerRef,
    onScroll: updateFade,
    className:
      'relative flex h-10 md:h-9 items-stretch gap-4 overflow-x-auto overflow-y-hidden [scrollbar-width:none] [&::-webkit-scrollbar]:hidden',
    style: mask ? { maskImage: mask, WebkitMaskImage: mask } : undefined,
  };
  const buttons = items.map((item, index) => {
    const active = index === activeIndex;
    const buttonProps = {
      ref: active ? activeRef : undefined,
      disabled: item.disabled,
      'data-value': item.value,
      className: cx(
        'group/tab relative inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap text-sm font-medium transition-colors',
        'focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent',
        'disabled:control-disabled',
        "after:absolute after:inset-x-0 after:bottom-0 after:h-0.5 after:content-['']",
        active
          ? 'text-text after:bg-accent'
          : 'text-text-muted hover:text-text after:bg-transparent',
      ),
      children: (
        <>
          <span>{item.label}</span>
          {item.srDescription ? (
            <span className="sr-only">{`, ${item.srDescription}`}</span>
          ) : null}
          {item.trailing != null ? (
            <span className="inline-flex items-center gap-1 text-caption text-text-faint tabular-nums group-disabled/tab:text-text-disabled">
              {item.trailing}
            </span>
          ) : null}
        </>
      ),
    };

    return isTabs ? (
      <Tab
        key={item.value}
        {...buttonProps}
        value={item.value}
        idPrefix={idPrefix}
        onFocus={
          activation === 'manual'
            ? (event) => reveal(event.currentTarget)
            : undefined
        }
      />
    ) : (
      <SdkButton
        key={item.value}
        {...buttonProps}
        aria-current={active ? 'page' : undefined}
        onClick={() => {
          if (!active) onChange(item.value);
        }}
      />
    );
  });

  const list = isTabs ? (
    <TabRoot
      value={value}
      initialStop={
        activeIndex >= 0 && !items[activeIndex]?.disabled
          ? value
          : items.find((item) => !item.disabled)?.value
      }
      activation={activation}
      onValueChange={(next) => {
        const item = items.find((item) => item.value === next);
        if (item) onChange(item.value);
      }}
    >
      <TabList {...listProps} aria-label={ariaLabel}>
        {buttons}
      </TabList>
    </TabRoot>
  ) : (
    <div {...listProps}>{buttons}</div>
  );

  if (trailing != null) {
    return (
      <div
        className={cx(
          'flex flex-nowrap items-center justify-between gap-x-4 border-b border-subtle',
          className,
        )}
        data-testid={testId}
      >
        <div className="min-w-0 flex-1">
          {isTabs ? list : <nav aria-label={ariaLabel}>{list}</nav>}
        </div>
        <div className="shrink-0">{trailing}</div>
      </div>
    );
  }

  return isTabs ? (
    <div
      className={cx('border-b border-subtle', className)}
      data-testid={testId}
    >
      {list}
    </div>
  ) : (
    <nav
      aria-label={ariaLabel}
      className={cx('border-b border-subtle', className)}
      data-testid={testId}
    >
      {list}
    </nav>
  );
}

/** Props for the panel a `Tabs` item controls (tabs mode with `idPrefix`). */
export function tabPanelProps(idPrefix: string, value: string) {
  return {
    id: `${idPrefix}-panel-${value}`,
    role: 'tabpanel' as const,
    'aria-labelledby': `${idPrefix}-tab-${value}`,
    tabIndex: 0,
  };
}
