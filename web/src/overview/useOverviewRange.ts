import { useNavigate, useSearch } from '@tanstack/react-router';
import { type TimePreset, useSharedTimeRange } from '../lib/timePresets';

/** Completes "Requests, ..." and "Trends show 0 to 100% used, ...". */
export const RANGE_WORDS: Record<TimePreset, string> = {
  '1h': 'last hour',
  '6h': 'last 6 hours',
  '24h': 'last 24 hours',
  '7d': 'last 7 days',
};

/** Width of one step of the usage endpoints for a range. */
export function stepFor(range: TimePreset): 'hour' | 'minute' {
  return range === '7d' || range === '24h' ? 'hour' : 'minute';
}

/**
 * The range shared by Overview, Upstreams and Principals. `?range=` in the
 * URL wins, so a link reproduces the view; otherwise the persisted choice.
 */
export function useOverviewRange() {
  const search = useSearch({ strict: false }) as { range?: TimePreset };
  const shared = useSharedTimeRange();
  const navigate = useNavigate();
  const setRange = (next: TimePreset) => {
    shared.setRange(next);
    void navigate({
      to: '.',
      search: ((previous: Record<string, unknown>) => ({
        ...previous,
        range: next,
      })) as never,
      replace: true,
      resetScroll: false,
    });
  };
  return { range: search.range ?? shared.range, setRange };
}
