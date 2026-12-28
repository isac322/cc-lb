import { type HTMLAttributes, type ReactNode, useMemo } from 'react';
import TimeAgo, { type Formatter } from 'react-timeago';
import { useLocale } from '../../lib/locale';
import {
  ago,
  compactDuration,
  isKoreanLocale,
  useNumbers,
} from '../../lib/numbers';
import { cx, Hint } from './primitives';

export type ResetTimeParts = {
  prefix: string;
  value: string;
  suffix: string;
};

/**
 * Formats the reset countdown into alignment-friendly parts without changing
 * the locale-specific wording used by the whole-string formatter.
 */
export function formatResetParts(
  value: number,
  unit: string,
  suffix: string,
  locale: string,
  compact = false,
): ResetTimeParts {
  const korean = isKoreanLocale(locale);
  const duration =
    compact || korean
      ? compactDuration(value, unit, locale)
      : `${value} ${unit}${value === 1 ? '' : 's'}`;

  if (korean) {
    return suffix === 'from now'
      ? { prefix: '', value: duration, suffix: '후 초기화' }
      : { prefix: '', value: duration, suffix: '전 초기화됨' };
  }

  if (suffix === 'from now') {
    return { prefix: 'Resets in', value: duration, suffix: '' };
  }
  if (compact && unit === 'day' && value > 1) {
    return { prefix: 'Reset', value: '>1d', suffix: 'ago (stale)' };
  }
  return { prefix: 'Reset', value: duration, suffix: 'ago' };
}

function resetPartsText(parts: ResetTimeParts): string {
  return [parts.prefix, parts.value, parts.suffix]
    .filter((part) => part.length > 0)
    .join(' ');
}

function makeResetFormatter(locale: string, compact: boolean): Formatter {
  return (value, unit, suffix) =>
    resetPartsText(formatResetParts(value, unit, suffix, locale, compact));
}

function validDate(ts: Date | number | null | undefined): Date | null {
  if (ts == null) return null;
  const date = typeof ts === 'number' ? new Date(ts) : ts;
  return Number.isFinite(date.getTime()) ? date : null;
}

/** Written when the hint opens, so "Today" is never yesterday's. */
function Moment({ date }: { date: Date }) {
  const { exactMoment } = useNumbers();
  return exactMoment(date.getTime() / 1000);
}

function ResetPartsContainer({
  children,
  ...props
}: HTMLAttributes<HTMLSpanElement>) {
  return (
    <span {...props} className={cx('contents cursor-help', props.className)}>
      {children}
    </span>
  );
}

/** Live reset parts for layouts that share their columns across several rows. */
export function ResetCountdownParts({
  ts,
  className,
  compact = false,
  renderParts,
}: {
  ts: Date | number | null | undefined;
  className?: string;
  compact?: boolean;
  renderParts: (parts: ResetTimeParts) => ReactNode;
}) {
  const { effective: locale } = useLocale();
  const date = useMemo(() => validDate(ts), [ts]);
  const formatter = useMemo<Formatter>(
    () => (value, unit, suffix) =>
      renderParts(formatResetParts(value, unit, suffix, locale, compact)),
    [compact, locale, renderParts],
  );

  if (!date) {
    return <span className={cx('text-text-faint', className)}>—</span>;
  }

  return (
    <Hint label={<Moment date={date} />} side="top">
      <TimeAgo
        component={ResetPartsContainer}
        date={date}
        formatter={formatter}
        title=""
      />
    </Hint>
  );
}

/** `4m ago`, `in 2h`: the words of `ago`, kept current. */
export function RelativeTime({
  ts,
  className,
}: {
  ts: Date | number | null | undefined;
  className?: string;
}) {
  const { effective: locale } = useLocale();
  const date = useMemo(() => validDate(ts), [ts]);
  const formatter = useMemo<Formatter>(
    () => (_value, _unit, _suffix, epochMs) =>
      ago((Date.now() - epochMs) / 1000, { locale }),
    [locale],
  );
  if (!date) return <span className={cx('text-text-faint', className)}>—</span>;
  return (
    <Hint label={<Moment date={date} />}>
      <span className={cx('cursor-help', className)}>
        <TimeAgo component="span" date={date} formatter={formatter} title="" />
      </span>
    </Hint>
  );
}

export function ResetCountdown({
  ts,
  className,
  compact = false,
}: {
  ts: Date | number | null | undefined;
  className?: string;
  compact?: boolean;
}) {
  const { effective: locale } = useLocale();
  const date = useMemo(() => validDate(ts), [ts]);
  const formatter = useMemo(
    () => makeResetFormatter(locale, compact),
    [locale, compact],
  );

  if (!date) return <span className={cx('text-text-faint', className)}>—</span>;

  return (
    <Hint label={<Moment date={date} />} side="top">
      <span className={cx('cursor-help', className)}>
        <TimeAgo component="span" date={date} formatter={formatter} title="" />
      </span>
    </Hint>
  );
}
