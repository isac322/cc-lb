import { type LinkProps, useRouter } from '@tanstack/react-router';
import { type MouseEvent, useCallback } from 'react';

/** Turns link props into an address, for rows that are not a `<Link>`. */
export function useLinkHref() {
  const router = useRouter({ warn: false });
  return useCallback(
    (link: LinkProps): string | undefined => {
      // Absent in tests that mount a list on its own.
      if (!router) return undefined;
      const { publicHref } = router.buildLocation(
        link as Parameters<typeof router.buildLocation>[0],
      );
      return router.history.createHref(publicHref);
    },
    [router],
  );
}

/** Cmd-, Ctrl- and Shift-click belong to the browser: a new tab or window. */
export function wantsNewTab(event: MouseEvent): boolean {
  return event.metaKey || event.ctrlKey || event.shiftKey;
}

/** A click made with a mouse or pen; not a touch, Enter or Space. */
export function isMouseClick(event: MouseEvent): boolean {
  const { pointerType } = event.nativeEvent as PointerEvent;
  return event.detail > 0 && pointerType !== 'touch';
}

/** True at the end of a drag that selected text in `element`. */
export function hasSelectedText(element: Element): boolean {
  const selection = window.getSelection();
  return (
    selection != null &&
    !selection.isCollapsed &&
    selection.getRangeAt(0).intersectsNode(element)
  );
}
