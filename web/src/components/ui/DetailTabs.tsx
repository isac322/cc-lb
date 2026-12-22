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
import { TAB_CLASS, Tabs, tabPanelProps } from './Tabs';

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
 * The parts of one object. By default a tab bar over the chosen part; with the
 * `detail` variant set to `page`, every part in one scroll under a sticky
 * index of the same places.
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

  const updateActive = useCallback(() => {
    const index = indexRef.current;
    if (!index) return;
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
    // Capture hears the pane's scroll as well as the page's.
    const options = { capture: true, passive: true } as const;
    window.addEventListener('scroll', updateActive, options);
    return () => window.removeEventListener('scroll', updateActive, options);
  }, [updateActive]);

  return (
    <div className="min-w-0" data-detail-tabs="page">
      <nav
        ref={indexRef}
        aria-label={ariaLabel}
        className="sticky top-0 z-10 flex flex-wrap items-center gap-1 border-b border-subtle bg-bg py-2.5"
      >
        {items.map((item) => (
          <button
            key={item.id}
            type="button"
            aria-current={item.id === active ? 'location' : undefined}
            className={TAB_CLASS}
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
        <section
          key={item.id}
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
            'flex min-w-0 scroll-mt-16 flex-col gap-10 pt-6 outline-none',
            index > 0 && 'mt-10 border-t border-subtle',
          )}
        >
          {item.content}
        </section>
      ))}
    </div>
  );
}
