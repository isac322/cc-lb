/** A part of a whole. The figure always stands beside it in text. */
export function ShareBar({ fraction }: { fraction: number }) {
  const width = Math.min(1, Math.max(0, fraction)) * 100;
  return (
    <span
      aria-hidden="true"
      className="block h-1.5 w-full overflow-hidden rounded-xs bg-progress-track forced-colors:border forced-colors:border-[CanvasText]"
    >
      <span
        className="block h-full bg-text-muted forced-colors:bg-[CanvasText]"
        style={{ width: `${width}%`, minWidth: fraction > 0 ? 2 : 0 }}
      />
    </span>
  );
}
