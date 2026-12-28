import { type LinkProps, useRouter } from '@tanstack/react-router';
import {
  createContext,
  type HTMLAttributes,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type TdHTMLAttributes,
  type ThHTMLAttributes,
  useContext,
  useLayoutEffect,
  useRef,
} from 'react';
import { cx } from './primitives';
import {
  hasSelectedText,
  isMouseClick,
  useLinkHref,
  wantsNewTab,
} from './rowLink';
import { useOverflows } from './useOverflows';

// ─── Keyboard: one Tab stop per table ────────────────────────────────────────
const CONTROL_SELECTOR =
  'a[href], button, summary, input[type="checkbox"], [tabindex]';
// These keep their own Tab stop or own arrow keys. A help icon in the header
// must not hold the stop the rows need.
const EXCLUDED_SELECTOR =
  'input:not([type="checkbox"]), select, textarea, [contenteditable="true"], [role="radio"], [role="tab"], thead [data-slot="help-hint"]';

interface TableStops {
  row: HTMLTableRowElement;
  /** The row itself when it opens something, then its controls in order. */
  stops: HTMLElement[];
}

function isShown(element: HTMLElement): boolean {
  return element.checkVisibility?.({ visibilityProperty: true }) ?? true;
}

/**
 * Makes a table one Tab stop. Up/Down move between rows, Left/Right through
 * the controls of a row, Home/End to the first and last row. The header row
 * takes part when it holds sort buttons. A table without rows or controls to
 * reach gets no stop at all. If the focused row is removed, focus moves to the
 * row that took its place.
 */
