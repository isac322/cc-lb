import { Radio, RadioGroup, RadioIndicator } from '@ui-sdk/react/radio';
import { Check, ChevronRight, Copy } from 'lucide-react';
import { type FocusEvent, Fragment, type ReactNode, useState } from 'react';
import { flushSync } from 'react-dom';
import { useCopyButton } from '../../../lib/useCopyButton';
import { cx, IconButton } from '../../ui/primitives';

/** A long address or subject breaks at a separator, not inside a word. */
export function Breakable({ text }: { text: string }) {
  return text.split(/(?<=[:/@])(?!\/)|(?=\.)/).map((part, index) => (
    <Fragment key={index}>
      {index > 0 ? <wbr /> : null}
      {part}
    </Fragment>
  ));
}

/** A machine string people copy, on the text line it belongs to. */
export function CopyValue({
  value,
  label,
  className,
}: {
  value: string;
  label: string;
  /** Styles the value, for example to keep it on one line. */
  className?: string;
}) {
  const { copied, copy } = useCopyButton();
  return (
    <span className="inline-flex max-w-full min-w-0 items-center gap-1">
      <span
        className={cx(
          'min-w-0 font-mono text-data text-text [overflow-wrap:anywhere]',
          className,
        )}
      >
        {value}
      </span>
      <IconButton
        label={`Copy ${label}`}
        className="-my-3 lg:-my-1.5 lg:h-7 lg:w-7"
        onClick={() => void copy(value, label)}
      >
        {copied ? <Check strokeWidth={1.75} /> : <Copy strokeWidth={1.75} />}
      </IconButton>
    </span>
  );
}

/**
 * Closed by default; the closed line can say what is inside. It can be nested, so
 * its words follow their own summary, not any open ancestor.
 */
export function Disclosure({
  title,
  summary,
  open,
  onOpenChange,
  children,
}: {
  title: string;
  summary?: ReactNode;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  children: ReactNode;
}) {
  return (
    <details
      open={open}
      onToggle={(event) => onOpenChange(event.currentTarget.open)}
      className="min-w-0"
    >
      <summary className="group/line flex min-h-11 cursor-pointer list-none items-center justify-between gap-4 rounded-sm focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8 [&::-webkit-details-marker]:hidden">
        <span className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-0.5">
          <span className="text-title-card text-text">{title}</span>
          {summary ? (
            <span className="min-w-0 text-body text-text-faint [overflow-wrap:anywhere] [details[open]>summary_&]:hidden">
              {summary}
            </span>
          ) : null}
        </span>
        <span
          aria-hidden="true"
          className="inline-flex shrink-0 items-center gap-1 text-body-sm text-text-muted transition-colors group-hover/line:text-text"
        >
          <span className="[details[open]>summary_&]:hidden">Show</span>
          <span className="hidden [details[open]>summary_&]:inline">Hide</span>
          <ChevronRight
            strokeWidth={1.75}
            className="size-3 transition-transform duration-150 [details[open]>summary_&]:rotate-90 motion-reduce:transition-none"
          />
        </span>
      </summary>
      <div className="flex flex-col gap-5 pt-3 pb-1">{children}</div>
    </details>
  );
}

export interface Choice<T extends string> {
  value: T;
  label: string;
  description?: ReactNode;
}

/** Radio rows, with a line under the name where it needs one. */
export function ChoiceList<T extends string>({
  ariaLabel,
  value,
  onChange,
  options,
  disabled = false,
}: {
  ariaLabel: string;
  value: T;
  onChange: (value: T) => void;
  options: readonly Choice<T>[];
  disabled?: boolean;
}) {
  return (
    <RadioGroup
      aria-label={ariaLabel}
      value={value}
      disabled={disabled}
      onValueChange={(next) => {
        if (next && next !== value) onChange(next as T);
      }}
      className="flex flex-col"
    >
      {options.map((option) => (
        <label
          key={option.value}
          className={cx(
            'flex min-h-11 items-start gap-3 py-2',
            disabled ? 'cursor-not-allowed' : 'cursor-pointer',
          )}
        >
          <Radio
            value={option.value}
            className="mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-full border border-subtle-strong transition-colors data-[checked]:border-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
          >
            <RadioIndicator className="size-2 rounded-full bg-accent" />
          </Radio>
          <span className="min-w-0">
            <span className="block text-body font-medium text-text">
              {option.label}
            </span>
            {option.description ? (
              <span className="block text-body-sm text-text-muted">
                {option.description}
              </span>
            ) : null}
          </span>
        </label>
      ))}
    </RadioGroup>
  );
}

/** Which errors are on screen: a field's own after blur, all after submit. */
export function useShownErrors() {
  const [touched, setTouched] = useState<ReadonlySet<string>>(new Set());
  const [all, setAll] = useState(false);
  return {
    show: (field: string, error: string | undefined) =>
      all || touched.has(field) ? error : undefined,
    // Leaving a field for a button shows nothing yet: a new line of text would
    // move the button away from under the pointer before the click lands.
    touch: (field: string, { relatedTarget }: FocusEvent) => {
      if (
        relatedTarget instanceof Element &&
        relatedTarget.closest('button:not([role="combobox"])')
      ) {
        return;
      }
      setTouched((prev) => (prev.has(field) ? prev : new Set(prev).add(field)));
    },
    showAll: () => setAll(true),
  };
}

export type ShownErrors = ReturnType<typeof useShownErrors>;

/** Focuses the first field that is marked on screen. */
export function focusMarkedField(root: HTMLElement | null) {
  root?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
}

/** After a refused save: draws the marks just set, then focuses the first. */
export function focusFirstError(root: HTMLElement | null) {
  flushSync(() => {});
  focusMarkedField(root);
}
