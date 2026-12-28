import { useMemo } from 'react';
import { useLocale, useTimezone } from './locale';
import { formatQuotaPercent } from './quotaSeverity';

// The one formatter family. Every function is pure and takes the locale and
// timezone last; components use `useNumbers()`, which binds the operator's.

const NONE = '—';

export interface NumberContext {
  locale: string;
  timeZone: string;
}

/** Number formatting needs only the locale. */
export type LocaleContext = Pick<NumberContext, 'locale'>;

const DEFAULT_CONTEXT: NumberContext = { locale: 'en-US', timeZone: 'UTC' };

type Maybe = number | null | undefined;

function isAmount(value: Maybe): value is number {
  return value != null && Number.isFinite(value) && value >= 0;
}

const numberFormats = new Map<string, Intl.NumberFormat>();
function numberFormat(locale: string, min: number, max: number) {
  const key = `${locale}|${min}|${max}`;
  let format = numberFormats.get(key);
  if (!format) {
    format = new Intl.NumberFormat(locale, {
      minimumFractionDigits: min,
      maximumFractionDigits: max,
    });
    numberFormats.set(key, format);
  }
  return format;
}

const COMPACT_UNITS = [
  [1e12, 'T'],
  [1e9, 'B'],
  [1e6, 'M'],
  [1e3, 'k'],
] as const;

/** `5,669`, `12.3k`, `383.7M`: lists and headlines. */
export function compact(
  value: Maybe,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
): string {
  if (!isAmount(value)) return NONE;
  if (value < 10_000) return numberFormat(locale, 0, 0).format(value);
  // 0.99995 so a value that would round to 1000.0k already reads 1M.
  const [size, unit] =
    COMPACT_UNITS.find(([threshold]) => value >= threshold * 0.99995) ??
    COMPACT_UNITS[3];
  return `${numberFormat(locale, 0, 1).format(value / size)}${unit}`;
}

/** Every digit, grouped. */
export function exact(
  value: Maybe,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
): string {
  return isAmount(value) ? numberFormat(locale, 0, 20).format(value) : NONE;
}

/** Up to `digits` decimals: `3.3`, `0.25`. */
export function decimal(
  value: Maybe,
  digits: number,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
): string {
  return isAmount(value) ? numberFormat(locale, 0, digits).format(value) : NONE;
}

/** Micro-dollars as a total: `$261.07`, `<$0.01`. */
export function cost(
  micros: Maybe,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
): string {
  if (!isAmount(micros)) return NONE;
  if (micros > 0 && micros < 10_000) {
    return `<$${numberFormat(locale, 2, 2).format(0.01)}`;
  }
  return `$${numberFormat(locale, 2, 2).format(micros / 1e6)}`;
}

/** Micro-dollars of one request, to four decimals. */
export function requestCost(
  micros: Maybe,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
): string {
  if (!isAmount(micros)) return NONE;
  if (micros > 0 && micros < 100) {
    return `<$${numberFormat(locale, 4, 4).format(0.0001)}`;
  }
  return `$${numberFormat(locale, 4, 4).format(micros / 1e6)}`;
}

/** A 0-100 figure as whole percent; never rounds up to 100% or down to 0%. */
export const percent = formatQuotaPercent;

/** A 0-1 fraction as whole percent, under the same rounding rule. */
export function share(fraction: Maybe): string {
  return percent(fraction == null ? null : fraction * 100);
}

/** A duration never breaks across lines. */
const JOIN = '\u00a0';

