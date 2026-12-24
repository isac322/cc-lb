import {
  MUSE_QUOTA_WINDOWS,
  type PeriodUnknownQuotaMeter,
  type SubscriptionQuotaWindow,
  XAI_QUOTA_WINDOWS,
} from './api';
import type { ProviderFamily } from './providers';

export interface LimitName {
  /** "Weekly limit, Fable only": rows, sentences and accessible names. */
  full: string;
  /** Where the full name would wrap; give the cell the full name as title. */
  short: string;
}

/** The word joiners keep a line from breaking inside "GPT-OSS". */
const THIRD_PARTY = 'Claude and GPT\u2060-\u2060OSS';

const LIMIT_NAMES: Record<SubscriptionQuotaWindow, LimitName> = {
  '5h': { full: '5-hour limit', short: '5-hour limit' },
  '7d': { full: 'Weekly limit', short: 'Weekly limit' },
  '7d_fable': {
    full: 'Weekly limit, Fable only',
    short: 'Weekly limit, Fable',
  },
  '7d_sonnet': {
    full: 'Weekly limit, Sonnet only',
    short: 'Weekly limit, Sonnet',
  },
  '7d_opus': { full: 'Weekly limit, Opus only', short: 'Weekly limit, Opus' },
  gemini_5h: { full: '5-hour limit, Gemini', short: '5-hour limit, Gemini' },
  gemini_7d: { full: 'Weekly limit, Gemini', short: 'Weekly limit, Gemini' },
  third_party_5h: {
    full: `5-hour limit, ${THIRD_PARTY}`,
    short: '5-hour limit, Claude',
  },
  third_party_7d: {
    full: `Weekly limit, ${THIRD_PARTY}`,
    short: 'Weekly limit, Claude',
  },
  xai_weekly: { full: 'Weekly limit', short: 'Weekly limit' },
  xai_monthly: { full: 'Monthly limit', short: 'Monthly limit' },
  muse_5h: { full: '5-hour limit', short: '5-hour limit' },
  muse_7d: { full: 'Weekly limit', short: 'Weekly limit' },
  overage: { full: 'Extra usage', short: 'Extra usage' },
  unified: { full: 'Credits', short: 'Credits' },
};

/** Provider limits in reading order; extra usage and credits are not limits. */
export const LIMIT_WINDOWS: Record<
  ProviderFamily,
  readonly SubscriptionQuotaWindow[]
> = {
  anthropic: ['5h', '7d', '7d_fable', '7d_sonnet', '7d_opus'],
  openai: ['5h', '7d'],
  gemini: ['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d'],
  xai: XAI_QUOTA_WINDOWS,
  muse: MUSE_QUOTA_WINDOWS,
};

/** Window ids are unique across providers, so the provider never changes a name. */
export function limitName(
  _provider: ProviderFamily,
  window: string,
): LimitName {
  return (
    LIMIT_NAMES[window as SubscriptionQuotaWindow] ?? {
      full: window,
      short: window,
    }
  );
}

/** Name of a Gemini meter that came without a window length. */
export function periodUnknownLimitName(
  meter: Pick<PeriodUnknownQuotaMeter, 'group' | 'model_id' | 'bucket_id'>,
): LimitName {
  const subject =
    meter.model_id ??
    meter.bucket_id ??
    (meter.group === 'gemini' ? 'Gemini' : THIRD_PARTY);
  return { full: `Limit for ${subject}`, short: subject };
}

export type ReadingSource = 'header' | 'api';

/** Where a reading came from: "from response headers". */
export function sourceWords(source: ReadingSource): string {
  return source === 'header' ? 'from response headers' : 'from the usage API';
}
