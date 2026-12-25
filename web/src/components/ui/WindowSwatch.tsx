import { windowColor } from '../../lib/colors';
import { cx } from './primitives';

/** The square in a quota window's colour that stands beside its name. */
export function WindowSwatch({
  window,
  className,
}: {
  window: string;
  className?: string;
}) {
  return (
    <span
      aria-hidden="true"
      className={cx(
        'inline-block size-2.5 shrink-0 rounded-xs forced-color-adjust-none',
        className,
      )}
      data-window={window}
      style={{ backgroundColor: windowColor(window) }}
    />
  );
}
