import {
  createSelectController,
  SelectContent,
  SelectItem,
  SelectItemIndicator,
  SelectList,
  type SelectProps,
  Select as SelectRoot,
  SelectTrigger,
  SelectValue,
} from '@ui-sdk/react/select';
import { Check, ChevronDown } from 'lucide-react';
import { isValidElement, type ReactNode, useMemo, useRef } from 'react';
import { usePopupHistory } from '../kit/usePopupHistory';
import { cx, INPUT_CLASS, INPUT_SM_CLASS } from './primitives';

type SelectChange = Parameters<
  NonNullable<SelectProps<string>['onOpenChange']>
>[1];

export type SelectOption = {
  value: string;
  label: ReactNode;
  /** Right-aligned secondary text in the list (counts, units). */
  hint?: ReactNode;
  disabled?: boolean;
};

const ITEM_CLASS =
  'flex items-center gap-2 px-2 min-h-8 max-lg:min-h-11 py-1.5 text-body text-text rounded-sm cursor-pointer outline-none select-none data-[highlighted]:bg-overlay-5 data-[disabled]:cursor-not-allowed data-[disabled]:text-text-disabled data-[disabled]:data-[highlighted]:bg-transparent';

function labelText(label: ReactNode): string {
  if (typeof label === 'string' || typeof label === 'number')
    return String(label);
  if (Array.isArray(label)) return label.map(labelText).join('');
  if (
    isValidElement<{
      children?: ReactNode;
      'aria-hidden'?: boolean | string;
    }>(label) &&
    label.props['aria-hidden'] !== true &&
    label.props['aria-hidden'] !== 'true'
  ) {
    return labelText(label.props.children);
  }
  return '';
}

type SelectItemData = {
  value: string;
  label: string;
  disabled?: boolean;
  content: ReactNode;
  hint?: ReactNode;
};

function selectItem(option: SelectOption): SelectItemData {
  return {
    value: option.value,
    label: (labelText(option.label).trim() || option.value).replace(
      /\s+/g,
      ' ',
    ),
    disabled: option.disabled,
    content: option.label,
    hint: option.hint,
  };
}

function renderOption(option: SelectItemData) {
  return (
    <SelectItem
      key={option.value}
      value={option.value}
      disabled={option.disabled}
      label={option.label}
      className={ITEM_CLASS}
    >
      <span className="flex w-3.5 shrink-0">
        <SelectItemIndicator className="flex text-accent-text">
          <Check className="size-3.5" strokeWidth={1.75} aria-hidden="true" />
        </SelectItemIndicator>
      </span>
      <div className="min-w-0 flex-1 truncate">{option.content}</div>
      {option.hint ? (
        <span className="shrink-0 text-caption text-text-faint tabular-nums">
          {option.hint}
        </span>
      ) : null}
    </SelectItem>
  );
}
/**
 * The one select control (DESIGN.md §5 Forms), with the shared input chrome.
 *
 * - `allLabel` adds a leading "all" item whose value is `''` — the unfiltered
 *   default for filter bars. Without it, `placeholder` shows for an empty value.
 * - Width comes from `className` (`w-44`, `w-full`); the popup is at least
 *   the trigger's width and grows to fit its longest option.
 * - Pass `aria-label` when no surrounding `Field`/`<label>` names it.
 */
export function Select({
  value,
  options,
  onChange,
  allLabel,
  placeholder = 'Select…',
  size = 'md',
  className,
  disabled,
  required,
  id,
  name,
  'aria-label': ariaLabel,
  'aria-labelledby': ariaLabelledBy,
  'aria-describedby': ariaDescribedBy,
  'aria-invalid': ariaInvalid,
  ...dataAttributes
}: {
  value: string;
  options: readonly SelectOption[];
  onChange: (value: string) => void;
  allLabel?: string;
  placeholder?: string;
  size?: 'sm' | 'md';
  className?: string;
  disabled?: boolean;
  required?: boolean;
  id?: string;
  name?: string;
  'aria-label'?: string;
  'aria-labelledby'?: string;
  'aria-describedby'?: string;
  'aria-invalid'?: boolean;
} & { [dataAttribute: `data-${string}`]: string | boolean | undefined }) {
  const changedByItem = useRef<Event | undefined>(undefined);
  const items = useMemo(() => {
    const items = options.map(selectItem);
    if (allLabel !== undefined) {
      items.unshift(selectItem({ value: '', label: allLabel }));
    }
    return items;
  }, [allLabel, options]);
  const selectedItem = items.find((item) => item.value === value);

  const popup = usePopupHistory(createSelectController<string>, {
    onOpenChange: (open: boolean, details: SelectChange) => {
      // The SDK skips onValueChange when the same option is picked again.
      // A pick still counts (for example, re-applying a rejected draft).
      if (
        !open &&
        details.reason === 'item-press' &&
        details.event &&
        details.event !== changedByItem.current &&
        selectedItem &&
        !selectedItem.disabled
      ) {
        onChange(value);
      }
      changedByItem.current = undefined;
    },
  });

  return (
    <SelectRoot<string>
      value={value}
      items={items}
      onValueChange={(next, details) => {
        if (details.reason === 'item-press') {
          changedByItem.current = details.event;
        }
        onChange(next ?? '');
      }}
      {...popup}
      disabled={disabled}
      required={required}
      name={name}
      modal
      loop={false}
    >
      <SelectTrigger
        id={id}
        aria-label={ariaLabel}
        aria-labelledby={ariaLabelledBy}
        aria-describedby={ariaDescribedBy}
        aria-invalid={ariaInvalid || undefined}
        {...dataAttributes}
        render={(props, state) => (
          <button
            {...props}
            data-popup-open={state.open ? '' : undefined}
            data-placeholder={value ? undefined : ''}
          />
        )}
        className={cx(
          size === 'sm' ? INPUT_SM_CLASS : INPUT_CLASS,
          'group/select flex items-center justify-between gap-2 cursor-pointer shrink-0 text-left',
          'press not-data-[disabled]:hover:border-text-faint data-[popup-open]:border-accent data-[disabled]:control-disabled',
          className,
        )}
      >
        <SelectValue
          render={<span data-placeholder={value ? undefined : ''} />}
          className="min-w-0 flex-1 overflow-hidden text-left"
        >
          {value ? (
            <span className="block truncate whitespace-nowrap">
              {selectedItem?.content ?? value}
            </span>
          ) : (
            <span className="block truncate whitespace-nowrap text-text-faint group-data-[disabled]/select:text-text-disabled">
              {allLabel ?? placeholder}
            </span>
          )}
        </SelectValue>
        <span
          aria-hidden="true"
          className="flex shrink-0 text-text-faint group-data-[disabled]/select:text-text-disabled"
        >
          <ChevronDown
            className="size-3.5"
            strokeWidth={1.75}
            aria-hidden="true"
          />
        </span>
      </SelectTrigger>
      <SelectContent
        container={typeof document === 'undefined' ? undefined : document.body}
        align="center"
        sideOffset={4}
        collisionPadding={5}
        className="z-50 w-max max-h-[320px] max-w-[calc(100vw-2rem)] overflow-auto glass-strong rounded-md p-1 outline-none"
        data-testid="select-popup"
        style={{ minWidth: 'var(--anchor-width)' }}
      >
        <SelectList>{items.map(renderOption)}</SelectList>
      </SelectContent>
    </SelectRoot>
  );
}
