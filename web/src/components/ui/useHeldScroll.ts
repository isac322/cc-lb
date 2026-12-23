import { type RefObject, useCallback, useEffect, useRef } from 'react';

// How long a chosen place is held while content above it loads.
const HOLD_MS = 8_000;
const INPUTS = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;

/**
 * Scrolls to a place inside `bodyRef` and keeps it there while late content
 * above pushes it away, until the reader scrolls, taps or types.
 */
export function useHeldScroll(bodyRef: RefObject<HTMLElement | null>) {
  const held = useRef<{ element: HTMLElement; until: number } | null>(null);

  const hold = useCallback((element: HTMLElement) => {
    held.current = { element, until: performance.now() + HOLD_MS };
    element.scrollIntoView({ block: 'start' });
  }, []);

  useEffect(() => {
    const body = bodyRef.current;
    if (!body || typeof ResizeObserver === 'undefined') return;
    const release = () => {
      held.current = null;
    };
    const observer = new ResizeObserver(() => {
      if (!held.current) return;
      if (performance.now() > held.current.until) release();
      else held.current.element.scrollIntoView({ block: 'start' });
    });
    observer.observe(body);
    for (const input of INPUTS) {
      window.addEventListener(input, release, { capture: true, passive: true });
    }
    return () => {
      observer.disconnect();
      for (const input of INPUTS) {
        window.removeEventListener(input, release, { capture: true });
      }
    };
  }, [bodyRef]);

  return { hold, held };
}
