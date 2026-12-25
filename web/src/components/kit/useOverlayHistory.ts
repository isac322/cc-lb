import {
  type AnyRouter,
  type ParsedLocation,
  type RouterHistory,
  useRouter,
} from '@tanstack/react-router';
import { type RefObject, useEffect, useLayoutEffect, useRef } from 'react';
import { flushSync } from 'react-dom';

declare module '@tanstack/react-router' {
  interface HistoryState {
    /**
     * This entry exists only while an overlay is open over the page. Its own
     * position, since the router skips a push that changes nothing and a
     * second overlay over the first needs an entry too.
     */
    overlayEntry?: number;
    /**
     * This entry took the place of an overlay's: a link inside the overlay
     * led here.
     */
    fromOverlay?: boolean;
  }
}

/** History positions of the overlays that are open now. */
const live = new Set<number>();

/**
 * Entries of overlays that have just closed, until they are left. An overlay
 * that opens in the same moment, in place of the closed one, takes its entry.
 */
const closing = new Map<number, ReturnType<typeof setTimeout>>();

const position = (router: AnyRouter): number =>
  (router.history as RouterHistory).location.state.__TSR_index;

/**
 * Positions where a link took the place of an overlay's entry. Kept apart from
 * the entry's state, which the page may replace at once (`?action=…`).
 */
const taken = new Set<number>();

/** Set while the entry of a closed overlay is being left. */
let leavingEntry: Promise<void> | undefined;

/**
 * Leaves the entry on top. What replaced it meanwhile, such as the next object
 * after a deletion, moves to the page's own entry.
 */
