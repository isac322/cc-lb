import { useMemo } from 'react';
import {
  apiKeyAccessOf,
  type CredentialMode,
  type RequestEventKind,
  type Upstream,
  type UpstreamKind,
} from './api';
import { useUpstreams } from './queries';

export const PROVIDER_FAMILIES = [
  'anthropic',
  'openai',
  'gemini',
  'xai',
  'muse',
] as const;
export type ProviderFamily = (typeof PROVIDER_FAMILIES)[number];
export const PROVIDER_LABELS: Record<ProviderFamily, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  gemini: 'Gemini',
  xai: 'xAI (Grok)',
  muse: 'Muse (Meta)',
};

/**
 * Request endpoint kinds that can be attributed to a provider without an
 * upstream inventory lookup. Shared endpoint families stay in every provider
 * that can expose them; ambiguous or provider-neutral kinds are intentionally
 * absent and fall back to the upstream identity.
 */
export const REQUEST_EVENT_KINDS_BY_PROVIDER: Record<
  ProviderFamily,
  readonly RequestEventKind[]
> = {
  anthropic: ['messages', 'count_tokens', 'completions'],
  openai: [
    'count_tokens',
    'openai_responses',
    'chat_completions',
    'completions',
    'embeddings',
    'moderations',
    'audio',
    'images',
    'codex_auxiliary',
  ],
  gemini: [
    'gemini_generate_content',
    'gemini_count_tokens',
    'chat_completions',
    'embeddings',
    'images',
    'gemini_predict',
  ],
  xai: ['openai_responses', 'chat_completions', 'images', 'audio'],
  muse: [
    'messages',
    'count_tokens',
    'openai_responses',
    'chat_completions',
    'images',
    'audio',
  ],
};

export function requestEventKindsForProvider(
  provider: ProviderFamily,
): readonly RequestEventKind[] {
  return REQUEST_EVENT_KINDS_BY_PROVIDER[provider];
}

export function providersForRequestEventKind(
  kind: RequestEventKind | null | undefined,
): readonly ProviderFamily[] {
  if (kind == null) return [];
  return PROVIDER_FAMILIES.filter((provider) =>
    REQUEST_EVENT_KINDS_BY_PROVIDER[provider].includes(kind),
  );
}

/** Best-effort family of a model id, for rows without an upstream identity. */
export function inferProviderFromModel(
  model: string | null | undefined,
): ProviderFamily | null {
  if (model == null) return null;
  let normalized = model.trim().toLowerCase();
  if (!normalized) return null;
  const slashIndex = normalized.lastIndexOf('/');
  if (slashIndex >= 0) {
    normalized = normalized.slice(slashIndex + 1);
  }
  if (normalized.startsWith('claude')) return 'anthropic';
  if (
    normalized.startsWith('gpt-') ||
    normalized.startsWith('gpt4') ||
    normalized.startsWith('gpt5') ||
    normalized.startsWith('gpt6') ||
    normalized.startsWith('o1') ||
    normalized.startsWith('o3') ||
    normalized.startsWith('o4') ||
    normalized.startsWith('chatgpt') ||
    normalized.startsWith('codex') ||
    normalized.startsWith('text-embedding') ||
    normalized.startsWith('whisper') ||
    normalized.startsWith('tts-') ||
    normalized.startsWith('dall-e')
  ) {
    return 'openai';
  }
  if (
    normalized.startsWith('gemini') ||
    normalized.startsWith('imagen') ||
    normalized.startsWith('veo') ||
    normalized.startsWith('gemma')
  ) {
    return 'gemini';
  }
  if (normalized.startsWith('grok')) return 'xai';
  if (
    normalized.startsWith('muse') ||
    normalized.startsWith('sam-') ||
    normalized.startsWith('assetgen')
  ) {
    return 'muse';
  }
  return null;
}

const UPSTREAM_AUTH_MODES: Record<
  UpstreamKind,
  'subscription' | 'api_key' | 'google_credential'
