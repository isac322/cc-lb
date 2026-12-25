import { cx, Hint } from '../components/ui/primitives';

/**
 * A shortened figure. Every digit of it opens on hover, on focus and on a tap;
 * in a table row, which has its own Tab stop and click, on Enter instead.
 */
export function ExactFigure({
  text,
  exact,
  inRow = false,
  className,
}: {
  text: string;
  exact: string;
  inRow?: boolean;
  className?: string;
}) {
  if (text === exact) return <>{text}</>;
  return (
    <Hint
      label={exact}
      openOnFocus={!inRow}
      openOnActivate
      stopClickPropagation={!inRow}
      ignoreMouseClick={inRow}
    >
      <button
        type="button"
        {...(inRow ? { 'data-row-click': '' } : {})}
        className={cx(
          'cursor-help rounded-xs tabular-nums focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
          className,
        )}
      >
        {text}
        <span className="sr-only">{` (${exact})`}</span>
      </button>
    </Hint>
  );
}
