import {
  type FocusEvent,
  type KeyboardEvent,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';

const CONTROL = 'a[href], button, input, select, textarea';

/**
 * One Tab stop for a grid of `[data-nav-row]` rows. Up, Down, Home and End
 * move between rows, Right and Left move through the controls of a row (and
 * open or close an expandable one), Enter runs `onActivate`.
 */
export function useRowNavigation({
  onActivate,
  onExpand,
}: {
  onActivate: (rowId: string) => void;
  onExpand?: (rowId: string, expanded: boolean) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [current, setCurrent] = useState<string | null>(null);

  // Runs after every render: rows and the controls inside them come and go.
  useLayoutEffect(() => {
    const rows = Array.from(
      ref.current?.querySelectorAll<HTMLElement>('[data-nav-row]') ?? [],
    );
    const stop =
      rows.find((row) => row.dataset.navRow === current) ?? rows[0];
    for (const row of rows) {
      row.tabIndex = row === stop ? 0 : -1;
      for (const control of row.querySelectorAll<HTMLElement>(CONTROL)) {
        control.tabIndex = -1;
      }
    }
  });

  const onFocus = (event: FocusEvent<HTMLElement>) => {
    const row = event.target.closest<HTMLElement>('[data-nav-row]');
    if (row?.dataset.navRow) setCurrent(row.dataset.navRow);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.defaultPrevented || event.altKey || event.ctrlKey) return;
    if (event.metaKey || event.shiftKey) return;
    const target = event.target as HTMLElement;
    const row = target.closest<HTMLElement>('[data-nav-row]');
    const id = row?.dataset.navRow;
    if (!row || !id || !ref.current?.contains(row)) return;
    const rows = Array.from(
      ref.current.querySelectorAll<HTMLElement>('[data-nav-row]'),
    );
    const index = rows.indexOf(row);
    const controls = Array.from(
      row.querySelectorAll<HTMLElement>(CONTROL),
    ).filter((control) => control.getClientRects().length > 0);
    const at = controls.indexOf(target);
    const expanded = row.getAttribute('aria-expanded');
    let next: HTMLElement | undefined;
    switch (event.key) {
      case 'ArrowDown':
        next = rows[index + 1];
        break;
      case 'ArrowUp':
        next = rows[index - 1];
        break;
      case 'Home':
        next = rows[0];
        break;
      case 'End':
        next = rows.at(-1);
        break;
      case 'ArrowRight':
        if (at < 0 && expanded === 'false' && onExpand) onExpand(id, true);
        else next = controls[at + 1];
        break;
      case 'ArrowLeft':
        if (at < 0 && expanded === 'true' && onExpand) onExpand(id, false);
        else if (at === 0) next = row;
        else next = controls[at - 1];
        break;
      case 'Enter':
      case ' ':
        if (target !== row) return;
        event.preventDefault();
        onActivate(id);
        return;
      default:
        return;
    }
    event.preventDefault();
    next?.focus();
  };

  return { ref, onFocus, onKeyDown };
}
