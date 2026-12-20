import { render, screen } from '@testing-library/react';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { MAX_FORMATTABLE_UNIX_SECONDS } from '../../lib/timezone';
import { DateTimeField, parseBound } from './DateTimeField';

describe('DateTimeField', () => {
  it('replaces an invalid bound through the SDK and keeps Escape on the input', async () => {
    const onEscape = vi.fn();

    function Bound() {
      const [value, setValue] = useState('2024-03-10 02:30');
      return (
        <DateTimeField
          label="Since"
          aria-label="Since"
          value={value}
          error={parseBound(value, '', 'America/New_York', 'since').err}
          onChange={setValue}
          onPickDate={vi.fn()}
          onEscape={onEscape}
        />
      );
    }

    const user = createSdkUser();
    render(<Bound />);

    const input = screen.getByRole<HTMLInputElement>('textbox', {
      name: 'Since',
      description: 'Time does not exist (DST)',
    });
    expect(input.getAttribute('aria-invalid')).toBe('true');

    const [since] = await user.sdk.query({ kind: 'input', text: 'Since' });
    expect(since).toMatchObject({ value: '2024-03-10 02:30' });
    await user.sdk.act([
      { ref: since!.ref, action: 'setValue', args: ['2024-03-10 03:30'] },
    ]);
    expect(input.value).toBe('2024-03-10 03:30');
    expect(input.hasAttribute('aria-invalid')).toBe(false);
    expect(input.hasAttribute('aria-describedby')).toBe(false);
    expect(screen.queryByText('Time does not exist (DST)')).toBeNull();

    await user.click(input);
    await user.keyboard('{Escape}');
    expect(onEscape).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(input);
  });
});

// These cases used to be exercised through the retired preset selector. The
// typed-bounds path in TimeRangeBounds still depends on every one of them: an
// unparseable draft must report why and yield no timestamp, so the caller can
// keep the previous selection instead of committing NaN.
describe('parseBound', () => {
  const TZ = 'America/New_York';

  it('rejects an ambiguous wall time in the DST fall-back hour', () => {
    expect(parseBound('2024-11-03 01:30', '', TZ, 'since')).toEqual({
      err: 'Ambiguous time (DST)',
    });
  });

  it('rejects a wall time that the DST spring-forward gap skips', () => {
    expect(parseBound('2024-03-10 02:30', '', TZ, 'since')).toEqual({
      err: 'Time does not exist (DST)',
    });
  });

  it('separates a calendar-invalid date from a DST gap', () => {
    expect(parseBound('2024-02-30 12:00', '', TZ, 'since')).toEqual({
      err: 'Invalid time',
    });
  });

  it('rejects a malformed draft without producing a timestamp', () => {
    for (const draft of ['2026-99-99 10:00', 'not a time', '2026-07-31']) {
      const parsed = parseBound(draft, '', TZ, 'since');
      expect(parsed.err).toBe('Invalid time');
      expect(parsed.ts).toBeUndefined();
    }
  });

  it('accepts a valid wall time on either bound', () => {
    const since = parseBound('2024-11-03 03:30', '', TZ, 'since');
    expect(since.err).toBeUndefined();
    expect(since.ts).toBe(1730622600);
    // An upper bound covers the whole minute it names.
    expect(parseBound('2024-11-03 03:30', '', TZ, 'until').ts).toBe(1730622659);
  });

  it('treats an empty draft as required only when the other bound is set', () => {
    expect(parseBound('', '2024-11-03 04:30', TZ, 'since')).toEqual({
      err: 'Required',
    });
    expect(parseBound('', '', TZ, 'since')).toEqual({ err: undefined });
  });

  it('clamps the furthest formattable upper bound', () => {
    expect(
      parseBound(
        '9999-12-31 09:59',
        '9999-12-31 09:59',
        'Pacific/Kiritimati',
        'until',
      ).ts,
    ).toBe(MAX_FORMATTABLE_UNIX_SECONDS);
  });
});
