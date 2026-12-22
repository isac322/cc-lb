import { getSessionColor } from '../../lib/colors';

import { cx } from './primitives';

const DASH = '—';

type CompactVariant = '9col' | '10col';

const CHIP_COMPACT_CLASSES: Record<CompactVariant, string> = {
  '10col': '@min-[43.25rem]/events:@max-[64.25rem]/events:gap-1',
  '9col': '@min-[43.25rem]/events:@max-[57.5rem]/events:gap-1',
};

/**
 * A session id behind an 8px dot in the session's own hue, so rows of one
 * session group at a glance. The text stays neutral ink. The id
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
  const head = sessionId.length <= 8 ? sessionId : sessionId.slice(0, -4);
  const tail = sessionId.length <= 8 ? '' : sessionId.slice(-4);
  return (
    <span
      title={sessionId}
      className={cx(
        'inline-flex h-5 max-w-full min-w-0 items-center gap-1.5 font-mono text-data text-text-muted tabular-nums leading-none whitespace-nowrap',
        compactVariant && CHIP_COMPACT_CLASSES[compactVariant],
      )}
    >
      <span
        aria-hidden="true"
        className="size-2 shrink-0 rounded-full forced-color-adjust-none"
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
