import { describe, expect, it } from 'vitest';
import {
  formatQuotaPercent,
  isNearlyFull,
  limitSeverity,
} from './quotaSeverity';

describe('limitSeverity', () => {
  it('warns from 90% used, and never says more than that', () => {
    expect(limitSeverity(89.9)).toBe('ok');
    expect(limitSeverity(90)).toBe('warn');
    expect(limitSeverity(100)).toBe('warn');
    expect(limitSeverity(130)).toBe('warn');
  });

  it.each([null, Number.NaN, Number.POSITIVE_INFINITY])(
    'has no reading for %s',
    (usedPct) => {
      expect(limitSeverity(usedPct)).toBe('none');
    },
  );
});

it('does not call a missing reading nearly full', () => {
  expect(isNearlyFull(null)).toBe(false);
  expect(isNearlyFull(90)).toBe(true);
});

describe('formatQuotaPercent', () => {
  it('never rounds a live reading to 0% or 100%', () => {
    expect(formatQuotaPercent(0)).toBe('0%');
    expect(formatQuotaPercent(0.4)).toBe('<1%');
    expect(formatQuotaPercent(99.6)).toBe('99%');
    expect(formatQuotaPercent(100)).toBe('100%');
    expect(formatQuotaPercent(null)).toBe('—');
    expect(formatQuotaPercent(Number.NaN)).toBe('—');
  });
});
