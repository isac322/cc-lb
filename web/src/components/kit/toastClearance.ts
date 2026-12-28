import { type RefObject, useEffect } from 'react';
import { useSonner } from 'sonner';

interface Box {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

const GAP = 12;

/**
 * How far a toast has to rise so that it covers none of the `obstacles`
 * (drawer footers, paging, the save bar).
 */
export function toastLift(toast: Box, obstacles: readonly Box[]): number {
  let lift = 0;
  const fromBottom = [...obstacles].sort((a, b) => b.bottom - a.bottom);
  for (const box of fromBottom) {
    const beside = box.right <= toast.left || box.left >= toast.right;
    const above = box.bottom <= toast.top - lift;
    const below = box.top >= toast.bottom - lift;
    if (!beside && !above && !below) lift = toast.bottom - box.top + GAP;
  }
  // Never out of the window.
  return Math.min(lift, Math.max(0, toast.top - GAP));
}

/** The toasts behind the front one show 14px each. */
const STACK_PEEK = 28;

/**
 * Keeps toasts off every visible element with `data-toast-clear`, by setting
 * `--toast-lift` on the layer that holds the toaster.
 */
export function useToastClearance(layerRef: RefObject<HTMLElement | null>) {
  const { toasts } = useSonner();
  const active = toasts.length > 0;
  useEffect(() => {
    const layer = layerRef.current;
    if (!active || !layer) return;
    let frame = 0;
    let lift = 0;
    const measure = () => {
      frame = 0;
      const list = layer.querySelector<HTMLElement>('[data-sonner-toaster]');
      if (!list) return;
      const { left, right, bottom } = list.getBoundingClientRect();
      const rest = bottom + lift;
      const height =
        Number.parseFloat(
          list.style.getPropertyValue('--front-toast-height'),
        ) || 0;
      const obstacles = [
        ...document.querySelectorAll<HTMLElement>('[data-toast-clear]'),
      ]
        .filter((element) => element.checkVisibility?.() ?? true)
        .map((element) => element.getBoundingClientRect());
      const next = toastLift(
        { left, right, bottom: rest, top: rest - height - STACK_PEEK },
        obstacles,
      );
      if (next === lift) return;
      lift = next;
      layer.style.setProperty('--toast-lift', `${next}px`);
    };
    const schedule = () => {
      if (frame === 0) frame = requestAnimationFrame(measure);
    };
    schedule();
    const content = new MutationObserver(schedule);
    content.observe(document.body, { childList: true, subtree: true });
    // A drawer reaches its place at the end of its transition.
    document.addEventListener('transitionend', schedule, true);
    document.addEventListener('scroll', schedule, {
      capture: true,
      passive: true,
    });
    window.addEventListener('resize', schedule);
    return () => {
      cancelAnimationFrame(frame);
      content.disconnect();
      document.removeEventListener('transitionend', schedule, true);
      document.removeEventListener('scroll', schedule, true);
      window.removeEventListener('resize', schedule);
    };
  }, [active, layerRef]);
}
