import { NumberInput, NumberInputControl } from '@ui-sdk/react/number-input';
import { Plus, Trash2 } from 'lucide-react';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import { useLocale } from '../../lib/locale';
import type { LimitKind, PrincipalDefaultLimit } from '../../lib/queries';
import { Button, cx, Field, IconButton, INPUT_CLASS } from '../ui/primitives';
import { Select } from '../ui/Select';
import { DURATION_UNITS, UnitNumberField } from './UnitNumberField';

export const PENDING_INPUT_CLASS =
  'disabled:cursor-not-allowed disabled:border-subtle disabled:text-text-faint';

export const LIMIT_KIND_OPTIONS: { value: LimitKind; label: string }[] = [
  { value: 'requests', label: 'Requests' },
  { value: 'input_tokens', label: 'Input tokens' },
  { value: 'output_tokens', label: 'Output tokens' },
  { value: 'total_tokens', label: 'Total tokens' },
  { value: 'cost_usd', label: 'Cost (USD)' },
  { value: 'concurrent', label: 'Requests at once' },
];

const LIMIT_KIND_LABEL: Record<LimitKind, string> = LIMIT_KIND_OPTIONS.reduce(
  (acc, opt) => {
    acc[opt.value] = opt.label;
    return acc;
  },
  {} as Record<LimitKind, string>,
);

export function formatWindowSecs(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 0) return `${secs}s`;
  if (secs % 86400 === 0) return `${secs / 86400}d`;
  if (secs % 3600 === 0) return `${secs / 3600}h`;
  if (secs % 60 === 0) return `${secs / 60}m`;
  return `${secs}s`;
}

/** A cap being edited. What is not typed yet is null and cannot be saved. */
export type CapDraft = Omit<
  PrincipalDefaultLimit,
  'cap_micros' | 'window_secs'
> & {
  cap_micros: number | null;
  window_secs: number | null;
};

export const BLANK_CAP: CapDraft = {
  kind: 'requests',
  window_secs: 60,
  cap_micros: null,
};

export function filledCaps(caps: readonly CapDraft[]): PrincipalDefaultLimit[] {
  return caps.filter(
    (cap): cap is PrincipalDefaultLimit =>
      cap.cap_micros !== null && cap.window_secs !== null,
  );
}

const MAX_LIMIT_WINDOW_SECS = 604_800;

interface CapProblem {
  amount?: string;
  period?: string;
  /** Something is not typed yet: said only after a refused save. */
  blank?: boolean;
}

/** Why the cap at `index` cannot be saved, or null. */
function capProblem(
  caps: readonly CapDraft[],
  index: number,
): CapProblem | null {
  const { kind, cap_micros, window_secs } = caps[index];
  const concurrent = kind === 'concurrent';
  const noPeriod = !concurrent && window_secs === null;
  if (!concurrent && window_secs !== null) {
    if (window_secs < 1) return { period: '1 second or more' };
    if (window_secs > MAX_LIMIT_WINDOW_SECS)
      return { period: '7 days at most' };
  }
  if (cap_micros === null || noPeriod) {
    return {
      blank: true,
      amount: cap_micros === null ? 'Enter a number' : undefined,
      period: noPeriod ? 'Enter a number' : undefined,
    };
  }
  // Only the smaller of two such caps would ever apply.
  const twin = caps.findIndex(
    (cap) =>
      cap.kind === kind && (concurrent || cap.window_secs === window_secs),
  );
  if (twin === index) return null;
  return concurrent
    ? { amount: `Same as cap ${twin + 1}` }
    : { period: `Same as cap ${twin + 1}` };
}

/** Whether every cap can be saved as it stands. */
export function capsReady(caps: readonly CapDraft[]): boolean {
  return caps.every((_, index) => capProblem(caps, index) === null);
}

/** After a refused save: goes to the first field that needs a change. */
export function focusCapProblem(root: HTMLElement | null) {
  requestAnimationFrame(() =>
    root?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus(),
  );
}

const AMOUNT_SELECTOR = 'input[data-cap-amount]';
const WINDOW_UNITS = [...DURATION_UNITS, { label: 'days', size: 86_400 }];
/** The largest number of requests at once the server accepts. */
const MAX_CONCURRENT = 4_294_967_295;
const CAP_MICROS_PER_DOLLAR = 1_000_000;

