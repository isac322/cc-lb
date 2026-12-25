import { act, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  type StripBucket,
  TimeRangeStrip,
  type TimeRangeStripProps,
} from './TimeRangeStrip';

const WIDTH = 400;

function bucket(index: number, counts: Partial<StripBucket> = {}): StripBucket {
  return {
    startMs: index * 60_000,
    total: 1,
    client: 0,
    server: 0,
    stream: 0,
    ...counts,
  };
}

/** Four one-minute bars, 100 px each. */
function props(overrides: Partial<TimeRangeStripProps> = {}) {
  return {
    buckets: [0, 1, 2, 3].map((index) => bucket(index)),
    bucketMs: 60_000,
    view: { a: 0, b: 240_000 },
    selection: null,
    loading: false,
    failed: false,
    onViewChange: vi.fn(),
    onSelectionCommit: vi.fn(),
    ...overrides,
  } satisfies TimeRangeStripProps;
}

const plot = () => screen.getByRole('slider', { name: /^Requests over time/ });
const reading = () => plot().getAttribute('aria-valuetext') ?? '';

beforeEach(() => {
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
    new DOMRect(0, 0, WIDTH, 80),
  );
  // jsdom knows no active pointer for a synthetic event.
  vi.spyOn(HTMLElement.prototype, 'setPointerCapture').mockReturnValue();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('TimeRangeStrip', () => {
  it('reads each bar with its failures by the arrow keys', () => {
    render(
      <TimeRangeStrip
        {...props({
          buckets: [
            bucket(0),
            bucket(1),
            bucket(2, { total: 7, client: 2, server: 1 }),
            bucket(3),
          ],
        })}
      />,
    );
    expect(reading()).toContain('1-minute bars, highest 7');

    fireEvent.keyDown(plot(), { key: 'ArrowLeft' });
    expect(reading()).toMatch(/7 requests/);
    expect(reading()).toMatch(/2 .*4xx/);
    expect(reading()).toMatch(/1 .*5xx/);
    fireEvent.keyDown(plot(), { key: 'Home' });
    expect(reading()).toMatch(/1 request$/);
  });

  it('chooses a range by keyboard and applies it only on Enter', () => {
    const p = props();
    render(<TimeRangeStrip {...p} />);

    fireEvent.keyDown(plot(), { key: 'ArrowLeft', shiftKey: true });
    fireEvent.keyDown(plot(), { key: 'ArrowLeft', shiftKey: true });
    expect(p.onSelectionCommit).not.toHaveBeenCalled();
    fireEvent.keyDown(plot(), { key: 'Enter' });
    expect(p.onSelectionCommit).toHaveBeenCalledExactlyOnceWith({
      a: 60_000,
      b: 240_000,
    });
  });

  it('counts failures inside the chosen range only', () => {
    const buckets = [
      bucket(0, { total: 5, server: 4 }),
      bucket(1, { total: 5, server: 1 }),
      bucket(2),
      bucket(3),
    ];
    const selection = { a: 60_000, b: 120_000 };
    render(<TimeRangeStrip {...props({ buckets, selection })} />);
    expect(screen.getByText(/^5xx responses/).textContent).toBe(
      '5xx responses 1',
    );
  });

  it('keeps the reading of a tapped bar', () => {
    const buckets = [bucket(0), bucket(1, { total: 9 }), bucket(2), bucket(3)];
    render(<TimeRangeStrip {...props({ buckets })} />);
    const at = {
      clientX: 150,
      clientY: 20,
      button: 0,
      pointerType: 'touch',
    };
    fireEvent.pointerDown(plot(), at);
    fireEvent.pointerUp(plot(), at);
    fireEvent.pointerLeave(plot(), at);
    expect(reading()).toMatch(/9 requests/);
  });

  it('does not move past now', () => {
    const p = props({ view: { a: Date.now() - 240_000, b: Date.now() } });
    render(<TimeRangeStrip {...p} />);
    fireEvent.click(screen.getByRole('button', { name: 'Later' }));
    expect(p.onViewChange).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Earlier' }));
    expect(p.onViewChange).toHaveBeenCalledOnce();
  });

  it('drops a draft on Escape before it clears the applied range', () => {
    const p = props({ selection: { a: 60_000, b: 120_000 } });
    render(<TimeRangeStrip {...p} />);

    fireEvent.keyDown(plot(), { key: 'ArrowLeft', shiftKey: true });
    fireEvent.keyDown(plot(), { key: 'Escape' });
    expect(p.onSelectionCommit).not.toHaveBeenCalled();
    fireEvent.keyDown(plot(), { key: 'Escape' });
    expect(p.onSelectionCommit).toHaveBeenCalledExactlyOnceWith(null);
  });

  it('commits a drag to the callbacks and data of the latest render', () => {
    const first = props();
    const { rerender } = render(<TimeRangeStrip {...first} />);

    fireEvent.pointerDown(plot(), { clientX: 100, clientY: 20, button: 0 });
    const latest = props({
      buckets: [0, 1, 2, 3].map((index) => bucket(index, { total: 5 })),
    });
    rerender(<TimeRangeStrip {...latest} />);
    fireEvent.pointerMove(plot(), { clientX: 300, clientY: 20 });
    expect(reading()).toContain('about 10 requests');
    fireEvent.pointerUp(plot(), { clientX: 300, clientY: 20 });

    expect(first.onSelectionCommit).not.toHaveBeenCalled();
    expect(latest.onSelectionCommit).toHaveBeenCalledExactlyOnceWith({
      a: 60_000,
      b: 180_000,
    });
  });

  it('commits nothing when the browser cancels a drag', () => {
    const p = props();
    render(<TimeRangeStrip {...p} />);
    fireEvent.pointerDown(plot(), { clientX: 100, clientY: 20, button: 0 });
    fireEvent.pointerMove(plot(), { clientX: 300, clientY: 20 });
    fireEvent.pointerCancel(plot(), { clientX: 300, clientY: 20 });
    expect(p.onSelectionCommit).not.toHaveBeenCalled();
  });

  it('clears the range by a click beside it', () => {
    const p = props({ selection: { a: 60_000, b: 120_000 } });
    render(<TimeRangeStrip {...p} />);
    fireEvent.pointerDown(plot(), { clientX: 350, clientY: 20, button: 0 });
    fireEvent.pointerUp(plot(), { clientX: 350, clientY: 20 });
    expect(p.onSelectionCommit).toHaveBeenCalledExactlyOnceWith(null);
  });

  it('moves the view, not the range, when the time axis is dragged', () => {
    const p = props({ view: { a: 240_000, b: 480_000 } });
    render(<TimeRangeStrip {...p} />);
    fireEvent.pointerDown(plot(), { clientX: 200, clientY: 75, button: 0 });
    fireEvent.pointerMove(plot(), { clientX: 100, clientY: 75 });
    fireEvent.pointerUp(plot(), { clientX: 100, clientY: 75 });
    expect(p.onViewChange).toHaveBeenLastCalledWith({
      a: 300_000,
      b: 540_000,
    });
    expect(p.onSelectionCommit).not.toHaveBeenCalled();
  });

  it('leaves a plain wheel to the page and zooms with Ctrl around the pointer', () => {
    const p = props();
    render(<TimeRangeStrip {...p} />);
    const wheel = (init: WheelEventInit) => {
      const event = new WheelEvent('wheel', {
        bubbles: true,
        cancelable: true,
        clientX: 200,
        ...init,
      });
      act(() => void plot().dispatchEvent(event));
      return event;
    };

    expect(wheel({ deltaY: 40 }).defaultPrevented).toBe(false);
    expect(p.onViewChange).not.toHaveBeenCalled();
    expect(wheel({ deltaY: -1, ctrlKey: true }).defaultPrevented).toBe(true);
    expect(p.onViewChange).toHaveBeenCalledExactlyOnceWith({
      a: 24_000,
      b: 216_000,
    });
  });

  it('moves one edge of the range by its own handle', () => {
    const p = props({ selection: { a: 60_000, b: 120_000 } });
    render(<TimeRangeStrip {...p} />);
    fireEvent.keyDown(screen.getByRole('slider', { name: 'Range end' }), {
      key: 'ArrowRight',
    });
    expect(p.onSelectionCommit).toHaveBeenCalledExactlyOnceWith({
      a: 60_000,
      b: 180_000,
    });
  });

  it('names the days a long view up to now covers', () => {
    const day = 86_400_000;
    const b = Date.now();
    const view = { a: b - 10 * day, b };
    const { rerender } = render(
      <TimeRangeStrip {...props({ view, bucketMs: day, nameSpan: true })} />,
    );
    expect(reading()).toMatch(/^[^,:]+ to now, 1-day bars/);
    rerender(<TimeRangeStrip {...props({ view, bucketMs: day })} />);
    expect(reading()).toMatch(/^1-day bars/);
  });

  it('names each day once and drops a label that would be cut', () => {
    const day = 86_400_000;
    const labelsAt = (width: number, days: number) => {
      vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockReturnValue(
        new DOMRect(0, 0, width, 80),
      );
      const b = Date.now();
      const view = render(
        <TimeRangeStrip
          {...props({ view: { a: b - days * day, b }, bucketMs: day / 4 })}
        />,
      );
      const labels = [...plot().querySelectorAll('span.text-caption')].map(
        (label) => ({
          text: label.textContent ?? '',
          left: Number.parseFloat((label as HTMLElement).style.left),
        }),
      );
      view.unmount();
      return labels;
    };
    for (const width of [358, 1152, 1312, 1640]) {
      for (const days of [3, 7, 9]) {
        const labels = labelsAt(width, days);
        const texts = labels.map(({ text }) => text);
        expect(new Set(texts).size, `${width}px, ${days}d`).toBe(texts.length);
        expect(texts.join(), `${width}px, ${days}d`).not.toMatch(/:/);
        expect(labels.length).toBeGreaterThan(1);
        for (const { text, left } of labels) {
          expect(left + text.length * 6).toBeLessThan(width);
        }
      }
    }
  });

  it('offers a retry when the chart could not be loaded', () => {
    const onRetry = vi.fn();
    render(<TimeRangeStrip {...props({ failed: true, onRetry })} />);
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(onRetry).toHaveBeenCalledOnce();
  });
});
