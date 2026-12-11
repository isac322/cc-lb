import { NumberField as BaseNumberField } from '@base-ui/react/number-field';
import { Plus, Trash2 } from 'lucide-react';
import type { LimitKind, PrincipalDefaultLimit } from '../../lib/queries';
import { Button, cx, Field, INPUT_CLASS } from '../ui/primitives';
import { Select } from '../ui/Select';

export const PENDING_INPUT_CLASS =
  'disabled:cursor-not-allowed disabled:border-subtle disabled:text-text-faint';

export const LIMIT_KIND_OPTIONS: { value: LimitKind; label: string }[] = [
  { value: 'requests', label: 'Requests' },
  { value: 'input_tokens', label: 'Input tokens' },
  { value: 'output_tokens', label: 'Output tokens' },
  { value: 'total_tokens', label: 'Total tokens' },
  { value: 'cost_usd', label: 'Cost (USD)' },
  { value: 'concurrent', label: 'Concurrent' },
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
        const capValue = isCost ? row.cap_micros / 1_000_000 : row.cap_micros;
        return (
          <div
            key={idx}
            className="grid grid-cols-1 @sm:grid-cols-2 items-end gap-3 pb-3 border-b border-row @xl:grid-cols-[minmax(0,1fr)_9.5rem_minmax(0,1fr)_auto]"
          >
            <div className="min-w-0">
              <Field label="Kind">
                <Select
                  className="w-full"
                  disabled={disabled}
                  value={row.kind}
                  options={LIMIT_KIND_OPTIONS}
                  onChange={(next) =>
                    updateRow(idx, { kind: next as LimitKind })
                  }
                />
              </Field>
            </div>
            <div className="min-w-0">
              <Field label="Window (sec)" labelHelp="Max 7d (604,800s).">
                <BaseNumberField.Root
                  disabled={disabled}
                  min={1}
                  max={MAX_LIMIT_WINDOW_SECS}
                  step={1}
                  value={row.window_secs}
                  onValueChange={(nextValue) =>
                    updateRow(idx, {
                      window_secs: Math.min(
                        MAX_LIMIT_WINDOW_SECS,
                        Math.max(1, Math.floor(nextValue ?? 0)),
                      ),
                    })
                  }
                >
                  <BaseNumberField.Input
                    aria-label="Window (sec)"
                    className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  />
                </BaseNumberField.Root>
              </Field>
            </div>
            <div className="min-w-0">
              <Field label={isCost ? 'Cap (USD)' : 'Cap'}>
                <BaseNumberField.Root
                  disabled={disabled}
                  min={0}
                  step={isCost ? 0.01 : 1}
                  value={capValue}
                  onValueChange={(nextValue) => {
                    const raw = nextValue ?? 0;
                    if (!Number.isFinite(raw) || raw < 0) {
                      updateRow(idx, { cap_micros: 0 });
                      return;
                    }
                    updateRow(idx, {
                      cap_micros: isCost
                        ? Math.round(raw * 1_000_000)
                        : Math.floor(raw),
                    });
                  }}
                >
                  <BaseNumberField.Input
                    className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  />
                </BaseNumberField.Root>
              </Field>
            </div>
            <Button
              variant="ghost"
              size="lg"
              className="justify-self-start hover:text-danger-text"
              iconLeft={<Trash2 />}
              disabled={disabled}
              onClick={() => removeRow(idx)}
            >
              Remove
            </Button>
          </div>
        );
      })}
      <Button
        size="sm"
        iconLeft={<Plus className="w-3 h-3" />}
        disabled={disabled}
        onClick={addRow}
      >
        Add limit
      </Button>
    </div>
  );
}
