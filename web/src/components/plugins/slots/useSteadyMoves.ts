import { type MouseEvent, useRef } from 'react';

const SAME_SPOT_PX = 4;

/**
 * Put on `onClickCapture` around a `ChainPath`. After a step moved, the arrow
 * of its neighbour lies under the pointer: a second click there moves the same
 * step on instead of swapping the two back.
 */
export function useSteadyMoves() {
  const last = useRef<{ label: string; x: number; y: number } | null>(null);
  return (event: MouseEvent<HTMLElement>) => {
    // Keyboard and scripted clicks have no place.
    if (event.detail === 0) return;
    const target = event.target instanceof Element ? event.target : null;
    const label = target?.closest('button')?.getAttribute('aria-label');
    if (!label || !/^Move .+ (up|down)$/.test(label)) {
      last.current = null;
      return;
    }
    const { clientX: x, clientY: y } = event;
    const before = last.current;
    if (
      before &&
      before.label !== label &&
      Math.abs(before.x - x) <= SAME_SPOT_PX &&
      Math.abs(before.y - y) <= SAME_SPOT_PX
    ) {
      event.preventDefault();
      event.stopPropagation();
      event.currentTarget
        .querySelector<HTMLElement>(
          `button[aria-label="${CSS.escape(before.label)}"]`,
        )
        ?.click();
      return;
    }
    last.current = { label, x, y };
  };
}
