import { Fragment, type ReactNode } from 'react';
import type { VerdictTone } from '../../lib/limitVerdict';
import { secondLimit, type UpstreamState } from '../../lib/upstreamState';
import { cx } from '../ui/primitives';

export const TONE_TEXT: Record<VerdictTone, string> = {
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
    <p className={cx('max-w-[75ch] text-body text-text-muted', className)}>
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

const lowerFirst = (text: string) =>
  text.charAt(0).toLowerCase() + text.slice(1);

/** What to say about an upstream: off, then its faults, then its closest limit. */
export function upstreamStatusParts(state: UpstreamState): StatusPart[] {
  if (state.off) return [{ text: 'Turned off. It serves no requests.' }];
  if (state.faults.length > 0) {
    return state.faults.map((fault) => ({
      text: `${fault.cause}.${fault.effect ? ` ${fault.effect}.` : ''}`,
      tone: fault.severity,
    }));
  }
  if (!state.closest) return [];
  const { name, verdict } = state.closest;
  const caption = verdict.caption ? `, ${lowerFirst(verdict.caption)}` : '';
  const second = secondLimit(state);
  return [
    {
      text: `${name.full}: ${lowerFirst(verdict.title)}${caption}.`,
      tone: verdict.tone,
    },
    ...(second ? [{ text: `${second.name.short}${second.words}.` }] : []),
  ];
}
