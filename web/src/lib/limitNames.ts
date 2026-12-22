import {
  type PeriodUnknownQuotaMeter,
  type SubscriptionQuotaWindow,
  XAI_QUOTA_WINDOWS,
} from './api';
import type { ProviderFamily } from './providers';

export interface LimitName {
  /** "Weekly limit, Fable only": rows, sentences and accessible names. */
  full: string;
  /** "7d Fable": table headers under a labelled group only. */
  short: string;
}

const LIMIT_NAMES: Record<SubscriptionQuotaWindow, LimitName> = {
  '5h': { full: '5-hour limit', short: '5h' },
  '7d': { full: 'Weekly limit', short: '7d' },
  '7d_fable': { full: 'Weekly limit, Fable only', short: '7d Fable' },
  '7d_sonnet': { full: 'Weekly limit, Sonnet only', short: '7d Sonnet' },
  '7d_opus': { full: 'Weekly limit, Opus only', short: '7d Opus' },
  gemini_5h: { full: '5-hour limit, Gemini', short: 'Gemini 5h' },
  gemini_7d: { full: 'Weekly limit, Gemini', short: 'Gemini 7d' },
  third_party_5h: {
    full: '5-hour limit, Claude and GPT-OSS',
    short: 'Claude 5h',
  },
  third_party_7d: {
    full: 'Weekly limit, Claude and GPT-OSS',
    short: 'Claude 7d',
  },
  xai_weekly: { full: 'Weekly limit', short: '7d' },
  xai_monthly: { full: 'Monthly limit', short: '1mo' },
  overage: { full: 'Extra usage', short: 'Extra' },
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
    (meter.group === 'gemini' ? 'Gemini' : 'Claude and GPT-OSS');
  return { full: `Limit for ${subject}`, short: subject };
}

export type ReadingSource = 'header' | 'api';

/** Where a reading came from: "from response headers". */
export function sourceWords(source: ReadingSource): string {
  return source === 'header' ? 'from response headers' : 'from the usage API';
}
