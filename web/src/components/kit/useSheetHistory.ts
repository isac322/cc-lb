import {
  type AnyRouter,
  type RouterHistory,
  useRouter,
} from '@tanstack/react-router';
import { useEffect, useRef } from 'react';
import { useOverlayHistory } from './useOverlayHistory';

/**
 * `useOverlayHistory` for a sheet or popover whose choices apply to the page's
 * URL while it is open. Leaving it, also by Back, keeps what was chosen in it.
 */
export function useSheetHistory(open: boolean, close: () => void): void {
  const entry = useOverlayHistory(open, close);
  const router: AnyRouter | undefined = useRouter({ warn: false });
  const stop = useRef<(() => void) | null>(null);
  useEffect(() => () => stop.current?.(), []);
  useEffect(() => {
    if (!open || !router) return;
    stop.current?.();
    const history: RouterHistory = router.history;
    // Set already when this sheet took the entry of one that closes now.
    let own = entry.current;
    let chosen = history.location.search;
    // Runs on past the closing, until the entry of the sheet is gone.
    const unsubscribe = history.subscribe(({ location }) => {
      own = entry.current ?? own;
      if (own === null) return;
      const index = location.state.__TSR_index;
      // A link in the sheet led on; there is no choice to keep.
      if (index >= own && location.state.fromOverlay) {
        stop.current?.();
        return;
      }
      if (index === own) chosen = location.search;
      // Above it is the entry of an overlay over the sheet.
      if (index >= own) return;
      stop.current?.();
      if (location.search === chosen) return;
      const search = router.options.parseSearch(chosen);
      const before = router.options.parseSearch(location.search);
      // A key left out would be kept from the entry before.
      for (const key of Object.keys(before)) search[key] ??= undefined;
      void router.navigate({
        to: '.',
        search,
        replace: true,
        resetScroll: false,
      } as Parameters<AnyRouter['navigate']>[0]);
    });
    stop.current = () => {
      unsubscribe();
      stop.current = null;
    };
  }, [open, router, entry]);
}