> = {
  anthropic_oauth: 'subscription',
  anthropic_api_key: 'api_key',
  openai_oauth: 'subscription',
  openai_api_key: 'api_key',
  gemini_oauth: 'subscription',
  gemini_api_key: 'api_key',
  xai_oauth: 'subscription',
  xai_api_key: 'api_key',
  muse_oauth: 'subscription',
  muse_api_key: 'api_key',
  vertex_api_key: 'api_key',
  vertex_credential: 'google_credential',
};

export type UpstreamAuthMode = (typeof UPSTREAM_AUTH_MODES)[UpstreamKind];

export function upstreamAuthMode(kind: UpstreamKind): UpstreamAuthMode {
  return UPSTREAM_AUTH_MODES[kind];
}

export type UpstreamAuthFilter = 'oauth' | 'api_key' | 'credential' | 'wif';

export function upstreamMatchesAuthFilter(
  kind: UpstreamKind,
  filter: UpstreamAuthFilter,
  credentialMode: CredentialMode = 'stored_secret',
): boolean {
  if (credentialMode === 'wif') {
    return filter === 'wif';
  }
  const mode = upstreamAuthMode(kind);
  return (
    (filter === 'oauth' && mode === 'subscription') ||
    (filter === 'api_key' && mode === 'api_key') ||
    (filter === 'credential' && mode === 'google_credential')
  );
}

const PROVIDER_BY_KIND: Record<UpstreamKind, ProviderFamily> = {
  anthropic_oauth: 'anthropic',
  anthropic_api_key: 'anthropic',
  openai_oauth: 'openai',
  openai_api_key: 'openai',
  gemini_oauth: 'gemini',
  gemini_api_key: 'gemini',
  vertex_api_key: 'gemini',
  vertex_credential: 'gemini',
  xai_oauth: 'xai',
  xai_api_key: 'xai',
  muse_oauth: 'muse',
  muse_api_key: 'muse',
};

export function providerOf(kind: UpstreamKind): ProviderFamily {
  return PROVIDER_BY_KIND[kind];
}

export function isOAuthUpstreamKind(kind: UpstreamKind): boolean {
  return upstreamAuthMode(kind) === 'subscription';
}

export function upstreamTypeLabel(
  kind: UpstreamKind,
  credentialMode: CredentialMode = 'stored_secret',
):
  | 'Subscription'
  | 'API key'
  | 'Google credential'
  | 'Workload identity (WIF)'
  | 'Vertex WIF'
  | 'Gemini Direct WIF' {
  if (credentialMode === 'wif') {
    if (kind === 'vertex_credential') return 'Vertex WIF';
    if (kind === 'gemini_api_key') return 'Gemini Direct WIF';
    return 'Workload identity (WIF)';
  }
  switch (upstreamAuthMode(kind)) {
    case 'subscription':
      return 'Subscription';
    case 'google_credential':
      return 'Google credential';
    case 'api_key':
      return 'API key';
  }
}

export function upstreamKindLabel(
  kind: UpstreamKind,
  credentialMode: CredentialMode = 'stored_secret',
): string {
  if (kind === 'vertex_credential' && credentialMode === 'wif') {
    return 'Vertex Workload identity (WIF)';
  }
  if (kind === 'gemini_api_key' && credentialMode === 'wif') {
    return 'Gemini Direct Workload identity (WIF)';
  }
  if (kind === 'vertex_api_key') return 'Vertex API key';
  if (kind === 'vertex_credential') return 'Vertex credential';
  return `${PROVIDER_LABELS[providerOf(kind)]} ${upstreamTypeLabel(kind, credentialMode)}`;
}

/** Canonical order also makes URL parameters and query-cache identities stable. */
export function parseProviders(
  value: string | undefined,
): ProviderFamily[] | undefined {
  if (value === undefined) return undefined;
  const selected = new Set(value.split(','));
  return PROVIDER_FAMILIES.filter((provider) => selected.has(provider));
}

