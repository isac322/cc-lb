import { type ReactNode, useEffect, useState } from 'react';
import { cx } from '../ui/primitives';

const LONGEST_WAIT_MS = 5_000;

/**
 * Sections that show once everything above it has its final height,
 * so they never move under the reader. They ask for their data meanwhile and
 * keep their room; once shown they stay. An answer that takes too long is not
 * worth an empty page: then they show, and may still move.
 */
export function Settled({
  when,
  className = 'gap-16',
  children,
}: {
  when: boolean;
  /** The space between the sections; that of a page's `SectionStack`. */
  className?: string;
  children: ReactNode;
}) {
  const [shown, setShown] = useState(when);
  if (when && !shown) setShown(true);
  useEffect(() => {
    if (shown) return;
    const timer = setTimeout(() => setShown(true), LONGEST_WAIT_MS);
    return () => clearTimeout(timer);
  }, [shown]);
  return (
    <div
      className={cx('flex min-w-0 flex-col', className)}
      style={shown || when ? undefined : { visibility: 'hidden' }}
    >
      {children}
    </div>
  );
}
