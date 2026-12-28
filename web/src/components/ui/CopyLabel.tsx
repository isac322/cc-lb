import { cx } from './primitives';

/** The words of a copy button. It is as wide as the longer of the two. */
export function CopyLabel({
  copied,
  label = 'Copy',
  done = 'Copied',
}: {
  copied: boolean;
  label?: string;
  done?: string;
}) {
  return (
    <span className="grid text-left *:[grid-area:1/1]">
      {[label, done].map((text, index) => {
        const shown = copied === (index === 1);
        return (
          <span
            key={text}
            aria-hidden={!shown || undefined}
            className={cx(!shown && 'invisible')}
          >
            {text}
          </span>
        );
      })}
    </span>
  );
}
