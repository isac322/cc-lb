import { memo, useEffect, useMemo, useState } from 'react';
import { useLocale, useTimezone } from '../../lib/locale';
import { useNumbers } from '../../lib/numbers';
import { ValueRow } from '../kit/ValueRow';
import { PlaceHeading } from './PlaceHeading';
import { SearchableSelect } from './SearchableSelect';

const ALL_BCP47_LOCALES = [
  'af-ZA',
  'am-ET',
  'ar-AE',
  'ar-BH',
  'ar-DZ',
  'ar-EG',
  'ar-IQ',
  'ar-JO',
  'ar-KW',
  'ar-LB',
  'ar-LY',
  'ar-MA',
  'ar-OM',
  'ar-QA',
  'ar-SA',
  'ar-SY',
  'ar-TN',
  'ar-YE',
  'as-IN',
  'az-Latn-AZ',
  'be-BY',
  'bg-BG',
  'bn-BD',
  'bn-IN',
  'bs-BA',
  'ca-ES',
  'cs-CZ',
  'cy-GB',
  'da-DK',
  'de-AT',
  'de-CH',
  'de-DE',
  'de-LI',
  'de-LU',
  'el-CY',
  'el-GR',
  'en-AU',
  'en-CA',
  'en-GB',
  'en-IE',
  'en-IN',
  'en-NZ',
  'en-PH',
  'en-SG',
  'en-US',
  'en-ZA',
  'es-AR',
  'es-BO',
  'es-CL',
  'es-CO',
  'es-CR',
  'es-DO',
  'es-EC',
  'es-ES',
  'es-GT',
  'es-HN',
  'es-MX',
  'es-NI',
  'es-PA',
  'es-PE',
  'es-PR',
  'es-PY',
  'es-SV',
  'es-US',
  'es-UY',
  'es-VE',
  'et-EE',
  'eu-ES',
  'fa-IR',
  'fi-FI',
  'fil-PH',
  'fr-BE',
  'fr-CA',
  'fr-CH',
  'fr-FR',
  'fr-LU',
  'fr-MC',
  'ga-IE',
  'gl-ES',
  'gu-IN',
  'he-IL',
  'hi-IN',
  'hr-BA',
  'hr-HR',
  'hu-HU',
  'hy-AM',
  'id-ID',
  'is-IS',
  'it-CH',
  'it-IT',
  'ja-JP',
  'ka-GE',
  'kk-KZ',
  'km-KH',
  'kn-IN',
  'ko-KR',
  'lo-LA',
  'lt-LT',
  'lv-LV',
  'mk-MK',
  'ml-IN',
  'mn-MN',
  'mr-IN',
  'ms-BN',
  'ms-MY',
  'mt-MT',
  'nb-NO',
  'ne-NP',
  'nl-BE',
  'nl-NL',
  'nn-NO',
  'or-IN',
  'pa-IN',
  'pl-PL',
  'ps-AF',
  'pt-BR',
  'pt-PT',
  'ro-MD',
  'ro-RO',
  'ru-RU',
  'si-LK',
  'sk-SK',
  'sl-SI',
  'sq-AL',
  'sr-Cyrl-RS',
  'sr-Latn-RS',
  'sv-FI',
  'sv-SE',
  'sw-KE',
  'sw-TZ',
  'ta-IN',
  'ta-LK',
  'te-IN',
  'th-TH',
  'tr-TR',
  'uk-UA',
  'ur-IN',
  'ur-PK',
  'uz-Latn-UZ',
  'vi-VN',
  'zh-CN',
  'zh-HK',
  'zh-MO',
  'zh-SG',
  'zh-TW',
  'zu-ZA',
];

function getAvailableLocales(
  displayLocale: string,
): { tag: string; label: string }[] {
  try {
    const supported = Intl.DateTimeFormat.supportedLocalesOf(ALL_BCP47_LOCALES);
    const dn = new Intl.DisplayNames([displayLocale], { type: 'language' });
    const regionDn = new Intl.DisplayNames([displayLocale], { type: 'region' });
    const items = supported.map((tag) => {
      try {
        const loc = new Intl.Locale(tag);
        const lang = dn.of(loc.language) ?? loc.language;
        const region = loc.region
          ? (regionDn.of(loc.region) ?? loc.region)
          : '';
        const label = region
          ? `${lang} (${region}), ${tag}`
          : `${lang}, ${tag}`;
        return { tag, label };
      } catch {
        return { tag, label: tag };
      }
    });
    items.sort((a, b) => a.label.localeCompare(b.label, displayLocale));
    return items;
  } catch {
    return ALL_BCP47_LOCALES.map((tag) => ({ tag, label: tag }));
  }
}

/** Used when the runtime cannot enumerate IANA zones. */
const FALLBACK_TIMEZONES = [
  'UTC',
  'Asia/Seoul',
  'Asia/Tokyo',
  'Asia/Shanghai',
  'Europe/London',
  'Europe/Berlin',
  'America/New_York',
  'America/Los_Angeles',
];

/** Owns the 1 Hz tick so only this line renders each second. */
const LivePreviewClock = memo(function LivePreviewClock() {
  const { exactMoment } = useNumbers();
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const id = setInterval(() => setNow(new Date()), 1000);
    return () => clearInterval(id);
  }, []);
  return (
    <span className="tabular-nums">
      {/* As on any other day: "Today" would hide how a date looks. */}
      {exactMoment(now.getTime() / 1000, now.getTime() / 1000 + 2 * 86_400)}
    </span>
  );
});

/** Beside a list, which stands 2 px lower than the text of a value. */
function EditedLabel({ children }: { children: string }) {
  return <span className="block @xl:pt-0.5">{children}</span>;
}

export function DisplaySettings() {
  const { locale, effective, setLocale } = useLocale();
  const { timezone, effective: effectiveTz, setTimezone } = useTimezone();
  const locales = useMemo(
    () => [
      { value: 'auto', label: 'Same as the browser' },
      ...getAvailableLocales(effective).map((entry) => ({
        value: entry.tag,
        label: entry.label,
      })),
    ],
    [effective],
  );
  const timezones = useMemo(
    () => [
      { value: 'auto', label: 'Same as the browser' },
      // The runtime's list has places only.
      ...[
        ...new Set([
          'UTC',
          ...(Intl.supportedValuesOf
            ? Intl.supportedValuesOf('timeZone')
            : FALLBACK_TIMEZONES),
        ]),
      ].map((zone) => ({ value: zone, label: zone.replaceAll('_', ' ') })),
    ],
    [],
  );
  return (
    <>
      <PlaceHeading title="Display" />
      <div className="border-t border-subtle">
        <ValueRow
          label={<EditedLabel>Date and number format</EditedLabel>}
          value={effective}
          editLabel="Edit date and number format"
          editor={
            <SearchableSelect
              aria-label="Date and number format"
              value={locale}
              onChange={setLocale}
              options={locales}
            />
          }
        />
        <ValueRow
          label={<EditedLabel>Time zone</EditedLabel>}
          value={effectiveTz}
          editLabel="Edit time zone"
          editor={
            <SearchableSelect
              aria-label="Time zone"
              value={timezone}
              onChange={setTimezone}
              options={timezones}
            />
          }
        />
        <ValueRow
          label="Example"
          value={<LivePreviewClock />}
          editLabel="Edit example"
        />
      </div>
    </>
  );
}
