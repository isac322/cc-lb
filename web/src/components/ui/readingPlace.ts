/** Rows that open something; a pinned day heading keeps no place. */
export const ROW_SELECTOR = 'tr[tabindex]';
export const PANE_SELECTOR = '[data-console-pane]';

/** Where someone reads: the first row on screen and how much of it is cut. */
export interface Place {
  row: Element;
  /** Finds the row again once it was drawn anew. */
  id: string | undefined;
  offset: number;
}

const idOf = (row: Element) => {
  const { requestId, entry } = (row as HTMLElement).dataset;
  return requestId ?? entry;
};

export const shellTop = () =>
  Number.parseFloat(
    getComputedStyle(document.documentElement).getPropertyValue('--shell-top'),
  ) || 0;

export const pageBox = () =>
  document.scrollingElement ?? document.documentElement;

/** Whether only the rows of this console pane scroll, not the page. */
export const scrollsAlone = (pane: Element) =>
  pane.closest('[data-frame="console"]')?.hasAttribute('data-panes') === true;

/** The place in a list that scrolls; null at its top. */
export function placeOf(pane: HTMLElement, panes: boolean): Place | null {
  const top = pane.getBoundingClientRect().top;
  const edge = panes ? top : shellTop();
  if (panes ? pane.scrollTop <= 0 : top >= edge) return null;
  const rows = pane.querySelectorAll(ROW_SELECTOR);
  let from = 0;
  let to = rows.length;
  while (from < to) {
    const middle = (from + to) >> 1;
    if (rows[middle].getBoundingClientRect().bottom > edge) to = middle;
    else from = middle + 1;
  }
  const row = rows[from];
  if (!row) return null;
  const offset = row.getBoundingClientRect().top - edge;
  return { row, id: idOf(row), offset };
}

/** The row of a place, also after it was drawn anew; null when it is gone. */
export function rowOf(pane: HTMLElement, place: Place): Element | null {
  if (pane.contains(place.row) && idOf(place.row) === place.id) {
    return place.row;
  }
  for (const row of pane.querySelectorAll(ROW_SELECTOR)) {
    if (place.id !== undefined && idOf(row) === place.id) return row;
  }
  return null;
}

/** Scrolls back to a place. False when its row is no longer listed. */
export function restorePlace(
  pane: HTMLElement,
  panes: boolean,
  place: Place | null,
): boolean {
  const row = place && rowOf(pane, place);
  if (place && !row) return false;
  if (panes) pageBox().scrollTop = 0;
  if (!place || !row) {
    if (panes) pane.scrollTop = 0;
    return true;
  }
  const edge = panes ? pane.getBoundingClientRect().top : shellTop();
  const moved = row.getBoundingClientRect().top - edge - place.offset;
  if (Math.abs(moved) >= 1) (panes ? pane : pageBox()).scrollTop += moved;
  return true;
}
