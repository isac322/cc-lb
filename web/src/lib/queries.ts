// biome-ignore-all lint/suspicious/noExplicitAny: existing API types use any for record params
// TanStack Query hooks for every admin v1 endpoint surfaced by the dashboard.
// Endpoint paths, wire types and auth transport come from `./api` and
// `./cacheKeepaliveApi`; the server registers the matching routes under
// `crates/cc-lb-admin/src/v1/`.

import {
  type FetchNextPageOptions,
  hashKey,
  type InfiniteData,
  type QueryClient,
  queryOptions,
  useIsMutating,
  useMutation,
  useQuery,
  useQueryClient,
} from '@tanstack/react-query';
import { useMemo, useRef } from 'react';
import {
  type AnthropicWorkspace,
  ApiError,
  type Upstream as ApiUpstream,
  type AuditCategory,
  type AuditQueryResponse,
  appendQueryParams,
  type ConfigDraftSavedResponse,
  type ConfigEditorResponse,
  type ConfigFileSavedResponse,
  type ConfigHistoryResponse,
  type ConfigValidationReport,
  type ConfigVersionResponse,
  type ConnectOffer,
  type CreateFederationIssuerInput,
  type CreateFederationRuleInput,
  type CredentialMode,
  type CreditGrantUsage,
  type CreditHistoryResponse,
  completeOauthDraft,
  createFederationIssuer,
  createFederationRule,
  createUpstreamFromOauthDraft,
  type DashboardSummaryResponse,
  type DashboardUsageGroup,
  type DashboardUsageResponse,
  deleteFederationIdentity,
  deleteFederationIssuer,
  deleteFederationRule,
  deleteJson,
  type EventsHistogramPayload,
  type EventsHistogramRange,
  type FederationConnectBody,
  fetchEventsHistogram,
  fetchWithAuth,
  getFederationConnect,
  getJson,
  isPermissionDenied,
  type KeyListResponse,
  type LatestResponse,
  listFederationIdentities,
  listFederationIssuers,
  listFederationRules,
  listFederationSigningKeys,
  type OAuthCompletePendingResponse,
  type OAuthFallbackReason,
  type OAuthProvider,
  type OAuthStartFlow,
  type OAuthStartResponse,
  type OAuthTokenMode,
  type OpenAiOrgReportingCredentialEntry,
  type PoolHistoryResponse,
  type PrincipalTotalsByProviderResponse,
  patchJson,
  postJson,
  preflightApiKey,
  putJson,
  type RecentEventsPayload,
  type RequestEvent,
  recheckApiKey,
  recheckWif,
  retireFederationSigningKey,
  rotateFederationSigningKey,
  type SeriesResponse,
  type SubscriptionMetadataResponse,
  startOauthDraft,
  triggerSubscriptionMetadataRefresh,
  type UpdateFederationIssuerInput,
  type UpdateFederationRuleInput,
  type UpstreamCatalog,
  type UpstreamDestinationRequest,
  type UpstreamKeyUsageResponse,
  type UpstreamLink,
  type UpstreamLinkRelation,
  type UpstreamOAuthStatusResponse,
  type UpstreamWorkspacesResponse,
  updateFederationConnect,
  updateFederationIssuer,
  updateFederationRule,
  updateUpstreamDestination,
  type VertexCredentialType,
  type WifConfig,
} from './api';
import { useOrdinaryPermission } from './authSession';
import {
  type CacheKeepaliveDetail,
  type CacheKeepaliveHorizon,
  type CacheKeepaliveListResponse,
  type CacheKeepaliveRow,
  type CacheKeepaliveSessionsFilters,
  getCacheKeepaliveSessionDetail,
  getCacheKeepaliveSessions,
} from './cacheKeepaliveApi';
import { useEntryState } from './hooks/useEntryState';
import {
  usePermittedInfiniteQuery,
  usePermittedPolledData,
  usePermittedQuery,
} from './permittedQuery';
import {
  type ProviderQueryOptions,
  useEffectiveProviders,
  usePreviewControls,
  useProviderFilters,
} from './previewControls';
import { type ProviderFamily, providerOf } from './providers';
import { useVisibility } from './visibilityManager';

export const PRINCIPAL_WRITE_MUTATION_KEY = ['principal-write'] as const;

export const POLLING_INTERVALS = {
  SUMMARY_MS: 5_000,
  USAGE_MS: 5_000,
  QUOTA_LATEST_MS: 5_000,
  QUOTA_SERIES_MS: 30_000,
  QUOTA_POOL_HISTORY_MS: 30_000,
  STATUS_MS: 15_000,
  UPSTREAMS_MS: 30_000,
  WARMUP_SUMMARY_MS: 30_000,
  UPSTREAM_SUB_META_MS: 30_000,
  RECENT_EVENTS_MS: 10_000,
  CACHE_KEEPALIVE_SESSIONS_MS: 5_000,
  CACHE_KEEPALIVE_SUMMARY_MS: 5_000,
  CACHE_KEEPALIVE_DETAIL_MS: 5_000,
};

export type Upstream = ApiUpstream;
export type WarmupDialectPluginSnapshot = NonNullable<
  Upstream['warmup_dialect_plugin']
>;

interface UpstreamListResp {
  upstreams: Upstream[];
}

export type LimitKind =
  | 'requests'
  | 'input_tokens'
  | 'output_tokens'
  | 'total_tokens'
  | 'cost_usd'
  | 'concurrent';

export interface PrincipalDefaultLimit {
  kind: LimitKind;
  window_secs: number;
  cap_micros: number;
}
export type OpenaiOauthCompatPolicy = {
  store_true: 'coerce' | 'reject';
  sampling: 'drop' | 'reject';
  logprobs: 'drop' | 'reject';
  truncation_auto: 'emulate' | 'drop' | 'reject';
  prompt_cache_in_memory: 'drop' | 'reject';
  prompt_cache_breakpoint: 'drop' | 'reject' | 'passthrough';
  prompt_cache_options: 'drop' | 'reject' | 'passthrough';
  system_message_type: 'drop' | 'reject' | 'passthrough';
  service_tier: 'coerce' | 'reject';
  web_search_preview: 'coerce' | 'reject';
  metadata: 'drop_echo' | 'drop' | 'reject';
  max_tool_calls: 'drop' | 'reject';
  background: 'drop' | 'reject';
  hosted_tools: 'drop_tool' | 'reject';
  compact: 'emulate' | 'reject';
  chat_n: 'emulate' | 'reject';
  chat_stop: 'emulate' | 'drop' | 'reject';
  chat_seed_penalties: 'drop' | 'reject';
  transcription: 'disabled' | 'enabled';
};

export type OpenaiOauthCompatOverride = Partial<OpenaiOauthCompatPolicy>;

export interface Principal {
  id: string;
  name: string;
  kind: 'machine' | 'human' | 'admin';
  enabled: boolean;
  revision: number;
  allowed_models: string[];
  allowed_upstreams: string[];
  default_limits: PrincipalDefaultLimit[];
  cache_keepalive?: {
    enabled: boolean;
    refresh_lead_time_5m_secs: number;
    refresh_lead_time_1h_secs: number;
    max_refreshes_per_session: number;
    max_total_duration_secs: number;
    snapshot_max_bytes: number;
    min_cache_tokens?: number;
    classifier: {
      extra_wait_for_user_tools: string[];
      treat_end_turn_as_ambiguous: boolean;
      openai_responses_enabled?: boolean;
    };
  } | null;
  openai_oauth_compat?: OpenaiOauthCompatOverride | null;
}
interface PrincipalListResp {
  principals: Principal[];
}

export type PluginMetadata = {
  purpose: string;
  keeps: string;
  drops: string;
  empty_behavior: string;
  examples: string[];
};

export type HookMetadata = {
  wire_version: number;
  description: string;
  usage: string;
  mode?: 'active' | 'noop';
};

export interface PluginEntry {
  id: string;
  sha256_hex: string;
  name: string;
  original_filename: string;
  description: string;
  usage: string;
  hook_metadata: Record<string, HookMetadata>;
  label: string | null;
  size_bytes: number;
  refcount: number;
  revision: number;
  uploaded_at_unix_secs: number;
  is_builtin?: boolean;
  kind?: string;
  wire_version?: number;
  version?: string | null;
  metadata: PluginMetadata | null;
  supported_slots?: ChainSlot[];
  supported_providers?: string[];
}
interface PluginListResp {
  entries: PluginEntry[];
}

export type ChainSlot = 'router' | 'shape';
export interface PluginChainEntry {
  id: string;
  principal_id: string;
  slot: ChainSlot;
  order: number;
  wasm_registry_id: string;
  config: unknown;
  revision: number;
}
interface PluginChainResp {
  entries: PluginChainEntry[];
}
export interface DefaultPluginChainEntry {
  id: string;
  slot: ChainSlot;
  order: number;
  wasm_registry_id: string;
  config: unknown;
  revision: number;
}
interface DefaultPluginChainResp {
  entries: DefaultPluginChainEntry[];
}

interface StatusUpstream {
  id: string;
  name: string;
  status: string;
  last_apply_at_unix_secs: number | null;
  last_apply_error: string | null;
}
interface StatusResponse {
  version: string;
  git_sha: string;
  uptime_secs: number;
  build: { rust_version: string; profile: string; target: string };
  generation: number;
  public_proxy_url?: string | null;
  proxy_keys_disabled?: boolean;
  upstreams: StatusUpstream[];
}

interface QuotaQueryIdentity {
  readonly upstreamIds?: string;
  readonly windows?: string;
  readonly source?: string;
  readonly providers?: string;
  readonly provider?: ProviderFamily;
  readonly projection?: 'chart' | 'overview';
}

function hasSameQuotaIdentity(
  previousQueryKey: readonly unknown[] | undefined,
  resource: 'latest' | 'series' | 'pool-history' | 'credit-history',
  currentParams: QuotaQueryIdentity,
): boolean {
  const previousParams = previousQueryKey?.[2];
  if (
    previousQueryKey?.[0] !== 'subscription-quota' ||
    previousQueryKey[1] !== resource ||
    previousParams === null ||
    typeof previousParams !== 'object' ||
    Array.isArray(previousParams)
  ) {
    return false;
  }
  const previous = previousParams as QuotaQueryIdentity;
  return (
    previous.upstreamIds === currentParams.upstreamIds &&
    previous.windows === currentParams.windows &&
    previous.source === currentParams.source &&
    previous.providers === currentParams.providers &&
    previous.provider === currentParams.provider &&
    previous.projection === currentParams.projection
  );
}

function effectiveFilterEntries(
  filters: Record<string, string | undefined>,
): [string, string][] {
  return Object.entries(filters)
    .filter((entry): entry is [string, string] => Boolean(entry[1]))
    .sort(([left], [right]) => left.localeCompare(right));
}

function hasSameEventFilters(
  previousFilters: unknown,
  currentFilters: Record<string, string | undefined>,
): boolean {
  if (
    previousFilters === null ||
    typeof previousFilters !== 'object' ||
    Array.isArray(previousFilters)
  ) {
    return false;
  }
  const previousEntries = effectiveFilterEntries(
    previousFilters as Record<string, string | undefined>,
  );
  const currentEntries = effectiveFilterEntries(currentFilters);
  return (
    previousEntries.length === currentEntries.length &&
    previousEntries.every(
      ([key, value], index) =>
        key === currentEntries[index]?.[0] &&
        value === currentEntries[index]?.[1],
    )
  );
}

// ─────────────────────────────────────────────────────────────────────────────
// Query keys

const UPSTREAM_OAUTH_STATUS_KEY = ['upstream-oauth-status'] as const;
const UPSTREAM_SUBSCRIPTION_METADATA_KEY = [
  'upstream-subscription-metadata',
] as const;

