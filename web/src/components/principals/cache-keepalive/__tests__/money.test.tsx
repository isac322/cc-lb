import { describe, expect, it } from 'vitest';
import type { CacheKeepaliveSummary } from '../../../../lib/cacheKeepaliveApi';
import { type Numbers, requestCost, useNumbers } from '../../../../lib/numbers';
import { cacheKeepaliveSummaryFixture } from '../../../../lib/test-utils/cacheKeepalive-fixtures';
import { renderRouted } from '../../../../lib/test-utils/routed';
import {
  fmtUsdPlain,
  fmtUsdSigned,
  savedDetail,
  savedHeadline,
} from '../money';

function words(overrides: Partial<CacheKeepaliveSummary>) {
  const result = { headline: '', detail: '' };
  const summary = { ...cacheKeepaliveSummaryFixture, ...overrides };
  function Read() {
    const numbers = useNumbers();
    result.headline = savedHeadline(summary.cost_saved, numbers);
    result.detail = savedDetail(summary, numbers);
    return null;
  }
  renderRouted(<Read />);
  return result;
}

describe('keepalive money', () => {
  it.each([
    [84.9, '+$84.9000', '$84.9000'],
    [0.071, '+$0.0710', '$0.0710'],
    [0.0326, '+$0.0326', '$0.0326'],
    [-84.9, '-$84.9000', '$84.9000'],
    [0, '$0', '$0'],
    [null, '—', '—'],
  ])('writes %s of a session with four decimals', (value, signed, plain) => {
    const numbers = { requestCost } as Numbers;
    expect(fmtUsdSigned(value, numbers)).toBe(signed);
    expect(fmtUsdPlain(value, numbers)).toBe(plain);
  });

  it.each([
    [3.53, 'Saved $3.53'],
    [-4.04, 'Cost $4.04 more than it saved'],
    [0, 'No savings yet'],
    [null, 'Savings unknown'],
  ])('says what %s means', (cost_saved, headline) => {
    expect(words({ cost_saved }).headline).toBe(headline);
  });

  it('names what makes the saved amount uncertain', () => {
    const amounts = { total_avoided: 16.65, total_spent: 4.18 };
    expect(words(amounts).detail).toBe(
      '$16.65 avoided, $4.18 spent on renewals',
    );
    expect(words({ ...amounts, unknown_cycles: 1 }).detail).toContain(
      'outcome of 1 pause unknown',
    );
    expect(words({ ...amounts, unknown_cycles: 1200 }).detail).toContain(
      'outcome of 1,200 pauses unknown',
    );
    expect(words({ ...amounts, evidence_status: 'unknown' }).detail).toContain(
      'some outcomes unknown',
    );
    expect(words({ total_avoided: null, total_spent: 4.18 }).detail).toBe(
      '$4.18 spent on renewals, avoided cost unknown',
    );
    expect(words({ total_avoided: 0, total_spent: 0 }).detail).toBe('');
  });
});
