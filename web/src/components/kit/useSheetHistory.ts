import {
  type AnyRouter,
  type RouterHistory,
  useRouter,
} from '@tanstack/react-router';
import { useEffect, useRef } from 'react';
import { useOverlayHistory } from './useOverlayHistory';

/**
 * `useOverlayHistory` for a sheet whose choices apply to the page's URL while
 * it is open. Leaving the sheet, also by Back, keeps what was chosen in it.
 */
export function useSheetHistory(open: boolean, close: () => void): void {
  useOverlayHistory(open, close);
  const router: AnyRouter | undefined = useRouter({ warn: false });
  const stop = useRef<(() => void) | null>(null);
  useEffect(() => () => stop.current?.(), []);
  useEffect(() => {
    if (!open || !router) return;
    stop.current?.();
    const history: RouterHistory = router.history;
    // `useOverlayHistory` is about to add this entry.
    const own = history.location.state.__TSR_index + 1;
    let entered = false;
    let chosen = history.location.search;
    // Runs on past the closing, until the entry of the sheet is gone.
    const unsubscribe = history.subscribe(({ location }) => {
      const index = location.state.__TSR_index;
      // A link in the sheet led on; there is no choice to keep.
      if (index === own && location.state.fromOverlay) {
        stop.current?.();
        return;
      }
      if (index === own) {
        entered = true;
        chosen = location.search;
        return;
      }
      if (!entered) return;
      stop.current?.();
      if (index > own || location.search === chosen) return;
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
  }, [open, router]);
}