export const qk = {
  health: ['health'] as const,
  status: ['status'] as const,
  summary: (range: string, providers?: string) =>
    ['summary', range, providers ?? null] as const,
  usage: (
    range: string,
    step: string,
    group: string,
    upstreamId?: string,
    projection?: 'full' | 'totals',
    providers?: string,
    principalId?: string,
  ) =>
    [
      'usage',
      range,
      step,
      group,
      upstreamId ?? null,
      projection ?? 'full',
      providers ?? null,
      principalId ?? null,
    ] as const,
  principalTotalsByProvider: (range: string, step: string, providers: string) =>
    ['principal-totals-by-provider', range, step, providers] as const,
  upstreams: ['upstreams'] as const,
  upstreamCatalog: ['upstream-catalog'] as const,
  upstreamWorkspaces: (id: string) => ['upstream-workspaces', id] as const,
  upstreamKeyUsage: (
    id: string,
    range: string,
    step: string,
    revision?: number,
  ) => ['upstream-key-usage', id, range, step, revision] as const,
  principals: ['principals'] as const,
  principal: (id: string) => ['principal', id] as const,
  routerTerminal: (id: string) => ['router-terminal', id] as const,
  principalKeys: (id: string) => ['principal-keys', id] as const,
  pluginRegistry: ['plugins', 'registry'] as const,
  pluginChain: (pid: string, slot?: ChainSlot) =>
    ['plugin-chain', pid, slot ?? 'all'] as const,
  defaultPluginChain: (slot: ChainSlot) =>
    ['default-plugin-chain', slot] as const,
  pluginReferences: (id: string) => ['plugin-references', id] as const,
  events: (filters: Record<string, string | undefined>) =>
    ['events', filters] as const,
  audit: (filters: Record<string, string | undefined>) =>
    ['audit', filters] as const,
  upstreamOauthStatuses: UPSTREAM_OAUTH_STATUS_KEY,
  upstreamOauthStatus: (id: string) =>
    [...UPSTREAM_OAUTH_STATUS_KEY, id] as const,
  upstreamSubscriptionMetadata: (id: string) =>
    [...UPSTREAM_SUBSCRIPTION_METADATA_KEY, id] as const,
  upstreamSubscriptionMetadataAll: UPSTREAM_SUBSCRIPTION_METADATA_KEY,
  configEditor: ['config', 'editor'] as const,
  configHistory: ['config', 'history'] as const,
  configVersion: (revision: number | null) =>
    ['config', 'version', revision] as const,
  subscriptionQuotaLatest: (params: Record<string, any>) =>
    ['subscription-quota', 'latest', params] as const,
  subscriptionQuotaSeries: (params: Record<string, any>) =>
    ['subscription-quota', 'series', params] as const,
  subscriptionQuotaPoolHistory: (params: Record<string, any>) =>
    ['subscription-quota', 'pool-history', params] as const,
  subscriptionCreditHistory: (params: Record<string, unknown>) =>
    ['subscription-quota', 'credit-history', params] as const,
  cacheKeepaliveSessions: (
    principalId: string,
    filters: CacheKeepaliveSessionsFilters,
  ) => ['cache-keepalive', 'sessions', principalId, filters] as const,
  cacheKeepaliveSummary: (
    principalId: string,
    horizon: CacheKeepaliveHorizon = '24h',
  ) => ['cache-keepalive', 'summary', principalId, horizon] as const,
  cacheKeepaliveSessionDetail: (
    principalId: string,
    sessionId: string,
    horizon: CacheKeepaliveHorizon,
    rowFingerprint: string | null = null,
  ) =>
    [
      'cache-keepalive',
      'detail',
      principalId,
      sessionId,
      horizon,
      rowFingerprint,
    ] as const,
  /** Made from principals, issuers, rules and the Connect choice. */
  connect: ['connect'] as const,
  federationIssuers: ['federation', 'issuers'] as const,
  federationConnect: ['federation', 'connect'] as const,
  federationRules: (issuerId?: string) =>
    ['federation', 'rules', issuerId ?? null] as const,
  federationIdentities: (principalId?: string) =>
    ['federation', 'identities', principalId ?? 'all'] as const,
  federationSigningKeys: ['federation', 'signing-keys'] as const,
};

export async function invalidatePrincipalRecordQueries(
  client: QueryClient,
  id: string,
) {
  await Promise.all([
    client.invalidateQueries({ queryKey: qk.principal(id) }),
    client.invalidateQueries({ queryKey: qk.principals }),
    client.invalidateQueries({ queryKey: qk.routerTerminal(id) }),
  ]);
}

// ─────────────────────────────────────────────────────────────────────────────
// Read hooks

export function useHealth() {
  return useQuery({
    queryKey: qk.health,
    queryFn: () =>
      getJson<{
        status: string;
        version: string;
        git_sha: string;
        uptime_secs: number;
      }>('/admin/health'),
    refetchInterval: 15_000,
  });
}
export function useStatus() {
  return usePermittedPolledData(
    'status:read',
    {
      queryKey: qk.status,
      queryFn: () => getJson<StatusResponse>('/admin/v1/status'),
    },
    POLLING_INTERVALS.STATUS_MS,
  );
}
export function useSummary(range: string, options: ProviderQueryOptions = {}) {
  const providers = useEffectiveProviders(options.providers);
  const providerKey = providers?.join(',');
  return usePermittedPolledData(
    'usage:read',
    {
      queryKey: qk.summary(range, providerKey),
      enabled: providerKey !== '',
      queryFn: ({ signal }) => {
        const params = new URLSearchParams({ range });
        if (providerKey !== undefined) params.set('providers', providerKey);
        return getJson<DashboardSummaryResponse>(
          `/admin/v1/dashboard/summary?${params.toString()}`,
          { signal },
        );
      },
    },
    POLLING_INTERVALS.SUMMARY_MS,
  );
}
export function useUsage(
  range: string,
  step: string,
  group: DashboardUsageGroup,
  upstreamIdOrOptions?: string | ProviderQueryOptions,
  projectionOrOptions?: 'full' | 'totals' | ProviderQueryOptions,
  options: ProviderQueryOptions = {},
) {
  const upstreamId =
    typeof upstreamIdOrOptions === 'string' ? upstreamIdOrOptions : undefined;
  const projection =
    typeof projectionOrOptions === 'string' ? projectionOrOptions : undefined;
  const usageOptions =
    typeof upstreamIdOrOptions === 'object'
      ? upstreamIdOrOptions
      : typeof projectionOrOptions === 'object'
        ? projectionOrOptions
        : options;
  const providers = useEffectiveProviders(usageOptions.providers);
  const principalId = usageOptions.principalId;

  const providerKey = providers?.join(',');
  return usePermittedPolledData(
    'usage:read',
    {
      queryKey: qk.usage(
        range,
        step,
        group,
        upstreamId,
        projection,
        providerKey,
        principalId,
      ),
      enabled: providerKey !== '',
      queryFn: ({ signal }) => {
        const params = new URLSearchParams({
          range,
          step,
          group_by: group,
        });
        if (upstreamId) params.set('upstream_id', upstreamId);
        if (projection) params.set('projection', projection);
        if (providerKey) params.set('providers', providerKey);
        if (principalId) params.set('principal_id', principalId);
        return getJson<DashboardUsageResponse>(
          `/admin/v1/dashboard/usage?${params.toString()}`,
          { signal },
        );
      },
      placeholderData: (previousData, previousQuery) => {
        const previousKey = previousQuery?.queryKey;
        return previousKey?.[0] === 'usage' &&
          previousKey[3] === group &&
          previousKey[4] === (upstreamId ?? null) &&
          previousKey[5] === (projection ?? 'full') &&
          previousKey[6] === (providerKey ?? null) &&
          previousKey[7] === (principalId ?? null)
          ? previousData
          : undefined;
      },
    },
    POLLING_INTERVALS.USAGE_MS,
  );
}
/** The caller supplies the effective providers shown in the principal table. */
export function usePrincipalTotalsByProvider(
  range: string,
  step: string,
  providers: readonly ProviderFamily[],
) {
  const providerKey = providers.join(',');
  return usePermittedPolledData(
    'usage:read',
    {
      queryKey: qk.principalTotalsByProvider(range, step, providerKey),
      enabled: providerKey !== '',
      queryFn: ({ signal }) => {
        const params = new URLSearchParams({
          range,
          step,
          group_by: 'principal',
          projection: 'totals',
          by_provider: 'true',
          providers: providerKey,
        });
        return getJson<PrincipalTotalsByProviderResponse>(
          `/admin/v1/dashboard/usage?${params.toString()}`,
          { signal },
        );
      },
      placeholderData: (previousData, previousQuery) =>
        previousQuery?.queryKey[3] === providerKey ? previousData : undefined,
    },
    POLLING_INTERVALS.USAGE_MS,
  );
}

/** Full inventory stays in one cache entry; preview filtering is observer-local. */
export function useUpstreams() {
  const { previewProviders } = usePreviewControls();
  return usePermittedPolledData(
    'upstreams:read',
    {
      queryKey: qk.upstreams,
      queryFn: () => getJson<UpstreamListResp>('/admin/v1/upstreams'),
      select: (data) =>
        previewProviders === undefined
          ? data
          : {
              ...data,
              upstreams: data.upstreams.filter((upstream) =>
                previewProviders.includes(providerOf(upstream.kind)),
              ),
            },
    },
    POLLING_INTERVALS.UPSTREAMS_MS,
  );
}
/** Upstream ids inside the effective provider scope; undefined = unrestricted. */
function useScopedUpstreamIds(
  providers: readonly ProviderFamily[] | undefined,
): ReadonlySet<string> | undefined {
  // Shares the inventory cache entry; unscoped callers never trigger a fetch.
  const inventory = usePermittedQuery('upstreams:read', {
    queryKey: qk.upstreams,
    queryFn: () => getJson<UpstreamListResp>('/admin/v1/upstreams'),
    enabled: providers !== undefined,
  });
  return useMemo(() => {
    if (providers === undefined) return undefined;
    return new Set(
      (inventory.data?.upstreams ?? [])
        .filter((upstream) => providers.includes(providerOf(upstream.kind)))
        .map((upstream) => upstream.id),
    );
  }, [inventory.data, providers]);
}
export function usePrincipals(enabled = true) {
  return usePermittedQuery('principals:read', {
    queryKey: qk.principals,
    enabled,
    queryFn: () => getJson<PrincipalListResp>('/admin/v1/principals'),
  });
}
export function usePrincipalKeys(id: string | null) {
  return usePermittedQuery('principal_keys:list', {
    queryKey: qk.principalKeys(id ?? ''),
    queryFn: () => getJson<KeyListResponse>(`/admin/v1/principals/${id}/keys`),
    enabled: !!id,
    // Another object's data must not stand in for this one's.
    placeholderData: undefined,
  });
}
export function usePluginRegistry() {
  return usePermittedQuery('plugins:read', {
    queryKey: qk.pluginRegistry,
    queryFn: () => getJson<PluginListResp>('/admin/v1/plugins/registry'),
  });
}
export function usePluginChain(principalId: string | null, slot?: ChainSlot) {
  return usePermittedQuery('plugin_chains:read', {
    queryKey: qk.pluginChain(principalId ?? '', slot),
    queryFn: () => {
      const q = slot ? `?slot=${slot}` : '';
      return getJson<PluginChainResp>(
        `/admin/v1/principals/${principalId}/plugin-chain${q}`,
      );
    },
    enabled: !!principalId,
    // Another object's data must not stand in for this one's.
    placeholderData: undefined,
  });
}
export function useDefaultPluginChain(slot: ChainSlot) {
  return usePermittedQuery('plugin_chains:read', {
    queryKey: qk.defaultPluginChain(slot),
    queryFn: () =>
      getJson<DefaultPluginChainResp>(
        `/admin/v1/plugins/default-chains?slot=${slot}`,
      ),
  });
}
export function useRouterTerminalStrategy(principalId: string | null) {
  return usePermittedQuery('principals:read', {
    queryKey: qk.routerTerminal(principalId ?? ''),
    queryFn: () =>
      getJson<{ strategy: string; revision: number }>(
        `/admin/v1/principals/${principalId}/router-terminal`,
      ),
    enabled: !!principalId,
    // Another object's data must not stand in for this one's.
    placeholderData: undefined,
  });
}

export function useEventsHistogram(
  inputFilters: Record<string, string | undefined>,
  range: EventsHistogramRange | null,
  options?: {
    /** False stops polling; a number of milliseconds replaces the interval. */
    readonly poll?: boolean | number;
    readonly providers?: readonly ProviderFamily[];
  },
) {
  const filters = useProviderFilters(inputFilters, options?.providers);
  return usePermittedQuery<EventsHistogramPayload>('request_events:list', {
    queryKey: ['events', 'histogram', filters, range],
    queryFn: () => {
      if (range === null) {
        throw new Error('Histogram range is required');
      }
      return fetchEventsHistogram(filters, range);
    },
    // The chart says itself what it lacks.
    meta: { inlineError: true },
    enabled: range !== null && filters.providers !== '',
    // The bucket-snapped range keeps the key stable, so without a poll the
    // trailing bucket would only grow when a bucket boundary rolls over.
    // Matches the request list interval so both advance together. A parked
    // historical view does not poll: those buckets cannot change.
    refetchInterval: (query) =>
      options?.poll === false || isPermissionDenied(query.state.error)
        ? false
        : typeof options?.poll === 'number'
          ? options.poll
          : POLLING_INTERVALS.RECENT_EVENTS_MS,
    placeholderData: (previousData, previousQuery) =>
      previousQuery?.queryKey[0] === 'events' &&
      previousQuery.queryKey[1] === 'histogram' &&
      hasSameEventFilters(previousQuery.queryKey[2], filters)
        ? previousData
        : undefined,
  });
}

/** When the stored request history begins, whatever the filters. */
export function useOldestRequest(enabled: boolean) {
  return usePermittedQuery('request_events:list', {
    queryKey: ['events', 'oldest'],
    queryFn: () => getJson<{ ts_ms: number | null }>('/admin/v1/events/oldest'),
    // The chart falls back to a week.
    meta: { inlineError: true },
    enabled,
    // Retention moves the start, and a new store has none yet.
    refetchInterval: 300_000,
  });
}

