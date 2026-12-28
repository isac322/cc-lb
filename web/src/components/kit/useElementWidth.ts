import { useCallback, useState } from 'react';

function textScale(): number {
  const size = Number.parseFloat(
    getComputedStyle(document.documentElement).fontSize,
  );
  return size > 0 ? size / 16 : 1;
}

/**
 * Content width of an element in CSS pixels, 0 until it is on the page, and
 * the text scale (2 at 200 % text). Layout thresholds compare `width / scale`.
 * The ref follows elements that mount later than their component.
 */
export function useElementWidth<T extends HTMLElement>() {
  const [width, setWidth] = useState(0);
  const [scale, setScale] = useState(1);
  const ref = useCallback((element: T | null) => {
    if (!element) return;
    setWidth(Math.floor(element.getBoundingClientRect().width));
    setScale(textScale());
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(([entry]) => {
      if (!entry) return;
      setWidth(Math.floor(entry.contentRect.width));
      setScale(textScale());
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  return [ref, width, scale] as const;
}

/** Below Tailwind's `sm`: the phone forms of the filter and range controls. */
export const PHONE_QUERY = '(max-width: 639.98px)';
