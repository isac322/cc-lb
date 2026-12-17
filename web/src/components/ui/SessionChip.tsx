import { getSessionColor } from '../../lib/colors';

import { cx } from './primitives';

const DASH = '—';

type CompactVariant = '9col' | '10col';

const CHIP_COMPACT_CLASSES = {
  '10col': {
    root: '@min-[43.25rem]/events:@max-[64.25rem]/events:gap-0.5 @min-[43.25rem]/events:@max-[64.25rem]/events:px-1',
    dot: '@min-[43.25rem]/events:@max-[52rem]/events:hidden',
  },
  '9col': {
    root: '@min-[43.25rem]/events:@max-[57.5rem]/events:gap-0.5 @min-[43.25rem]/events:@max-[57.5rem]/events:px-1',
    dot: '@min-[43.25rem]/events:@max-[57.5rem]/events:hidden',
  },
} as const satisfies Record<CompactVariant, { root: string; dot: string }>;

/**
 * A session id as a chip in the session's own hue (tint, dot and id text), so
 * rows of one session group at a glance and different sessions differ. The id
 * shows whole while it fits; in less room it middle-truncates — the head span
 * takes the ellipsis while the tail span always holds the last characters —
 * so a chip keeps both ends of the id at any width. The full id stays in the
 * title.
 */
export function SessionChip({
  sessionId,
  compactVariant,
  colorKey,
}: {
  sessionId: string | null;
  compactVariant?: CompactVariant;
  colorKey?: string;
}) {
  if (!sessionId) {
    return <span className="text-text-faint">{DASH}</span>;
  }
  const color = getSessionColor(colorKey ?? sessionId);
  const compact =
    compactVariant == null ? null : CHIP_COMPACT_CLASSES[compactVariant];
  const head = sessionId.length <= 8 ? sessionId : sessionId.slice(0, -4);
  const tail = sessionId.length <= 8 ? '' : sessionId.slice(-4);
  return (
    <span
      title={sessionId}
      className={cx(
        'inline-flex h-5 max-w-full min-w-0 items-center gap-1 px-1.5 rounded-sm font-mono text-data tabular-nums leading-none whitespace-nowrap',
        compact?.root,
      )}
      style={{ backgroundColor: color.bg, color: color.text }}
    >
      <span
        aria-hidden="true"
        className={cx('h-1.5 w-1.5 rounded-full shrink-0', compact?.dot)}
        style={{ backgroundColor: color.mark }}
      />
      <span className="flex min-w-0">
        <span className="truncate">{head}</span>
        {tail === '' ? null : (
          <span data-slot="session-tail" className="shrink-0">
            {tail}
          </span>
        )}
      </span>
    </span>
  );
}
