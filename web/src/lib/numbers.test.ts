import { describe, expect, it } from 'vitest';
import { decimal, millis, requestCost, utcDay } from './numbers';

const DE = { locale: 'de-DE' };

describe('formatters in the operator locale', () => {
  it('writes request timing with the decimal mark of the locale', () => {
    expect(millis(1234.4, DE)).toBe('1.234 ms');
    expect(millis(0.125, DE, { fine: true })).toBe('0,125 ms');
    expect(millis(0.0004, DE, { fine: true })).toBe('<0,001 ms');
    expect(millis(0, DE, { fine: true })).toBe('0 ms');
    expect(millis(null, DE)).toBe('—');
  });

  it('writes money and shares alike', () => {
    expect(requestCost(14_300, DE)).toBe('$0,0143');
    expect(decimal(3.34, 1, DE)).toBe('3,3');
    expect(decimal(Number.NaN, 1, DE)).toBe('—');
  });

  it('names a billing day in UTC', () => {
    // 1 Nov 2026, 00:00 UTC.
    expect(utcDay(1_793_491_200, { locale: 'en-US' })).toBe('Nov 1');
    expect(utcDay(1_793_491_200, { locale: 'en-US' }, { year: true })).toBe(
      'Nov 1, 2026',
    );
  });
});