function useTableKeyboard() {
  const ref = useRef<HTMLTableElement>(null);
  useLayoutEffect(() => {
    const table = ref.current;
    if (!table) return;
    // Elements whose tabindex this hook owns. A -1 set by anyone else means
    // "not reachable" and stays untouched.
    const managed = new WeakSet<HTMLElement>();
    let current: HTMLElement | null = null;
    // Until someone focuses the table, the stop follows its first row.
    let visited = false;
    let focused: { element: HTMLElement; rowIndex: number } | null = null;

    const collect = (): TableStops[] => {
      const rows: TableStops[] = [];
      for (const row of table.rows) {
        if (row.getAttribute('aria-hidden') === 'true') continue;
        const stops = [
          row,
          ...row.querySelectorAll<HTMLElement>(CONTROL_SELECTOR),
        ].filter(
          (element) =>
            (element !== row || element.hasAttribute('tabindex')) &&
            element.closest('table') === table &&
            !element.matches(EXCLUDED_SELECTOR) &&
            !element.matches(':disabled') &&
            (element.getAttribute('tabindex') !== '-1' || managed.has(element)),
        );
        if (stops.length > 0) rows.push({ row, stops });
      }
      return rows;
    };

    const sync = () => {
      const rows = collect();
      const stops = rows.flatMap((entry) => entry.stops);
      if (
        !visited ||
        !current ||
        !stops.includes(current) ||
        !isShown(current)
      ) {
        const body = rows.filter((entry) => !entry.row.closest('thead'));
        const selected = body.find((entry) =>
          entry.row.matches(
            '[data-selected="true"], [aria-current="true"], [aria-selected="true"]',
          ),
        );
        const preferred = selected
          ? [selected, ...body, ...rows]
          : [...body, ...rows];
        current =
          preferred
            .flatMap((entry) => entry.stops)
            .find((element) => isShown(element)) ?? null;
      }
      for (const element of stops) {
        managed.add(element);
        const index = element === current ? '0' : '-1';
        if (element.getAttribute('tabindex') !== index) {
          element.setAttribute('tabindex', index);
        }
      }
      return rows;
    };

    const moveTo = (element: HTMLElement | undefined) => {
      if (!element) return;
      visited = true;
      current = element;
      sync();
      element.focus();
    };

    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        event.altKey ||
        event.ctrlKey ||
        event.metaKey ||
        event.shiftKey ||
        !(event.target instanceof HTMLElement) ||
        event.target.matches(EXCLUDED_SELECTOR)
      ) {
        return;
      }
      const { target, key } = event;
      const rows = collect();
      const at = rows.findIndex((entry) => entry.stops.includes(target));
      const here = rows[at];
      if (!here) return;
      const shown = (entry: TableStops | undefined) =>
        entry?.stops.filter(isShown) ?? [];
      const reach = (from: number, step: 1 | -1) => {
        for (let i = from; i >= 0 && i < rows.length; i += step) {
          const stops = shown(rows[i]);
          if (stops.length === 0) continue;
          // A row that opens something is its own stop; otherwise stay on the
          // same control, column by column.
          return stops[0] === rows[i]?.row
            ? stops[0]
            : (stops[shown(here).indexOf(target)] ?? stops.at(-1));
        }
        return undefined;
      };
      let next: HTMLElement | undefined;
      switch (key) {
        case 'ArrowDown':
          next = reach(at + 1, 1);
          break;
        case 'ArrowUp':
          next = reach(at - 1, -1);
          break;
        case 'ArrowRight':
          next = shown(here)[shown(here).indexOf(target) + 1];
          break;
        case 'ArrowLeft': {
          const index = shown(here).indexOf(target);
          next = index > 0 ? shown(here)[index - 1] : undefined;
          break;
        }
        case 'Home': {
          const first = rows.findIndex((entry) => !entry.row.closest('thead'));
          next = reach(Math.max(first, 0), 1);
          break;
        }
        case 'End':
          next = reach(rows.length - 1, -1);
          break;
        default:
          return;
      }
      event.preventDefault();
      moveTo(next);
    };

    const onFocusIn = (event: FocusEvent) => {
      const target = event.target;
      if (!(target instanceof HTMLElement)) return;
      const row = target.closest('tr');
      focused = { element: target, rowIndex: row ? row.rowIndex : 0 };
      if (managed.has(target) && (!visited || target !== current)) {
        visited = true;
        current = target;
        sync();
      }
    };
    // Removing a focused element may fire focusout too, so only forget it
    // when it is still there afterwards.
    const onFocusOut = (event: FocusEvent) => {
      queueMicrotask(() => {
        if (
          focused &&
          focused.element === event.target &&
          focused.element.isConnected
        ) {
          focused = null;
        }
      });
    };

    const observer = new MutationObserver(() => {
      const rows = sync();
      if (!focused || focused.element.isConnected) return;
      const { rowIndex } = focused;
      focused = null;
      const active = document.activeElement;
      if (active && active !== document.body) return;
      const body = rows.filter((entry) => !entry.row.closest('thead'));
      const nearest =
        body.find((entry) => entry.row.rowIndex >= rowIndex) ?? body.at(-1);
      moveTo(nearest?.stops.find(isShown));
    });

    sync();
    observer.observe(table, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['tabindex', 'disabled', 'href'],
    });
    table.addEventListener('keydown', onKeyDown);
    table.addEventListener('focusin', onFocusIn);
    table.addEventListener('focusout', onFocusOut);
    return () => {
      observer.disconnect();
      table.removeEventListener('keydown', onKeyDown);
      table.removeEventListener('focusin', onFocusIn);
      table.removeEventListener('focusout', onFocusOut);
    };
  }, []);
  return ref;
}

// ─── Parts ───────────────────────────────────────────────────────────────────
/**
 * Tables sit on the sheet: the first column starts on the section title's left
 * edge and the last ends on its right edge, rows are separated by one hairline
 * and the header is 12px/500 `text-faint`. Numbers right-align with tabular
 * figures; mono is only for strings people copy. The whole table is one Tab
 * stop (`useTableKeyboard`).
 */
