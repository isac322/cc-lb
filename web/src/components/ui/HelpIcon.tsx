import { HelpCircle, TriangleAlert } from 'lucide-react';
import type { ReactNode } from 'react';
import { cx, Hint } from './primitives';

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
  touchTarget = 'compact',
}: {
  readonly label: string;
  readonly text: ReactNode;
  readonly tone?: 'help' | 'warn';
  readonly openOnFocus?: boolean;
  readonly touchTarget?: 'compact' | 'comfortable';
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
          // Compact (24px-tall) avoids covering adjacent legend rows ~26px apart;
          // comfortable gives full 44x44 touch targets in roomy detail sections.
          "relative inline-flex h-4 w-4 shrink-0 cursor-help items-center justify-center rounded-sm transition-colors after:absolute after:-inset-1.5 after:content-[''] hover:bg-overlay-5 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1",
          touchTarget === 'comfortable'
            ? 'max-md:h-11 max-md:w-11 max-md:-my-3.5'
            : 'max-md:h-6 max-md:w-7 max-md:-my-1',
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
