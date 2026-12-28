import { Input } from '@ui-sdk/react/input';
import { Plus, Search } from 'lucide-react';
import { type RefObject, useMemo, useState } from 'react';
import type { DashboardUsageResponse } from '../../../lib/api';
import { useNumbers } from '../../../lib/numbers';
import { useUsage } from '../../../lib/queries';
import { CheckboxInput } from '../../ui/NativeControls';
import { Button, cx, INPUT_CLASS, Skeleton } from '../../ui/primitives';
import { useHeldOrder } from '../useHeldOrder';
import { isModelPattern, modelEntryCovers, plural } from './model';

function countByModel(
  usage: DashboardUsageResponse | undefined,
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const series of usage?.series ?? []) {
    let requests = 0;
    for (const bucket of series.buckets) requests += bucket.request_count ?? 0;
    if (series.key && requests > 0) counts.set(series.key, requests);
  }
  return counts;
}

/** Models in the last 7 days of traffic: this principal's, and everyone's. */
export function useSeenModels(principalId: string) {
  const own = useUsage('7d', 'hour', 'model', undefined, 'totals', {
    principalId,
  });
  const pool = useUsage('7d', 'hour', 'model', undefined, 'totals');
  const ownCounts = useMemo(() => countByModel(own.data), [own.data]);
  const poolCounts = useMemo(() => countByModel(pool.data), [pool.data]);
  return {
    own: ownCounts,
    pool: poolCounts,
    pending: own.isPending || pool.isPending,
    unavailable: own.data === undefined && pool.data === undefined,
  };
}

/**
 * Picks model IDs: the ones seen in traffic as a list, anything else by typing
 * it. An entry with `*` covers every model it matches.
 */
