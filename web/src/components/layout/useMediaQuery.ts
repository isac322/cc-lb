import { useCallback, useSyncExternalStore } from 'react';

/** The width at which the rail or the bar replaces the phone layout. */
export const DESKTOP_QUERY = '(min-width: 64rem)';
/** Screens too short to spend on pinned bars. */
export const SHORT_QUERY = '(max-height: 499.98px)';

export function useMediaQuery(query: string): boolean {
  const subscribe = useCallback(
    (listener: () => void) => {
      const media = window.matchMedia(query);
      media.addEventListener('change', listener);
      return () => media.removeEventListener('change', listener);
    },
    [query],
  );
  return useSyncExternalStore(
    subscribe,
    () => window.matchMedia(query).matches,
    () => false,
  );
}
