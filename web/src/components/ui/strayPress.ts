import { useCallback, useLayoutEffect, useRef } from 'react';

/** Longer than the double-click time most systems use. */
const SETTLE_MS = 500;

/**
 * Tells the second half of a double click from a press that means "close".
 * A layer opens under the pointer, so that press lands on its backdrop or its
 * close button. Ask it in `onOpenChange` and cancel the close when it says so.
 */
export function useStrayPress(open: boolean) {
  const openedAt = useRef(Number.NEGATIVE_INFINITY);
  useLayoutEffect(() => {
    if (open) openedAt.current = performance.now();
  }, [open]);
  return useCallback(
    ({ reason, event }: { reason: string; event?: Event | undefined }) => {
      if (reason !== 'outside-press' && reason !== 'close-press') return false;
      if (event instanceof MouseEvent && event.detail > 1) return true;
      return (
        reason === 'outside-press' &&
        performance.now() - openedAt.current < SETTLE_MS
      );
    },
    [],
  );
}