function LimitNumberInput({
  value,
  onChange,
  disabled,
  ariaLabel,
  min = 0,
  max,
  isCost = false,
  invalid,
}: {
  value: number | null;
  onChange: (value: number | null) => void;
  disabled: boolean;
  invalid: boolean;
  ariaLabel?: string;
  min?: number;
  max?: number;
  isCost?: boolean;
}) {
  const { effective: locale } = useLocale();
  const [draft, setDraft] = useState<number | null>();
  const scale = isCost ? CAP_MICROS_PER_DOLLAR : 1;
  const step = isCost ? 0.01 : 1;
  const toLimitValue = (displayValue: number) => {
    const bounded = Math.min(
      max ?? Number.MAX_SAFE_INTEGER,
      Math.max(min, displayValue),
    );
    return isCost ? Math.round(bounded * scale) : Math.floor(bounded);
  };
  // The typed value stays on screen while it still means the stored limit.
  const displayValue =
    value === null
      ? null
      : draft != null && toLimitValue(draft) === value
        ? draft
        : value / scale;
  const changeLimit = (next: number) => {
    setDraft(undefined);
    if (next !== value) onChange(next);
  };

  return (
    <NumberInput
      disabled={disabled}
      locale={locale}
      min={0}
      step={step}
      largeStep={10}
      smallStep={0.1}
      value={displayValue}
      onValueChange={(next, details) => {
        if (details.reason === 'input-commit') {
          // The limit was normalized on input, not rounded to the arrow step.
          details.cancel();
          return;
        }
        if (
          details.reason === 'step-key' &&
          details.event instanceof KeyboardEvent
        ) {
          const { key, altKey, shiftKey } = details.event;
          if (key === 'Home') {
            if (next !== min / scale) details.cancel();
            return;
          }
          // Step from the typed amount rather than snapping it to a grid.
          const amount = altKey ? 0.1 : shiftKey ? 10 : step;
          const stepped = toLimitValue(
            (displayValue ?? 0) + (key === 'ArrowUp' ? amount : -amount),
          );
          if (next !== stepped / scale) details.cancel();
          changeLimit(stepped);
          return;
        }

        setDraft(next);
        const normalized = next === null ? null : toLimitValue(next);
        if (normalized !== value) onChange(normalized);
      }}
    >
      <NumberInputControl
        aria-label={ariaLabel}
        aria-roledescription="Number field"
        aria-invalid={invalid || undefined}
        className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
        onBlur={() => {
          if (displayValue !== null) setDraft(undefined);
        }}
        render={({ onKeyDown, ...props }) => (
          <input
            {...props}
            data-cap-amount=""
            onKeyDown={(event) => {
              const { key } = event;
              // Enter leaves raw text intact without blocking native submission.
              // Page Up/Down also keep their native behavior.
              if (key === 'Enter' || key === 'PageUp' || key === 'PageDown')
                return;
              if (
                !disabled &&
                !event.altKey &&
                !event.ctrlKey &&
                !event.metaKey &&
                !event.nativeEvent.isComposing
              ) {
                if (key === 'Home') {
                  // Apply the editor's minimum even if the SDK's value is
                  // already zero and it won't notify onValueChange.
                  changeLimit(min);
                } else if (key === 'End' && max !== undefined) {
                  event.preventDefault();
                  event.stopPropagation();
                  changeLimit(max);
                  return;
                }
              }
              onKeyDown?.(event);
              if (event.defaultPrevented) event.stopPropagation();
            }}
          />
        )}
      />
    </NumberInput>
  );
}

