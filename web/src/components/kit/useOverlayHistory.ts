import {
  type AnyRouter,
  type RouterHistory,
  useRouter,
} from '@tanstack/react-router';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';

declare module '@tanstack/react-router' {
  interface HistoryState {
    /**
     * This entry exists only while an overlay is open over the page. Its own
     * position, since the router skips a push that changes nothing and a
     * second overlay over the first needs an entry too.
     */
    overlayEntry?: number;
  }
}

/** History positions of the overlays that are open now. */
const live = new Set<number>();

const position = (router: AnyRouter): number =>
  (router.history as RouterHistory).location.state.__TSR_index;

/**
 * Leaves the entry on top. What replaced it meanwhile, such as the next object
 * after a deletion, moves to the page's own entry.
 */
function removeEntry(router: AnyRouter, page: string): void {
  const history: RouterHistory = router.history;
  const { pathname, search, state } = history.location;
  // Replaced by another page: nothing of the overlay is left.
  if (pathname !== page) return;
  if (state.overlayEntry === undefined) {
    const stop = history.subscribe(({ location }) => {
      stop();
      if (location.search === search) return;
      const chosen = router.options.parseSearch(search);
      // A key left out would be kept from the entry before.
      for (const key of Object.keys(
        router.options.parseSearch(location.search),
      )) {
        chosen[key] ??= undefined;
      }
      void router.navigate({
        to: '.',
        search: chosen,
        hash: true,
        replace: true,
        resetScroll: false,
        ignoreBlocker: true,
      } as Parameters<AnyRouter['navigate']>[0]);
    });
  }
  history.back({ ignoreBlocker: true });
}

/**
 * Lets Back close a drawer or dialog whose state is not in the URL. While it
 * is open the page has one more history entry. Back calls `close`, which may
 * ask about unsaved work or do nothing while a save runs: an overlay that
 * stays open gets its entry again. Closed any other way, the entry goes too.
 */
export function useOverlayHistory(open: boolean, close: () => void): void {
  const router: AnyRouter | undefined = useRouter({ warn: false });
  const latest = useRef(close);
  const entry = useRef<number | null>(null);
  const page = useRef('');
  const leaving = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  // Counts the times Back was refused, so that the entry is added again.
  const [refused, setRefused] = useState(0);
  useLayoutEffect(() => {
    latest.current = close;
  });

  // biome-ignore lint/correctness/useExhaustiveDependencies: `refused` adds the entry again.
  useEffect(() => {
    if (!open || !router) return;
    const history: RouterHistory = router.history;
    clearTimeout(leaving.current);
    // Later than a navigation started together with the opening, such as the
    // removal of `?action=new`: pushed at once, the entry would swallow it.
    const adding = setTimeout(() => {
      if (entry.current !== null) return;
      const mine = position(router) + 1;
      entry.current = mine;
      live.add(mine);
      page.current = history.location.pathname;
      void router.navigate({
        to: '.',
        search: true,
        hash: true,
        state: (state: object) => ({ ...state, overlayEntry: mine }),
        resetScroll: false,
      } as Parameters<AnyRouter['navigate']>[0]);
    }, 0);
    let retry: ReturnType<typeof setTimeout> | undefined;
    const stop = history.subscribe(({ location, action }) => {
      // Another navigation may land before the entry itself does.
      if (action.type !== 'BACK' && action.type !== 'GO') return;
      const mine = entry.current;
      if (mine === null || location.state.__TSR_index >= mine) return;
      live.delete(mine);
      entry.current = null;
      latest.current();
      retry = setTimeout(() => setRefused((count) => count + 1), 0);
    });
    return () => {
      stop();
      clearTimeout(adding);
      clearTimeout(retry);
      const mine = entry.current;
      if (mine === null) return;
      // After whatever navigation the closing itself starts, which must not
      // be undone; the entry it leaves behind is skipped on the way back.
      leaving.current = setTimeout(() => {
        entry.current = null;
        live.delete(mine);
        if (position(router) === mine) removeEntry(router, page.current);
      }, 0);
    };
  }, [open, router, refused]);
}

/**
 * Steps over entries whose overlay is gone: after a reload, after a link inside
 * a drawer, and on Forward. Call once with the app's router.
 */
export function skipClosedOverlays({
  history,
}: {
  history: RouterHistory;
}): () => void {
  const check = () => {
    const { state } = history.location;
    if (state.overlayEntry && !live.has(state.__TSR_index)) {
      history.back();
    }
  };
  check();
  return history.subscribe(({ action }) => {
    if (action.type !== 'PUSH' && action.type !== 'REPLACE') check();
  });
}
