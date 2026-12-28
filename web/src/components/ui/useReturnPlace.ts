import { useRouter } from '@tanstack/react-router';
import {
  type RefObject,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  PANE_SELECTOR,
  type Place,
  pageBox,
  placeOf,
  restorePlace,
  scrollsAlone,
} from './readingPlace';
import { scrollToFirstRow } from './useConsolePane';

interface Left {
  place: Place | null;
  /** Where to go when the row has moved on to another page. */
  top: number;
}

const MAX_ENTRIES = 50;
/** Where each history entry was left, in this tab. */
const left = new Map<string, Left>();

/**
 * Takes Back and Forward to the row where the entry was left, once its rows
 * are there: other filters and pages load after the router put the scroll
 * position back. Every other list starts at its top.
 */
export function useReturnPlace(
  listRef: RefObject<HTMLElement | null>,
  {
    ready,
    listKey,
    holds,
  }: {
    /** The rows of the current address are drawn. */
    ready: boolean;
    /** Tells one list from another by its search. */
    listKey: (search: object) => string;
    /** The page places the reader itself on this navigation. */
    holds: (state: object) => boolean;
  },
) {
  const router = useRouter({ warn: false });
  const [target, setTarget] = useState<Left | 'top' | null>(null);
  const latest = useRef({ listKey, holds });
  useLayoutEffect(() => {
    latest.current = { listKey, holds };
  });

  useEffect(() => {
    if (!router?.subscribe) return;
    const { pathname, state } = router.history.location;
    const paneOf = () =>
      listRef.current
        ?.closest('[data-frame]')
        ?.querySelector<HTMLElement>(PANE_SELECTOR);
    setTarget(left.get(state.__TSR_key ?? '') ?? null);
    const stops = [
      router.subscribe('onBeforeLoad', ({ fromLocation }) => {
        const key = fromLocation?.state.__TSR_key;
        const pane = paneOf();
        if (!key || !pane || fromLocation.pathname !== pathname) return;
        const panes = scrollsAlone(pane);
        left.delete(key);
        left.set(key, {
          place: placeOf(pane, panes),
          top: (panes ? pane : pageBox()).scrollTop,
        });
        if (left.size > MAX_ENTRIES) {
          left.delete(left.keys().next().value as string);
        }
      }),
      router.subscribe('onRendered', ({ fromLocation, toLocation }) => {
        if (toLocation.pathname !== pathname) return;
        const now = latest.current;
        if (now.holds(toLocation.state)) {
          setTarget(null);
          return;
        }
        // Only Back and Forward come to an entry a second time.
        const known = left.get(toLocation.state.__TSR_key ?? '');
        if (known) setTarget(known);
        else if (
          fromLocation?.pathname === pathname &&
          now.listKey(fromLocation.search) !== now.listKey(toLocation.search)
        ) {
          setTarget('top');
        }
      }),
    ];
    return () => {
      for (const stop of stops) stop();
    };
  }, [router, listRef]);

  useLayoutEffect(() => {
    const pane = listRef.current
      ?.closest('[data-frame]')
      ?.querySelector<HTMLElement>(PANE_SELECTOR);
    if (!target || !ready || !pane) return;
    setTarget(null);
    if (target === 'top') {
      scrollToFirstRow(pane);
      return;
    }
    const panes = scrollsAlone(pane);
    if (!restorePlace(pane, panes, target.place)) {
      (panes ? pane : pageBox()).scrollTop = target.top;
    } else if (!target.place && !panes) pageBox().scrollTop = target.top;
  }, [target, ready, listRef]);
}
