import {
  type ReactNode,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { usePreviewVariant } from '../../lib/previewVariants';
import { cx } from './primitives';
import { Tabs, tabPanelProps } from './Tabs';

export interface DetailTabItem<T extends string = string> {
  id: T;
  label: string;
  count?: ReactNode;
  content: ReactNode;
}

interface DetailTabsProps<T extends string> {
  ariaLabel: string;
  items: readonly DetailTabItem<T>[];
  value: T;
  onChange: (id: T) => void;
}

/**
 * The parts of one object: every part in one scroll under a sticky row of jump
 * links, or, with the `detail` variant set to `tabs`, one part at a time.
 */
export function DetailTabs<T extends string>(props: DetailTabsProps<T>) {
  const variant = usePreviewVariant('detail');
  return variant === 'page' ? (
    <DetailIndex {...props} />
  ) : (
    <DetailTabBar {...props} />
  );
}

function DetailTabBar<T extends string>({
  ariaLabel,
  items,
  value,
  onChange,
}: DetailTabsProps<T>) {
  const idPrefix = useId();
  const current = items.find((item) => item.id === value) ?? items[0];
  if (!current) return null;
  return (
    <div className="min-w-0" data-detail-tabs="tabs">
      <Tabs
        ariaLabel={ariaLabel}
        idPrefix={idPrefix}
        value={current.id}
        onChange={onChange}
        items={items.map((item) => ({
          value: item.id,
          label: item.label,
          trailing: item.count,
        }))}
      />
      <div
        {...tabPanelProps(idPrefix, current.id)}
        className="flex min-w-0 flex-col gap-10 rounded-xs pt-6"
      >
        {current.content}
      </div>
    </div>
  );
}

// How long a chosen section is held in place while content above it loads.
const HOLD_MS = 8_000;

function DetailIndex<T extends string>({
  ariaLabel,
  items,
  value,
  onChange,
}: DetailTabsProps<T>) {
  const idPrefix = useId();
  const indexRef = useRef<HTMLElement>(null);
  const sections = useRef(new Map<T, HTMLElement>());
  // The section last asked for. Near the end of the page it may never reach
  // the top, so it stays current while the page is at its end.
  const requested = useRef<T | null>(null);
  const [active, setActive] = useState(value);
  // Set while late content may still push the chosen section away.
  const held = useRef<{ id: T; until: number } | null>(null);
  const bodyRef = useRef<HTMLDivElement>(null);

  const updateActive = useCallback(() => {
    const index = indexRef.current;
    if (!index || held.current) return;
    const line = index.getBoundingClientRect().bottom + 32;
    let reached: T | undefined;
    for (const [id, section] of sections.current) {
      if (
        reached === undefined ||
        section.getBoundingClientRect().top <= line
      ) {
        reached = id;
      }
    }
    const pane = index.closest('[data-detail-pane]');
    const scroller =
      pane && pane.scrollHeight > pane.clientHeight
        ? pane
        : document.documentElement;
    const atEnd =
      scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 2;
    if (!atEnd) requested.current = null;
    const next = requested.current ?? reached;
    if (next !== undefined) setActive(next);
  }, []);

  const goTo = useCallback((id: T, focus: boolean) => {
    const section = sections.current.get(id);
    if (!section) return;
    requested.current = id;
    held.current = { id, until: performance.now() + HOLD_MS };
    setActive(id);
    section.scrollIntoView({ block: 'start' });
    if (focus) section.focus({ preventScroll: true });
  }, []);

  // Follow `value` when a link inside the page or the URL changes it. The
  // first part needs no scroll on arrival: the page already starts there.
  const shown = useRef<T | undefined>(items[0]?.id);
  useLayoutEffect(() => {
    if (shown.current === value) return;
    shown.current = value;
    goTo(value, false);
  }, [value, goTo]);

  useEffect(() => {
    const body = bodyRef.current;
    if (!body || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      // Large text drops the sticky row, so a section may then start at the top.
      const index = indexRef.current;
      const covered =
        index && getComputedStyle(index).position === 'sticky'
          ? index.offsetHeight
          : 0;
      body.style.setProperty('--detail-index', `${covered}px`);
      if (!held.current) return;
      if (performance.now() > held.current.until) {
        held.current = null;
        return;
      }
      sections.current.get(held.current.id)?.scrollIntoView({ block: 'start' });
    });
    observer.observe(body);
    // The reader takes over with the first scroll, tap or key.
    const release = () => {
      held.current = null;
    };
    const inputs = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;
    for (const input of inputs) {
      window.addEventListener(input, release, { capture: true, passive: true });
    }
    return () => {
      observer.disconnect();
      for (const input of inputs) {
        window.removeEventListener(input, release, { capture: true });
      }
    };
  }, []);

  useEffect(() => {
    // Capture hears the pane's scroll as well as the page's.
    const options = { capture: true, passive: true } as const;
    window.addEventListener('scroll', updateActive, options);
    return () => window.removeEventListener('scroll', updateActive, options);
  }, [updateActive]);

  return (
    <div ref={bodyRef} className="min-w-0" data-detail-tabs="page">
      <nav
        ref={indexRef}
        aria-label={ariaLabel}
        className="top-0 z-10 flex @min-[20rem]:sticky flex-wrap items-center gap-x-6 gap-y-3 border-b border-subtle bg-bg py-3"
      >
        {items.map((item) => (
          <button
            key={item.id}
            type="button"
            aria-current={item.id === active ? 'location' : undefined}
            className={cx(
              'touch-target inline-flex min-h-6 items-center gap-1.5 rounded-xs text-body font-medium transition-colors',
              'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
              item.id === active
                ? 'text-text'
                : 'text-text-faint hover:text-text',
            )}
            onClick={() => {
              shown.current = item.id;
              goTo(item.id, true);
              if (item.id !== value) onChange(item.id);
            }}
          >
            <span>{item.label}</span>
            {item.count != null ? (
              <span className="text-caption text-text-faint tabular-nums">
                {item.count}
              </span>
            ) : null}
          </button>
        ))}
      </nav>
      {items.map((item, index) => (
        // Named for the focus a jump link moves here; not a landmark, because the
        // sections inside already are.
        // biome-ignore lint/a11y/useSemanticElements: a fieldset is for form controls.
        <div
          key={item.id}
          role="group"
          id={`${idPrefix}-${item.id}`}
          ref={(node) => {
            if (!node) return;
            sections.current.set(item.id, node);
            return () => {
              sections.current.delete(item.id);
            };
          }}
          aria-label={item.label}
          tabIndex={-1}
          className={cx(
            'flex min-w-0 scroll-mt-[calc(var(--detail-index,3rem)+0.75rem)] flex-col gap-10 pt-6 outline-none',
            index > 0 && 'mt-10 border-t border-subtle',
          )}
        >
          {item.content}
        </div>
      ))}
    </div>
  );
}
