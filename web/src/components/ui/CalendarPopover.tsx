import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  Calendar,
  CalendarDay,
  CalendarGrid,
  CalendarHeading,
  CalendarNext,
  CalendarPrevious,
  CalendarWeekday,
  CalendarWeekdays,
  CalendarWeeks,
} from '@ui-sdk/react/calendar';
import { Popover, PopoverContent, PopoverTrigger } from '@ui-sdk/react/popover';
import { Calendar as CalendarIcon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { formatDatePart, parseDatePart } from '../../lib/calendarDate';
import { useLocale } from '../../lib/locale';
import { cx } from './primitives';

interface CalendarPopoverProps {
  readonly value: string;
  readonly onPickDate: (isoDate: string) => void;
  readonly onEscape?: () => void;
  readonly triggerLabel: string;
}

const DESKTOP_QUERY = '(min-width: 1024px)';
// Below `lg` the trigger fills the field's 32px left inset at full field
// height, so the icon is a 44px-tall target without covering typed text. The
// calendar then opens below the field, so the trigger keeps to its top.
const TRIGGER_CLASS = cx(
  'absolute left-1.5 top-1/2 -translate-y-1/2 max-lg:top-0 max-lg:translate-y-0 inline-flex items-center justify-center',
  'w-6 h-6 max-lg:left-0 max-lg:w-8 max-lg:h-11 lg:w-5 lg:h-5 rounded-sm text-text-faint hover:text-text hover:bg-overlay-5 transition-colors',
  'focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent',
);

function useDesktopCalendar(): boolean {
  const [isDesktop, setIsDesktop] = useState(() =>
    typeof window.matchMedia === 'function'
      ? window.matchMedia(DESKTOP_QUERY).matches
      : true,
  );

  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return;
    const media = window.matchMedia(DESKTOP_QUERY);
    const update = () => setIsDesktop(media.matches);
    media.addEventListener('change', update);
    update();
    return () => media.removeEventListener('change', update);
  }, []);

  return isDesktop;
}

function CalendarChevron({ next }: { readonly next?: boolean }) {
  return (
    <svg
      aria-hidden="true"
      className="rdp-chevron"
      width={24}
      height={24}
      viewBox="0 0 24 24"
    >
      <polygon
        points="16 18.112 9.81111111 12 16 5.87733333 14.0888889 4 6 12 14.0888889 20"
        transform={next ? 'translate(24 0) scale(-1 1)' : undefined}
      />
    </svg>
  );
}

function CalendarContent({
  selected,
  onSelect,
}: {
  readonly selected: string | null;
  readonly onSelect: (date: string) => void;
}) {
  const { effective: locale } = useLocale();
  return (
    <Calendar
      value={selected}
      defaultMonth={selected?.slice(0, 7)}
      showOutsideDays
      fixedWeeks
      locale={locale}
      lang={locale}
      weekdayFormat="two-letter"
      className="rdp-root cclb-calendar"
      onValueChange={(date) => {
        if (typeof date === 'string') onSelect(date);
      }}
    >
      <div className="rdp-months">
        <nav className="rdp-nav" aria-label="Navigation bar">
          <CalendarPrevious
            className="rdp-button_previous"
            aria-label="Go to the Previous Month"
          >
            <CalendarChevron />
          </CalendarPrevious>
          <CalendarNext
            className="rdp-button_next"
            aria-label="Go to the Next Month"
          >
            <CalendarChevron next />
          </CalendarNext>
        </nav>
        <div className="rdp-month">
          <div className="rdp-month_caption">
            <CalendarHeading
              render={<span role="status" />}
              className="rdp-caption_label"
            />
          </div>
          <CalendarGrid className="rdp-month_grid" aria-multiselectable={false}>
            <CalendarWeekdays aria-hidden="true" className="rdp-weekdays">
              {(index) => (
                <CalendarWeekday className="rdp-weekday" index={index} />
              )}
            </CalendarWeekdays>
            <CalendarWeeks className="rdp-weeks">
              {({ date }) => (
                <CalendarDay
                  value={date}
                  render={(props, day) => (
                    <td
                      role={props.role}
                      aria-selected={day.selected || undefined}
                      data-day={date}
                      data-month={day.outside ? date.slice(0, 7) : undefined}
                      data-selected={day.selected || undefined}
                      data-outside={day.outside || undefined}
                      data-today={day.today || undefined}
                      data-disabled={day.disabled || undefined}
                      className={cx(
                        'rdp-day',
                        day.selected && 'rdp-selected',
                        day.outside && 'rdp-outside',
                        day.today && 'rdp-today',
                        day.disabled && 'rdp-disabled',
                      )}
                    >
                      <button
                        {...props}
                        role={undefined}
                        aria-selected={undefined}
                        type="button"
                        className="rdp-day_button"
                        tabIndex={props.tabIndex ?? -1}
                        disabled={day.disabled}
                        aria-label={`${day.today ? 'Today, ' : ''}${props['aria-label']}${day.selected ? ', selected' : ''}`}
                      />
                    </td>
                  )}
                />
              )}
            </CalendarWeeks>
          </CalendarGrid>
        </div>
      </div>
    </Calendar>
  );
}

