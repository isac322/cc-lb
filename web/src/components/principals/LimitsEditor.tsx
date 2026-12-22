import { NumberInput, NumberInputControl } from '@ui-sdk/react/number-input';
import { Plus, Trash2 } from 'lucide-react';
import { useState } from 'react';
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

export const LIMIT_KIND_LABEL: Record<LimitKind, string> =
  LIMIT_KIND_OPTIONS.reduce(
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

export function formatLimitCap(limit: PrincipalDefaultLimit): string {
  if (limit.kind === 'cost_usd') {
    const usd = limit.cap_micros / 1_000_000;
    return `$${usd.toLocaleString(undefined, {
      minimumFractionDigits: 2,
      maximumFractionDigits: 6,
    })}`;
  }
  return limit.cap_micros.toLocaleString();
}

const MAX_LIMIT_WINDOW_SECS = 604_800;
const WINDOW_UNITS = [...DURATION_UNITS, { label: 'days', size: 86_400 }];
/** The largest number of requests at once the server accepts. */
const MAX_CONCURRENT = 4_294_967_295;
const CAP_MICROS_PER_DOLLAR = 1_000_000;
const NUMBER_LOCALE = new Intl.NumberFormat().resolvedOptions().locale;

function LimitNumberInput({
  value,
  onChange,
  disabled,
  ariaLabel,
  min = 0,
  max,
  isCost = false,
}: {
  value: number;
  onChange: (value: number) => void;
  disabled: boolean;
  ariaLabel?: string;
  min?: number;
  max?: number;
  isCost?: boolean;
}) {
  const [draft, setDraft] = useState<number | null>();
  const scale = isCost ? CAP_MICROS_PER_DOLLAR : 1;
  const step = isCost ? 0.01 : 1;
  const toLimitValue = (displayValue: number | null) => {
    const bounded = Math.min(
      max ?? Number.MAX_SAFE_INTEGER,
      Math.max(min, displayValue ?? 0),
    );
    return isCost ? Math.round(bounded * scale) : Math.floor(bounded);
  };
  // Keep the typed value separate from the normalized limit. In particular,
  // deleting every digit updates the limit without filling the input back in.
  const displayValue =
    draft !== undefined && toLimitValue(draft) === value
      ? draft
      : value / scale;
  const changeLimit = (next: number) => {
    setDraft(undefined);
    if (next !== value) onChange(next);
  };

  return (
    <NumberInput
      disabled={disabled}
      locale={NUMBER_LOCALE}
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
            (displayValue ?? value / scale) +
              (key === 'ArrowUp' ? amount : -amount),
          );
          if (next !== stepped / scale) details.cancel();
          changeLimit(stepped);
          return;
        }

        setDraft(next);
        const normalized = toLimitValue(next);
        if (normalized !== value) onChange(normalized);
      }}
    >
      <NumberInputControl
        aria-label={ariaLabel}
        aria-roledescription="Number field"
        className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
        onBlur={() => {
          if (displayValue !== null) setDraft(undefined);
        }}
        render={({ onKeyDown, ...props }) => (
          <input
            {...props}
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
}: {
  value: PrincipalDefaultLimit[];
  onChange: (next: PrincipalDefaultLimit[]) => void;
  disabled?: boolean;
}) {
  const updateRow = (idx: number, patch: Partial<PrincipalDefaultLimit>) => {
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
      cap_micros: Math.min(
        kind === 'concurrent' ? MAX_CONCURRENT : Number.MAX_SAFE_INTEGER,
        Math.floor((row.cap_micros / scale(row.kind)) * scale(kind)),
      ),
      // Requests at once have no period; the server takes any and ignores it.
      window_secs: row.window_secs || 60,
    });
  };
  const removeRow = (idx: number) => {
    onChange(value.filter((_, i) => i !== idx));
  };
  const addRow = () => {
    onChange([...value, { kind: 'requests', window_secs: 60, cap_micros: 0 }]);
  };

  return (
    <div className="@container space-y-3">
      {value.map((row, idx) => {
        const isCost = row.kind === 'cost_usd';
        const isConcurrent = row.kind === 'concurrent';
        return (
          <fieldset
            key={idx}
            aria-label={`Cap ${idx + 1}`}
            className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-end gap-3 border-b border-subtle pb-4 @lg:grid-cols-[minmax(0,1.6fr)_minmax(0,1fr)_13.5rem_auto] @lg:pb-3"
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
              <Field label={isCost ? 'At most (USD)' : 'At most'}>
                <LimitNumberInput
                  key={row.kind}
                  disabled={disabled}
                  isCost={isCost}
                  max={isConcurrent ? MAX_CONCURRENT : undefined}
                  value={row.cap_micros}
                  onChange={(cap_micros) => updateRow(idx, { cap_micros })}
                />
              </Field>
            </div>
            <IconButton
              label={`Remove the ${LIMIT_KIND_LABEL[row.kind].toLowerCase()} cap`}
              className="@lg:order-last @lg:col-start-4"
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
                  max={MAX_LIMIT_WINDOW_SECS}
                  emptyValue={1}
                  value={row.window_secs}
                  onChange={(window_secs) =>
                    updateRow(idx, { window_secs: window_secs ?? 1 })
                  }
                />
              </div>
            )}
          </fieldset>
        );
      })}
      <Button
        iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
        disabled={disabled}
        onClick={addRow}
      >
        Add cap
      </Button>
    </div>
  );
}
