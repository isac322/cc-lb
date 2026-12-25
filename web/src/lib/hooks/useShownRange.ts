import { useIsFetching } from '@tanstack/react-query';
import { useState } from 'react';
import type { TimePreset } from '../timePresets';

/**
 * The range the figures on screen belong to. While a new range loads, a query
 * still gives the figures of the old one (`isPlaceholderData`); their label
 * has to stay with them.
 */
export function useShownRange(
  range: TimePreset,
  isPlaceholderData: boolean,
): TimePreset {
  const [shown, setShown] = useState(range);
  if (isPlaceholderData) return shown;
  if (shown !== range) setShown(range);
  return range;
}

/** Query keys that hold figures of a time range. */
const RANGE_KEYS: readonly (readonly string[])[] = [
  ['summary'],
  ['usage'],
  ['upstream-key-usage'],
  ['principal-totals-by-provider'],
  ['subscription-quota', 'series'],
  ['subscription-quota', 'pool-history'],
  ['subscription-quota', 'credit-history'],
];

/** Whether any figure on the page still waits for a newly chosen range. */
export function useRangeLoading(range: TimePreset): boolean {
  const [first] = useState(range);
  const [changed, setChanged] = useState(false);
  if (!changed && range !== first) setChanged(true);
  const waiting = useIsFetching({
    predicate: (query) =>
      query.state.data === undefined &&
      query.isActive() &&
      RANGE_KEYS.some((key) =>
        key.every((part, index) => query.queryKey[index] === part),
      ),
  });
  // The first load has its own skeletons.
  return changed && waiting > 0;
}