/** `<1 min`, `53 min`, `1h 5m`, `3d 21h`: two largest units, rounded down. */
export function duration(secs: Maybe): string {
  if (!isAmount(secs)) return NONE;
  const minutes = Math.floor(secs / 60);
  if (minutes < 1) return `<1${JOIN}min`;
  if (minutes < 60) return `${minutes}${JOIN}min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return minutes % 60 > 0 ? `${hours}h${JOIN}${minutes % 60}m` : `${hours}h`;
  }
  const days = Math.floor(hours / 24);
  return hours % 24 > 0 ? `${days}d${JOIN}${hours % 24}h` : `${days}d`;
}

const AGE_UNITS = [
  [31_536_000, 'year'],
  [2_592_000, 'month'],
  [604_800, 'week'],
  [86_400, 'day'],
  [3_600, 'hour'],
  [60, 'minute'],
  [1, 'second'],
] as const;
const EN_UNIT: Record<string, string> = {
  year: 'y',
  month: 'mo',
  week: 'w',
  day: 'd',
  hour: 'h',
  minute: 'm',
  second: 's',
};
const KO_UNIT: Record<string, string> = {
  year: '년',
  month: '개월',
  week: '주',
  day: '일',
  hour: '시간',
  minute: '분',
  second: '초',
};

export function isKoreanLocale(locale: string): boolean {
  return locale.toLowerCase().startsWith('ko');
}

/** `4m`, `2h`, or `4분` in Korean. */
export function compactDuration(
  value: number,
  unit: string,
  locale: string,
): string {
  return `${value}${(isKoreanLocale(locale) ? KO_UNIT : EN_UNIT)[unit] ?? unit}`;
}

/**
 * The one relative time, in its largest unit: `just now`, `4m ago`, `1w ago`.
 * A moment still to come (negative) reads `in 4m`. `RelativeTime` keeps it live.
 */
export function ago(
  secs: Maybe,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
): string {
  if (secs == null || !Number.isFinite(secs)) return NONE;
  const korean = isKoreanLocale(locale);
  const distance = Math.round(Math.abs(secs));
  const [size, unit] = AGE_UNITS.find(([size]) => distance >= size) ?? [];
  if (!size || !unit) return korean ? '방금' : 'just now';
  const age = compactDuration(Math.floor(distance / size), unit, locale);
  if (korean) return secs < 0 ? `${age} 후` : `${age} 전`;
  return secs < 0 ? `in ${age}` : `${age} ago`;
}

/** Request timing: `840 ms`, `4.2 s`, `2m 5s`. */
export function latency(
  ms: Maybe,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
): string {
  if (!isAmount(ms)) return NONE;
  if (Math.round(ms) < 1_000) return `${Math.round(ms)} ms`;
  if (ms < 59_950) return `${numberFormat(locale, 1, 1).format(ms / 1e3)} s`;
  const secs = Math.round(ms / 1e3);
  return secs % 60 > 0
    ? `${Math.floor(secs / 60)}m ${secs % 60}s`
    : `${Math.floor(secs / 60)}m`;
}

/**
 * One step of a request in whole milliseconds: `1,234 ms`. Setup steps are
 * measured finer: `0.125 ms`, `<0.001 ms`.
 */
export function millis(
  ms: Maybe,
  context: LocaleContext = DEFAULT_CONTEXT,
  { fine = false }: { fine?: boolean } = {},
): string {
  if (!isAmount(ms)) return NONE;
  if (fine && ms > 0 && ms < 0.001) {
    return `<${decimal(0.001, 3, context)} ms`;
  }
  return `${decimal(ms, fine && ms < 1 ? 3 : 0, context)} ms`;
}

const BYTE_UNITS = ['B', 'KB', 'MB', 'GB', 'TB'] as const;

/** Binary multiples: `512 B`, `1.5 KB`, `32 MB`. */
export function bytesHuman(
  bytes: Maybe,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
): string {
  if (!isAmount(bytes)) return NONE;
  let value = bytes;
  let unit = 0;
  while (value >= 1023.95 && unit < BYTE_UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${numberFormat(locale, 0, 1).format(value)} ${BYTE_UNITS[unit]}`;
}

const dateFormats = new Map<string, Intl.DateTimeFormat>();
const DATE_OPTIONS = {
  clock: { hour: '2-digit', minute: '2-digit', hourCycle: 'h23' },
  clockSecs: {
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hourCycle: 'h23',
  },
  weekday: { weekday: 'short' },
  day: { day: 'numeric', month: 'short' },
  dayYear: { day: 'numeric', month: 'short', year: 'numeric' },
  key: { year: 'numeric', month: '2-digit', day: '2-digit' },
} as const satisfies Record<string, Intl.DateTimeFormatOptions>;

function formatDate(
  unixSecs: number,
  style: keyof typeof DATE_OPTIONS,
  { locale, timeZone }: NumberContext,
): string {
  const key = `${style}|${locale}|${timeZone}`;
  let format = dateFormats.get(key);
  if (!format) {
    format = new Intl.DateTimeFormat(locale, {
      ...DATE_OPTIONS[style],
      timeZone,
    });
    dateFormats.set(key, format);
  }
  return format.format(unixSecs * 1000);
}

/** `21:04`, or `21:04:37` with `seconds`. */
export function clockTime(
  unixSecs: Maybe,
  context = DEFAULT_CONTEXT,
  { seconds = false }: { seconds?: boolean } = {},
): string {
  if (!isAmount(unixSecs)) return NONE;
  return formatDate(unixSecs, seconds ? 'clockSecs' : 'clock', context);
}

