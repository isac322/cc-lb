import type { Principal } from '../../../lib/queries';

export type KeepaliveConfig = NonNullable<Principal['cache_keepalive']>;

export const DEFAULT_KEEPALIVE_CONFIG: KeepaliveConfig = {
  enabled: false,
  refresh_lead_time_5m_secs: 10,
  refresh_lead_time_1h_secs: 300,
  max_refreshes_per_session: 4,
  max_total_duration_secs: 14_400,
  snapshot_max_bytes: 8_388_608,
  min_cache_tokens: 10_000,
  classifier: {
    extra_wait_for_user_tools: [],
    treat_end_turn_as_ambiguous: false,
    openai_responses_enabled: false,
  },
};

export interface KeepaliveDraft {
  enabled: boolean;
  lead5m: number | null;
  lead1h: number | null;
  maxRenewals: number | null;
  maxDuration: number | null;
  snapshotBytes: number | null;
  extraTools: string[];
  treatAmbiguous: boolean;
  openaiResponses: boolean;
}

export const NUMBER_KEYS = [
  'lead5m',
  'lead1h',
  'maxRenewals',
  'maxDuration',
  'snapshotBytes',
] as const satisfies readonly (keyof KeepaliveDraft)[];

/** A cache cannot be renewed before it exists: the lead stays under its life. */
const CACHE_LIFE: Partial<
  Record<(typeof NUMBER_KEYS)[number], { secs: number; words: string }>
> = {
  lead5m: { secs: 300, words: '5 minutes' },
  lead1h: { secs: 3_600, words: '1 hour' },
};

/** Why a number cannot be saved, or null. */
export function numberProblem(
  draft: KeepaliveDraft,
  key: (typeof NUMBER_KEYS)[number],
): string | null {
  const value = draft[key];
  if (value === null || !(value >= 0)) return 'Enter a number, 0 or more.';
  const life = CACHE_LIFE[key];
  return life && value >= life.secs ? `Less than ${life.words}.` : null;
}

export function draftOf(principal: Principal): KeepaliveDraft {
  const config = principal.cache_keepalive ?? DEFAULT_KEEPALIVE_CONFIG;
  return {
    enabled: config.enabled,
    lead5m: config.refresh_lead_time_5m_secs,
    lead1h: config.refresh_lead_time_1h_secs,
    maxRenewals: config.max_refreshes_per_session,
    maxDuration: config.max_total_duration_secs,
    snapshotBytes: config.snapshot_max_bytes,
    extraTools: config.classifier.extra_wait_for_user_tools,
    treatAmbiguous: config.classifier.treat_end_turn_as_ambiguous,
    openaiResponses: config.classifier.openai_responses_enabled ?? false,
  };
}

/** The config to send, or `null` while a number cannot be saved. */
export function configOf(
  draft: KeepaliveDraft,
  base: Principal['cache_keepalive'],
): KeepaliveConfig | null {
  const { lead5m, lead1h, maxRenewals, maxDuration, snapshotBytes } = draft;
  if (
    lead5m === null ||
    lead1h === null ||
    maxRenewals === null ||
    maxDuration === null ||
    snapshotBytes === null ||
    NUMBER_KEYS.some((key) => numberProblem(draft, key) !== null)
  ) {
    return null;
  }
  return {
    enabled: draft.enabled,
    refresh_lead_time_5m_secs: lead5m,
    refresh_lead_time_1h_secs: lead1h,
    max_refreshes_per_session: maxRenewals,
    max_total_duration_secs: maxDuration,
    snapshot_max_bytes: snapshotBytes,
    min_cache_tokens:
      base?.min_cache_tokens ?? DEFAULT_KEEPALIVE_CONFIG.min_cache_tokens,
    classifier: {
      extra_wait_for_user_tools: draft.extraTools,
      treat_end_turn_as_ambiguous: draft.treatAmbiguous,
      openai_responses_enabled: draft.openaiResponses,
    },
  };
}