export function useRequestEventDetail(eventId: string | null) {
  return usePermittedQuery('request_events:get', {
    queryKey: ['request-event-detail', eventId ?? ''],
    queryFn: () => {
      const searchParams = new URLSearchParams({ id: eventId ?? '' });
      return getJson<RequestEvent>(
        `/admin/v1/events/detail?${searchParams.toString()}`,
      );
    },
    enabled: !!eventId,
    // Another object's data must not stand in for this one's.
    placeholderData: undefined,
    staleTime: Infinity,
    // The inspector says what is missing; a toast would repeat it.
    meta: { inlineError: true },
  });
}

export type RecentEventsCursor = {
  readonly ts_ms: number;
  readonly event_id: string;
};

export type RecentEventsPageParam =
  | { readonly kind: 'initial'; readonly limit: number }
  | {
      readonly kind: 'cursor';
      readonly limit: number;
      readonly ts_ms: number;
      /** Absent when resuming a search, which starts strictly before `ts_ms`. */
      readonly event_id?: string;
    };

type RecentEventsPageQueryKey = readonly [
  'events',
  Record<string, string | undefined>,
  'page',
  number,
  number | null,
  string | null,
];

export function getRecentEventsCursor(event: {
  readonly ts?: number | null;
  readonly ts_ms?: number | null;
  readonly event_id?: string;
  readonly request_id: string;
}): RecentEventsCursor | undefined {
  const ts_ms = event.ts_ms ?? (event.ts != null ? event.ts * 1000 : null);
  const event_id = event.event_id ?? event.request_id;
  if (ts_ms == null || !Number.isFinite(ts_ms) || !event_id) return undefined;
  return { ts_ms, event_id };
}

export function fetchRecentEventsPage(
  filters: Record<string, string | undefined>,
  pageParam: RecentEventsPageParam,
  signal?: AbortSignal,
): Promise<RecentEventsPayload> {
  const params = new URLSearchParams();
  appendQueryParams(params, filters);
  if (pageParam.kind === 'cursor') {
    params.set('until_ts_ms', String(pageParam.ts_ms));
    if (pageParam.event_id !== undefined) {
      params.set('until_event_id', pageParam.event_id);
    }
  }
  params.set('limit', String(pageParam.limit));
  return getJson<RecentEventsPayload>(
    `/admin/v1/events/recent?${params.toString()}`,
    { signal },
  );
}

export function recentEventsPageQueryOptions(
  filters: Record<string, string | undefined>,
  pageParam: RecentEventsPageParam,
) {
  const cursorTs = pageParam.kind === 'cursor' ? pageParam.ts_ms : null;
  const cursorEventId =
    pageParam.kind === 'cursor' ? (pageParam.event_id ?? null) : null;
  return queryOptions<
    RecentEventsPayload,
    Error,
    RecentEventsPayload,
    RecentEventsPageQueryKey
  >({
    queryKey: [
      ...qk.events(filters),
      'page',
      pageParam.limit,
      cursorTs,
      cursorEventId,
    ],
    queryFn: ({ signal }) => fetchRecentEventsPage(filters, pageParam, signal),
    // Every list says itself that it could not be loaded or refreshed.
    meta: { inlineError: true },
    enabled: filters.providers !== '',
  });
}

export function useRecentEventsPage(
  inputFilters: Record<string, string | undefined>,
  pageParam: RecentEventsPageParam,
  options: ProviderQueryOptions = {},
) {
  const filters = useProviderFilters(inputFilters, options.providers);
  return usePermittedQuery(
    'request_events:list',
    recentEventsPageQueryOptions(filters, pageParam),
  );
}

export function usePrincipalNameMap(): Map<string, string> {
  const principals = usePrincipals();
  return useMemo(() => {
    const m = new Map<string, string>();
    for (const p of principals.data?.principals ?? []) m.set(p.id, p.name);
    return m;
  }, [principals.data]);
}
export function useUpstreamNameMap(): Map<string, string> {
  const upstreams = useUpstreams();
  return useMemo(() => {
    const m = new Map<string, string>();
    for (const u of upstreams.data?.upstreams ?? []) {
      m.set(u.id, u.name);
      m.set(u.name, u.name); // identity for when value already is the name
    }
    return m;
  }, [upstreams.data]);
}
/** Numbers each run through the audit, so that no two share their pages. */
let auditTrails = 0;

export function useAudit(filters: {
  category?: AuditCategory;
  /** The affected principal. The server rejects it with an actor filter. */
  principal_id?: string;
  /** Who made the change: the server needs both parts of the identity. */
  actor_authority?: string;
  actor_subject?: string;
  since?: string;
  until?: string;
}) {
  const key = qk.audit(filters);
  const filterHash = hashKey(key);
  const newTrail = () => ({
    filterHash,
    revision: ++auditTrails,
    refresh: false,
  });
  const [trail, setTrail, recall] = useEntryState('audit-trail', newTrail);
  // Filters chosen again start at the newest entry; Back returns to the
  // entries that were read before.
  if (trail.filterHash !== filterHash) {
    const before = recall();
    setTrail(before?.filterHash === filterHash ? before : newTrail());
  }
  const query = usePermittedInfiniteQuery('audit_logs:read', {
    queryKey: [...key, trail.revision],
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) => {
      const params = new URLSearchParams({ limit: '200', admin_only: 'true' });
      appendQueryParams(params, filters);
      if (pageParam != null) params.set('before', pageParam);
      return getJson<AuditQueryResponse>(`/admin/v1/audit?${params}`, {
        signal,
      });
    },
    getNextPageParam: (page) => page.next_cursor,
    // Previous rows and cursors belong to the old filter or refresh generation.
    placeholderData: undefined,
    meta: { inlineError: true },
    // Only an explicit Refresh replaces this trail's cursor chain.
    staleTime: Infinity,
    // Long enough for Back to find the entries and the place in them.
    gcTime: 5 * 60_000,
    // Until there is a first page, keep trying as the request list does.
    refetchInterval: ({ state }) =>
      state.data === undefined &&
      state.error !== null &&
      !isPermissionDenied(state.error)
        ? POLLING_INTERVALS.RECENT_EVENTS_MS
        : false,
  });
  const isRecovering = query.isPending && query.errorUpdateCount > 0;
  const restart = () => {
    setTrail((current) =>
      current === trail
        ? { ...current, revision: ++auditTrails, refresh: true }
        : current,
    );
  };
  return {
    data: query.data,
    error: query.error,
    fetchNextPage: query.fetchNextPage,
    hasNextPage: query.hasNextPage,
    isError: query.isError,
    isFetching: query.isFetching,
    isFetchingNextPage: query.isFetchingNextPage,
    isFetchNextPageError: query.isFetchNextPageError,
    isPending: query.isPending,
    /** Reads again by itself after the first page failed. */
    isRecovering,
    isRefreshing: trail.refresh && query.isPending && !isRecovering,
    restart,
  };
}
/** The audit entries of one second, to find an entry opened by a link. */
export function useAuditAt(
  filters: Parameters<typeof useAudit>[0],
  unixSecs: number | null,
) {
  const second = unixSecs === null ? undefined : String(unixSecs);
  const at = { ...filters, since: second, until: second };
  return usePermittedQuery('audit_logs:read', {
    queryKey: [...qk.audit(at), 'at'],
    queryFn: ({ signal }) => {
      const params = new URLSearchParams({ limit: '200', admin_only: 'true' });
      appendQueryParams(params, at);
      return getJson<AuditQueryResponse>(`/admin/v1/audit?${params}`, {
        signal,
      });
    },
    enabled: unixSecs !== null,
    placeholderData: undefined,
    staleTime: Infinity,
    meta: { inlineError: true },
  });
}
export function useUpstreamOAuthStatus(id: string | null | undefined) {
  return usePermittedQuery('upstreams:read_account', {
    queryKey: qk.upstreamOauthStatus(id ?? ''),
    queryFn: ({ signal }) =>
      getJson<UpstreamOAuthStatusResponse>(
        `/admin/v1/upstreams/${id}/oauth/status`,
        { signal },
      ),
    placeholderData: (previousData, previousQuery) =>
      previousQuery?.queryKey[0] === qk.upstreamOauthStatuses[0] &&
      previousQuery.queryKey[1] === (id ?? '')
        ? previousData
        : undefined,
    enabled: Boolean(id),
  });
}
export function useUpstreamSubscriptionMetadata(
  upstreamId: string | null | undefined,
) {
  return usePermittedPolledData(
    'upstreams:read_account',
    {
      queryKey: qk.upstreamSubscriptionMetadata(upstreamId ?? ''),
      staleTime: POLLING_INTERVALS.UPSTREAM_SUB_META_MS,
      queryFn: ({ signal }) =>
        getJson<SubscriptionMetadataResponse>(
          `/admin/v1/upstreams/${upstreamId}/subscription-metadata`,
          { signal },
        ),
      placeholderData: (previousData, previousQuery) =>
        previousQuery?.queryKey[0] === UPSTREAM_SUBSCRIPTION_METADATA_KEY[0] &&
        previousQuery.queryKey[1] === upstreamId
          ? previousData
          : undefined,
      enabled: !!upstreamId,
    },
    POLLING_INTERVALS.UPSTREAM_SUB_META_MS,
  );
}
export function useTriggerSubscriptionMetadataRefresh() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: (upstreamId: string) =>
      triggerSubscriptionMetadataRefresh(upstreamId),
    onSuccess: (data, upstreamId) => {
      qc.setQueryData(qk.upstreamSubscriptionMetadata(upstreamId), data);
      qc.invalidateQueries({ queryKey: qk.upstreams });
      qc.invalidateQueries({
        queryKey: qk.upstreamSubscriptionMetadata(upstreamId),
      });
    },
  });
}
export function useConfigEditor() {
  return usePermittedQuery('config:read', {
    queryKey: qk.configEditor,
    queryFn: () => getJson<ConfigEditorResponse>('/admin/v1/config/editor'),
  });
}
export function useConfigHistory() {
  return usePermittedQuery('config:read', {
    queryKey: qk.configHistory,
    meta: { inlineError: true },
    queryFn: () =>
      getJson<ConfigHistoryResponse>('/admin/v1/config/history?limit=20'),
  });
}

/** One saved version; it never changes once it is written. */
export function useConfigVersion(revision: number | null) {
  return usePermittedQuery('config:read', {
    queryKey: qk.configVersion(revision),
    meta: { inlineError: true },
    enabled: revision !== null,
    staleTime: Number.POSITIVE_INFINITY,
    queryFn: () =>
      getJson<ConfigVersionResponse>(`/admin/v1/config/history/${revision}`),
  });
}

export function useSubscriptionQuotaLatest(params: {
  upstreamIds?: string;
  windows?: string;
  source?: string;
  maxStalenessSecs?: number;
  refetchInterval?: number;
  enabled?: boolean;
}) {
  const providers = useEffectiveProviders();
  const scopedIds = useScopedUpstreamIds(providers);
  const scopedParams = {
    ...params,
    enabled: undefined,
    providers: providers?.join(','),
  };
  // Latest readings are provider-scoped server-side (Claude, Codex, Gemini windows).
  const enabled = params.enabled !== false;
  const searchParams = new URLSearchParams();
  if (params.upstreamIds) searchParams.set('upstream_ids', params.upstreamIds);
  if (params.windows) searchParams.set('windows', params.windows);
  if (params.source) searchParams.set('source', params.source);
  if (params.maxStalenessSecs !== undefined)
    searchParams.set('max_staleness_secs', String(params.maxStalenessSecs));

  return usePermittedPolledData(
    'quotas:read',
    {
      queryKey: qk.subscriptionQuotaLatest(scopedParams),
      enabled,
      select: (data: LatestResponse) =>
        scopedIds === undefined
          ? data
          : {
              ...data,
              upstreams: data.upstreams.filter((upstream) =>
                scopedIds.has(upstream.upstream_id),
              ),
            },
      queryFn: ({ signal }) =>
        getJson<LatestResponse>(
          `/admin/v1/subscription-quotas/latest?${searchParams.toString()}`,
          { signal },
        ),
      placeholderData: (previousData, previousQuery) =>
        hasSameQuotaIdentity(previousQuery?.queryKey, 'latest', scopedParams)
          ? previousData
          : undefined,
    },
    params.refetchInterval ?? POLLING_INTERVALS.QUOTA_LATEST_MS,
  );
}

