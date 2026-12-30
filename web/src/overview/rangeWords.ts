import type { TimePreset } from '../lib/timePresets';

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
