import {
  Combobox,
  ComboboxContent,
  ComboboxEmpty,
  ComboboxInput,
  ComboboxItem,
  ComboboxItemIndicator,
  ComboboxList,
  ComboboxTrigger,
  createComboboxController,
} from '@ui-sdk/react/combobox';
import { Check, ChevronDown } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { usePopupHistory } from '../kit/usePopupHistory';
import { cx, INPUT_CLASS } from '../ui/primitives';

export interface SearchableOption {
  value: string;
  label: string;
}

/** One choice from a list too long to scroll: typing narrows it. */
export function SearchableSelect({
  value,
  options,
  onChange,
  'aria-label': label,
}: {
  value: string;
  options: readonly SearchableOption[];
  onChange: (value: string) => void;
  'aria-label': string;
}) {
  const chosen = options.find((option) => option.value === value);
  // The chosen name stands in the field; only typed text narrows the list.
  const [typed, setTyped] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const popup = usePopupHistory(createComboboxController<string>);
  // Typing replaces the chosen name, also right after a choice.
  // biome-ignore lint/correctness/useExhaustiveDependencies: a choice counts too.
  useEffect(() => {
    const input = inputRef.current;
    if (typed === null && input && document.activeElement === input)
      input.select();
  }, [typed, value]);
  const words = (typed ?? '')
    .toLowerCase()
    .split(/[\s/_]+/)
    .filter(Boolean);
  const shown = options.filter((option) => {
    const text = `${option.label} ${option.value}`.toLowerCase();
    return words.every((word) => text.includes(word));
  });
  return (
    <Combobox<string>
      {...popup}
      value={value}
      query={typed ?? chosen?.label ?? value}
      filter={false}
      autoHighlight="always"
      itemToLabel={(item) =>
        options.find((option) => option.value === item)?.label ?? item
      }
      onQueryChange={(next, details) => {
        setTyped(details.reason === 'input-change' ? next : null);
      }}
      onValueChange={(next) => {
        // Emptying the field to type a new name chooses nothing.
        if (next !== null) onChange(next);
      }}
    >
      <div className="relative w-full max-w-form">
        <ComboboxInput
          aria-label={label}
          className={cx(INPUT_CLASS, 'pr-9')}
          ref={inputRef}
          onFocus={(event) => event.currentTarget.select()}
          onClick={({ currentTarget: input }) => {
            if (typed !== null) return;
            const name = input.value;
            // Opening the list puts the caret into the name once more.
            requestAnimationFrame(() => {
              // Text typed meanwhile stays; dragging marks a part on purpose.
              if (
                input.value === name &&
                input.selectionStart === input.selectionEnd
              )
                input.select();
            });
          }}
        />
        <ComboboxTrigger
          aria-label={`Show all, ${label.toLowerCase()}`}
          className="absolute inset-y-0 right-0 flex w-9 items-center justify-center text-text-faint hover:text-text"
        >
          <ChevronDown
            aria-hidden="true"
            className="size-3.5"
            strokeWidth={1.75}
          />
        </ComboboxTrigger>
      </div>
      <ComboboxContent
        collisionPadding={5}
        className="z-50 max-h-[320px] w-max max-w-[calc(100vw-2rem)] overflow-auto glass-strong rounded-md p-1 outline-none"
        style={{ minWidth: 'var(--anchor-width)' }}
      >
        <ComboboxList>
          {shown.map((option) => (
            <ComboboxItem
              key={option.value}
              value={option.value}
              label={option.label}
              className="flex min-h-8 cursor-pointer select-none items-center gap-2 rounded-sm px-2 py-1.5 text-body text-text outline-none data-[highlighted]:bg-overlay-5 max-lg:min-h-11"
            >
              <span className="flex w-3.5 shrink-0">
                <ComboboxItemIndicator className="flex text-accent-text">
                  <Check
                    aria-hidden="true"
                    className="size-3.5"
                    strokeWidth={1.75}
                  />
                </ComboboxItemIndicator>
              </span>
              <span className="min-w-0 flex-1 truncate">{option.label}</span>
            </ComboboxItem>
          ))}
        </ComboboxList>
        <ComboboxEmpty className="empty:hidden px-2 py-1.5 text-body-sm text-text-muted">
          No match
        </ComboboxEmpty>
      </ComboboxContent>
    </Combobox>
  );
}
