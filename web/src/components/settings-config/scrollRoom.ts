import { useCallback, useState } from 'react';

const GAP = 8;

/**
 * Tells the page how much of its lower edge the save bar takes, so that the
 * browser never scrolls a focused field underneath it. `compact` is true when
 * large text leaves the bar room for one action only.
 */
export function useSaveBarRoom() {
  const [{ height, compact }, setSize] = useState({
    height: 0,
    compact: false,
  });
  const ref = useCallback((bar: HTMLElement | null) => {
    if (!bar) return;
    const root = document.documentElement;
    const measure = () => {
      // On short screens the bar is part of the page and covers nothing.
      const pinned = getComputedStyle(bar).position === 'sticky';
      const next = pinned ? Math.ceil(bar.getBoundingClientRect().height) : 0;
      if (pinned)
        root.style.scrollPaddingBottom = `calc(var(--shell-bottom, 0px) + var(--shell-inset, 0px) + ${next + GAP}px)`;
      else root.style.removeProperty('scroll-padding-bottom');
      const rem = Number.parseFloat(getComputedStyle(root).fontSize);
      const narrow = bar.clientWidth < 16 * rem;
      setSize((size) =>
        size.height === next && size.compact === narrow
          ? size
          : { height: next, compact: narrow },
      );
    };
    measure();
    const observer =
      typeof ResizeObserver === 'undefined'
        ? undefined
        : new ResizeObserver(measure);
    observer?.observe(bar);
    window.addEventListener('resize', measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', measure);
      root.style.removeProperty('scroll-padding-bottom');
      setSize({ height: 0, compact: false });
    };
  }, []);
  return { ref, height, compact };
}

const ROW = '[data-config-path]';

/** The control last used in an opened row. Leaving it brings up its error. */
let lastField: Element | null = null;

/** Listens to `focusin`. */
export function rememberField({ target }: FocusEvent) {
  if (target instanceof Element && target.closest('[data-editing]'))
    lastField = target;
}

/** Scrolls the row being edited, with its error and help, fully into view. */
export function keepEditedRowInView() {
  const active = document.activeElement;
  const focused = lastField;
  const row = focused?.closest<HTMLElement>(ROW);
  if (!focused?.isConnected || !row?.querySelector('[data-editing]')) return;
  const style = getComputedStyle(document.documentElement);
  const top = (Number.parseFloat(style.scrollPaddingTop) || 0) + GAP;
  const bottom =
    window.innerHeight - (Number.parseFloat(style.scrollPaddingBottom) || 0);
  const field = focused.getBoundingClientRect();
  // Someone who left the row and scrolled on is not pulled back to it.
  if (focused !== active && (field.bottom < top || field.top > bottom)) return;
  const message = row
    .querySelector('[role="status"]:not(:empty)')
    ?.getBoundingClientRect();
  // The whole row, else the field with its error, else the field.
  const box = [
    row.getBoundingClientRect(),
    ...(message && message.top >= field.top
      ? [{ top: field.top, bottom: message.bottom }]
      : []),
    field,
  ].find((candidate) => candidate.bottom - candidate.top <= bottom - top);
  if (!box) return;
  if (box.bottom > bottom) window.scrollBy({ top: box.bottom - bottom });
  else if (box.top < top) window.scrollBy({ top: box.top - top });
}
