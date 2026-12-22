import { Check, Copy } from 'lucide-react';
import { type ReactNode, useId, useState } from 'react';
import { useCopyButton } from '../../lib/useCopyButton';
import { Button, cx, IconButton } from '../ui/primitives';

function CopyIcon({ copied }: { copied: boolean }) {
  const Icon = copied ? Check : Copy;
  return <Icon aria-hidden="true" strokeWidth={1.75} />;
}

/** A labelled machine string with one copy button. The value wraps, never clips. */
export function CopyField({
  label,
  value,
  note,
  hideLabel = false,
  className,
}: {
  label: string;
  value: string;
  note?: ReactNode;
  /** Keep the label for assistive tech only, when a heading already names it. */
  hideLabel?: boolean;
  className?: string;
}) {
  const { copied, copy } = useCopyButton();
  const id = useId();
  return (
    <div className={cx('flex min-w-0 flex-col gap-1.5', className)}>
      <div
        id={id}
        className={hideLabel ? 'sr-only' : 'text-label text-text-muted'}
      >
        {label}
      </div>
      {/* biome-ignore lint/a11y/useSemanticElements: groups a value with its button, not form controls. */}
      <div
        role="group"
        aria-labelledby={id}
        className="flex items-center gap-1 surface-raise rounded-md pl-3"
      >
        <code className="min-w-0 flex-1 py-1.5 font-mono text-[0.78125rem] leading-5 text-text [overflow-wrap:anywhere]">
          {value}
        </code>
        <IconButton
          label={`Copy ${label}`}
          className="self-start"
          onClick={() => void copy(value, label)}
        >
          <CopyIcon copied={copied} />
        </IconButton>
      </div>
      {note != null ? (
        <div className="text-caption text-text-faint">{note}</div>
      ) : null}
    </div>
  );
}

/**
 * Multi-line text to read or copy. The scroll area is focusable and named,
 * so the keyboard can scroll it; long text opens in place.
 */
export function CodeBlock({
  label,
  code,
  copyValue,
  copyLabel,
  maxLines = 12,
  wrap = false,
  actions,
  className,
}: {
  label: string;
  code: string;
  /** Text to copy when it differs from what is shown. */
  copyValue?: string;
  copyLabel?: string;
  maxLines?: number;
  wrap?: boolean;
  actions?: ReactNode;
  className?: string;
}) {
  const { copied, copy } = useCopyButton();
  const [expanded, setExpanded] = useState(false);
  const labelId = useId();
  const bodyId = useId();
  const lines = code.replace(/\n$/, '').split('\n').length;
  const long = lines > maxLines;
  return (
    <figure className={cx('m-0 min-w-0 surface-raise rounded-md', className)}>
      <figcaption className="flex min-h-10 flex-wrap items-center gap-x-2 pr-1 pl-4">
        <span
          id={labelId}
          className="min-w-0 flex-1 py-2 text-label text-text-muted"
        >
          {label}
        </span>
        {actions}
        <Button
          variant="ghost"
          aria-label={copyLabel ?? `Copy ${label}`}
          iconLeft={<CopyIcon copied={copied} />}
          onClick={() => void copy(copyValue ?? code, label)}
        >
          {copied ? 'Copied' : 'Copy'}
        </Button>
      </figcaption>
      <section
        id={bodyId}
        aria-labelledby={labelId}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: a scroll area must be reachable by keyboard.
        tabIndex={0}
        className="overflow-auto rounded-md px-4 pb-4 focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
        style={{
          maxHeight:
            long && !expanded ? `${maxLines * 1.25 + 0.5}rem` : undefined,
        }}
      >
        <pre
          className={cx(
            'm-0 font-mono text-[0.78125rem] leading-5 text-text',
            wrap
              ? 'whitespace-pre-wrap [overflow-wrap:anywhere]'
              : 'w-max min-w-full',
          )}
        >
          {code}
        </pre>
      </section>
      {long ? (
        <div className="border-t border-subtle px-1 py-1">
          <Button
            variant="ghost"
            aria-expanded={expanded}
            aria-controls={bodyId}
            onClick={() => setExpanded((open) => !open)}
          >
            {expanded ? 'Show less' : `Show all ${lines} lines`}
          </Button>
        </div>
      ) : null}
    </figure>
  );
}
