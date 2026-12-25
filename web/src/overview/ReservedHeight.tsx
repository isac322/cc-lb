import {
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';

const HEIGHTS_KEY = 'cclb.overview.heights';
type Heights = Record<string, readonly [width: number, height: number]>;

function readHeights(): Heights {
  try {
    const stored: unknown = JSON.parse(
      window.localStorage.getItem(HEIGHTS_KEY) ?? '{}',
    );
    return stored && typeof stored === 'object' ? (stored as Heights) : {};
  } catch {
    return {};
  }
}

/**
 * Room for a part of the page while it loads: as much as it took last time at
 * this width, else as much as its placeholder takes. So the sections below
 * stay where they are when it arrives.
 */
export function ReservedHeight({
  id,
  loading,
  measured = true,
  keep = false,
  children,
}: {
  /** Names the part, e.g. "openai:limits". */
  id: string;
  loading: boolean;
  /** False while its height says nothing about the next visit. */
  measured?: boolean;
  /** Content that turns out shorter keeps the room it was given. */
  keep?: boolean;
  children: ReactNode;
}) {
  const body = useRef<HTMLDivElement>(null);
  const [reserved, setReserved] = useState<number>();
  const [remembered, setRemembered] = useState(false);
  useLayoutEffect(() => {
    if (!loading || !body.current) return;
    const { offsetWidth, offsetHeight } = body.current;
    const last = readHeights()[id];
    const known = last?.[0] === offsetWidth;
    setRemembered(known);
    setReserved(known ? last[1] : offsetHeight);
    // Every time: the placeholder can change once the page knows its width.
  });
  useEffect(() => {
    if (loading || !measured || !body.current) return;
    const { offsetWidth, offsetHeight } = body.current;
    const heights = readHeights();
    const last = heights[id];
    if (last?.[0] === offsetWidth && last[1] === offsetHeight) return;
    try {
      window.localStorage.setItem(
        HEIGHTS_KEY,
        JSON.stringify({ ...heights, [id]: [offsetWidth, offsetHeight] }),
      );
    } catch {
      // Storage can be unavailable; the next visit reserves the usual room.
    }
  });
  return (
    <div
      style={
        loading && remembered
          ? { height: reserved, overflow: 'hidden' }
          : keep && !loading
            ? { minHeight: reserved }
            : undefined
      }
    >
      <div ref={body} className="flow-root">
        {children}
      </div>
    </div>
  );
}
