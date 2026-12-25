import { Popover, PopoverContent, PopoverTrigger } from '@ui-sdk/react/popover';
import { ChevronDown } from 'lucide-react';
import { useState } from 'react';
import { type Numbers, useNumbers } from '../../lib/numbers';
import { useMediaQuery } from '../layout/useMediaQuery';
import { cx, Modal, SegmentedControl } from '../ui/primitives';
import { Select } from '../ui/Select';
import { TimeRangeBounds } from '../ui/TimeRangeBounds';
import { PHONE_QUERY } from './useElementWidth';
import { useSheetHistory } from './useSheetHistory';

export interface CustomRange {
  since?: number;
  until?: number;
}
/** A preset id, or explicit bounds in unix seconds. */
export type RangeValue<T extends string = string> = T | CustomRange;

const CUSTOM = '__custom__';
const CHANGE = '__change__';

const inSentence = (moment: string) =>
  moment.replace(/^(Today|Yesterday)/, (word) => word.toLowerCase());

/** "Dec 12, 21:00 to 22:30": the day only once when it is the same. */
function customRangeLabel(
  { since, until }: CustomRange,
  { dayLabel, clockTime }: Numbers,
): string {
  const full = (unix: number) => `${dayLabel(unix)}, ${clockTime(unix)}`;
  if (since != null && until != null) {
    return dayLabel(since) === dayLabel(until)
      ? `${full(since)} to ${clockTime(until)}`
      : `${full(since)} to ${inSentence(full(until))}`;
  }
  if (since != null) return `Since ${inSentence(full(since))}`;
  if (until != null) return `Until ${inSentence(full(until))}`;
  return 'Custom';
}

/**
 * The time range control of Overview, Logs and Audit: presets as a radio
 * group, "Custom" with From, To and a calendar. A select on phones.
 */
export function RangeControl<T extends string>({
  value,
  onChange,
  presets,
  allowCustom = false,
  bounds,
  ariaLabel = 'Time range',
  className,
}: {
  value: RangeValue<T>;
  onChange: (value: RangeValue<T>) => void;
  presets: readonly { value: T; label: string }[];
  allowCustom?: boolean;
  /** What the chosen preset covers now: where a custom range starts from. */
  bounds?: CustomRange;
  ariaLabel?: string;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const phone = useMediaQuery(PHONE_QUERY);
  const numbers = useNumbers();
  useSheetHistory(open && phone, () => setOpen(false));
  const custom = typeof value === 'string' ? null : value;
  const customLabel = custom ? customRangeLabel(custom, numbers) : 'Custom';
  const fields = (
    <TimeRangeBounds
      since={(custom ?? bounds)?.since}
      until={(custom ?? bounds)?.until}
      onCommit={(next) => {
        onChange(next);
        setOpen(false);
      }}
    />
  );

  if (phone) {
    return (
      <>
        <Select
          aria-label={ariaLabel}
          className={cx('min-h-11 !w-auto min-w-20', className)}
          value={custom ? CUSTOM : value === '' ? '' : (value as T)}
          options={[
            ...presets,
            ...(allowCustom ? [{ value: CUSTOM, label: customLabel }] : []),
            // The chosen entry cannot be chosen again to change it.
            ...(custom ? [{ value: CHANGE, label: 'Change range' }] : []),
          ]}
          onChange={(next) => {
            if (next === CUSTOM || next === CHANGE) setOpen(true);
            else onChange(next as T);
          }}
        />
        {allowCustom ? (
          <Modal
            open={open}
            onOpenChange={setOpen}
            title="Custom time range"
            size="sm"
          >
            {fields}
          </Modal>
        ) : null}
      </>
    );
  }

  return (
    <div className={cx('flex flex-wrap items-center gap-0.5', className)}>
      <SegmentedControl<string>
        ariaLabel={ariaLabel}
        value={custom ? CUSTOM : (value as T)}
        options={presets}
        onChange={(next) => onChange(next as T)}
      />
      {allowCustom ? (
        <Popover open={open} onOpenChange={setOpen}>
          <PopoverTrigger
            aria-label={
              custom ? `Custom time range: ${customLabel}` : 'Custom time range'
            }
            data-chosen={custom ? '' : undefined}
            className={cx(
              'inline-flex min-h-11 items-center gap-1 rounded-xs px-3 text-sm font-medium transition-colors lg:min-h-8',
              'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
              custom
                ? 'segment bg-(--color-place) text-text'
                : 'text-text-muted hover:text-text data-[open]:text-text',
            )}
          >
            {customLabel}
            <ChevronDown
              aria-hidden="true"
              className="size-3.5"
              strokeWidth={1.75}
            />
          </PopoverTrigger>
          <PopoverContent
            align="end"
            sideOffset={6}
            collisionPadding={8}
            aria-label="Custom time range"
            container={
              typeof document === 'undefined' ? undefined : document.body
            }
            className="glass-strong z-50 rounded-md p-4 outline-none"
          >
            {fields}
          </PopoverContent>
        </Popover>
      ) : null}
    </div>
  );
}