export function LimitsEditor({
  value,
  onChange,
  disabled = false,
  showBlank = false,
  autoFocus = false,
  renderUse,
}: {
  value: readonly CapDraft[];
  onChange: (next: CapDraft[]) => void;
  disabled?: boolean;
  /** Marks what is not typed yet, after a refused save. */
  showBlank?: boolean;
  /** Puts focus in the first cap when the editor opens. */
  autoFocus?: boolean;
  /** What a cap would already count, under its row. */
  renderUse?: (cap: CapDraft) => ReactNode;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  const addRef = useRef<HTMLButtonElement>(null);
  const focusNext = useRef<number | null>(autoFocus ? 0 : null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: focus moves once the added or removed row is on screen.
  useEffect(() => {
    const at = focusNext.current;
    focusNext.current = null;
    if (at === null) return;
    const amounts = [
      ...(rootRef.current?.querySelectorAll<HTMLElement>(AMOUNT_SELECTOR) ??
        []),
    ];
    (amounts[at] ?? amounts.at(-1) ?? addRef.current)?.focus();
  }, [value.length]);
  const updateRow = (idx: number, patch: Partial<CapDraft>) => {
    const next = value.map((row, i) =>
      i === idx ? { ...row, ...patch } : row,
    );
    onChange(next);
  };
  // The number on screen stays: 60 requests becomes $60, not $0.00006.
  const changeKind = (idx: number, kind: LimitKind) => {
    const row = value[idx];
    const scale = (of: LimitKind) =>
      of === 'cost_usd' ? CAP_MICROS_PER_DOLLAR : 1;
    updateRow(idx, {
      kind,
      cap_micros:
        row.cap_micros === null
          ? null
          : Math.min(
              kind === 'concurrent' ? MAX_CONCURRENT : Number.MAX_SAFE_INTEGER,
              Math.floor((row.cap_micros / scale(row.kind)) * scale(kind)),
            ),
      // Requests at once have no period; the server takes any and ignores it.
      window_secs: row.window_secs || 60,
    });
  };
  const removeRow = (idx: number) => {
    focusNext.current = idx;
    onChange(value.filter((_, i) => i !== idx));
  };
  const addRow = () => {
    focusNext.current = value.length;
    onChange([...value, BLANK_CAP]);
  };

  return (
    <div ref={rootRef} className="@container space-y-3">
      {value.map((row, idx) => {
        const isCost = row.kind === 'cost_usd';
        const isConcurrent = row.kind === 'concurrent';
        const found = capProblem(value, idx);
        const problem = found?.blank && !showBlank ? null : found;
        return (
          <fieldset
            key={idx}
            aria-label={`Cap ${idx + 1}`}
            className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-start gap-3 border-b border-subtle pb-4 @lg:grid-cols-[minmax(0,1.6fr)_minmax(0,1fr)_13.5rem_auto] @lg:pb-3"
          >
            <div className="col-span-2 min-w-0 @lg:col-span-1">
              <Field label="Limits">
                <Select
                  className="w-full"
                  disabled={disabled}
                  value={row.kind}
                  options={LIMIT_KIND_OPTIONS}
                  onChange={(next) => changeKind(idx, next as LimitKind)}
                />
              </Field>
            </div>
            <div className="min-w-0">
              <Field
                label={isCost ? 'At most (USD)' : 'At most'}
                error={problem?.amount}
              >
                <LimitNumberInput
                  key={row.kind}
                  disabled={disabled}
                  isCost={isCost}
                  invalid={problem?.amount !== undefined}
                  max={isConcurrent ? MAX_CONCURRENT : undefined}
                  value={row.cap_micros}
                  onChange={(cap_micros) => updateRow(idx, { cap_micros })}
                />
              </Field>
            </div>
            <IconButton
              label={`Remove the ${LIMIT_KIND_LABEL[row.kind].toLowerCase()} cap`}
              // Level with the inputs, under the height of a label.
              className="mt-6 @lg:order-last @lg:col-start-4"
              disabled={disabled}
              onClick={() => removeRow(idx)}
            >
              <Trash2 aria-hidden="true" strokeWidth={1.75} />
            </IconButton>
            {isConcurrent ? null : (
              <div className="col-span-2 min-w-0 @lg:col-span-1">
                <UnitNumberField
                  label="Every (up to 7 days)"
                  units={WINDOW_UNITS}
                  disabled={disabled}
                  min={1}
                  error={problem?.period}
                  value={row.window_secs}
                  onChange={(window_secs) => updateRow(idx, { window_secs })}
                />
              </div>
            )}
            {renderUse ? (
              <div className="order-last col-span-full empty:hidden">
                {renderUse(row)}
              </div>
            ) : null}
          </fieldset>
        );
      })}
      <Button
        ref={addRef}
        iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
        disabled={disabled}
        onClick={addRow}
      >
        Add cap
      </Button>
    </div>
  );
}