function removeEntry(router: AnyRouter, page: string): void {
  const history: RouterHistory = router.history;
  const { pathname, search, state } = history.location;
  if (taken.delete(state.__TSR_index)) return;
  // Replaced by another page: nothing of the overlay is left.
  if (pathname !== page) return;
  leavingEntry = new Promise((resolve) => {
    const stop = history.subscribe(({ location }) => {
      stop();
      leavingEntry = undefined;
      resolve();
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
  });
  history.back({ ignoreBlocker: true });
}

/**
 * Lets Back close a drawer or dialog whose state is not in the URL. While it
 * is open the page has one more history entry. Back calls `close`, which may
 * ask about unsaved work or do nothing while a save runs: an overlay that
 * stays open gets its entry again. Closed any other way, the entry goes too,
 * and a link inside the overlay takes its place (`manageOverlayEntries`).
 *
 * Returns the position of the entry while there is one.
 */
export function useOverlayHistory(
  open: boolean,
  close: () => void,
): RefObject<number | null> {
  const router: AnyRouter | undefined = useRouter({ warn: false });
  const latest = useRef(close);
  const entry = useRef<number | null>(null);
  const page = useRef('');
  const isOpen = useRef(open);
  useLayoutEffect(() => {
    latest.current = close;
    isOpen.current = open;
  });

  useEffect(() => {
    if (!open || !router) return;
    const history: RouterHistory = router.history;
    const top = position(router);
    if (closing.has(top) && !taken.has(top)) {
      clearTimeout(closing.get(top));
      closing.delete(top);
      entry.current = top;
      page.current = history.location.pathname;
    }
    const add = () => {
      if (entry.current !== null) return;
      const mine = position(router) + 1;
      entry.current = mine;
      live.add(mine);
      taken.delete(mine);
      page.current = history.location.pathname;
      void router.navigate({
        to: '.',
        search: true,
        hash: true,
        state: (state: object) => ({
          ...state,
          overlayEntry: mine,
          fromOverlay: undefined,
        }),
        resetScroll: false,
        ignoreBlocker: true,
      } as Parameters<AnyRouter['navigate']>[0]);
    };
    // Later than a navigation started together with the opening, such as the
    // removal of `?action=new`: pushed at once, the entry would swallow it.
    const adding = setTimeout(add, 0);
    let again: ReturnType<typeof setTimeout> | undefined;
    const stop = history.subscribe(({ location, action }) => {
      // Another navigation may land before the entry itself does.
      if (action.type !== 'BACK' && action.type !== 'GO') return;
      const mine = entry.current;
      if (mine === null || location.state.__TSR_index >= mine) return;
      live.delete(mine);
      entry.current = null;
      // Refused, the entry comes back, below that of a dialog which asks why.
      again = setTimeout(() => {
        if (isOpen.current) add();
      }, 0);
      flushSync(() => latest.current());
    });
    return () => {
      stop();
      clearTimeout(adding);
      clearTimeout(again);
      const mine = entry.current;
      if (mine === null) return;
      entry.current = null;
      const from = page.current;
      // After whatever navigation the closing itself starts, which must not
      // be undone.
      const timer = setTimeout(() => {
        closing.delete(mine);
        live.delete(mine);
        if (position(router) === mine) removeEntry(router, from);
      }, 0);
      closing.set(mine, timer);
    };
  }, [open, router]);
  return entry;
}

/** Runs `next` once the entry of an overlay that is closing now has gone. */
export function afterOverlayEntry(next: () => void): void {
  // Later than the timer that starts to leave the entry.
  setTimeout(() => {
    if (leavingEntry) void leavingEntry.then(next);
    else next();
  }, 0);
}

/** The scroll key of the page below, by the scroll key of an overlay's entry. */
const pageBelow = new Map<string, string>();

/**
 * For the router's `getScrollRestorationKey`. An overlay's entry shows the page
 * below it, which may scroll meanwhile: both keep one position.
 */
export function overlayScrollKey({
  state,
  href,
}: Pick<ParsedLocation, 'state' | 'href'>): string {
  const own = state.__TSR_key ?? href;
  return pageBelow.get(own) ?? own;
}

/** Long enough for the browser to move one entry forward. */
const FORWARD_MS = 150;

/**
 * Keeps the entries of overlays out of the reader's way. Call once with the
 * app's router.
 * - A navigation that starts in an open overlay replaces the overlay's entry,
 *   so Back and Forward work as after any other link.
 * - An entry whose overlay is gone (after a reload, or below a link in a
 *   nested overlay) is stepped over in the direction of travel.
 */
export function manageOverlayEntries({
  history,
}: {
  history: RouterHistory;
}): () => void {
  const push = history.push;
  const replace = history.replace;
  /** Runs a navigation to an entry that shows the same page. */
  const keepingPage = (go: () => void) => {
    const page = overlayScrollKey(history.location);
    go();
    const { __TSR_key: key } = history.location.state;
    if (key !== undefined && key !== page) pageBelow.set(key, page);
  };
  const samePage = (path: string) =>
    new URL(path, window.location.origin).pathname ===
    history.location.pathname;
  history.push = (path, state, options) => {
    const go = () => {
      if (state?.overlayEntry !== undefined) {
        keepingPage(() => push(path, state, options));
      } else if (history.location.state.overlayEntry === undefined) {
        push(path, state, options);
      } else {
        replace(path, { ...state, fromOverlay: true }, options);
      }
    };
    if (leavingEntry) void leavingEntry.then(go);
    else go();
  };
  history.replace = (path, state, options) => {
    const go = () => {
      const { state: from } = history.location;
      // Still the overlay's entry, with what was chosen in it.
      if (from.overlayEntry !== undefined && samePage(path)) {
        const { overlayEntry } = from;
        keepingPage(() => replace(path, { ...state, overlayEntry }, options));
      } else {
        replace(path, state, options);
      }
    };
    if (leavingEntry) void leavingEntry.then(go);
    else go();
  };

  let stuck: ReturnType<typeof setTimeout> | undefined;
  const skip = (forward: boolean) => {
    const { overlayEntry, __TSR_index: at } = history.location.state;
    if (overlayEntry === undefined || live.has(at)) return;
    if (!forward) {
      history.back({ ignoreBlocker: true });
      return;
    }
    history.forward();
    // Nothing follows an overlay that was closed with Back.
    stuck = setTimeout(() => {
      if (history.location.state.__TSR_index === at) {
        history.back({ ignoreBlocker: true });
      }
    }, FORWARD_MS);
  };
  // A reload closed the overlay, but not what was chosen in it.
  const before = history.location;
  const settle = history.subscribe(({ location }) => {
    if (location.state.overlayEntry !== undefined) return;
    settle();
    if (
      before.state.overlayEntry !== undefined &&
      location.pathname === before.pathname &&
      location.search !== before.search
    ) {
      replace(before.href, {}, { ignoreBlocker: true });
    }
  });
  skip(false);
  const stop = history.subscribe(({ action, location }) => {
    clearTimeout(stuck);
    if (location.state.fromOverlay && action.type === 'REPLACE') {
      taken.add(location.state.__TSR_index);
    }
    if (action.type === 'PUSH' || action.type === 'REPLACE') return;
    skip(
      action.type === 'FORWARD' || (action.type === 'GO' && action.index > 0),
    );
  });
  return () => {
    settle();
    stop();
    clearTimeout(stuck);
    history.push = push;
    history.replace = replace;
  };
}