export function useSubscriptionQuotaSeries(params: {
  upstreamIds?: string;
  windows?: string;
  source?: string;
  rangeSecs: number;
  bucketSecs?: number;
  maxPointsPerSeries?: number;
  enabled?: boolean;
}) {
  const providers = useEffectiveProviders();
  const scopedIds = useScopedUpstreamIds(providers);
  const scopedParams = {
    ...params,
    enabled: undefined,
    providers: providers?.join(','),
  };
  // Series are provider-scoped server-side; the lens narrows them client-side.
  const enabled = params.enabled !== false;
  return usePermittedPolledData(
    'quotas:read',
    {
      queryKey: qk.subscriptionQuotaSeries(scopedParams),
      enabled,
      select: (data: SeriesResponse) =>
        scopedIds === undefined
          ? data
          : {
              ...data,
              series: data.series.filter((item) =>
                scopedIds.has(item.upstream_id),
              ),
            },
      queryFn: ({ signal }) => {
        const untilUnixSecs = Math.floor(Date.now() / 1000);
        const searchParams = new URLSearchParams();
        if (params.upstreamIds)
          searchParams.set('upstream_ids', params.upstreamIds);
        if (params.windows) searchParams.set('windows', params.windows);
        if (params.source) searchParams.set('source', params.source);
        searchParams.set(
          'since_unix_secs',
          String(untilUnixSecs - params.rangeSecs),
        );
        searchParams.set('until_unix_secs', String(untilUnixSecs));
        if (params.bucketSecs !== undefined)
          searchParams.set('bucket_secs', String(params.bucketSecs));
        if (params.maxPointsPerSeries !== undefined)
          searchParams.set(
            'max_points_per_series',
            String(params.maxPointsPerSeries),
          );
        return getJson<SeriesResponse>(
          `/admin/v1/subscription-quotas/series?${searchParams.toString()}`,
          { signal },
        );
      },
      placeholderData: (previousData, previousQuery) =>
        hasSameQuotaIdentity(previousQuery?.queryKey, 'series', scopedParams)
          ? previousData
          : undefined,
    },
    POLLING_INTERVALS.QUOTA_SERIES_MS,
  );
}

type PoolHistoryQueryData = PoolHistoryResponse & {
  readonly range_secs: number;
};

export function useSubscriptionQuotaPoolHistory(
  params: {
    windows?: string;
    rangeSecs: number;
    provider?: ProviderFamily;
    enabled?: boolean;
  } & (
    | { projection: 'overview' }
    | {
        projection?: 'chart';
        windowQuantumSecs?: number;
        maxPointsPerSeries?: number;
      }
  ),
) {
  const providers = useEffectiveProviders(
    params.provider === undefined ? undefined : [params.provider],
  );
  const provider =
    params.provider !== undefined && providers?.includes(params.provider)
      ? params.provider
      : undefined;
  const scopedParams = {
    ...params,
    enabled: undefined,
    provider: params.provider,
    providers: providers?.join(','),
  };
  const enabled =
    params.enabled !== false &&
    (params.provider === undefined
      ? providers === undefined || providers.includes('anthropic')
      : provider !== undefined);
  return usePermittedPolledData(
    'quotas:read',
    {
      queryKey: qk.subscriptionQuotaPoolHistory(scopedParams),
      enabled,
      queryFn: async ({ signal }) => {
        const overview = params.projection === 'overview';
        const quantumSecs = overview ? 60 : (params.windowQuantumSecs ?? 0);
        const searchParams = new URLSearchParams();
        searchParams.set('series_projection', params.projection ?? 'chart');
        if (params.windows) searchParams.set('windows', params.windows);
        if (provider) searchParams.set('provider', provider);
        if (
          overview ||
          provider === 'openai' ||
          provider === 'gemini' ||
          provider === 'xai' ||
          provider === 'muse'
        ) {
          // Query and display bounds must share the server's clock so skew
          // cannot make a clamped ancient anchor look like recent history.
          searchParams.set('relative_range_secs', String(params.rangeSecs));
          searchParams.set('window_quantum_secs', String(quantumSecs));
        } else {
          const nowUnixSecs = Math.floor(Date.now() / 1000);
          const untilUnixSecs =
            quantumSecs > 0
              ? Math.ceil(nowUnixSecs / quantumSecs) * quantumSecs
              : nowUnixSecs;
          searchParams.set(
            'since_unix_secs',
            String(untilUnixSecs - params.rangeSecs - quantumSecs),
          );
          searchParams.set('until_unix_secs', String(untilUnixSecs));
        }
        if (!overview && params.maxPointsPerSeries !== undefined)
          searchParams.set(
            'max_points_per_series',
            String(params.maxPointsPerSeries),
          );
        const response = await getJson<PoolHistoryResponse>(
          `/admin/v1/subscription-quotas/pool-history?${searchParams.toString()}`,
          { signal },
        );
        return {
          ...response,
          range_secs: response.range_secs ?? params.rangeSecs,
        } satisfies PoolHistoryQueryData;
      },
      placeholderData: (previousData, previousQuery) =>
        hasSameQuotaIdentity(
          previousQuery?.queryKey,
          'pool-history',
          scopedParams,
        )
          ? previousData
          : undefined,
    },
    POLLING_INTERVALS.QUOTA_POOL_HISTORY_MS,
  );
}

/** One request for the visible OpenAI OAuth rows, using the page's shared range. */
export function useCreditHistory(
  upstreamIds: readonly string[],
  rangeSecs: number,
) {
  const providers = useEffectiveProviders();
  const ids = [...upstreamIds].sort().join(',');
  const params = {
    upstreamIds: ids,
    providers: providers?.join(','),
    rangeSecs,
  };
  return usePermittedPolledData(
    'quotas:read',
    {
      queryKey: qk.subscriptionCreditHistory(params),
      enabled:
        ids.length > 0 &&
        (providers === undefined || providers.includes('openai')),
      queryFn: ({ signal }) => {
        const search = new URLSearchParams({
          upstream_ids: ids,
          relative_range_secs: String(rangeSecs),
        });
        return getJson<CreditHistoryResponse>(
          `/admin/v1/subscription-quotas/credit-history?${search}`,
          { signal },
        );
      },
      placeholderData: (previousData, previousQuery) =>
        hasSameQuotaIdentity(previousQuery?.queryKey, 'credit-history', params)
          ? previousData
          : undefined,
    },
    POLLING_INTERVALS.QUOTA_POOL_HISTORY_MS,
  );
}

// ─────────────────────────────────────────────────────────────────────────────
// Mutations

export function useUpstreamCatalog(enabled = true) {
  return usePermittedQuery('upstreams:read', {
    queryKey: qk.upstreamCatalog,
    enabled,
    retry: false,
    meta: { inlineError: true },
    queryFn: () => getJson<UpstreamCatalog>('/admin/v1/upstreams/catalog'),
  });
}

export interface CreateUpstreamRequest {
  name: string;
  kind: string;
  credential_mode?: CredentialMode;
  wif_config?: WifConfig;
  base_url?: string | null;
  skip_preflight?: boolean;
  allow_unverified?: boolean;
  project_id?: string | null;
  location?: string | null;
  fallback_locations?: string[];
  express?: boolean;
  api_version?: 'v1' | 'v1beta1';
  vertex_credential_type?: VertexCredentialType;
  /** Org-scoped API keys: the `anthropic-workspace-id` every request carries. */
  workspace_id?: string | null;
  openai_org_id?: string | null;
}

/**
 * The connect dialog is the only caller: a refused save goes back to the step
 * that owns its fix, anything else is a `role="alert"` notice there. Never a
 * toast (one surface per failure).
 */
export function useCreateUpstream() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: (body: CreateUpstreamRequest) =>
      postJson<Upstream, CreateUpstreamRequest>('/admin/v1/upstreams', body),
    onSuccess: () => qc.invalidateQueries({ queryKey: qk.upstreams }),
  });
}
export function useDeleteUpstream() {
  const qc = useQueryClient();
  return useMutation({
    // The delete dialog stays open and says why.
    meta: { inlineError: true },
    mutationFn: ({
      id,
      spec_revision,
    }: {
      id: string;
      spec_revision: number;
    }) => deleteJson(`/admin/v1/upstreams/${id}`, { ifMatch: spec_revision }),
    onSuccess: () => qc.invalidateQueries({ queryKey: qk.upstreams }),
  });
}
export interface UpdateUpstreamRequest {
  name?: string | null;
  project_id?: string | null;
  location?: string | null;
  /** Omit to keep the stored list; an empty list clears it. */
  fallback_locations?: string[];
  api_version?: 'v1' | 'v1beta1';
  /**
   * Org-scoped API keys only; the server re-probes before persisting.
   * `null` keeps the stored value: clearing needs `clear_workspace_id`.
   */
  workspace_id?: string | null;
  clear_workspace_id?: boolean;
  openai_org_id?: string | null;
  clear_openai_org_id?: boolean;
  clear_project_id?: boolean;
  skip_preflight?: boolean;
}

export interface UpdateUpstreamWarmupSettingsRequest {
  enabled?: boolean;
  warmup_enabled?: boolean;
  warmup_dialect_plugin?: {
    wasm_registry_id: string;
    wire_version?: number;
    config?: Record<string, unknown>;
  };
}

export type FireNowErrorReason =
  | WarmupSkipReason
  | WarmupTransientFailureReason
  | WarmupPermanentFailureReason;

export type FireNowResponse =
  | { fired: true; cycle_key: number; lane?: WarmupLane }
  | { fired: false; reason: 'lease_held'; held_by: string; lane?: WarmupLane }
  | { fired: false; reason: FireNowErrorReason; lane?: WarmupLane };

/** `inlineError`: the caller renders failures next to the input, no toast. */
export function useUpdateUpstream({
  inlineError = false,
}: {
  inlineError?: boolean;
} = {}) {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError },
    mutationFn: ({
      id,
      body,
      spec_revision,
    }: {
      id: string;
      body: UpdateUpstreamRequest;
      spec_revision: number;
    }) =>
      putJson<Upstream, UpdateUpstreamRequest>(
        `/admin/v1/upstreams/${id}`,
        body,
        { ifMatch: spec_revision },
      ),
    onSuccess: (_d, vars) => {
      qc.invalidateQueries({ queryKey: qk.upstreams });
      // Workspace and project edits change the usage read by the card.
      qc.invalidateQueries({ queryKey: qk.upstreamWorkspaces(vars.id) });
      qc.invalidateQueries({ queryKey: ['upstream-key-usage', vars.id] });
    },
  });
}

export function useUpdateUpstreamDestination() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      id,
      body,
      spec_revision,
    }: {
      id: string;
      body: UpstreamDestinationRequest;
      spec_revision: number;
    }) => updateUpstreamDestination(id, spec_revision, body),
    onSuccess: async (_response, { id }) => {
      await Promise.all([
        qc.invalidateQueries({ queryKey: qk.upstreams }),
        qc.invalidateQueries({ queryKey: qk.upstreamWorkspaces(id) }),
        qc.invalidateQueries({ queryKey: ['upstream-key-usage', id] }),
      ]);
    },
  });
}

interface InstallUpstreamApiKeyRequest {
  api_key_value: string;
  base_url?: string;
  workspace_id?: string;
  clear_workspace_id?: boolean;
  skip_preflight?: boolean;
}

export function useInstallUpstreamApiKey() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      id,
      body,
      spec_revision,
    }: {
      id: string;
      body: InstallUpstreamApiKeyRequest;
      spec_revision: number;
    }) =>
      putJson<Upstream, InstallUpstreamApiKeyRequest>(
        `/admin/v1/upstreams/${id}/api-key`,
        body,
        { ifMatch: spec_revision },
      ),
    onSuccess: async (_response, { id }) => {
      await Promise.all([
        qc.invalidateQueries({ queryKey: qk.upstreams }),
        qc.invalidateQueries({ queryKey: qk.upstreamWorkspaces(id) }),
        qc.invalidateQueries({ queryKey: ['upstream-key-usage', id] }),
      ]);
    },
  });
}

interface InstallUpstreamGoogleCredentialRequest {
  google_credential: string;
  vertex_credential_type: VertexCredentialType;
  base_url?: string;
}

export function useInstallUpstreamGoogleCredential() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      id,
      body,
      spec_revision,
    }: {
      id: string;
      body: InstallUpstreamGoogleCredentialRequest;
      spec_revision: number;
    }) =>
      putJson<Upstream, InstallUpstreamGoogleCredentialRequest>(
        `/admin/v1/upstreams/${id}/google-credential`,
        body,
        { ifMatch: spec_revision },
      ),
    onSuccess: async () => {
      await Promise.all([
        qc.invalidateQueries({ queryKey: qk.upstreams }),
        qc.invalidateQueries({ queryKey: qk.status }),
      ]);
    },
  });
}

export interface InstallUpstreamWifCredentialRequest {
  wif_config: WifConfig;
  base_url?: string;
  clear_base_url?: boolean;
  openai_org_id?: string;
  clear_openai_org_id?: boolean;
  project_id?: string;
  clear_project_id?: boolean;
  vertex_project_id?: string;
  vertex_location?: string;
  /** Omit to keep the stored list; an empty list clears it. */
  fallback_locations?: string[];
  skip_preflight?: boolean;
  allow_unverified?: boolean;
}