export interface ProviderCapabilities {
  subscriptionQuota: boolean;
  /** Whether subscription quota feeds the Router preference. */
  routingQuota: boolean;
  quotaHistory: boolean;
  limitReset: boolean;
  warmup: boolean;
  cacheKeepalive: boolean;
  anthropicBillingNotice: boolean;
}
const NONE: ProviderCapabilities = {
  subscriptionQuota: false,
  routingQuota: false,
  quotaHistory: false,
  limitReset: false,
  warmup: false,
  cacheKeepalive: false,
  anthropicBillingNotice: false,
};
/** UI-exposed backend capabilities. Subscription quota is available for
 * imported OpenAI/Gemini/xAI/Muse credentials through the shared quota
 * endpoints. */
export const PROVIDER_CAPABILITIES: Record<
  UpstreamKind,
  Readonly<ProviderCapabilities>
> = {
  anthropic_oauth: {
    ...NONE,
    subscriptionQuota: true,
    routingQuota: true,
    quotaHistory: true,
    limitReset: true,
    warmup: true,
    cacheKeepalive: true,
    anthropicBillingNotice: true,
  },
  anthropic_api_key: { ...NONE, cacheKeepalive: true },
  openai_oauth: {
    ...NONE,
    subscriptionQuota: true,
    routingQuota: true,
    quotaHistory: true,
    limitReset: true,
    warmup: true,
    cacheKeepalive: true,
  },
  openai_api_key: { ...NONE, cacheKeepalive: true },
  gemini_oauth: {
    ...NONE,
    subscriptionQuota: true,
    routingQuota: true,
    quotaHistory: true,
    warmup: true,
  },
  gemini_api_key: NONE,
  xai_oauth: {
    ...NONE,
    subscriptionQuota: true,
    routingQuota: true,
    quotaHistory: true,
  },
  xai_api_key: NONE,
  muse_oauth: {
    ...NONE,
    subscriptionQuota: true,
    routingQuota: true,
    quotaHistory: true,
    warmup: true,
  },
  muse_api_key: NONE,
  vertex_api_key: NONE,
  vertex_credential: NONE,
};

export function capabilitiesOf(
  kind: UpstreamKind,
): Readonly<ProviderCapabilities> {
  return PROVIDER_CAPABILITIES[kind];
}

const PROVIDER_DEFAULT_ENDPOINTS: Record<ProviderFamily, string> = {
  anthropic: 'https://api.anthropic.com',
  openai: 'https://api.openai.com',
  gemini: 'https://generativelanguage.googleapis.com',
  xai: 'https://api.x.ai/',
  muse: 'https://api.meta.ai/',
};

export function vertexHostFor(location: string | null | undefined): string {
  const normalized = location?.trim().toLowerCase() || 'global';
  if (normalized === 'global') return 'aiplatform.googleapis.com';
  if (normalized === 'us' || normalized === 'eu') {
    return `aiplatform.${normalized}.rep.googleapis.com`;
  }
  return `${normalized}-aiplatform.googleapis.com`;
}

/**
 * Credits page of the billing account linked to a Vertex upstream's project.
 * Google has no API for credit balances, so the console is where operators
 * read them. Express keys carry no project, so they open the billing home.
 */
export function vertexBillingUrl(projectId: string | null | undefined): string {
  return projectId
    ? `https://console.cloud.google.com/billing/credits?project=${encodeURIComponent(projectId)}`
    : 'https://console.cloud.google.com/billing';
}

export function isDefaultProviderEndpoint(
  kind: UpstreamKind,
  value: string,
  vertexLocation?: string | null,
): boolean {
  return (
    value.trim().replace(/\/+$/, '') ===
    defaultEndpointFor(kind, vertexLocation).replace(/\/+$/, '')
  );
}

