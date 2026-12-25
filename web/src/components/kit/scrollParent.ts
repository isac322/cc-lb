/** The box that scrolls `element`: its nearest scrolling pane, else the page. */
export function scrollParentOf(element: Element | null | undefined): Element {
  for (let box = element?.parentElement; box; box = box.parentElement) {
    if (box === document.body) break;
    if (
      /auto|scroll/.test(getComputedStyle(box).overflowY) &&
      box.scrollHeight > box.clientHeight
    )
      return box;
  }
  return document.scrollingElement ?? document.documentElement;
}
