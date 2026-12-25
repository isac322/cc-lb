import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { ago } from '../../lib/numbers';
import { formatResetParts, RelativeTime, ResetCountdown } from './RelativeTime';

describe('RelativeTime', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-06-18T00:00:01.000Z'));
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  test('updates elapsed seconds without receiving new props', () => {
    const eventTime = new Date('2026-06-18T00:00:00.000Z');

    render(<RelativeTime ts={eventTime} />);

    expect(screen.getByText('1s ago')).toBeDefined();

    for (let i = 0; i < 4; i += 1) {
      act(() => {
        vi.advanceTimersByTime(1_000);
      });
    }

    expect(screen.getByText('5s ago')).toBeDefined();
  });

  test('the hint has the shared clock format and no native title beside it', () => {
    const { container } = render(
      <RelativeTime ts={new Date('2026-06-17T21:05:04.000Z')} />,
    );
    const text = screen.getByText('2h ago');
    expect(container.querySelector('[title]:not([title=""])')).toBeNull();
    fireEvent.pointerEnter(text.parentElement as HTMLElement);
    act(() => {
      vi.advanceTimersByTime(300);
    });
    expect(screen.getByRole('tooltip').textContent).toMatch(
      /^(Yesterday|Today|Jun 1[78]), \d\d:05:04$/,
    );
  });

  test('says the same as the static formatter, before and after now', () => {
    const now = Date.now();
    for (const secs of [0, 59, 239, 7_300, 86_400 * 13, -240]) {
      const { container, unmount } = render(
        <RelativeTime ts={now - secs * 1000} />,
      );
      expect(container.textContent).toBe(ago(secs));
      unmount();
    }
    expect([0, 59, 239, 7_300, 86_400 * 13, -240].map((s) => ago(s))).toEqual([
      'just now',
      '59s ago',
      '3m ago',
      '2h ago',
      '1w ago',
      'in 4m',
    ]);
  });

  test('lets reset countdown callers choose detailed or compact durations', () => {
    const resetTime = new Date('2026-06-18T00:01:01.000Z');

    const { rerender } = render(<ResetCountdown ts={resetTime} />);

    expect(screen.getByText('Resets in 1 minute').textContent).toBe(
      'Resets in 1 minute',
    );

    rerender(<ResetCountdown compact ts={resetTime} />);

    expect(screen.getByText('Resets in 1m').textContent).toBe('Resets in 1m');
  });

  test('treats NaN and invalid Date timestamps as absent', () => {
    const { container, rerender } = render(<RelativeTime ts={Number.NaN} />);

    expect(screen.getByText('—')).toBeDefined();
    expect(container.querySelector('[title="Invalid Date"]')).toBeNull();

    rerender(<RelativeTime ts={new Date(Number.NaN)} />);

    expect(screen.getByText('—')).toBeDefined();
    expect(container.querySelector('[title="Invalid Date"]')).toBeNull();
  });

  test('treats NaN and invalid Date reset timestamps as absent', () => {
    const { container, rerender } = render(<ResetCountdown ts={Number.NaN} />);

    expect(screen.getByText('—')).toBeDefined();
    expect(container.querySelector('[title="Invalid Date"]')).toBeNull();

    rerender(<ResetCountdown ts={new Date(Number.NaN)} />);

    expect(screen.getByText('—')).toBeDefined();
    expect(container.querySelector('[title="Invalid Date"]')).toBeNull();
  });
});

describe('RelativeTime under ko-KR locale', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-06-18T00:00:01.000Z'));
    window.localStorage.setItem('cclb.locale', 'ko-KR');
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    window.localStorage.removeItem('cclb.locale');
  });

  test('renders compact past labels in Korean without English fragments', () => {
    const eventTime = new Date('2026-06-17T23:55:01.000Z');

    render(<RelativeTime ts={eventTime} />);
    expect(screen.getByText('5분 전').textContent).toBe('5분 전');
  });

  test('renders default reset countdown future label in Korean', () => {
    const resetTime = new Date('2026-06-18T00:05:01.000Z');

    render(<ResetCountdown compact ts={resetTime} />);

    expect(screen.getByText('5분 후 초기화').textContent).toBe('5분 후 초기화');
  });

  test('renders default reset countdown past label in Korean', () => {
    const resetTime = new Date('2026-06-17T23:55:01.000Z');

    render(<ResetCountdown compact ts={resetTime} />);

    expect(screen.getByText('5분 전 초기화됨').textContent).toBe(
      '5분 전 초기화됨',
    );
  });
});

describe('formatResetParts', () => {
  test('splits compact English reset text around its fixed prefix', () => {
    expect(formatResetParts(2, 'hour', 'from now', 'en-US', true)).toEqual({
      prefix: 'Resets in',
      value: '2h',
      suffix: '',
    });
    expect(formatResetParts(3, 'minute', 'ago', 'en-US', true)).toEqual({
      prefix: 'Reset',
      value: '3m',
      suffix: 'ago',
    });
  });

  test('keeps the stale compact English reset wording intact', () => {
    expect(formatResetParts(2, 'day', 'ago', 'en-US', true)).toEqual({
      prefix: 'Reset',
      value: '>1d',
      suffix: 'ago (stale)',
    });
  });

  test('splits compact Korean reset text around its fixed suffix', () => {
    expect(formatResetParts(2, 'hour', 'from now', 'ko-KR', true)).toEqual({
      prefix: '',
      value: '2시간',
      suffix: '후 초기화',
    });
    expect(formatResetParts(3, 'minute', 'ago', 'ko-KR', true)).toEqual({
      prefix: '',
      value: '3분',
      suffix: '전 초기화됨',
    });
  });
});
