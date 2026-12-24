import { Fragment, type ReactNode } from 'react';
import type { VerdictTone } from '../../lib/limitVerdict';
import { cx } from '../ui/primitives';

const TONE_TEXT: Record<VerdictTone, string> = {
  neutral: 'text-text',
  warn: 'text-warn-text',
  bad: 'text-danger-text',
};

export interface StatusPart {
  text: ReactNode;
  tone?: VerdictTone;
}

/** The one status line under an object's title; toned parts carry the news. */
export function StatusSentence({
  parts,
  className,
}: {
  parts: readonly StatusPart[];
  className?: string;
}) {
  if (parts.length === 0) return null;
  return (
    <p className={cx('max-w-[65ch] text-body text-text-muted', className)}>
      {parts.map((part, index) => (
        <Fragment key={index}>
          {index > 0 ? ' ' : null}
          <span
            className={
              part.tone && part.tone !== 'neutral'
                ? cx('font-medium', TONE_TEXT[part.tone])
                : undefined
            }
          >
            {part.text}
          </span>
        </Fragment>
      ))}
    </p>
  );
}