export function Table({
  className,
  ...rest
}: HTMLAttributes<HTMLTableElement>) {
  const ref = useTableKeyboard();
  return (
    <table
      ref={ref}
      className={cx(
        'relative w-full border-collapse text-body text-text max-md:[&_th]:px-2 [&_th:first-child]:pl-0 [&_th:last-child]:pr-0 [&_td:first-child]:pl-0 [&_td:last-child]:pr-0',
        className,
      )}
      {...rest}
    />
  );
}

/**
 * A matrix that cannot reflow scrolls inside this named region, so the page
 * itself never scrolls sideways. It is a Tab stop only while it scrolls. Its 12px side gutters leave room for
 * the mark of a selected row, which stands outside the first column.
 */
export function TableScroll({
  label,
  className,
  children,
}: {
  label: string;
  className?: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLElement>(null);
  const overflows = useOverflows(ref, 'x');
  return (
    <section
      ref={ref}
      aria-label={label}
      tabIndex={overflows ? 0 : undefined}
      className={cx(
        '-mx-3 min-w-0 overflow-x-auto rounded-xs px-3 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
        className,
      )}
    >
      {children}
    </section>
  );
}

/** Sticky, opaque header group. Pass `sticky={false}` for short tables. */
export function TableHead({
  className,
  sticky = true,
  ...rest
}: HTMLAttributes<HTMLTableSectionElement> & { sticky?: boolean }) {
  return (
    <thead
      className={cx('table-header', sticky && 'sticky top-0 z-10', className)}
      {...rest}
    />
  );
}

export function TableHeadCell({
  className,
  numeric = false,
  scope = 'col',
  ...rest
}: ThHTMLAttributes<HTMLTableCellElement> & {
  /** Right-align to sit over a numeric column. */
  numeric?: boolean;
}) {
  return (
    <th
      scope={scope}
      className={cx('table-th', numeric && 'text-right', className)}
      {...rest}
    />
  );
}

const ROW_CONTROL_SELECTOR =
  'a, button, input, select, textarea, summary, label, [role="button"], [role="switch"]';

const RowTarget = createContext<{ link: LinkProps; open: () => void } | null>(
  null,
);

/**
 * 48px row (40px with `dense`) over one hairline. The selected row is a place:
 * it is filled, with an accent mark at its start, and comes into view when it
 * was selected elsewhere (a link, Back, a step in the detail).
 *
 * Pass `onOpen` for a row that opens something: a click anywhere outside its
 * controls and Enter both open it; selecting its text does not. A row whose
 * item has an address also passes `link`: Cmd-click and middle click open a
 * tab, and `TableRowLink` around its name is the real link. `onOpen` may then
 * be left out.
 */
export function TableRow({
  className,
  selected = false,
  dense = false,
  interactive = false,
  link,
  onOpen,
  onClick,
  onKeyDown,
  ...rest
}: HTMLAttributes<HTMLTableRowElement> & {
  selected?: boolean;
  dense?: boolean;
  /** Adds the pointer cursor and hover fill for clickable rows. */
  interactive?: boolean;
  link?: LinkProps | undefined;
  onOpen?: (() => void) | undefined;
}) {
  const router = useRouter({ warn: false });
  const linkHref = useLinkHref();
  const ref = useRef<HTMLTableRowElement>(null);
  const openedHere = useRef(false);
  useLayoutEffect(() => {
    if (!selected) openedHere.current = false;
    else if (!openedHere.current) {
      ref.current?.scrollIntoView?.({ block: 'nearest' });
    }
  }, [selected]);

  const opens = onOpen != null || link != null;
  const open = () => {
    openedHere.current = true;
    if (onOpen) onOpen();
    else if (link) void router?.navigate(link as never);
  };
  /** The click is the row's own: not on a control, nor in a popup of one. */
  const isOwn = (event: MouseEvent<HTMLTableRowElement>) => {
    const { target, currentTarget } = event;
    if (!(target instanceof Element) || !currentTarget.contains(target)) {
      return false;
    }
    const control = target.closest(ROW_CONTROL_SELECTOR);
    return (
      !control ||
      (control.hasAttribute('data-row-click') && isMouseClick(event))
    );
  };
  const openTab = () => {
    const href = link && linkHref(link);
    if (href) window.open(href, '_blank', 'noopener');
  };
  const handlers = opens
    ? {
        tabIndex: 0,
        onClick: (event: MouseEvent<HTMLTableRowElement>) => {
          onClick?.(event);
          if (event.defaultPrevented || !isOwn(event)) return;
          if (link && wantsNewTab(event)) openTab();
          else if (!hasSelectedText(event.currentTarget)) open();
        },
        ...(link && {
          // Keeps the middle button from starting to scroll the page.
          onMouseDown: (event: MouseEvent<HTMLTableRowElement>) => {
            if (event.button === 1 && isOwn(event)) event.preventDefault();
          },
          onAuxClick: (event: MouseEvent<HTMLTableRowElement>) => {
            if (event.button === 1 && isOwn(event)) openTab();
          },
        }),
        onKeyDown: (event: KeyboardEvent<HTMLTableRowElement>) => {
          onKeyDown?.(event);
          if (event.defaultPrevented || event.target !== event.currentTarget) {
            return;
          }
          if (event.key === 'Enter' || event.key === ' ') {
            event.preventDefault();
            open();
          }
        },
      }
    : { onClick, onKeyDown };
  const row = (
    <tr
      ref={ref}
      className={cx(
        'gate-quiet scroll-mt-12 scroll-mb-2 border-b border-row transition-colors focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2',
        dense ? 'h-10' : 'h-12',
        (interactive || opens) && 'cursor-pointer hover:bg-hover-bg',
        className,
      )}
      data-selected={selected || undefined}
      aria-current={selected ? 'true' : undefined}
      {...handlers}
      {...rest}
    />
  );
  return link ? (
    <RowTarget.Provider value={{ link, open }}>{row}</RowTarget.Provider>
  ) : (
    row
  );
}

/**
 * The name in a `TableRow` with a `link`, as a real link. The row stays the
 * Tab stop; a plain click opens it the way the row does.
 */
export function TableRowLink({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  const target = useContext(RowTarget);
  const linkHref = useLinkHref();
  if (!target) return <span className={className}>{children}</span>;
  return (
    <a
      href={linkHref(target.link)}
      tabIndex={-1}
      // A drag selects the text instead of moving the link.
      draggable={false}
      className={cx('select-text text-inherit no-underline', className)}
      onClick={(event) => {
        if (wantsNewTab(event)) return;
        event.preventDefault();
        if (event.detail === 0 || !hasSelectedText(event.currentTarget)) {
          target.open();
        }
      }}
    >
      {children}
    </a>
  );
}

export function TableCell({
  className,
  numeric = false,
  mono = false,
  ...rest
}: TdHTMLAttributes<HTMLTableCellElement> & {
  /** Right-aligned tabular figures. Put units in `text-muted` at the same size. */
  numeric?: boolean;
  /** Machine strings only: IDs, paths, hashes (12px mono). */
  mono?: boolean;
}) {
  return (
    <td
      className={cx(
        'px-3 max-md:px-2 py-2 align-middle',
        numeric && 'text-right tabular-nums whitespace-nowrap',
        mono && 'font-mono text-data',
        className,
      )}
      {...rest}
    />
  );
}

/** The `—` placeholder for a null value. */
export function EmptyValue({ label = 'No value' }: { label?: string }) {
  return (
    <span className="relative text-text-faint">
      <span aria-hidden="true">—</span>
      <span className="sr-only">{label}</span>
    </span>
  );
}

/** One muted line spanning the table, for an empty or filtered-out body. */
export function TableEmptyRow({
  colSpan,
  children,
}: {
  colSpan: number;
  children: ReactNode;
}) {
  return (
    <tr>
      <td colSpan={colSpan} className="py-6 text-body text-text-muted">
        {children}
      </td>
    </tr>
  );
}
