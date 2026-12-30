import { useNavigate, useSearch } from '@tanstack/react-router';
import { useCallback, useEffect } from 'react';
import {
  followLinkedTimeRange,
  type TimePreset,
  useSharedTimeRange,
} from '../timePresets';

/**
 * The range Overview, provider pages, Upstreams and Principals share. `?range=`
 * in the address wins, so a link reproduces the view. The next page has no
 * `range` in its address and still shows the same one.
 */
export function usePageRange() {
  const { range: linked } = useSearch({ strict: false }) as {
    range?: TimePreset;
  };
  const { range: shared, setRange: persist } = useSharedTimeRange();
  const navigate = useNavigate();
  useEffect(() => {
    if (linked) followLinkedTimeRange(linked);
  }, [linked]);
  const setRange = useCallback(
    (range: TimePreset) => {
      persist(range);
      void navigate({
        to: '.',
        search: ((previous: Record<string, unknown>) => ({
          ...previous,
          range,
        })) as never,
        replace: true,
        resetScroll: false,
      });
    },
    [navigate, persist],
  );
  return { range: linked ?? shared, setRange };
}