/** `Today`, `Yesterday`, `Dec 12`, with the year when it is another year. */
export function dayLabel(
  unixSecs: Maybe,
  nowUnixSecs: number,
  context = DEFAULT_CONTEXT,
): string {
  if (!isAmount(unixSecs)) return NONE;
  const day = formatDate(unixSecs, 'key', context);
  if (day === formatDate(nowUnixSecs, 'key', context)) return 'Today';
  if (day === formatDate(nowUnixSecs - 86_400, 'key', context)) {
    return 'Yesterday';
  }
  const year = { ...context, locale: 'en-US' };
  const sameYear =
    formatDate(unixSecs, 'key', year).slice(-4) ===
    formatDate(nowUnixSecs, 'key', year).slice(-4);
  return formatDate(unixSecs, sameYear ? 'day' : 'dayYear', context);
}

/** `Nov 1` in UTC: billing months and grants begin and end at UTC midnight. */
export function utcDay(
  unixSecs: Maybe,
  { locale }: LocaleContext = DEFAULT_CONTEXT,
  { year = false }: { year?: boolean } = {},
): string {
  if (!isAmount(unixSecs)) return NONE;
  const context = { locale, timeZone: 'UTC' };
  return formatDate(unixSecs, year ? 'dayYear' : 'day', context);
}

/** Shortest unambiguous moment: `14:20`, `Fri 14:20`, `Dec 12, 14:20`. */
export function momentLabel(
  unixSecs: Maybe,
  nowUnixSecs: number,
  context = DEFAULT_CONTEXT,
): string {
  if (!isAmount(unixSecs)) return NONE;
  const clock = clockTime(unixSecs, context);
  const day = dayLabel(unixSecs, nowUnixSecs, context);
  if (day === 'Today') return clock;
  if (day === 'Yesterday') return `yesterday ${clock}`;
  return Math.abs(unixSecs - nowUnixSecs) < 6 * 86_400
    ? `${formatDate(unixSecs, 'weekday', context)} ${clock}`
    : `${day}, ${clock}`;
}

/** The whole moment, for a hint: `Today, 21:05:04`, `Dec 24, 21:05:04`. */
export function exactMoment(
  unixSecs: Maybe,
  nowUnixSecs: number,
  context = DEFAULT_CONTEXT,
): string {
  if (!isAmount(unixSecs)) return NONE;
  const clock = clockTime(unixSecs, context, { seconds: true });
  return `${dayLabel(unixSecs, nowUnixSecs, context)}, ${clock}`;
}

/** The formatter family bound to the operator's locale and timezone. */
export function useNumbers() {
  const { effective: locale } = useLocale();
  const { effective: timeZone } = useTimezone();
  return useMemo(() => {
    const context: NumberContext = { locale, timeZone };
    return {
      context,
      compact: (value: Maybe) => compact(value, context),
      exact: (value: Maybe) => exact(value, context),
      cost: (micros: Maybe) => cost(micros, context),
      requestCost: (micros: Maybe) => requestCost(micros, context),
      decimal: (value: Maybe, digits: number) =>
        decimal(value, digits, context),
      millis: (ms: Maybe, options?: { fine?: boolean }) =>
        millis(ms, context, options),
      utcDay: (unixSecs: Maybe, options?: { year?: boolean }) =>
        utcDay(unixSecs, context, options),
      latency: (ms: Maybe) => latency(ms, context),
      bytesHuman: (bytes: Maybe) => bytesHuman(bytes, context),
      clockTime: (unixSecs: Maybe, options?: { seconds?: boolean }) =>
        clockTime(unixSecs, context, options),
      dayLabel: (unixSecs: Maybe, nowUnixSecs = Date.now() / 1000) =>
        dayLabel(unixSecs, nowUnixSecs, context),
      momentLabel: (unixSecs: Maybe, nowUnixSecs = Date.now() / 1000) =>
        momentLabel(unixSecs, nowUnixSecs, context),
      exactMoment: (unixSecs: Maybe, nowUnixSecs = Date.now() / 1000) =>
        exactMoment(unixSecs, nowUnixSecs, context),
      percent,
      share,
      duration,
      ago: (secs: Maybe) => ago(secs, context),
    };
  }, [locale, timeZone]);
}

export type Numbers = ReturnType<typeof useNumbers>;
