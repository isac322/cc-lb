import {
  type KeyboardEvent as ReactKeyboardEvent,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useState,
} from 'react';
import { scrollParentOf } from '../kit/scrollParent';

/** Five one-line rows and their header, so larger text asks for more room. */
const MIN_ROWS_REM = 15;
/** Three requests as cards, each as tall as three lines. */
const MIN_CARDS_REM = 23.5;
/** Room beyond that before the page stands still again. */
const SPARE_PX = 8;
const PANE_SELECTOR = '[data-console-pane]';
/** Rows that open something; a pinned day heading keeps no place. */
const ROW_SELECTOR = 'tr[tabindex]';
const LINE_PX = 40;

interface Place {
  row: Element;
  offset: number;
}

const shellTop = () =>
  Number.parseFloat(
    getComputedStyle(document.documentElement).getPropertyValue('--shell-top'),
  ) || 0;

/** The height left for rows once everything else of the frame has its own. */
function rowsRoom(frame: HTMLElement, pane: HTMLElement, room: number): number {
  const box = pane.getBoundingClientRect();
  let below = 0;
  for (
    let element: Element | null = pane;
    element && element !== frame;
    element = element.parentElement
  ) {
    for (
      let next = element.nextElementSibling;
      next;
      next = next.nextElementSibling
    ) {
      // A docked detail stands beside the rows, not below them.
      if (next.localName === 'aside') continue;
      const rect = next.getBoundingClientRect();
      if (rect.height > 0) below = Math.max(below, rect.bottom - box.bottom);
    }
  }
  const padding = Number.parseFloat(getComputedStyle(frame).paddingBottom) || 0;
  return (
    room -
    (box.top - frame.getBoundingClientRect().top) -
    Math.max(0, below) -
    padding
  );
}

/** The first row on screen, unless the list is at its top. */
function placeOf(pane: HTMLElement, panes: boolean): Place | null {
  const top = pane.getBoundingClientRect().top;
  const edge = panes ? top : shellTop();
  if (panes ? pane.scrollTop <= 0 : top >= edge) return null;
  for (const row of pane.querySelectorAll(ROW_SELECTOR)) {
    const rect = row.getBoundingClientRect();
    if (rect.bottom > edge) return { row, offset: rect.top - edge };
  }
  return null;
}

function restorePlace(pane: HTMLElement, panes: boolean, place: Place | null) {
  if (place && !place.row.isConnected) return;
  const page = document.scrollingElement ?? document.documentElement;
  if (panes) page.scrollTop = 0;
  if (!place) {
    if (panes) pane.scrollTop = 0;
    return;
  }
  const edge = panes ? pane.getBoundingClientRect().top : shellTop();
  (panes ? pane : page).scrollTop +=
    place.row.getBoundingClientRect().top - edge - place.offset;
}

/**
 * Decides what scrolls on a console page: only the rows while they have a
 * useful height, else the page. `data-panes` on the frame carries the answer.
 * It is set before the browser paints, so neither state is ever half shown.
 * `room` is an element as tall as the screen between the shell's bars.
 */
