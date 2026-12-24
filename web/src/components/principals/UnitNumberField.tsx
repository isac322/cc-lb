import { Input } from '@ui-sdk/react/input';
import { type ReactNode, useId, useState } from 'react';
import { cx, INPUT_CLASS } from '../ui/primitives';
import { Select } from '../ui/Select';

export interface Unit {
  readonly label: string;
  /** How many base units one of these is. */
  readonly size: number;
}

export const DURATION_UNITS: readonly Unit[] = [
  { label: 'seconds', size: 1 },
  { label: 'minutes', size: 60 },
  { label: 'hours', size: 3_600 },
];

export const SIZE_UNITS: readonly Unit[] = [
  { label: 'bytes', size: 1 },
  { label: 'KB', size: 1_024 },
  { label: 'MB', size: 1_048_576 },
];

function largestUnit(value: number, units: readonly Unit[]): Unit {
  return (
    [...units]
      .reverse()
      .find((unit) => value >= unit.size && value % unit.size === 0) ?? units[0]
  );
}

/** "minute" for one of them, "minutes" otherwise; `MB` never changes. */
function unitLabel({ label }: Unit, amount: number): string {
  return amount === 1 && label.endsWith('s') ? label.slice(0, -1) : label;
}

/** `4 hours`, `10 seconds`, `1 minute`: the value in its largest whole unit. */
export function inUnits(value: number, units: readonly Unit[]): string {
  const unit = largestUnit(value, units);
  const amount = value / unit.size;
  return `${amount} ${unitLabel(unit, amount)}`;
}

/**
 * A number and the unit it is in, stored in whole base units. An emptied field
 * reports `emptyValue`.
 */
export function UnitNumberField({
  label,
  hint,
  error,
  value,
  onChange,
  units,
  min = 0,
  max,
  emptyValue = null,
  disabled = false,
}: {
  label: string;
  hint?: ReactNode;
  error?: string | null;
  value: number | null;
  onChange: (value: number | null) => void;
  units?: readonly Unit[];
  min?: number;
  max?: number;
  /** What an emptied field means. */
  emptyValue?: number | null;
  disabled?: boolean;
}) {
  const id = useId();
  const [typed, setTyped] = useState<{ text: string; size: number } | null>(
    null,
  );
  const normalize = (text: string, size: number) => {
    if (text.trim() === '') return emptyValue;
    const amount = Math.round(Number(text) * size);
    return max === undefined ? amount : Math.min(max, Math.max(min, amount));
  };
  // What was typed stays on screen while it still means the stored value.
  const shown =
    typed && normalize(typed.text, typed.size) === value
      ? typed
      : value === null
        ? { text: '', size: typed?.size ?? units?.[0].size ?? 1 }
        : units
          ? (() => {
              const unit = largestUnit(value, units);
              return { text: String(value / unit.size), size: unit.size };
            })()
          : { text: String(value), size: 1 };
  const change = (text: string, size: number) => {
    setTyped({ text, size });
    const next = normalize(text, size);
    if (next !== value) onChange(next);
  };
  const messageId = `${id}-message`;
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <label htmlFor={id} className="text-label text-text-muted">
        {label}
      </label>
      <div className="flex min-w-0 flex-wrap gap-2">
        <Input
          id={id}
          type="number"
          inputMode="decimal"
          min={min}
          step="any"
          value={shown.text}
          disabled={disabled}
          aria-invalid={error ? true : undefined}
          aria-describedby={error || hint ? messageId : undefined}
          onChange={(event) => change(event.target.value, shown.size)}
          onBlur={() => {
            if (emptyValue !== null || max !== undefined) setTyped(null);
          }}
          className={cx(INPUT_CLASS, 'min-w-0 flex-1 basis-24 tabular-nums')}
        />
        {units ? (
          <div className="w-28 shrink-0">
            <Select
              aria-label={`${label}, unit`}
              value={String(shown.size)}
              options={units.map((unit) => ({
                value: String(unit.size),
                label: unitLabel(unit, Number(shown.text)),
              }))}
              disabled={disabled}
              onChange={(size) => change(shown.text, Number(size))}
            />
          </div>
        ) : null}
      </div>
      {error || hint ? (
        <p
          id={messageId}
          className={cx(
            'max-w-[65ch] text-body-sm',
            error ? 'text-danger-text' : 'text-text-faint',
          )}
        >
          {error ?? hint}
        </p>
      ) : null}
    </div>
  );
}
