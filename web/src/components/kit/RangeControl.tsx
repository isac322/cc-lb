import { Popover, PopoverContent, PopoverTrigger } from '@ui-sdk/react/popover';
import { ChevronDown } from 'lucide-react';
import { useState } from 'react';
import { useLocale, useTimezone } from '../../lib/locale';
import { useMediaQuery } from '../layout/useMediaQuery';
import { cx, Modal, SegmentedControl } from '../ui/primitives';
import { Select } from '../ui/Select';
import { TimeRangeBounds } from '../ui/TimeRangeBounds';
import { PHONE_QUERY } from './useElementWidth';

export interface CustomRange {
  since?: number;
  until?: number;
}
/** A preset id, or explicit bounds in unix seconds. */
export type RangeValue<T extends string = string> = T | CustomRange;

const CUSTOM = '__custom__';

/** "12 Dec, 21:00 to 22:30": the year only when it is not the current one. */
function customRangeLabel(
  { since, until }: CustomRange,
  locale: string,
  timeZone: string,
): string {
  const day = (unix: number) =>
    new Date(unix * 1000).toLocaleDateString(locale, {
      day: 'numeric',
      month: 'short',
      year:
        new Date(unix * 1000).getFullYear() === new Date().getFullYear()
          ? undefined
          : 'numeric',
      timeZone,
    });
  const time = (unix: number) =>
    new Date(unix * 1000).toLocaleTimeString(locale, {
      hour: '2-digit',
      minute: '2-digit',
      timeZone,
    });
  const full = (unix: number) => `${day(unix)}, ${time(unix)}`;
  if (since != null && until != null) {
    return day(since) === day(until)
      ? `${full(since)} to ${time(until)}`
      : `${full(since)} to ${full(until)}`;
  }
  if (since != null) return `Since ${full(since)}`;
  if (until != null) return `Until ${full(until)}`;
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
  ariaLabel = 'Time range',
  className,
}: {
  value: RangeValue<T>;
  onChange: (value: RangeValue<T>) => void;
  presets: readonly { value: T; label: string }[];
  allowCustom?: boolean;
  ariaLabel?: string;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const phone = useMediaQuery(PHONE_QUERY);
  const { effective: locale } = useLocale();
  const { effective: timeZone } = useTimezone();
  const custom = typeof value === 'string' ? null : value;
  const customLabel = custom
    ? customRangeLabel(custom, locale, timeZone)
    : 'Custom';
  const bounds = (
    <TimeRangeBounds
      since={custom?.since}
      until={custom?.until}
      onCommit={(next) => {
        if (next.since == null && next.until == null) return;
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
          className={cx('min-h-11 !w-auto min-w-24', className)}
          value={custom ? CUSTOM : value === '' ? '' : (value as T)}
          options={[
            ...presets,
            ...(allowCustom ? [{ value: CUSTOM, label: customLabel }] : []),
          ]}
          onChange={(next) => {
            if (next === CUSTOM) setOpen(true);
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
            <div className="flex flex-col gap-4">{bounds}</div>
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
            className={cx(
              'inline-flex min-h-11 items-center gap-1 rounded-xs px-3 text-sm font-medium transition-colors lg:min-h-8',
              'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
              custom
                ? 'relative bg-raise-2 text-text after:absolute after:inset-x-0 after:bottom-0 after:border-b-2 after:border-text'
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
            <div className="flex flex-wrap items-end gap-3">{bounds}</div>
          </PopoverContent>
        </Popover>
      ) : null}
    </div>
  );
}