/** Proxy defaults differ for imported OAuth credentials (Codex / Code Assist). */
export function defaultEndpointFor(
  kind: UpstreamKind,
  vertexLocation?: string | null,
): string {
  if (kind === 'openai_oauth') return 'https://chatgpt.com/backend-api/codex';
  if (kind === 'gemini_oauth')
    return 'https://cloudcode-pa.googleapis.com/v1internal';
  if (kind === 'xai_oauth') return 'https://cli-chat-proxy.grok.com/';
  if (kind === 'vertex_api_key' || kind === 'vertex_credential') {
    return `https://${vertexHostFor(vertexLocation)}`;
  }
  return PROVIDER_DEFAULT_ENDPOINTS[providerOf(kind)];
}

export type VertexCredentialHealth = 'ok' | 'warning' | 'rejected';

export function classifyVertexCredential(
  reason: string | null | undefined,
): VertexCredentialHealth {
  if (
    reason === 'vertex_credential_invalid_grant' ||
    reason === 'vertex_credential_invalid_client'
  ) {
    return 'rejected';
  }
  return reason?.startsWith('vertex_credential_') ? 'warning' : 'ok';
}

/**
 * The runtime reports an upstream created without a credential (the first
 * step of create-then-install) as an apply error. That is a setup step, not a
 * failure. Matches the validation messages in cc-lb-control.
 */
export function isMissingCredentialError(
  error: string | null | undefined,
): boolean {
  return /\bmissing (?:api_key_ciphertext|oauth credentials|credential ciphertext|wif_config)$/.test(
    error ?? '',
  );
}

export type UpstreamAttentionReason =
  'credential_missing' | 'apply_error' | 'key_unverified' | 'credential_check';
/** Shared base attention rule used by installation summaries and upstream rows.
 * Disabled upstreams do not count unless the upstream list has a live nudge,
 * which is unavailable in the inventory-only installation summary.
 */
export function upstreamAttentionReason(
  upstream: Upstream,
): UpstreamAttentionReason | null {
  if (!upstream.enabled) return null;
  if (isMissingCredentialError(upstream.status.last_apply_error))
    return 'credential_missing';
  if (upstream.status.last_apply_error) return 'apply_error';
  if (apiKeyAccessOf(upstream)?.verified === false) return 'key_unverified';
  if (
    upstream.api_key_access?.inference === 'denied' ||
    upstream.api_key_access?.last_error
  ) {
    return 'credential_check';
  }
  return null;
}
export interface ProviderCounts {
  configured: number;
  enabled: number;
  attention: number;
}
export interface Installation {
  mode: 'unknown' | 'empty' | 'single' | 'multi';
  /** Configured families, including disabled upstreams; never the current lens. */
  providers: ProviderFamily[];
  counts: Record<ProviderFamily, ProviderCounts>;
  /** Cached inventory can remain useful while its last refresh failed. */
  stale: boolean;
}
export function installationFromUpstreams(
  upstreams: readonly Upstream[] | undefined,
  stale = false,
): Installation {
  const counts: Record<ProviderFamily, ProviderCounts> = {
    anthropic: { configured: 0, enabled: 0, attention: 0 },
    openai: { configured: 0, enabled: 0, attention: 0 },
    gemini: { configured: 0, enabled: 0, attention: 0 },
    xai: { configured: 0, enabled: 0, attention: 0 },
    muse: { configured: 0, enabled: 0, attention: 0 },
  };
  for (const upstream of upstreams ?? []) {
    const count = counts[providerOf(upstream.kind)];
    count.configured += 1;
    if (upstream.enabled) count.enabled += 1;
    if (upstreamAttentionReason(upstream) !== null) count.attention += 1;
  }
  const providers = PROVIDER_FAMILIES.filter(
    (provider) => counts[provider].configured > 0,
  );
  return {
    mode:
      upstreams === undefined
        ? 'unknown'
        : providers.length === 0
          ? 'empty'
          : providers.length === 1
            ? 'single'
            : 'multi',
    providers,
    counts,
    stale,
  };
}
/** Preview inventory changes installation mode; a design's provider lens does not. */
export function useInstallation(): Installation {
  const inventory = useUpstreams();
  return useMemo(
    () =>
      installationFromUpstreams(inventory.data?.upstreams, inventory.isError),
    [inventory.data, inventory.isError],
  );
}
