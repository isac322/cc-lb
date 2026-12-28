import { useRouter } from '@tanstack/react-router';
import { useCallback, useRef } from 'react';

declare module '@tanstack/react-router' {
  interface HistoryState {
    /** This entry opened a detail over the list in the entry before it. */
    openedDetail?: boolean;
  }
}

/** Notes where the reader is; the returned function takes them back there. */
type HoldPlace = () => () => void;

const holdWindow: HoldPlace = () => {
  const top = window.scrollY;
  return () => window.scrollTo({ top, behavior: 'instant' });
};

/**
 * Opens and closes a list's detail whose ID is in the URL. Opening adds one
 * history entry, so Back closes the detail. Stepping stays in that entry, and
 * closing leaves it, so Back never lands on a duplicate.
 */
export function useOpenDetail(
  openId: string | null,
  /** Writes the ID to the URL with these navigation options. */
  write: (
    id: string | null,
    options: {
      resetScroll: false;
      replace: boolean;
      state?: true | { openedDetail: true };
    },
  ) => void,
  holdPlace: HoldPlace = holdWindow,
): (id: string | null) => void {
  const router = useRouter();
  const latest = useRef({ openId, write, holdPlace });
  latest.current = { openId, write, holdPlace };
  const goingBack = useRef(false);
  return useCallback(
    (id) => {
      const { openId, write, holdPlace } = latest.current;
      if (id === null && router.history.location.state.openedDetail) {
        // A second Escape before the entry changes would leave the page.
        if (goingBack.current) return;
        goingBack.current = true;
        const restore = holdPlace();
        const stop = router.subscribe('onRendered', () => {
          stop();
          goingBack.current = false;
          // The router put back the scroll position from before the opening.
          restore();
        });
        router.history.back();
        return;
      }
      const opening = id !== null && openId === null;
      write(id, {
        resetScroll: false,
        replace: !opening,
        state: opening ? { openedDetail: true } : id !== null || undefined,
      });
    },
    [router],
  );
}
