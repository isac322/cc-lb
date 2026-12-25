import { type RefObject, useLayoutEffect, useState } from 'react';

/** Whether the content of a scrolling box is larger than the box. */
export function useOverflows(
  ref: RefObject<HTMLElement | null>,
  axis: 'x' | 'y',
): boolean {
  const [overflows, setOverflows] = useState(false);
  useLayoutEffect(() => {
    const box = ref.current;
    if (!box || typeof ResizeObserver === 'undefined') return;
    const measure = () =>
      setOverflows(
        axis === 'x'
          ? box.scrollWidth > box.clientWidth + 1
          : box.scrollHeight > box.clientHeight + 1,
      );
    const sizes = new ResizeObserver(measure);
    const observe = () => {
      sizes.disconnect();
      sizes.observe(box);
      for (const child of box.children) sizes.observe(child);
      measure();
    };
    const content = new MutationObserver(observe);
    content.observe(box, { childList: true });
    observe();
    return () => {
      sizes.disconnect();
      content.disconnect();
    };
  }, [ref, axis]);
  return overflows;
}