export function useInstallUpstreamWifCredential() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      id,
      body,
      spec_revision,
    }: {
      id: string;
      body: InstallUpstreamWifCredentialRequest;
      spec_revision: number;
    }) =>
      putJson<Upstream, InstallUpstreamWifCredentialRequest>(
        `/admin/v1/upstreams/${id}/wif-credential`,
        body,
        { ifMatch: spec_revision },
      ),
    onSuccess: async (_, vars) => {
      await Promise.all([
        qc.invalidateQueries({ queryKey: qk.upstreams }),
        qc.invalidateQueries({ queryKey: qk.status }),
        qc.invalidateQueries({ queryKey: ['upstream-key-usage', vars.id] }),
        qc.invalidateQueries({ queryKey: qk.upstreamWorkspaces(vars.id) }),
      ]);
    },
  });
}

export interface CreateUpstreamLinkRequest {
  target_upstream_id: string;
  relation?: UpstreamLinkRelation;
  note?: string;
}

export function useCreateUpstreamLink() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      sourceId,
      body,
    }: {
      sourceId: string;
      body: CreateUpstreamLinkRequest;
    }) =>
      postJson<UpstreamLink, CreateUpstreamLinkRequest>(
        `/admin/v1/upstreams/${sourceId}/links`,
        body,
      ),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: qk.upstreams });
    },
  });
}

export function useDeleteUpstreamLink() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      id,
      peerId,
      relation = 'subscription_credits',
    }: {
      id: string;
      peerId: string;
      relation?: UpstreamLinkRelation;
    }) =>
      deleteJson(
        `/admin/v1/upstreams/${id}/links/${peerId}?relation=${encodeURIComponent(relation)}`,
      ),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: qk.upstreams });
    },
  });
}

export interface UpsertCreditGrantRequest {
  total_amount_usd_micros: number;
  baseline_spent_usd_micros?: number;
  tracking_start_unix_secs?: number;
  expires_at_unix_secs?: number | null;
  label?: string | null;
}

export function useUpsertUpstreamCreditGrant() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      id,
      body,
    }: {
      id: string;
      body: UpsertCreditGrantRequest;
    }) =>
      putJson<CreditGrantUsage, UpsertCreditGrantRequest>(
        `/admin/v1/upstreams/${id}/credit-grant`,
        body,
      ),
    onSuccess: async (_data, vars) => {
      await qc.invalidateQueries({ queryKey: ['upstream-key-usage', vars.id] });
      await qc.invalidateQueries({ queryKey: qk.upstreams });
    },
  });
}

export function useDeleteUpstreamCreditGrant() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: (id: string) =>
      deleteJson(`/admin/v1/upstreams/${id}/credit-grant`),
    onSuccess: async (_data, id) => {
      await qc.invalidateQueries({ queryKey: ['upstream-key-usage', id] });
      await qc.invalidateQueries({ queryKey: qk.upstreams });
    },
  });
}

export function useOpenAiOrgReportingCredentials(enabled = true) {
  return usePermittedQuery('openai_org_credential:read', {
    queryKey: ['openai-org-reporting-credentials'] as const,
    enabled,
    queryFn: () =>
      getJson<{ credentials: OpenAiOrgReportingCredentialEntry[] }>(
        '/admin/v1/openai/organization-credentials',
      ),
  });
}

export function useUpsertOpenAiOrgReportingCredential() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      orgId,
      administrator_key,
      label,
    }: {
      orgId: string;
      administrator_key: string;
      label?: string;
    }) =>
      putJson<
        OpenAiOrgReportingCredentialEntry,
        { administrator_key: string; label?: string }
      >(
        `/admin/v1/openai/organization-credentials/${encodeURIComponent(orgId)}`,
        { administrator_key, ...(label ? { label } : {}) },
      ),
    onSuccess: async () => {
      await qc.invalidateQueries({
        queryKey: ['openai-org-reporting-credentials'],
      });
    },
  });
}

export function useDeleteOpenAiOrgReportingCredential() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: (orgId: string) =>
      deleteJson(
        `/admin/v1/openai/organization-credentials/${encodeURIComponent(orgId)}`,
      ),
    onSuccess: async () => {
      await qc.invalidateQueries({
        queryKey: ['openai-org-reporting-credentials'],
      });
    },
  });
}

/** Classify a key before saving it; failures render inline, never a toast. */
export function usePreflightApiKey() {
  return useMutation({
    mutationKey: ['upstreams', 'preflight'],
    mutationFn: preflightApiKey,
    meta: { inlineError: true },
  });
}

/** Re-check a stored key; the server persists the new `api_key_access`. */
export function useRecheckApiKey() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: ['upstreams', 'recheck-key'],
    mutationFn: recheckApiKey,
    meta: { inlineError: true },
    onSuccess: async (_response, id) => {
      await Promise.all([
        qc.invalidateQueries({ queryKey: qk.upstreams }),
        qc.invalidateQueries({ queryKey: qk.upstreamWorkspaces(id) }),
        qc.invalidateQueries({ queryKey: ['upstream-key-usage', id] }),
      ]);
    },
  });
}

/** Verify a saved WIF exchange; in split mode wait for the proxy worker. */
export function useWifRecheck() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: ['upstreams', 'recheck-wif'],
    mutationFn: ({ id, signal }: { id: string; signal: AbortSignal }) =>
      recheckWif(id, signal),
    meta: { inlineError: true },
    onSettled: async (_result, _error, { id }) => {
      await Promise.all([
        qc.invalidateQueries({ queryKey: qk.upstreams }),
        qc.invalidateQueries({ queryKey: qk.status }),
        qc.invalidateQueries({ queryKey: ['upstream-key-usage', id] }),
      ]);
    },
  });
}

export type UpstreamWorkspacesResult =
  | { status: 'ok'; workspaces: AnthropicWorkspace[] }
  | { status: 'denied' | 'not_applicable' };

/**
 * Workspaces the stored key can list. A 403 is an expected answer, not a
 * failure, so it resolves instead of toasting: `not_applicable` when the
 * upstream points away from api.anthropic.com (`non_anthropic_base_url`),
 * otherwise `denied` (role too low). Other failures stay errors, rendered
 * inline by the workspace editor (`meta.inlineError`: no toast).
 */
export function useUpstreamWorkspaces(upstreamId: string | null) {
  const allowed = useOrdinaryPermission()('upstreams:probe_stored');
  const query = useQuery({
    queryKey: qk.upstreamWorkspaces(upstreamId ?? ''),
    enabled: allowed && upstreamId !== null,
    // Another object's data must not stand in for this one's.
    placeholderData: undefined,
    retry: false,
    meta: { inlineError: true },
    queryFn: async ({ signal }): Promise<UpstreamWorkspacesResult> => {
      try {
        const res = await getJson<UpstreamWorkspacesResponse>(
          `/admin/v1/upstreams/${upstreamId}/workspaces`,
          { signal },
        );
        return { status: 'ok', workspaces: res.workspaces };
      } catch (error) {
        if (error instanceof ApiError && error.status === 403) {
          return {
            status:
              error.code === 'non_anthropic_base_url'
                ? 'not_applicable'
                : 'denied',
          };
        }
        throw error;
      }
    },
  });
  if (upstreamId !== null && !allowed) {
    return {
      ...query,
      data: { status: 'denied' as const },
      error: null,
      status: 'success' as const,
      fetchStatus: 'idle' as const,
      isPending: false,
      isLoading: false,
      isFetching: false,
      isRefetching: false,
      isError: false,
      isLoadingError: false,
      isRefetchError: false,
      isSuccess: true,
      isPlaceholderData: false,
    };
  }
  return query;
}

/**
 * Reported-or-estimated usage series for one API-key upstream (plan §7).
 * The card renders load failures itself (`meta.inlineError`: no toast).
 */
export function useUpstreamKeyUsage(
  upstreamId: string | null,
  range: string,
  step: string,
  /** A WIF stop and its schedule apply only to the revision that observed it. */
  revision?: number,
) {
  return usePermittedPolledData<UpstreamKeyUsageResponse>(
    'usage:read',
    {
      queryKey: qk.upstreamKeyUsage(upstreamId ?? '', range, step, revision),
      enabled: upstreamId !== null,
      meta: { inlineError: true },
      placeholderData: (previous, query) =>
        query?.queryKey[1] === upstreamId && query.queryKey[4] === revision
          ? previous
          : undefined,
      queryFn: ({ signal }) =>
        getJson<UpstreamKeyUsageResponse>(
          `/admin/v1/upstreams/${upstreamId}/usage?${new URLSearchParams({ range, step })}`,
          { signal },
        ),
    },
    POLLING_INTERVALS.USAGE_MS,
  );
}
export interface FireNowUpstreamWarmupVariables {
  id: string;
  /** Omit for the primary lane; the request then carries no `lane` query. */
  lane?: WarmupLane;
}

export function useFireNowUpstreamWarmup() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: ['upstreams', 'fire-now'],
    // The three warm-up writes: every caller says what did not happen.
    meta: { inlineError: true },
    mutationFn: async ({
      id,
      lane,
    }: FireNowUpstreamWarmupVariables): Promise<FireNowResponse> => {
      const qs = lane ? `?${new URLSearchParams({ lane })}` : '';
      try {
        const res = await fetchWithAuth(
          `/admin/v1/upstreams/${id}/warmup/fire-now${qs}`,
          { method: 'POST' },
        );
        return (await res.json()) as FireNowResponse;
      } catch (error) {
        if (
          error instanceof ApiError &&
          (error.status === 400 ||
            error.status === 502 ||
            error.status === 503) &&
          error.body &&
          typeof error.body === 'object' &&
          (error.body as { fired?: unknown }).fired === false
        ) {
          return error.body as FireNowResponse;
        }
        throw error;
      }
    },
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: qk.upstreams });
    },
    // Any fire-now outcome records an attempt: refresh per-lane Last run and
    // an open history drawer, including after a thrown error.
    onSettled: async (_response, _error, { id }) => {
      await qc.invalidateQueries({ queryKey: warmupKeys.summary(id) });
      await qc.invalidateQueries({ queryKey: warmupKeys.attemptsAll(id) });
    },
  });
}
export function useClearUpstreamWarmupDialectPlugin() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: ['upstreams', 'clear-warmup-dialect-plugin'],
    meta: { inlineError: true },
    mutationFn: ({
      id,
      spec_revision,
    }: {
      id: string;
      spec_revision: number;
    }) =>
      deleteJson<Upstream>(`/admin/v1/upstreams/${id}/warmup-dialect-plugin`, {
        ifMatch: spec_revision,
      }),
    onSuccess: async (_serverResponse, { id }) => {
      await qc.cancelQueries({ queryKey: warmupKeys.summary(id) });
      await qc.invalidateQueries({ queryKey: warmupKeys.summary(id) });
      await qc.invalidateQueries({ queryKey: qk.upstreams });
    },
  });
}
export function useUpdateUpstreamWarmupSettings() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: ['upstreams', 'update-warmup-settings'],
    meta: { inlineError: true },
    mutationFn: ({
      id,
      body,
      spec_revision,
    }: {
      id: string;
      body: UpdateUpstreamWarmupSettingsRequest;
      spec_revision: number;
    }) =>
      patchJson<Upstream, UpdateUpstreamWarmupSettingsRequest>(
        `/admin/v1/upstreams/${id}`,
        body,
        { ifMatch: spec_revision },
      ),
    onSuccess: async (_serverResponse, { id }) => {
      await qc.cancelQueries({ queryKey: warmupKeys.summary(id) });
      await qc.invalidateQueries({ queryKey: warmupKeys.summary(id) });
      await qc.invalidateQueries({ queryKey: qk.upstreams });
    },
  });
}
export function useOAuthStart() {
  return useMutation({
    mutationFn: ({
      id,
      provider,
      flow,
    }: {
      id: string;
      provider?: OAuthProvider;
      flow?: OAuthStartFlow;
    }) =>
      postJson<
        OAuthStartResponse & { revision?: number },
        { provider?: OAuthProvider; flow?: OAuthStartFlow }
      >(
        `/admin/v1/upstreams/${id}/oauth/start`,
        provider || flow
          ? { ...(provider ? { provider } : {}), ...(flow ? { flow } : {}) }
          : {},
      ),
    // The connect dialog renders start failures inline with a retry.
    meta: { inlineError: true },
  });
}
export function useOAuthComplete({
  deferInventoryRefresh = false,
}: {
  deferInventoryRefresh?: boolean;
} = {}) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({
      id,
      state_token,
      code,
    }: {
      id: string;
      state_token: string;
      code?: string;
    }) =>
      postJson<
        | {
            upstream_id: string;
            expires_at_unix_secs: number | null;
            access_token_fingerprint: string;
            mode: OAuthTokenMode | null;
            long_lived_fallback: boolean;
            fallback_reason: OAuthFallbackReason | null;
            granted_expires_in_secs: number | null;
            status?: never;
          }
        | OAuthCompletePendingResponse,
        { state_token: string; code?: string }
      >(`/admin/v1/upstreams/${id}/oauth/complete`, { state_token, code }),
    onSuccess: async (data, { id }) => {
      await Promise.all([
        deferInventoryRefresh && data.status !== 'pending'
          ? undefined
          : qc.invalidateQueries({ queryKey: qk.upstreams }),
        qc.invalidateQueries({ queryKey: qk.status }),
        qc.invalidateQueries({ queryKey: qk.upstreamOauthStatus(id) }),
        qc.invalidateQueries({
          queryKey: qk.upstreamSubscriptionMetadata(id),
        }),
      ]);
    },
    meta: { inlineError: true },
  });
}
export function useCreatePrincipal() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: {
      name: string;
      kind: string;
      allowed_models?: string[];
      allowed_upstreams?: string[];
      default_limits?: PrincipalDefaultLimit[];
    }) => postJson<Principal, typeof body>('/admin/v1/principals', body),
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: qk.principals }),
        qc.invalidateQueries({ queryKey: qk.connect }),
      ]),
    meta: { inlineError: true },
  });
}
export function usePrincipalWritePending(id: string) {
  return useIsMutating({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    predicate: (mutation) => {
      const variables = mutation.state.variables;
      if (variables === null || typeof variables !== 'object') return false;
      if ('id' in variables && variables.id === id) return true;
      return 'principalId' in variables && variables.principalId === id;
    },
  });
}

