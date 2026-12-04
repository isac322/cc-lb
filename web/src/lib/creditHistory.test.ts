import { describe, expect, it } from 'vitest';
import { formatCreditInteger } from './creditHistory';

describe('credit history display', () => {
  it('truncates raw decimals toward zero and keeps negative zero neutral', () => {
    expect(formatCreditInteger('12.99')).toBe('12');
    expect(formatCreditInteger('0.42')).toBe('0');
    expect(formatCreditInteger('-0.42')).toBe('0');
    expect(formatCreditInteger('-12.99')).toBe('-12');
    expect(formatCreditInteger('999999999999999999999.99')).toBe(
      '999,999,999,999,999,999,999',
    );
    expect(formatCreditInteger('NaN')).toBe('—');
  });
});