export function ModelPicker({
  value,
  onChange,
  seen,
  disabled,
  invalid,
  describedBy,
  inputRef,
}: {
  value: readonly string[];
  onChange: (next: string[]) => void;
  seen: ReturnType<typeof useSeenModels>;
  disabled: boolean;
  invalid: boolean;
  describedBy: string | undefined;
  inputRef: RefObject<HTMLInputElement | null>;
}) {
  const numbers = useNumbers();
  const [query, setQuery] = useState('');
  // Saved and typed entries lead. Ticking one that was seen moves nothing.
  const [listed, setListed] = useState<readonly string[]>(value);
  const extra = value.filter(
    (entry) =>
      !listed.includes(entry) && !seen.own.has(entry) && !seen.pool.has(entry),
  );
  const saved = extra.length > 0 ? [...listed, ...extra] : listed;
  const suggestions = useHeldOrder(
    [...new Set([...seen.own.keys(), ...seen.pool.keys()])]
      .filter((model) => !saved.includes(model))
      .sort(
        (a, b) =>
          (seen.own.get(b) ?? 0) - (seen.own.get(a) ?? 0) ||
          (seen.pool.get(b) ?? 0) - (seen.pool.get(a) ?? 0) ||
          a.localeCompare(b),
      ),
    String,
    !seen.pending,
  );
  const known = [...saved, ...suggestions];
  const needle = query.trim().toLowerCase();
  const visible = needle
    ? known.filter((model) => model.toLowerCase().includes(needle))
    : known;
  // Several IDs can be pasted at once.
  const typed = [
    ...new Set(query.split(/[\s,]+/).filter((part) => part !== '')),
  ].filter((model) => !value.includes(model));
  const single = typed.length === 1 ? typed[0] : undefined;
  const offerAdd =
    typed.length > 1 || (single !== undefined && !known.includes(single));

  const add = (models: readonly string[]) => {
    if (models.length === 0) return;
    setListed([...saved, ...models.filter((model) => !known.includes(model))]);
    onChange([...value, ...models]);
    setQuery('');
    inputRef.current?.focus();
  };
  // Enter ticks the one match; a word that only narrows the list is no model.
  const enter = () => {
    const wanted =
      single === undefined ||
      known.includes(single) ||
      isModelPattern(single) ||
      visible.length === 0
        ? typed
        : visible.length === 1
          ? visible
          : [];
    add(wanted.filter((model) => !value.includes(model)));
  };
  const covered = (entry: string) =>
    [...new Set([...seen.own.keys(), ...seen.pool.keys()])].filter((model) =>
      modelEntryCovers(entry, model),
    ).length;

  const fact = (model: string): string => {
    if (isModelPattern(model)) {
      const count = covered(model);
      return count > 0
        ? `pattern, matches ${plural(numbers, count, 'model')} seen`
        : 'pattern, matches no model seen in 7 days';
    }
    const own = seen.own.get(model);
    if (own) {
      return `${numbers.compact(own)} ${own === 1 ? 'request' : 'requests'} here in 7 days`;
    }
    if (seen.pool.has(model)) return 'used by others';
    return seen.pending || seen.unavailable ? '' : 'not seen in 7 days';
  };

  return (
    <div className="flex min-w-0 flex-col gap-2">
      <label className="relative block max-w-form">
        <span className="sr-only">Search or add a model</span>
        <Search
          aria-hidden="true"
          strokeWidth={1.75}
          className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-text-faint"
        />
        <Input
          ref={inputRef}
          className={cx(INPUT_CLASS, 'pl-8')}
          value={query}
          disabled={disabled}
          placeholder="Search, or type a model ID"
          autoComplete="off"
          spellCheck={false}
          aria-invalid={invalid || undefined}
          aria-describedby={describedBy}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing) return;
            if (event.key === 'Enter') {
              // It must not save the form.
              event.preventDefault();
              enter();
            } else if (event.key === 'Escape' && query !== '') {
              event.preventDefault();
              event.stopPropagation();
              setQuery('');
            }
          }}
        />
      </label>
      {offerAdd ? (
        <Button
          variant="ghost"
          className="h-auto min-h-8 self-start text-left whitespace-normal"
          iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
          onClick={() => add(typed)}
        >
          <span className="wrap-anywhere">
            {single === undefined
              ? `Add ${typed.length} models`
              : `Add ${single}`}
            {single !== undefined && isModelPattern(single)
              ? ` (${fact(single)})`
              : null}
          </span>
        </Button>
      ) : null}
      {seen.pending && known.length === 0 ? (
        <div aria-busy="true" className="flex flex-col gap-3 py-2">
          <Skeleton className="h-4 w-56" />
          <Skeleton className="h-4 w-48" />
          <Skeleton className="h-4 w-52" />
        </div>
      ) : visible.length > 0 ? (
        <fieldset disabled={disabled} className="min-w-0">
          <legend className="sr-only">Models it may use</legend>
          {/* Cuts a row in half, so that more below is not missed. */}
          <ul className="-mx-1 max-h-[17.875rem] overflow-y-auto px-1 lg:max-h-76">
            {visible.map((model) => {
              const checked = value.includes(model);
              return (
                <li key={model}>
                  <label className="flex min-h-11 cursor-pointer items-center gap-2.5 rounded-xs py-1 lg:min-h-8">
                    <CheckboxInput
                      className="size-4 shrink-0 cursor-pointer accent-accent"
                      checked={checked}
                      onChange={() =>
                        onChange(
                          checked
                            ? value.filter((entry) => entry !== model)
                            : [...value, model],
                        )
                      }
                    />
                    <span className="flex min-w-0 flex-1 flex-wrap items-baseline justify-between gap-x-4">
                      <span className="text-body text-text wrap-anywhere">
                        {model}
                      </span>
                      <span className="text-body-sm text-text-faint tabular-nums">
                        {fact(model)}
                      </span>
                    </span>
                  </label>
                </li>
              );
            })}
          </ul>
        </fieldset>
      ) : !offerAdd ? (
        <p className="text-body-sm text-text-muted">
          {seen.unavailable
            ? 'Models seen in traffic are not available. Type a model ID to add it.'
            : 'No model seen in 7 days'}
        </p>
      ) : null}
      <p className="text-body-sm text-text-faint">
        Use * to allow a family, for example claude-haiku-*.
      </p>
    </div>
  );
}
