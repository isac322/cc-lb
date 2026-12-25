import {
  type ChangeDetails,
  createChange,
  createRovingFocus,
  definePrimitive,
} from '@ui-sdk/core';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { createParts } from '@ui-sdk/react/primitive';
import { type ReactNode, useLayoutEffect, useRef } from 'react';
import { cx } from './primitives';

/** A cross-route trailing link in a page-level `Tabs` bar, as tall as a tab. */
export const TAB_TRAILING_LINK_CLASS =
  'inline-flex h-11 lg:h-8 items-center gap-1 whitespace-nowrap rounded-sm text-body font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';
/** One tab, or one entry of a section index: a place in a row of places. */
export const TAB_CLASS =
  'gate-quiet gate-across group/tab inline-flex min-h-11 max-w-full shrink-0 items-center gap-2 rounded-xs px-3.5 py-1 text-left text-body font-medium text-text-muted transition-colors hover:bg-hover-bg hover:text-text focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 disabled:control-disabled lg:min-h-8';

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
type TabChangeReason = 'imperative' | 'item-press' | 'list-navigation';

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
}

// SDK Tabs roves through aria-disabled tabs and links only registered panels.
// Here disabled buttons are skipped and routes own their panel IDs.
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

    function select(value: string, reason: TabChangeReason, event?: Event) {
      const tab = context.props<TabPartProps>('tab', value);
      return (
        tab != null &&
        !tab.disabled &&
        change('value', value, { reason, event })
      );
    }

    return {
      roving,
      select,
      setValue: (value: string) => select(value, 'imperative'),
      keydown(event: KeyboardEvent) {
        if (!(event.target instanceof HTMLElement)) return;
        const moved = roving.keydown(event, event.target);
        if (
          moved &&
          moved.key !== moved.from &&
          context.options().activation === 'automatic'
        ) {
          select(moved.key, 'list-navigation', event);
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
      props: { value: 'string', disabled: 'boolean' },
      attrs: (state, part) => ({
        type: 'button',
        disabled: part.props.disabled ? '' : undefined,
        tabindex: part.api.roving.tabIndex(state, part),
        'aria-selected': String(state.value === part.key),
      }),
      press({ api, key }, event) {
        api.select(key, 'item-press', event);
      },
      bind: (el, part) => part.api.roving.bind(el, part),
    }),
  }),
  agent: { actions: ['setValue'] },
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
 * Tabs are places: the active one is filled over an accent line. They wrap
 * onto further lines when space runs out, never fading off the edge.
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
  rule = true,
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
  /** Optional bar-level trailing control, kept outside the tablist or nav. */
  trailing?: ReactNode;
  /** The hairline under the bar. Off for page-level scope tabs. */
  rule?: boolean;
  className?: string;
  'data-testid'?: string;
}) {
  // Back changes the tab from outside. Focus inside the old panel would be lost
  // with it, so it goes to the tab that is open now.
  const shown = useRef(value);
  const inPanel = useRef(false);
  if (idPrefix && value !== shown.current && typeof document !== 'undefined') {
    inPanel.current =
      document
        .getElementById(`${idPrefix}-panel-${shown.current}`)
        ?.contains(document.activeElement) ?? false;
  }
  useLayoutEffect(() => {
    if (value === shown.current) return;
    shown.current = value;
    const active = document.activeElement;
    if (inPanel.current && (!active || active === document.body)) {
      document
        .getElementById(`${idPrefix}-tab-${value}`)
        ?.focus({ preventScroll: true });
    }
    inPanel.current = false;
  }, [value, idPrefix]);
  const activeIndex = items.findIndex((item) => item.value === value);
  const isTabs = mode === 'tabs';
  const listClassName = 'flex flex-wrap items-center gap-1';
  const buttons = items.map((item, index) => {
    const active = index === activeIndex;
    const buttonProps = {
      disabled: item.disabled,
      'data-value': item.value,
      className: TAB_CLASS,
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
        id={idPrefix ? `${idPrefix}-tab-${item.value}` : undefined}
        aria-controls={idPrefix ? `${idPrefix}-panel-${item.value}` : undefined}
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
      <TabList className={listClassName} aria-label={ariaLabel}>
        {buttons}
      </TabList>
    </TabRoot>
  ) : (
    <div className={listClassName}>{buttons}</div>
  );

  const hasTrailing = trailing != null;
  const Bar = !isTabs && !hasTrailing ? 'nav' : 'div';

  return (
    <Bar
      aria-label={Bar === 'nav' ? ariaLabel : undefined}
      className={cx(
        hasTrailing &&
          'flex flex-wrap items-center justify-between gap-x-4 gap-y-3 lg:gap-y-2',
        rule && 'border-b border-subtle pb-2.5',
        className,
      )}
      data-testid={testId}
    >
      {hasTrailing ? (
        <>
          <div className="min-w-0">
            {isTabs ? list : <nav aria-label={ariaLabel}>{list}</nav>}
          </div>
          <div className="max-w-full shrink-0">{trailing}</div>
        </>
      ) : (
        list
      )}
    </Bar>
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
