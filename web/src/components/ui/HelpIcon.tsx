import { HelpCircle, TriangleAlert } from 'lucide-react';
import type { ReactNode } from 'react';
import { cx, HELP_BUTTON_CLASS, Hint } from './primitives';

/**
 * A small focusable icon that reveals supporting detail on hover, focus or
 * a tap.
 * `help` explains a figure; `warn` flags a caveat (stale or missing data)
 * without spending a caption line on it.
 */
export function HelpIcon({
  label,
  text,
  tone = 'help',
  openOnFocus = true,
}: {
  readonly label: string;
  readonly text: ReactNode;
  readonly tone?: 'help' | 'warn';
  readonly openOnFocus?: boolean;
}) {
  const Icon = tone === 'warn' ? TriangleAlert : HelpCircle;
  return (
    <Hint
      label={
        <span className="block max-w-72 whitespace-normal leading-5">
          {text}
        </span>
      }
      side="top"
      openOnFocus={openOnFocus}
      openOnActivate
    >
      <button
        type="button"
        aria-label={label}
        className={cx(
          HELP_BUTTON_CLASS,
          tone === 'warn'
            ? 'text-warn-text'
            : 'text-text-faint hover:text-text',
        )}
        data-slot={tone === 'warn' ? 'warn-hint' : 'help-hint'}
      >
        <Icon aria-hidden="true" className="h-3.5 w-3.5" />
      </button>
    </Hint>
  );
}
