import { Check } from 'lucide-react';
import { cx } from '../ui/primitives';

export interface StepListItem {
  id: string;
  label: string;
  /** Short result of a finished step, e.g. the chosen provider. */
  summary?: string;
  disabled?: boolean;
  /** Passed with values missing: it keeps its number instead of a check. */
  incomplete?: boolean;
}

/**
 * Numbered progress of a wizard. Finished steps are buttons when `onSelect`
 * is given. Narrow containers write "Step 2 of 4, Method" above the numbers,
 * so any number of steps keeps full touch targets.
 */
export function StepList({
  steps,
  current,
  onSelect,
  ariaLabel = 'Progress',
  className,
}: {
  steps: readonly StepListItem[];
  current: string;
  onSelect?: (id: string) => void;
  ariaLabel?: string;
  className?: string;
}) {
  const currentIndex = steps.findIndex((step) => step.id === current);
  return (
    <nav aria-label={ariaLabel} className={cx('@container', className)}>
      <p
        aria-hidden="true"
        className="mb-1 text-body text-text-muted @lg:hidden"
      >
        {`Step ${currentIndex + 1} of ${steps.length}, `}
        <span className="font-medium text-text">
          {steps[currentIndex]?.label}
        </span>
      </p>
      <ol className="flex flex-wrap items-center gap-1 @xs:gap-2 @lg:gap-3">
        {steps.map((step, index) => {
          const passed = index < currentIndex;
          const done = passed && !step.incomplete;
          const active = index === currentIndex;
          const canSelect = passed && onSelect != null && !step.disabled;
          const content = (
            <>
              <span
                aria-hidden="true"
                className={cx(
                  'inline-flex size-6 shrink-0 items-center justify-center rounded-full text-caption font-medium tabular-nums',
                  active
                    ? 'bg-text text-bg'
                    : done
                      ? 'bg-raise-2 text-text'
                      : 'border border-subtle-strong text-text-faint',
                )}
              >
                {done ? (
                  <Check className="size-3.5" strokeWidth={2} />
                ) : (
                  index + 1
                )}
              </span>
              <span
                className={cx(
                  'min-w-0 text-left text-body @max-lg:sr-only',
                  active ? 'font-medium text-text' : 'text-text-muted',
                )}
              >
                <span className="sr-only">{`Step ${index + 1} of ${steps.length}: `}</span>
                {step.label}
                {done ? <span className="sr-only">, done</span> : null}
                {done && step.summary ? (
                  <span className="block text-caption text-text-faint">
                    {step.summary}
                  </span>
                ) : null}
              </span>
            </>
          );
          return (
            <li
              key={step.id}
              aria-current={active ? 'step' : undefined}
              className="flex min-w-0 items-center gap-2 @lg:gap-3"
            >
              {index > 0 ? (
                <span
                  aria-hidden="true"
                  className="hidden h-px w-3 shrink-0 bg-border-strong @xs:block @lg:w-6"
                />
              ) : null}
              {canSelect ? (
                <button
                  type="button"
                  className="press flex min-h-11 min-w-0 items-center gap-2 rounded-sm hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 @max-lg:min-w-11 @max-lg:justify-center lg:min-h-8"
                  onClick={() => onSelect(step.id)}
                >
                  {content}
                </button>
              ) : (
                <span className="flex min-h-11 min-w-0 items-center gap-2 @max-lg:min-w-8 @max-lg:justify-center lg:min-h-8">
                  {content}
                </span>
              )}
            </li>
          );
        })}
      </ol>
    </nav>
  );
}
