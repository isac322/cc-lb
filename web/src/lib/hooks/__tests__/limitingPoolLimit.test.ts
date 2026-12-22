import { describe, expect, it } from 'vitest';
import { limitingPoolLimit, type PoolLimit } from '../useLimitHistory';

const limit = (
  window: string,
  usedPct: number | null,
  pacePct: number | null,
): PoolLimit => ({
  window,
  name: { full: window, short: window },
  usedPct,
  pacePct,
  nextResetAt: null,
});
const chosen = (...limits: PoolLimit[]) => limitingPoolLimit(limits)?.window;

describe('limitingPoolLimit', () => {
  it('shows the fullest limit while none is above even pace', () => {
    expect(chosen(limit('5h', 11, 10), limit('7d', 50, 60))).toBe('7d');
    expect(chosen(limit('5h', 11, null), limit('7d', 50, null))).toBe('7d');
  });

  it('shows the one furthest above even pace, and a full one before all', () => {
    expect(chosen(limit('5h', 40, 10), limit('7d', 70, 60))).toBe('5h');
    expect(chosen(limit('5h', 90, 10), limit('7d', 100, 99))).toBe('7d');
  });

  it('ignores limits without a reading', () => {
    expect(chosen(limit('5h', null, 10), limit('7d', 0, 60))).toBe('7d');
    expect(limitingPoolLimit([limit('5h', null, 10)])).toBeNull();
  });
});
