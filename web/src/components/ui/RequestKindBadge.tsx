import { requestKindBadgeText, requestKindTone } from '../../lib/requestKind';
import { cx } from './primitives';

/** The request kind as a neutral tag; an unrecognized kind gets a dashed edge. */
export function RequestKindBadge({
  requestKind,
}: {
  requestKind: string | null | undefined;
}) {
  const text = requestKindBadgeText(requestKind);
  if (text == null) return <span className="text-text-faint">—</span>;
  const rawKind = requestKind!.trim();
  const { kind } = requestKindTone(rawKind);
  return (
    <span
      data-request-kind=""
      title={rawKind}
      className={cx(
        'inline-flex min-h-5 max-w-full shrink-0 items-center rounded-sm px-1.5 text-caption text-text-muted',
        kind === 'main' || kind === 'hue'
          ? 'bg-overlay-5'
          : 'border border-dashed border-border-strong',
      )}
    >
      <span className="truncate">{text}</span>
    </span>
  );
}