/** The chosen day, else today: where the arrow keys start. */
const startDay = (calendar: HTMLElement | null) =>
  calendar?.querySelector<HTMLElement>('.rdp-selected button') ??
  calendar?.querySelector<HTMLElement>('.rdp-today button') ??
  null;

/** The calendar in place, below the field: no dialog over the dialog. */
function InlineCalendar({
  selected,
  onSelect,
  onEscape,
}: {
  readonly selected: string | null;
  readonly onSelect: (date: string) => void;
  readonly onEscape: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    // The days are drawn one step after the calendar itself.
    const frame = requestAnimationFrame(() => {
      startDay(ref.current)?.focus({ preventScroll: true });
      ref.current?.scrollIntoView?.({ block: 'nearest' });
    });
    return () => cancelAnimationFrame(frame);
  }, []);
  return (
    <div
      ref={ref}
      className="mt-2 flex justify-center"
      onKeyDown={(event) => {
        if (event.key !== 'Escape') return;
        event.preventDefault();
        event.stopPropagation();
        onEscape();
      }}
    >
      <CalendarContent selected={selected} onSelect={onSelect} />
    </div>
  );
}

export function CalendarPopover({
  value,
  onPickDate,
  onEscape,
  triggerLabel,
}: CalendarPopoverProps) {
  const [open, setOpen] = useState(false);
  const date = parseDatePart(value);
  const selected = date === undefined ? null : formatDatePart(date);
  const isDesktop = useDesktopCalendar();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const calendarRef = useRef<HTMLDivElement>(null);
  const selectDate = (isoDate: string) => {
    onPickDate(isoDate);
    setOpen(false);
    if (!isDesktop) triggerRef.current?.focus();
  };

  if (!isDesktop) {
    return (
      <>
        <SdkButton
          ref={triggerRef}
          type="button"
          aria-label={triggerLabel}
          aria-expanded={open}
          className={TRIGGER_CLASS}
          onKeyDown={(event) => {
            if (event.key !== 'Escape' || !open) return;
            event.preventDefault();
            event.stopPropagation();
            setOpen(false);
          }}
          onClick={() => setOpen((shown) => !shown)}
        >
          <CalendarIcon className="w-4 h-4" />
        </SdkButton>
        {open ? (
          <InlineCalendar
            selected={selected}
            onSelect={selectDate}
            onEscape={() => {
              setOpen(false);
              triggerRef.current?.focus();
              onEscape?.();
            }}
          />
        ) : null}
      </>
    );
  }

  return (
    <Popover
      open={open}
      onOpenChange={(nextOpen, eventDetails) => {
        setOpen(nextOpen);
        if (!nextOpen && eventDetails.reason === 'escape-key') onEscape?.();
      }}
    >
      <PopoverTrigger aria-label={triggerLabel} className={TRIGGER_CLASS}>
        <CalendarIcon className="w-4 h-4" />
      </PopoverTrigger>
      <PopoverContent
        ref={calendarRef}
        initialFocus={() => startDay(calendarRef.current)}
        align="start"
        side="top"
        sideOffset={6}
        collisionPadding={5}
        className="z-50 glass-strong rounded-md p-2 text-text outline-none"
        container={typeof document === 'undefined' ? undefined : document.body}
      >
        <CalendarContent selected={selected} onSelect={selectDate} />
      </PopoverContent>
    </Popover>
  );
}
