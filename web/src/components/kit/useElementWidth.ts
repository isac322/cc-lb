import { useCallback, useState } from 'react';

/**
 * Content width of an element in CSS pixels; 0 until it is on the page. The
 * ref follows elements that mount later than their component.
 */
export function useElementWidth<T extends HTMLElement>() {
  const [width, setWidth] = useState(0);
  const ref = useCallback((element: T | null) => {
    if (!element) return;
    setWidth(Math.floor(element.getBoundingClientRect().width));
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry) setWidth(Math.floor(entry.contentRect.width));
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  return [ref, width] as const;
}

/** Below Tailwind's `sm`: the phone forms of the filter and range controls. */
export const PHONE_QUERY = '(max-width: 639.98px)';