export function useConsolePanes(
  frameRef: RefObject<HTMLElement | null>,
  roomRef: RefObject<HTMLElement | null>,
): boolean {
  const [panes, setPanes] = useState(false);

  useLayoutEffect(() => {
    const frame = frameRef.current;
    const room = roomRef.current;
    if (!frame || !room) return;
    let pane: HTMLElement | null = null;
    let settle = 0;
    const observer =
      typeof ResizeObserver === 'undefined'
        ? null
        : new ResizeObserver(() => measure());
    const measure = () => {
      if (!pane?.isConnected) {
        if (pane) observer?.unobserve(pane);
        pane = frame.querySelector<HTMLElement>(PANE_SELECTOR);
        if (pane) observer?.observe(pane);
      }
      const now = 'panes' in frame.dataset;
      const rem =
        Number.parseFloat(
          getComputedStyle(document.documentElement).fontSize,
        ) || 16;
      const least = pane?.querySelector('[data-rows="cards"]')
        ? MIN_CARDS_REM
        : MIN_ROWS_REM;
      const wanted = least * rem + (now ? 0 : SPARE_PX);
      const next =
        pane !== null && rowsRoom(frame, pane, room.offsetHeight) >= wanted;
      if (next === now) return;
      const place = pane && placeOf(pane, now);
      if (next) frame.dataset.panes = '';
      else delete frame.dataset.panes;
      setPanes(next);
      if (!pane) return;
      const target = pane;
      restorePlace(target, next, place);
      // Rows take their new width one frame later.
      cancelAnimationFrame(settle);
      if (place) {
        settle = requestAnimationFrame(() => restorePlace(target, next, place));
      }
    };
    measure();
    observer?.observe(frame);
    observer?.observe(room);
    const swaps = new MutationObserver((changes) => {
      const layout = changes.some(({ type }) => type === 'attributes');
      if (layout || !pane?.isConnected) measure();
    });
    swaps.observe(frame, {
      childList: true,
      subtree: true,
      attributeFilter: ['data-rows'],
    });
    return () => {
      observer?.disconnect();
      swaps.disconnect();
      cancelAnimationFrame(settle);
    };
  }, [frameRef, roomRef]);

  // The rows are the only thing that scrolls, so the wheel over the toolbar
  // and the scroll keys of a page nobody clicked yet belong to them.
  useEffect(() => {
    const frame = frameRef.current;
    if (!frame || !panes) return;
    const paneOf = () => frame.querySelector<HTMLElement>(PANE_SELECTOR);
    const onWheel = (event: WheelEvent) => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey) return;
      if (Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
      const pane = paneOf();
      const target = event.target as Element;
      if (!pane || pane.contains(target) || target.closest('aside')) return;
      if (scrollParentOf(target) !== document.scrollingElement) return;
      const unit =
        event.deltaMode === 1
          ? LINE_PX
          : event.deltaMode === 2
            ? pane.clientHeight
            : 1;
      pane.scrollTop += event.deltaY * unit;
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      if (event.altKey || event.ctrlKey || event.metaKey) return;
      const target = event.target as Element;
      if (!target.contains(frame) && !target.matches('h1')) return;
      const pane = paneOf();
      if (!pane) return;
      const page = pane.clientHeight - LINE_PX;
      const by: Record<string, number> = {
        ArrowDown: LINE_PX,
        ArrowUp: -LINE_PX,
        PageDown: page,
        PageUp: -page,
        ' ': event.shiftKey ? -page : page,
        Home: -pane.scrollHeight,
        End: pane.scrollHeight,
      };
      const distance = by[event.key];
      if (distance === undefined) return;
      event.preventDefault();
      pane.scrollTop += distance;
    };
    frame.addEventListener('wheel', onWheel, { passive: true });
    window.addEventListener('keydown', onKeyDown);
    return () => {
      frame.removeEventListener('wheel', onWheel);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [frameRef, panes]);

  // A pressed button may vanish with what it changed (Clear filters, Load
  // more, a cell's filter). Focus then goes to the rows, not to nowhere.
  useEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    let last: HTMLElement | null = null;
    const onFocusIn = (event: FocusEvent) => {
      last = event.target as HTMLElement;
    };
    const rescue = () => {
      if (!last || (last.isConnected && !last.matches(':disabled'))) return;
      last = null;
      // Tables and dialogs first place focus themselves.
      setTimeout(() => {
        const active = document.activeElement;
        if (active && active !== document.body) return;
        frame
          .querySelector<HTMLElement>(PANE_SELECTOR)
          ?.focus({ preventScroll: true });
      });
    };
    const observer = new MutationObserver(rescue);
    frame.addEventListener('focusin', onFocusIn);
    observer.observe(frame, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['disabled'],
    });
    return () => {
      frame.removeEventListener('focusin', onFocusIn);
      observer.disconnect();
    };
  }, [frameRef]);

  return panes;
}

/** Whether the rows are scrolled down, in their pane or with the page. */
export function isBelowTop(pane: HTMLElement): boolean {
  return (
    pane.scrollTop > 0 || pane.getBoundingClientRect().top < shellTop() - 1
  );
}

/** Goes to the first row, in the pane or on the page. */
export function scrollToFirstRow(pane: HTMLElement) {
  pane.scrollTop = 0;
  const above = pane.getBoundingClientRect().top - shellTop();
  const page = document.scrollingElement;
  if (above < 0 && page) page.scrollTop += above;
}

/**
 * Page Up and Page Down on a row scroll its box and take focus along, so the
 * next arrow key goes on from what is on screen.
 */
export function pageThroughRows(event: ReactKeyboardEvent<HTMLElement>) {
  const step = event.key === 'PageDown' ? 1 : event.key === 'PageUp' ? -1 : 0;
  if (step === 0 || event.defaultPrevented) return;
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
  const row = (event.target as HTMLElement).closest('tr');
  if (!row || !event.currentTarget.contains(row)) return;
  const rows = [
    ...event.currentTarget.querySelectorAll<HTMLElement>(ROW_SELECTOR),
  ];
  const at = rows.indexOf(row);
  if (at < 0) return;
  const box = scrollParentOf(row);
  const from = row.getBoundingClientRect().top;
  // Two rows stay in view: the last one read and the pinned header.
  const distance = box.clientHeight - 2 * row.offsetHeight;
  let next = at;
  while (rows[next + step]) {
    const top = rows[next + step].getBoundingClientRect().top;
    if (next !== at && Math.abs(top - from) > distance) break;
    next += step;
  }
  event.preventDefault();
  box.scrollTop += rows[next].getBoundingClientRect().top - from;
  rows[next].focus({ preventScroll: true });
  rows[next].scrollIntoView({ block: 'nearest', behavior: 'instant' });
}