export function useDeletePrincipal() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    mutationFn: ({ id, revision }: { id: string; revision: number }) =>
      deleteJson(`/admin/v1/principals/${id}`, { ifMatch: revision }),
    onSuccess: (_d, vars) => {
      qc.invalidateQueries({ queryKey: qk.principals });
      qc.invalidateQueries({ queryKey: qk.connect });
      qc.invalidateQueries({ queryKey: qk.status });
      qc.invalidateQueries({ queryKey: ['plugin-chain', vars.id] });
    },
    meta: { inlineError: true },
  });
}
export function useTogglePrincipal() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    mutationFn: ({
      id,
      enabled,
      revision,
    }: {
      id: string;
      enabled: boolean;
      revision: number;
    }) =>
      postJson<Principal, Record<string, never>>(
        `/admin/v1/principals/${id}/${enabled ? 'enable' : 'disable'}`,
        {},
        { ifMatch: revision },
      ),
    onSuccess: async (_data, vars) => {
      await invalidatePrincipalRecordQueries(qc, vars.id);
    },
    meta: { inlineError: true },
  });
}
export function useSetAllowedModels() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    mutationFn: ({
      id,
      models,
      expected_revision,
    }: {
      id: string;
      models: string[];
      expected_revision: number;
    }) =>
      putJson<Principal, { models: string[]; expected_revision: number }>(
        `/admin/v1/principals/${id}/allowed_models`,
        { models, expected_revision },
      ),
    onSuccess: async (_data, vars) => {
      await invalidatePrincipalRecordQueries(qc, vars.id);
    },
    meta: { inlineError: true },
  });
}
export function useUpdatePrincipalDefaultLimits() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    mutationFn: ({
      id,
      default_limits,
      expected_revision,
    }: {
      id: string;
      default_limits: PrincipalDefaultLimit[];
      expected_revision: number;
    }) =>
      patchJson<Principal, { default_limits: PrincipalDefaultLimit[] }>(
        `/admin/v1/principals/${id}`,
        { default_limits },
        { ifMatch: expected_revision },
      ),
    onSuccess: async (_data, vars) => {
      await invalidatePrincipalRecordQueries(qc, vars.id);
    },
    meta: { inlineError: true },
  });
}

export function useUpdatePrincipalCacheKeepalive() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    // Callers show the error beside the setting.
    meta: { inlineError: true },
    mutationFn: ({
      id,
      cache_keepalive,
      expected_revision,
    }: {
      id: string;
      cache_keepalive: NonNullable<Principal['cache_keepalive']> | null;
      expected_revision: number;
    }) =>
      putJson<
        Principal,
        { cache_keepalive: NonNullable<Principal['cache_keepalive']> | null }
      >(
        `/admin/v1/principals/${id}/cache-keepalive`,
        { cache_keepalive },
        { ifMatch: expected_revision },
      ),
    onSuccess: async (_data, vars) => {
      await invalidatePrincipalRecordQueries(qc, vars.id);
    },
  });
}
export function useUpdatePrincipalOpenaiOauthCompat() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    // Callers show the error beside the setting.
    meta: { inlineError: true },
    mutationFn: ({
      id,
      openai_oauth_compat,
      expected_revision,
    }: {
      id: string;
      openai_oauth_compat: OpenaiOauthCompatOverride | null;
      expected_revision: number;
    }) =>
      patchJson<
        Principal,
        { openai_oauth_compat: OpenaiOauthCompatOverride | null }
      >(
        `/admin/v1/principals/${id}`,
        { openai_oauth_compat },
        { ifMatch: expected_revision },
      ),
    onSuccess: async (_data, vars) => {
      await invalidatePrincipalRecordQueries(qc, vars.id);
    },
  });
}

export function useIssueKey() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, label }: { id: string; label?: string }) =>
      postJson<{ key_id: string; plaintext_key: string }, { label?: string }>(
        `/admin/v1/principals/${id}/keys`,
        { label },
      ),
    onSuccess: (_d, vars) =>
      qc.invalidateQueries({ queryKey: qk.principalKeys(vars.id) }),
    meta: { inlineError: true },
  });
}
/**
 * `inlineError` opts out of the global failure toast, for callers that report
 * failures themselves (bulk revoke summarizes every failed key in one toast).
 */
export function useRevokeKey({
  inlineError = false,
}: {
  inlineError?: boolean;
} = {}) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, key_id }: { id: string; key_id: string }) =>
      postJson(`/admin/v1/principals/${id}/keys/${key_id}/revoke`, {}),
    onSuccess: (_d, vars) =>
      qc.invalidateQueries({ queryKey: qk.principalKeys(vars.id) }),
    meta: inlineError ? { inlineError: true } : undefined,
  });
}
export interface UploadWasmResponse {
  id: string;
  sha256_hex: string;
  size_bytes: number;
  original_filename: string;
  revision: number;
  idempotent: boolean;
  version?: string;
  action: 'created' | 'noop' | 'replaced';
}
export function useUploadWasm() {
  const qc = useQueryClient();
  return useMutation({
    // The upload dialog shows its own error.
    meta: { inlineError: true },
    mutationFn: async ({
      file,
      confirmReplacement,
      replaceRegistryId,
      expectedRevision,
    }: {
      file: File;
      confirmReplacement?: boolean;
      replaceRegistryId?: string;
      expectedRevision?: number;
    }): Promise<UploadWasmResponse> => {
      const form = new FormData();
      // Do NOT set Content-Type: the browser must inject the multipart boundary.
      // Do NOT send `name`: backend uses it as a strict equality guard against the
      // embedded metadata name, which a filename stem almost never matches (400).
      form.append('original_filename', file.name);
      form.append('bytes', file);

      if (confirmReplacement) form.append('confirm_replacement', 'true');
      if (replaceRegistryId)
        form.append('replace_registry_id', replaceRegistryId);
      if (expectedRevision !== undefined)
        form.append('expected_revision', String(expectedRevision));

      const res = await fetchWithAuth('/admin/v1/plugins/wasm', {
        method: 'POST',
        body: form,
      });
      return res.json() as Promise<UploadWasmResponse>;
    },
    onSuccess: () => qc.invalidateQueries({ queryKey: qk.pluginRegistry }),
  });
}
export interface PluginReference {
  kind:
    | 'plugin_chain'
    | 'upstream_warmup_dialect'
    | 'default_principal_plugin_chain';
  chain_entry_id?: string;
  principal_id?: string;
  principal_name?: string;
  slot?: ChainSlot;
  revision: number;
  upstream_id?: string;
  upstream_name?: string;
}

export interface PluginReferencesResponse {
  registry: PluginEntry;
  refcount: number;
  reference_fingerprint: string;
  references: PluginReference[];
}

export function usePluginReferences(id: string | null) {
  return usePermittedQuery('plugins:read', {
    queryKey: qk.pluginReferences(id ?? ''),
    queryFn: () =>
      getJson<PluginReferencesResponse>(
        `/admin/v1/plugins/registry/${id}/references`,
      ),
    enabled: !!id,
    // Another object's data must not stand in for this one's.
    placeholderData: undefined,
    gcTime: 0,
    // Every reader shows the failure beside the list.
    meta: { inlineError: true },
  });
}

export function useDeletePlugin() {
  const qc = useQueryClient();
  return useMutation({
    // The delete dialog shows its own error.
    meta: { inlineError: true },
    onMutate: async (vars) => {
      await qc.cancelQueries({
        queryKey: qk.pluginReferences(vars.id),
        exact: true,
      });
    },
    mutationFn: ({
      id,
      revision,
      cascade,
      referenceFingerprint,
    }: {
      id: string;
      revision: number;
      cascade?: boolean;
      referenceFingerprint?: string;
    }) => {
      const route = `/admin/v1/plugins/registry/${id}`;
      if (!cascade) return deleteJson(route, { ifMatch: revision });
      return postJson(
        `${route}/delete-with-references`,
        {},
        {
          ifMatch: revision,
          headers: referenceFingerprint
            ? { 'X-Reference-Fingerprint': referenceFingerprint }
            : undefined,
        },
      );
    },
    onSuccess: async (_data, vars) => {
      const invalidations = [
        qc.invalidateQueries({ queryKey: qk.pluginRegistry }),
      ];
      if (vars.cascade) {
        invalidations.push(
          qc.invalidateQueries({ queryKey: ['plugin-chain'] }),
          qc.invalidateQueries({ queryKey: ['default-plugin-chain'] }),
          qc.invalidateQueries({ queryKey: qk.upstreams }),
        );
      }
      await Promise.all(invalidations);
      qc.removeQueries({
        queryKey: qk.pluginReferences(vars.id),
        exact: true,
        type: 'inactive',
      });
    },
  });
}
export function usePatchPlugin() {
  const qc = useQueryClient();
  return useMutation({
    meta: { failure: 'The label was not saved' },
    mutationFn: ({
      id,
      label,
      revision,
    }: {
      id: string;
      label: string | null;
      revision: number;
    }) =>
      patchJson<PluginEntry, { label: string | null }>(
        `/admin/v1/plugins/registry/${id}`,
        { label },
        { ifMatch: revision },
      ),
    onSuccess: () => qc.invalidateQueries({ queryKey: qk.pluginRegistry }),
  });
}
export function useGcPlugins() {
  const qc = useQueryClient();
  return useMutation({
    // The clean-up dialog shows its own error.
    meta: { inlineError: true },
    mutationFn: () =>
      postJson<{ removed: string[]; count: number }, Record<string, never>>(
        '/admin/v1/plugins/wasm/gc',
        {},
      ),
    onSuccess: () => qc.invalidateQueries({ queryKey: qk.pluginRegistry }),
  });
}
export function useInsertChainEntry() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({
      pid,
      body,
    }: {
      pid: string;
      body: {
        slot: ChainSlot;
        wasm_registry_id: string;
        order?: number;
        config?: unknown;
      };
    }) =>
      postJson<PluginChainEntry, typeof body>(
        `/admin/v1/principals/${pid}/plugin-chain`,
        body,
      ),
    onSuccess: (_d, vars) =>
      qc.invalidateQueries({ queryKey: ['plugin-chain', vars.pid] }),
  });
}
export function useReorderChain() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({
      pid,
      entries,
    }: {
      pid: string;
      entries: { id: string; order: number; expected_revision: number }[];
    }) =>
      postJson(`/admin/v1/principals/${pid}/plugin-chain/reorder`, { entries }),
    onSuccess: (_d, vars) =>
      qc.invalidateQueries({ queryKey: ['plugin-chain', vars.pid] }),
  });
}
export function useDeleteChainEntry() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, revision }: { id: string; revision: number }) =>
      deleteJson(`/admin/v1/plugin-chain-entries/${id}`, { ifMatch: revision }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['plugin-chain'] }),
  });
}
function invalidateDefaultPluginChain(qc: QueryClient) {
  return Promise.all([
    qc.invalidateQueries({ queryKey: ['default-plugin-chain'] }),
    qc.invalidateQueries({ queryKey: qk.pluginRegistry }),
    qc.invalidateQueries({ queryKey: ['plugin-references'] }),
  ]);
}
function isDefaultChainStaleError(err: unknown): boolean {
  if (!(err instanceof ApiError)) return false;
  if (err.status === 404 || err.status === 409 || err.status === 412) {
    return true;
  }
  return (
    err.status === 400 &&
    (err.code === 'entry_not_in_chain' ||
      err.code === 'unknown_before_entry' ||
      err.code === 'unknown_after_entry')
  );
}
export function useInsertDefaultChainEntry() {
  const qc = useQueryClient();
  return useMutation({
    meta: { failure: 'The filter was not added' },
    mutationFn: (body: {
      slot: ChainSlot;
      wasm_registry_id: string;
      config?: unknown;
      position?: 'first' | 'last' | { before: string } | { after: string };
    }) =>
      postJson<DefaultPluginChainEntry, typeof body>(
        '/admin/v1/plugins/default-chains',
        body,
      ),
    onSettled: async (_data, err) => {
      if (!err || isDefaultChainStaleError(err)) {
        await invalidateDefaultPluginChain(qc);
      }
    },
  });
}
export function useReorderDefaultChain() {
  const qc = useQueryClient();
  return useMutation({
    meta: { failure: 'Plugin order was not changed' },
    mutationFn: (
      entries: {
        id: string;
        order: number;
        expected_revision: number;
      }[],
    ) =>
      postJson<
        { entries: DefaultPluginChainEntry[] },
        { entries: typeof entries }
      >('/admin/v1/plugins/default-chains/reorder', { entries }),
    onSettled: async (_data, err) => {
      if (!err || isDefaultChainStaleError(err)) {
        await invalidateDefaultPluginChain(qc);
      }
    },
  });
}
export function useDeleteDefaultChainEntry() {
  const qc = useQueryClient();
  return useMutation({
    meta: { failure: 'The filter was not removed' },
    mutationFn: ({ id, revision }: { id: string; revision: number }) =>
      deleteJson(`/admin/v1/plugins/default-chain-entries/${id}`, {
        ifMatch: revision,
      }),
    onSettled: async (_data, err) => {
      if (!err || isDefaultChainStaleError(err)) {
        await invalidateDefaultPluginChain(qc);
      }
    },
  });
}
export function useReplaceDefaultShape() {
  const qc = useQueryClient();
  return useMutation({
    // DefaultShapeSlotEditor shows its own toast.error for replace failures.
    meta: { inlineError: true },
    mutationFn: (body: {
      expected_entry_id: string | null;
      expected_revision: number | null;
      wasm_registry_id: string | null;
      config?: unknown;
    }) =>
      putJson<{ entry: DefaultPluginChainEntry | null }, typeof body>(
        '/admin/v1/plugins/default-chains/shape',
        body,
      ),
    onSettled: async (_data, err) => {
      if (!err || isDefaultChainStaleError(err)) {
        await invalidateDefaultPluginChain(qc);
      }
    },
  });
}
export function useUpdateRouterTerminalStrategy() {
  const qc = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    mutationFn: ({
      id,
      strategy,
      revision,
    }: {
      id: string;
      strategy: string;
      revision: number;
    }) =>
      putJson<{ strategy: string; revision: number }, { strategy: string }>(
        `/admin/v1/principals/${id}/router-terminal`,
        { strategy },
        { ifMatch: revision },
      ),
    onSuccess: async (_data, vars) => {
      await invalidatePrincipalRecordQueries(qc, vars.id);
    },
  });
}
export function useValidateConfig() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      expected_revision,
      storage_url_replacement,
      storage_listener_url_replacement,
      antigravity_client_secret_replacement,
    }: {
      expected_revision: number;
      storage_url_replacement?: string;
      storage_listener_url_replacement?: string;
      antigravity_client_secret_replacement?: string;
    }) =>
      postJson<
        ConfigValidationReport,
        {
          expected_revision: number;
          storage_url_replacement?: string;
          storage_listener_url_replacement?: string;
          antigravity_client_secret_replacement?: string;
        }
      >('/admin/v1/config/draft/validate', {
        expected_revision,
        storage_url_replacement,
        antigravity_client_secret_replacement,
        ...(storage_listener_url_replacement !== undefined
          ? { storage_listener_url_replacement }
          : {}),
      }),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: qk.configEditor });
    },
  });
}
export function useSaveDraft() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      draft,
      expected_revision,
    }: {
      draft: Record<string, unknown>;
      expected_revision: number;
    }) =>
      putJson<
        ConfigDraftSavedResponse,
        { draft: Record<string, unknown>; expected_revision: number }
      >('/admin/v1/config/draft', { draft, expected_revision }),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: qk.configEditor });
    },
  });
}
export function useSaveConfigFile() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: ({
      expected_revision,
      expected_fingerprint,
      storage_url_replacement,
      storage_listener_url_replacement,
      antigravity_client_secret_replacement,
      confirm_self_lockout,
    }: {
      expected_revision: number;
      expected_fingerprint: string | null;
      storage_url_replacement?: string;
      antigravity_client_secret_replacement?: string;
      storage_listener_url_replacement?: string;
      confirm_self_lockout: boolean;
    }) =>
      postJson<
        ConfigFileSavedResponse,
        {
          expected_revision: number;
          expected_fingerprint: string | null;
          storage_url_replacement?: string;
          antigravity_client_secret_replacement?: string;
          storage_listener_url_replacement?: string;
          confirm_self_lockout: boolean;
        }
      >('/admin/v1/config/save', {
        expected_revision,
        expected_fingerprint,
        storage_url_replacement,
        antigravity_client_secret_replacement,
        ...(storage_listener_url_replacement !== undefined
          ? { storage_listener_url_replacement }
          : {}),
        confirm_self_lockout,
      }),
    onSuccess: async () => {
      await Promise.all([
        qc.invalidateQueries({ queryKey: qk.configEditor }),
        qc.invalidateQueries({ queryKey: qk.configHistory }),
      ]);
    },
  });
}

export function useStartOauthDraft() {
  return useMutation({
    mutationFn: (variables?: {
      provider?: OAuthProvider;
      flow?: OAuthStartFlow;
    }) => startOauthDraft(variables?.provider ?? 'anthropic', variables?.flow),
    meta: { inlineError: true },
  });
}

export function useCompleteOauthDraft() {
  return useMutation({
    mutationFn: (body: { state_token: string; code?: string }) =>
      completeOauthDraft(body),
    meta: { inlineError: true },
  });
}

export function useCreateFromOauthDraft() {
  const qc = useQueryClient();
  return useMutation({
    meta: { inlineError: true },
    mutationFn: (body: {
      state_token: string;
      name: string;
      base_url?: string | null;
    }) => createUpstreamFromOauthDraft(body),
    onSuccess: () => qc.invalidateQueries({ queryKey: qk.upstreams }),
  });
}

// ─────────────────────────────────────────────────────────────────────────────
// Warmup attempts history + summary

export type WarmupAttemptStatus =
  'success' | 'skipped' | 'transient_failure' | 'permanent_failure';

export type WarmupSuccessReason = 'cycle_advanced' | 'window_already_active';
export type WarmupSkipReason =
  | 'seven_day_quota_exhausted'
  | 'upstream_disabled'
  | 'upstream_deleted'
  | 'quota_group_unavailable';
export type WarmupTransientFailureReason =
  | 'rate_limited_cycle_key_missing'
  | 'upstream_5xx'
  | 'network_error'
  | 'request_timeout'
  | 'dialect_plugin_transient';
export type WarmupPermanentFailureReason =
  | 'oauth_credentials_missing'
  | 'request_build_failed'
  | 'oauth_refresh_failed'
  | 'credential_decrypt_failed'
  | 'auth_failed'
  | 'forbidden'
  | 'bad_request'
  | 'not_found'
  | 'dialect_plugin_failed'
  | 'window_not_started';

export type WarmupDispatchKind = 'not_dispatched' | 'http' | 'dialect_plugin';

export type WarmupTrigger = 'scheduled' | 'manual';

/**
 * Independent warm-up lane. Every warm-up kind has `primary`; Gemini OAuth
 * also warms its Claude and GPT-OSS quota group as `third_party`.
 */
export type WarmupLane = 'primary' | 'third_party';

export type WarmupLaneIneligibleReason =
  'profile_unsupported' | 'quota_group_absent';

export interface WarmupAttempt {
  id: string;
  upstream_id: string;
  lane: WarmupLane;
  attempted_at_unix_secs: number;
  completed_at_unix_secs: number | null;
  scheduled_for_unix_secs: number;
  trigger: WarmupTrigger;
  status: WarmupAttemptStatus;
  reason:
    | WarmupSuccessReason
    | WarmupSkipReason
    | WarmupTransientFailureReason
    | WarmupPermanentFailureReason;
  dispatch_kind: WarmupDispatchKind | null;
  http_status: number | null;
  cycle_key: number | null;
  expected_cycle_key: number | null;
  idle_secs_since_prev_window: number | null;
  replica_id: string | null;
  lease_holder: string | null;
  upstream_spec_revision: number;
  dialect_plugin: WarmupDialectPluginSnapshot | null;
}

export interface WarmupLaneSummary {
  lane: WarmupLane;
  eligible: boolean;
  ineligible_reason: WarmupLaneIneligibleReason | null;
  /** Lane target windows the account reports (absent windows are omitted). */
  target_windows: string[];
  next_scheduled_at_unix_secs: number | null;
  last_attempt: WarmupAttempt | null;
  /** Newest first, this lane only. */
  recent_attempts: WarmupAttempt[];
}

export interface WarmupSummary {
  upstream_id: string;
  dialect_plugin: WarmupDialectPluginSnapshot | null;
  /** Always starts with the primary lane. */
  lanes: WarmupLaneSummary[];
}

export interface WarmupHistoryPage {
  attempts: WarmupAttempt[];
  next_cursor: string | null;
}

export interface WarmupAttemptFilters {
  status?: WarmupAttemptStatus | null;
  /** Omitted or null lists every lane. */
  lane?: WarmupLane | null;
  limit?: number;
  /** Inclusive lower bound for the attempt timestamp. */
  sinceUnixSecs?: number;
}

export const warmupKeys = {
  summary: (upstreamId: string) => ['warmup', 'summary', upstreamId] as const,
  attempts: (upstreamId: string, filters: WarmupAttemptFilters) =>
    ['warmup', 'attempts', upstreamId, filters] as const,
  /** Prefix matching every attempts page/filter of one upstream. */
  attemptsAll: (upstreamId: string) =>
    ['warmup', 'attempts', upstreamId] as const,
};

export function useWarmupSummary(upstreamId: string) {
  return usePermittedPolledData(
    'upstreams:read',
    {
      queryKey: warmupKeys.summary(upstreamId),
      queryFn: () =>
        getJson<WarmupSummary>(`/admin/v1/upstreams/${upstreamId}/warmup`),
      enabled: Boolean(upstreamId),
      // Another object's data must not stand in for this one's.
      placeholderData: undefined,
      staleTime: 15_000,
    },
    POLLING_INTERVALS.WARMUP_SUMMARY_MS,
  );
}

export function useWarmupAttempts(
  upstreamId: string,
  filters: WarmupAttemptFilters = {},
  enabled = true,
) {
  return usePermittedInfiniteQuery('upstreams:read', {
    queryKey: warmupKeys.attempts(upstreamId, filters),
    enabled: enabled && Boolean(upstreamId),
    // Other filters keep the attempts on show; another upstream does not.
    placeholderData: (
      previousData:
        | InfiniteData<WarmupHistoryPage, string | undefined>
        | undefined,
      previousQuery,
    ) => (previousQuery?.queryKey[2] === upstreamId ? previousData : undefined),
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }) => {
      const params = new URLSearchParams();
      if (filters.status) params.set('status', filters.status);
      if (filters.lane) params.set('lane', filters.lane);
      if (filters.limit) params.set('limit', String(filters.limit));
      if (filters.sinceUnixSecs !== undefined) {
        params.set('since_unix_secs', String(filters.sinceUnixSecs));
      }
      if (pageParam) params.set('before', pageParam);
      const qs = params.toString();
      return getJson<WarmupHistoryPage>(
        `/admin/v1/upstreams/${upstreamId}/warmup/attempts${qs ? `?${qs}` : ''}`,
      );
    },
    getNextPageParam: (last) => last.next_cursor ?? undefined,
  });
}

// ─────────────────────────────────────────────────────────────────────────────
// Cache keepalive sessions (Principal detail card + drawers)

const cacheKeepalivePageWrites = new WeakMap<
  QueryClient,
  Map<string, Promise<void>>
>();

function serializeCacheKeepalivePages<T>(
  client: QueryClient,
  queryKey: readonly unknown[],
  operation: () => Promise<T>,
) {
  const locks =
    cacheKeepalivePageWrites.get(client) ?? new Map<string, Promise<void>>();
  cacheKeepalivePageWrites.set(client, locks);
  const key = hashKey(queryKey);
  const result = (locks.get(key) ?? Promise.resolve()).then(operation);
  // Release the queue on either outcome without changing the caller's result.
  const settled = result.then(
    () => undefined,
    () => undefined,
  );
  locks.set(key, settled);
  void settled.then(() => {
    if (locks.get(key) === settled) locks.delete(key);
  });
  return result;
}

function cacheKeepaliveTailSummary(
  summary: CacheKeepaliveListResponse['summary'],
) {
  // This rolling activity count ages on the clock, without changing session
  // rows. Keep state, economics and retained-evidence changes in the signal.
  return summary === null ? null : { ...summary, sessions_last_5m: undefined };
}

export function useCacheKeepaliveSessions(
  principalId: string,
  filters: CacheKeepaliveSessionsFilters = {},
  enabled = true,
) {
  const queryClient = useQueryClient();
  const visibility = useVisibility();
  const isHidden = visibility.gracePeriodElapsed || !visibility.visible;
  const queryKey = qk.cacheKeepaliveSessions(principalId, filters);
  const overviewKey = [...queryKey, 'overview'] as const;
  const queryHash = hashKey(queryKey);
  const activeQueryHash = useRef(queryHash);
  activeQueryHash.current = queryHash;
  const wasEnabled = useRef(false);
  const reopenQueryHash = useRef<string | null>(null);
  if (enabled && !wasEnabled.current) reopenQueryHash.current = queryHash;
  wasEnabled.current = enabled;
  const overview = usePermittedQuery('cache_keepalive:read', {
    queryKey: overviewKey,
    enabled: enabled && Boolean(principalId),
    meta: { inlineError: true },
    refetchInterval: (query) =>
      enabled && !isHidden && !isPermissionDenied(query.state.error)
        ? POLLING_INTERVALS.CACHE_KEEPALIVE_SESSIONS_MS
        : false,
    queryFn: () =>
      serializeCacheKeepalivePages(queryClient, queryKey, async () => {
        const head = await getCacheKeepaliveSessions(principalId, filters);
        const previous =
          queryClient.getQueryData<
            InfiniteData<CacheKeepaliveListResponse, string | undefined>
          >(queryKey);
        if (!previous) {
          queryClient.setQueryData<
            InfiniteData<CacheKeepaliveListResponse, string | undefined>
          >(queryKey, (current) => ({
            pages: [head, ...(current?.pages.slice(1) ?? [])],
            pageParams: current?.pageParams ?? [undefined],
          }));
          if (reopenQueryHash.current === queryHash)
            reopenQueryHash.current = null;
          return head;
        }

        const aggregatesChanged =
          hashKey([cacheKeepaliveTailSummary(head.summary), head.groups]) !==
          hashKey([
            cacheKeepaliveTailSummary(previous.pages[0].summary),
            previous.pages[0].groups,
          ]);
        const boundary = head.rows.at(-1);
        const previousHead = previous.pages[0];
        const previousBoundary = previousHead.rows.at(-1);
        const boundaryChanged =
          boundary?.id !== previousBoundary?.id ||
          boundary?.last_message_at_ms !==
            previousBoundary?.last_message_at_ms ||
          (head.next_cursor !== null) !== (previousHead.next_cursor !== null);
        if (
          previous.pages.length > 1 &&
          (aggregatesChanged ||
            boundaryChanged ||
            reopenQueryHash.current === queryHash)
        ) {
          // Re-walk only the loaded tail, using the new head's cursor. Serving
          // page zero from this response avoids a second overview request.
          await queryClient.fetchInfiniteQuery({
            queryKey,
            initialPageParam: undefined as string | undefined,
            pages: previous.pages.length,
            staleTime: 0,
            queryFn: ({ pageParam }) =>
              pageParam === undefined
                ? Promise.resolve(head)
                : getCacheKeepaliveSessions(principalId, {
                    ...filters,
                    cursor: pageParam,
                  }),
            getNextPageParam: (last) => last.next_cursor ?? undefined,
          });
        } else {
          queryClient.setQueryData<
            InfiniteData<CacheKeepaliveListResponse, string | undefined>
          >(queryKey, (current) => ({
            pages: [head, ...(current?.pages.slice(1) ?? [])],
            pageParams: current?.pageParams ?? [undefined],
          }));
        }
        if (reopenQueryHash.current === queryHash)
          reopenQueryHash.current = null;
        return head;
      }),
  });

  const sessions = usePermittedInfiniteQuery('cache_keepalive:read', {
    queryKey,
    enabled: enabled && Boolean(principalId),
    meta: { inlineError: true },
    placeholderData: undefined,
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam }) =>
      pageParam === undefined
        ? (queryClient.getQueryData<CacheKeepaliveListResponse>(overviewKey) ??
          queryClient.fetchQuery({
            queryKey: overviewKey,
            queryFn: () => getCacheKeepaliveSessions(principalId, filters),
          }))
        : getCacheKeepaliveSessions(principalId, {
            ...filters,
            cursor: pageParam,
          }),
    getNextPageParam: (last) => last.next_cursor ?? undefined,
    refetchInterval: false,
    refetchOnMount: false,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  });

  return {
    ...sessions,
    isError: sessions.isError || overview.isError,
    error: sessions.error ?? overview.error,
    refetch: overview.refetch,
    fetchNextPage: (options?: FetchNextPageOptions) =>
      serializeCacheKeepalivePages(queryClient, queryKey, async () => {
        if (activeQueryHash.current !== queryHash) return;
        return sessions.fetchNextPage(options);
      }),
  };
}

export function useCacheKeepaliveSummary(
  principalId: string,
  enabled = true,
  horizon: CacheKeepaliveHorizon = '24h',
) {
  return usePermittedPolledData(
    'cache_keepalive:read',
    {
      queryKey: qk.cacheKeepaliveSummary(principalId, horizon),
      enabled: enabled && Boolean(principalId),
      meta: { inlineError: true },
      placeholderData: undefined,
      queryFn: () =>
        getCacheKeepaliveSessions(principalId, {
          limit: 0,
          horizon,
        }),
      select: (response) => response.summary,
    },
    enabled ? POLLING_INTERVALS.CACHE_KEEPALIVE_SUMMARY_MS : false,
  );
}

export function useCacheKeepaliveSessionDetail(
  principalId: string,
  sessionId: string | null,
  horizon: CacheKeepaliveHorizon = 'all',
  rowFingerprint: string | null = null,
  rowLifecycle?: Pick<CacheKeepaliveRow, 'generation' | 'state' | 'is_active'>,
) {
  const visibility = useVisibility();
  const isHidden = visibility.gracePeriodElapsed || !visibility.visible;
  const isMissing = (error: unknown) =>
    error instanceof ApiError && error.status === 404;

  return usePermittedQuery(
    'cache_keepalive:read',
    {
      queryKey: qk.cacheKeepaliveSessionDetail(
        principalId,
        sessionId ?? '',
        horizon,
        rowFingerprint,
      ),
      enabled: (query) =>
        Boolean(principalId) &&
        Boolean(sessionId) &&
        !isMissing(query.state.error),
      meta: { inlineError: true },
      // Preserve harmless economics refreshes, never a previous lifecycle's
      // live-only UI while the replacement detail is loading.
      placeholderData: (previousData, previousQuery) => {
        const previousKey = previousQuery?.queryKey;
        if (
          rowLifecycle &&
          previousData &&
          (previousData.generation !== rowLifecycle.generation ||
            previousData.state !== rowLifecycle.state ||
            previousData.is_active !== rowLifecycle.is_active)
        )
          return undefined;
        return previousKey?.[2] === principalId && previousKey[3] === sessionId
          ? previousData
          : undefined;
      },
      retry: (failureCount, error) => !isMissing(error) && failureCount < 1,
      refetchOnMount: (query) => !isMissing(query.state.error),
      refetchOnWindowFocus: (query) => !isMissing(query.state.error),
      refetchOnReconnect: (query) => !isMissing(query.state.error),
      refetchInterval: (query) => {
        if (
          isHidden ||
          isMissing(query.state.error) ||
          isPermissionDenied(query.state.error)
        )
          return false;
        const detail = query.state.data as CacheKeepaliveDetail | undefined;
        return detail?.is_active === true ||
          detail?.state === 'in_request' ||
          detail?.evidence_status === 'pending'
          ? POLLING_INTERVALS.CACHE_KEEPALIVE_DETAIL_MS
          : false;
      },
      queryFn: () =>
        getCacheKeepaliveSessionDetail(principalId, sessionId ?? '', horizon),
    },
    Boolean(principalId) && Boolean(sessionId),
  );
}

// ─────────────────────────────────────────────────────────────────────────────
// Federation queries & mutations

export type {
  CreateFederationIssuerInput,
  CreateFederationRuleInput,
  FederationExternalIdentity,
  FederationIssuer,
  FederationRule,
  FederationSigningKey,
  UpdateFederationIssuerInput,
  UpdateFederationRuleInput,
} from './api';

/** Every role may read this, so no permission is asked for. */
export function useConnectOffer() {
  return useQuery({
    queryKey: qk.connect,
    meta: { inlineError: true },
    queryFn: ({ signal }) =>
      getJson<ConnectOffer>('/admin/v1/connect', { signal }),
  });
}

export function useFederationIssuers() {
  return usePermittedQuery('federation_issuers:read', {
    queryKey: qk.federationIssuers,
    meta: { inlineError: true },
    queryFn: ({ signal }) => listFederationIssuers({ signal }),
  });
}

export function useFederationConnect() {
  return usePermittedQuery('federation_issuers:read', {
    queryKey: qk.federationConnect,
    queryFn: ({ signal }) => getFederationConnect({ signal }),
  });
}

export function useUpdateFederationConnect() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({
      revision,
      body,
    }: {
      revision: number;
      body: FederationConnectBody;
    }) => updateFederationConnect(revision, body),
    meta: { inlineError: true },
    onSuccess: async (saved) => {
      // A read that began before the save would put the old choice back.
      await qc.cancelQueries({ queryKey: qk.federationConnect });
      qc.setQueryData(qk.federationConnect, saved);
      await qc.invalidateQueries({ queryKey: qk.connect });
    },
  });
}

export function useFederationRules(issuerId?: string) {
  return usePermittedQuery('federation_rules:read', {
    queryKey: qk.federationRules(issuerId),
    meta: { inlineError: true },
    queryFn: ({ signal }) => listFederationRules(issuerId, { signal }),
  });
}

export function useFederationIdentities(principalId?: string, enabled = true) {
  return usePermittedQuery('federation_identities:read', {
    queryKey: qk.federationIdentities(principalId),
    enabled,
    queryFn: ({ signal }) =>
      listFederationIdentities(principalId ? { principalId } : undefined, {
        signal,
      }),
  });
}

export function useFederationSigningKeys() {
  return usePermittedQuery('federation_signing_keys:read', {
    queryKey: qk.federationSigningKeys,
    queryFn: ({ signal }) => listFederationSigningKeys({ signal }),
  });
}

export function useCreateFederationIssuer() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: CreateFederationIssuerInput) =>
      createFederationIssuer(body),
    meta: { inlineError: true },
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: ['federation', 'issuers'] }),
        qc.invalidateQueries({ queryKey: qk.connect }),
      ]),
  });
}

export function useUpdateFederationIssuer() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({
      id,
      revision,
      body,
    }: {
      id: string;
      revision: number;
      body: UpdateFederationIssuerInput;
    }) => updateFederationIssuer(id, revision, body),
    meta: { inlineError: true },
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: qk.connect }),
        qc.invalidateQueries({ queryKey: ['federation', 'issuers'] }),
        qc.invalidateQueries({ queryKey: ['federation', 'rules'] }),
      ]),
  });
}

export function useDeleteFederationIssuer() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, revision }: { id: string; revision: number }) =>
      deleteFederationIssuer(id, revision),
    meta: { inlineError: true },
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: qk.connect }),
        qc.invalidateQueries({ queryKey: ['federation', 'issuers'] }),
        qc.invalidateQueries({ queryKey: ['federation', 'rules'] }),
        qc.invalidateQueries({ queryKey: qk.federationConnect }),
      ]),
  });
}

export function useCreateFederationRule() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: CreateFederationRuleInput) => createFederationRule(body),
    meta: { inlineError: true },
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: ['federation', 'rules'] }),
        qc.invalidateQueries({ queryKey: qk.connect }),
      ]),
  });
}

export function useUpdateFederationRule() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({
      id,
      revision,
      body,
    }: {
      id: string;
      revision: number;
      body: UpdateFederationRuleInput;
    }) => updateFederationRule(id, revision, body),
    meta: { inlineError: true },
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: ['federation', 'rules'] }),
        qc.invalidateQueries({ queryKey: qk.connect }),
      ]),
  });
}

export function useDeleteFederationRule() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, revision }: { id: string; revision: number }) =>
      deleteFederationRule(id, revision),
    meta: { inlineError: true },
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: ['federation', 'rules'] }),
        qc.invalidateQueries({ queryKey: qk.connect }),
      ]),
  });
}

export function useUnlinkFederationIdentity() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => deleteFederationIdentity(id),
    meta: { inlineError: true },
    onSuccess: () =>
      Promise.all([
        qc.invalidateQueries({ queryKey: ['federation', 'identities'] }),
        qc.invalidateQueries({ queryKey: qk.principals }),
      ]),
  });
}

export function useRotateFederationSigningKey() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => rotateFederationSigningKey(),
    meta: { inlineError: true },
    onSuccess: () =>
      qc.invalidateQueries({ queryKey: qk.federationSigningKeys }),
  });
}

export function useRetireFederationSigningKey() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (kid: string) => retireFederationSigningKey(kid),
    meta: { inlineError: true },
    onSuccess: () =>
      qc.invalidateQueries({ queryKey: qk.federationSigningKeys }),
  });
}
