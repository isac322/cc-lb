// biome-ignore-all lint/suspicious/noExplicitAny: existing API types use any for record params
import * as z from 'zod';
import { clearAdminToken, getAdminToken } from './auth';
import type { ProviderFamily } from './providers';
import { clearViewAsRoleId, getViewAsRoleId } from './viewAsRole';

export const AdminAuthModeSchema = z.enum(['static_token', 'external']);
export type AdminAuthMode = z.infer<typeof AdminAuthModeSchema>;

const UnauthorizedResponseSchema = z.object({
  auth_mode: AdminAuthModeSchema,
});

export type AuthRequiredEventDetail = {
  authMode: AdminAuthMode | null;
  hadToken: boolean;
};

export const AUTH_REQUIRED_EVENT = 'cclb:auth-required';
export const VIEW_AS_ROLE_HEADER = 'X-CC-LB-View-As-Role';

export function normalizeAdminApiBaseUrl(raw: string | undefined): string {
  const trimmed = (raw ?? '').trim();
  if (!trimmed || trimmed === '/') {
    return '';
  }
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(trimmed) || trimmed.startsWith('//')) {
    throw new Error(
      `Unsupported VITE_ADMIN_API_BASE_URL "${trimmed}": cross-origin Admin API base URLs are rejected because cc-lb-admin does not serve CORS preflight responses. Use an empty string or a same-origin path prefix such as "/control" behind a reverse proxy.`,
    );
  }
  if (!trimmed.startsWith('/')) {
    throw new Error(
      `Invalid VITE_ADMIN_API_BASE_URL "${trimmed}": expected an empty string or a leading-slash same-origin path prefix such as "/control".`,
    );
  }
  return trimmed.replace(/\/+$/, '');
}

export const ADMIN_API_BASE_URL = normalizeAdminApiBaseUrl(
  import.meta.env.VITE_ADMIN_API_BASE_URL,
);

export function resolveAdminApiUrl(
  path: string,
  baseUrl: string = ADMIN_API_BASE_URL,
): string {
  if (!baseUrl || /^https?:\/\//i.test(path)) {
    return path;
  }
  const normalizedPath = path.startsWith('/') ? path : `/${path}`;
  return `${baseUrl}${normalizedPath}`;
}

function notifyAuthRequired(
  authMode: AdminAuthMode | null,
  hadToken: boolean,
): void {
  clearAdminToken();
  clearViewAsRoleId();
  if (typeof window !== 'undefined') {
    window.dispatchEvent(
      new CustomEvent<AuthRequiredEventDetail>(AUTH_REQUIRED_EVENT, {
        detail: { authMode, hadToken },
      }),
    );
  }
}

export class ApiError extends Error {
  status: number;
  code: string | null;
  body: unknown;

  constructor(
    status: number,
    code: string | null,
    body: unknown,
    message: string,
  ) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.body = body;
  }
}

export function apiErrorDetail(error: ApiError): string | null {
  if (!error.body || typeof error.body !== 'object') return null;
  const body = error.body as Record<string, unknown>;
  const source =
    body.error && typeof body.error === 'object'
      ? (body.error as Record<string, unknown>)
      : body;
  for (const key of ['detail', 'message', 'reason']) {
    const value = source[key];
    if (typeof value === 'string' && value.trim()) return value;
  }
  return null;
}

export function isPermissionDenied(error: unknown): boolean {
  // The admin RBAC middleware audits authz_denied and returns forbidden.
  return (
    error instanceof ApiError &&
    error.status === 403 &&
    (error.code === 'forbidden' || error.code === 'authz_denied')
  );
}

export const RbacModeSchema = z.enum(['off', 'shadow', 'enforce']);
export type RbacMode = z.infer<typeof RbacModeSchema>;

export function getUnauthorizedAuthMode(error: unknown): AdminAuthMode | null {
  if (!(error instanceof ApiError) || error.status !== 401) {
    return null;
  }
  const parsed = UnauthorizedResponseSchema.safeParse(error.body);
  return parsed.success ? parsed.data.auth_mode : null;
}

export const ViewAsRoleSchema = z.object({
  role_id: z.string(),
  role_name: z.string(),
  role_kind: z.enum(['builtin', 'custom']),
});

export type ViewAsRole = z.infer<typeof ViewAsRoleSchema>;

export const AuthSessionSchema = z.object({
  authority: z.string(),
  subject: z.string(),
  kind: z.enum(['human', 'service', 'break_glass']),
  provider_id: z.string(),
  email: z.string().nullable(),
  display_name: z.string().nullable(),
  expires_at_unix_secs: z.number().int().nonnegative().nullable(),
  auth_mode: AdminAuthModeSchema,
  permissions: z.array(z.string()),
  catalog_epoch: z.number().int().nonnegative(),
  mode: RbacModeSchema,
  actor_id: z.string().nullable(),
  actor_etag: z.number().int().nonnegative().nullable(),
  settings_etag: z.number().int().nonnegative(),
  view_as: ViewAsRoleSchema.nullable().optional(),
});

export type AuthSession = z.infer<typeof AuthSessionSchema>;

export async function getAuthSession(): Promise<AuthSession> {
  const response = await fetchWithAuth('/admin/v1/auth/session', {
    method: 'GET',
    notifyOnUnauthorized: false,
  });
  return AuthSessionSchema.parse(await response.json());
}

export function buildHeaders(
  base: HeadersInit | undefined,
  ifMatch: number | undefined,
): Headers {
  const h = new Headers(base);
  if (ifMatch !== undefined) {
    h.set('If-Match', `W/"${ifMatch}"`);
  }
  return h;
}

type AuthenticatedRequestInit = RequestInit & {
  notifyOnUnauthorized?: boolean;
};

export async function fetchWithAuth(
  path: string,
  options: AuthenticatedRequestInit = {},
): Promise<Response> {
  const { notifyOnUnauthorized = true, ...requestOptions } = options;
  const token = getAdminToken();
  const headers = new Headers(requestOptions.headers);
  if (token) {
    headers.set('Authorization', `Bearer ${token}`);
  }
  const viewAsRoleId = getViewAsRoleId();
  if (viewAsRoleId && !headers.has(VIEW_AS_ROLE_HEADER)) {
    headers.set(VIEW_AS_ROLE_HEADER, viewAsRoleId);
  }

  const controller = new AbortController();
  const externalSignal = requestOptions.signal;
  const abortFromExternal = () => controller.abort(externalSignal?.reason);
  if (externalSignal?.aborted) {
    abortFromExternal();
  } else {
    externalSignal?.addEventListener('abort', abortFromExternal, {
      once: true,
    });
  }
  const timeoutId = setTimeout(() => controller.abort(), 30000);

  try {
    const res = await fetch(resolveAdminApiUrl(path), {
      ...requestOptions,
      headers,
      signal: controller.signal,
    });
    if (!res.ok) {
      let body: unknown = null;
      let code: string | null = null;
      const nonEmptyText = (v: unknown): string | null => {
        if (
          typeof v !== 'string' &&
          typeof v !== 'number' &&
          typeof v !== 'boolean'
        ) {
          return null;
        }
        const trimmed = String(v).trim();
        return trimmed.length > 0 ? trimmed : null;
      };
      let message = '';
      try {
        body = await res.json();
        if (body && typeof body === 'object') {
          const b = body as Record<string, unknown>;
          // API-key create/update failures nest the §5 code:
          // `{ error: { code, message | detail } }`. Older endpoints send
          // flat `{ code | error, message | detail }` strings.
          const nested =
            b.error && typeof b.error === 'object'
              ? (b.error as Record<string, unknown>)
              : null;
          const src = nested ?? b;
          code = nonEmptyText(src.code) ?? nonEmptyText(src.error);
          message =
            nonEmptyText(src.message) ??
            nonEmptyText(src.detail) ??
            nonEmptyText(src.reason) ??
            '';
        }
      } catch {
        // ignore json parse error
      }
      if (!message) {
        message =
          code ??
          nonEmptyText(res.statusText) ??
          `Request failed (${res.status})`;
      }
      if (res.status === 401) {
        code = 'unauthorized';
        if (notifyOnUnauthorized) {
          const parsed = UnauthorizedResponseSchema.safeParse(body);
          notifyAuthRequired(
            parsed.success ? parsed.data.auth_mode : null,
            Boolean(token),
          );
        }
      }
      throw new ApiError(res.status, code, body, message);
    }
    return res;
  } finally {
    clearTimeout(timeoutId);
    externalSignal?.removeEventListener('abort', abortFromExternal);
  }
}

export async function getJson<T>(
  path: string,
  options?: { signal?: AbortSignal; headers?: HeadersInit },
): Promise<T> {
  const res = await fetchWithAuth(path, {
    method: 'GET',
    headers: options?.headers,
    signal: options?.signal,
  });
  return res.json();
}

export async function postJson<T, B>(
  path: string,
  body: B,
  options?: { signal?: AbortSignal; headers?: HeadersInit; ifMatch?: number },
): Promise<T> {
  const headers = buildHeaders(
    { 'Content-Type': 'application/json', ...options?.headers },
    options?.ifMatch,
  );
  const res = await fetchWithAuth(path, {
    method: 'POST',
    headers,
    body: JSON.stringify(body),
    signal: options?.signal,
  });
  if (res.status === 204) {
    return {} as T;
  }
  return res.json();
}

export async function putJson<T, B>(
  path: string,
  body: B,
  options?: { signal?: AbortSignal; headers?: HeadersInit; ifMatch?: number },
): Promise<T> {
  const headers = buildHeaders(
    { 'Content-Type': 'application/json', ...options?.headers },
    options?.ifMatch,
  );
  const res = await fetchWithAuth(path, {
    method: 'PUT',
    headers,
    body: JSON.stringify(body),
    signal: options?.signal,
  });
  if (res.status === 204) {
    return {} as T;
  }
  return res.json();
}

export async function deleteJson<T>(
  path: string,
  options?: { signal?: AbortSignal; headers?: HeadersInit; ifMatch?: number },
): Promise<T> {
  const headers = buildHeaders(options?.headers, options?.ifMatch);
  const res = await fetchWithAuth(path, {
    method: 'DELETE',
    headers,
    signal: options?.signal,
  });
  if (res.status === 204) {
    return {} as T;
  }
  return res.json();
}

export async function patchJson<T, B>(
  path: string,
  body: B,
  options?: { signal?: AbortSignal; headers?: HeadersInit; ifMatch?: number },
): Promise<T> {
  const headers = buildHeaders(
    { 'Content-Type': 'application/json', ...options?.headers },
    options?.ifMatch,
  );
  const res = await fetchWithAuth(path, {
    method: 'PATCH',
    headers,
    body: JSON.stringify(body),
    signal: options?.signal,
  });
  if (res.status === 204) {
    return {} as T;
  }
  return res.json();
}

export function eventTime(e: {
  ts?: number | null;
  ts_ms?: number | null;
}): Date | null {
  const ms = e.ts_ms ?? (e.ts != null ? e.ts * 1000 : null);
  return ms != null && Number.isFinite(ms) ? new Date(ms) : null;
}

export async function downloadJson(
  path: string,
  filename: string,
): Promise<void> {
  const res = await fetchWithAuth(path, { method: 'GET' });
  const blob = await res.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

let pendingConfigDraftDownload: Promise<void> | null = null;

function attachmentFilename(response: Response): string {
  const disposition = response.headers.get('Content-Disposition');
  if (!disposition) return 'cc-lb.toml';

  const encoded = disposition.match(/filename\*=UTF-8''([^;]+)/i)?.[1];
  if (encoded) {
    try {
      return decodeURIComponent(encoded);
    } catch {
      // Fall through to the plain filename.
    }
  }

  return disposition.match(/filename="?([^";]+)"?/i)?.[1] ?? 'cc-lb.toml';
}

export function downloadConfigDraft(
  expectedRevision: number,
  storageUrlReplacement?: string,
  storageListenerUrlReplacement?: string,
  antigravityClientSecretReplacement?: string,
): Promise<void> {
  if (pendingConfigDraftDownload) return pendingConfigDraftDownload;

  pendingConfigDraftDownload = (async () => {
    const response = await fetchWithAuth('/admin/v1/config/draft/download', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        expected_revision: expectedRevision,
        storage_url_replacement: storageUrlReplacement,
        ...(storageListenerUrlReplacement !== undefined
          ? {
              storage_listener_url_replacement: storageListenerUrlReplacement,
            }
          : {}),
        antigravity_client_secret_replacement:
          antigravityClientSecretReplacement,
      }),
    });
    const blob = await response.blob();
    const url = URL.createObjectURL(blob);
    try {
      const anchor = document.createElement('a');
      anchor.href = url;
      anchor.download = attachmentFilename(response);
      anchor.click();
    } finally {
      URL.revokeObjectURL(url);
    }
  })().finally(() => {
    pendingConfigDraftDownload = null;
  });

  return pendingConfigDraftDownload;
}

export type PricingCompleteness =
  'priced' | 'known_zero' | 'partial' | 'unpriced' | 'unmetered' | 'unknown';

export interface SummaryTotals {
  request_count: number;
  input_tokens: number;
  output_tokens: number;
  cache_creation_input_tokens: number;
  cache_read_input_tokens: number;
  error_count: number;
  error_rate: number;
  virtual_cost_micros: number;
  avg_latency_ms: number;
  /** Average wait for the first byte of the provider's response. */
  avg_upstream_ttfb_ms?: number;
  pricing_completeness?: PricingCompleteness;
  priced_request_count?: number;
  unpriced_request_count?: number;
  unmetered_request_count?: number;
}

export interface UsageBucket {
  bucket_start_unix_secs: number;
  request_count: number;
  input_tokens: number;
  output_tokens: number;
  cache_creation_input_tokens: number;
  /** Cache writes OpenAI counts apart from `cache_creation_input_tokens`. */
  cache_write_input_tokens?: number | null;
  cache_read_input_tokens: number;
  error_count: number;
  virtual_cost_micros: number;
  /**
   * Per-category cost in micros, aggregated from the request events behind the
   * bucket. Populated only for principal-grouped `/admin/v1/dashboard/usage`
   * buckets, and omitted for windows whose events predate per-category cost or
   * whose event data disagrees with the rollup — `virtual_cost_micros` stays
   * authoritative.
   */
  cost_input_micros?: number | null;
  cost_output_micros?: number | null;
  cost_cache_creation_5m_micros?: number | null;
  cost_cache_creation_1h_micros?: number | null;
  cost_cache_read_micros?: number | null;
  cost_cache_write_micros?: number | null;
  cost_cache_write_30m_micros?: number | null;
  cost_cache_write_12h_micros?: number | null;
  cost_source?: RequestCostSource | null;
  server_side_tool_usage?: Record<string, number> | null;
  latency_ms_sum: number;
  latency_count: number;
  upstream_ttfb_ms_sum?: number;
  upstream_ttfb_ms_count?: number;
  pricing_completeness?: PricingCompleteness;
  priced_request_count?: number;
  unpriced_request_count?: number;
  unmetered_request_count?: number;
}

export interface Sparkline {
  buckets: UsageBucket[];
}

export interface DashboardSummaryResponse {
  range: string;
  step: string;
  window_start_unix_secs: number;
  window_end_unix_secs: number;
  totals: SummaryTotals;
  sparkline: Sparkline;
  observed: boolean;
}

export interface UsageSeries {
  key: string;
  buckets: UsageBucket[];
}
/** Provider grouping uses family keys: anthropic, openai, gemini, xai, muse.
 * `providers=<comma-separated families>` is supported by summary, usage and
 * request-event list/delta/stream/histogram endpoints; absent means no filter.
 */
export type DashboardUsageGroup =
  'none' | 'model' | 'principal' | 'upstream' | 'provider';

export interface DashboardUsageResponse {
  range: string;
  step: string;
  group_by: string;
  window_start_unix_secs: number;
  window_end_unix_secs: number;
  series: UsageSeries[];
  truncated_series_count?: number;
  observed: boolean;
}

export type PrincipalProviderTotals =
  { data: DashboardUsageResponse } | { status: number; error: string };

export interface PrincipalTotalsByProviderResponse {
  providers: Partial<Record<ProviderFamily, PrincipalProviderTotals>>;
}

const requestSetupTimingSchema = z
  .number()
  .finite()
  .nonnegative()
  .nullable()
  .optional();
const requestCountTimingSchema = z
  .number()
  .finite()
  .int()
  .nonnegative()
  .nullable()
  .optional();
const requestSetupTimingFields = {
  json_parse_ms: requestSetupTimingSchema,
  cache_structure_ms: requestSetupTimingSchema,
  cache_token_key_ms: requestSetupTimingSchema,
  cache_count_lookup_ms: requestSetupTimingSchema,
  cache_tokenizer_queue_ms: requestSetupTimingSchema,
  cache_serialize_ms: requestSetupTimingSchema,
  cache_tokenize_ms: requestSetupTimingSchema,
  prepare_signer_ms: requestSetupTimingSchema,
};
const requestLifecycleTimingFields = {
  request_body_read_ms: requestSetupTimingSchema,
  request_body_bytes: requestSetupTimingSchema,
  finalize_ms: requestSetupTimingSchema,
};
const requestIoTimingFields = {
  request_body_first_chunk_ms: requestSetupTimingSchema,
  request_body_receive_ms: requestSetupTimingSchema,
  request_body_wait_ms: requestSetupTimingSchema,
  request_body_process_ms: requestSetupTimingSchema,
  request_body_chunk_count: requestCountTimingSchema,
  response_body_wait_ms: requestSetupTimingSchema,
  response_body_process_ms: requestSetupTimingSchema,
  response_body_downstream_poll_gap_ms: requestSetupTimingSchema,
  retry_overhead_ms: requestSetupTimingSchema,
};

/**
 * Endpoint classification recorded per request event. Mirrors
 * `cc_lb_request_log::RequestEventKind` on the backend; rows written before the
 * column existed carry no value and classify as `unclassified`, while a
 * `source_kind` of `renewal` still classifies as `renewal`.
 */
export const RequestEventKindSchema = z.enum([
  'messages',
  'count_tokens',
  'openai_responses',
  'gemini_generate_content',
  'gemini_count_tokens',
  'chat_completions',
  'completions',
  'embeddings',
  'moderations',
  'audio',
  'images',
  'codex_auxiliary',
  'gemini_predict',
  'models',
  'files',
  'other',
  'renewal',
  'unclassified',
]);
export type RequestEventKind = z.infer<typeof RequestEventKindSchema>;

/**
 * What a Gemini request used audio for, beside its endpoint `event_kind`.
 * Mirrors `cc_lb_request_log::AudioActivity`; absent when no audio was seen.
 */
export const AudioActivitySchema = z.enum([
  'live',
  'transcription',
  'translation',
  'speech_synthesis',
  'understanding',
]);
export type AudioActivity = z.infer<typeof AudioActivitySchema>;
/** Provider that owns the ingress route; absent on older rows. */
export const IngressProviderSchema = z.enum([
  'anthropic',
  'openai',
  'gemini',
  'xai',
  'muse',
]);
export type IngressProvider = z.infer<typeof IngressProviderSchema>;

export const RequestProtocolSchema = z.enum([
  'http',
  'http_sse',
  'http_stream',
  'websocket',
]);
export type RequestProtocol = z.infer<typeof RequestProtocolSchema>;

export const RequestCostSourceSchema = z.enum(['catalog', 'provider_total']);
export type RequestCostSource = z.infer<typeof RequestCostSourceSchema>;

const mediaUnitSchema = z.number().finite().nonnegative().optional();
/**
 * Usage billed in units other than tokens. An absent key means the provider
 * did not report the unit; 0 is a reported zero.
 */
export const MediaUsageSchema = z.object({
  images: mediaUnitSchema,
  output_video_seconds: mediaUnitSchema,
  input_video_seconds: mediaUnitSchema,
  audio_seconds: mediaUnitSchema,
  session_seconds: mediaUnitSchema,
  segmented_images: mediaUnitSchema,
  segmented_frames: mediaUnitSchema,
  web_search_queries: mediaUnitSchema,
  audio_generations: mediaUnitSchema,
  /** The session used a separately billed model whose usage is unknown. */
  delegated: z.boolean().optional(),
});
export type MediaUsage = z.infer<typeof MediaUsageSchema>;

const optionalIdentityString = z.string().nullable().optional();
const HarnessIdentitySchema = z.looseObject({
  detection: z.string(),
  harness: optionalIdentityString,
  version: optionalIdentityString,
  source: optionalIdentityString,
  session_id: optionalIdentityString,
  thread_id: optionalIdentityString,
  parent_thread_id: optionalIdentityString,
  api_session_id: optionalIdentityString,
  session_role: optionalIdentityString,
  kind: optionalIdentityString,
  kind_source: optionalIdentityString,
});
export type HarnessIdentity = z.infer<typeof HarnessIdentitySchema>;

export const RequestEventPartialSchema = z.looseObject({
  event_id: z.string().min(1),
  request_id: z.string().min(1),
  ts: z.number().nullable(),
  ts_ms: z.number().nullable(),
  last_update_ms: z.number().nullable().optional(),
  elapsed_ms: z.number().nullable().optional(),
  stream: z.boolean().nullable().optional(),
  source_kind: z.string().nullable().optional(),
  event_kind: RequestEventKindSchema.nullable().optional(),
  audio_activity: AudioActivitySchema.nullable().optional(),
  ingress_provider: IngressProviderSchema.nullable().optional(),
  protocol: RequestProtocolSchema.nullable().optional(),
  principal_id: z.string().nullable().optional(),
  principal_kind: z.string().nullable().optional(),
  key_id: z.string().nullable().optional(),
  upstream_id: z.string().nullable().optional(),
  upstream_name: z.string().nullable().optional(),
  thread_id: z.string().nullable().optional(),
  observed_session_id: z.string().nullable().optional(),
  request_kind: z.string().nullable().optional(),
  harness_identity: HarnessIdentitySchema.nullable().optional(),
  claude_agent_id: z.string().nullable().optional(),
  claude_parent_agent_id: z.string().nullable().optional(),
  parent_session_id: z.string().nullable().optional(),
  client_app: z.string().nullable().optional(),
  session_id_source: z.string().nullable().optional(),
  model: z.string().nullable().optional(),
  provider: z.string().nullable().optional(),
  upstream_response_status: z.number().nullable().optional(),
  input_tokens: z.number().nullable().optional(),
  output_tokens: z.number().nullable().optional(),
  tool_use_prompt_tokens: z.number().nullable().optional(),
  cache_creation_input_tokens: z.number().nullable().optional(),
  cache_creation_input_tokens_5m: z.number().nullable().optional(),
  cache_creation_input_tokens_1h: z.number().nullable().optional(),
  cache_read_input_tokens: z.number().nullable().optional(),
  cache_write_input_tokens: z.number().nullable().optional(),
  cache_write_input_tokens_30m: z.number().nullable().optional(),
  cache_write_input_tokens_12h: z.number().nullable().optional(),
  input_audio_tokens: z.number().nullable().optional(),
  cache_read_audio_tokens: z.number().nullable().optional(),
  tool_use_prompt_audio_tokens: z.number().nullable().optional(),
  output_audio_tokens: z.number().nullable().optional(),
  first_meaningful_output_ms: z.number().nullable().optional(),
  thinking_tokens: z.number().nullable().optional(),
  thinking_budget_tokens: z.number().nullable().optional(),
  thinking_level: z.string().nullable().optional(),
  reasoning_effort: z.string().nullable().optional(),
  service_tier: z.string().nullable().optional(),
  cost_usd_micros: z.number().nullable().optional(),
  cost_input_micros: z.number().nullable().optional(),
  cost_output_micros: z.number().nullable().optional(),
  cost_cache_creation_5m_micros: z.number().nullable().optional(),
  cost_cache_creation_1h_micros: z.number().nullable().optional(),
  cost_cache_read_micros: z.number().nullable().optional(),
  cost_cache_write_micros: z.number().nullable().optional(),
  cost_cache_write_30m_micros: z.number().nullable().optional(),
  cost_cache_write_12h_micros: z.number().nullable().optional(),
  cost_source: RequestCostSourceSchema.nullable().optional(),
  media_usage: MediaUsageSchema.nullable().optional(),
  server_side_tool_usage: z
    .record(z.string(), z.number())
    .nullable()
    .optional(),
  auth_ms: z.number().nullable().optional(),
  route_ms: z.number().nullable().optional(),
  limit_reserve_ms: z.number().nullable().optional(),
  ...requestSetupTimingFields,
  ...requestLifecycleTimingFields,
  ...requestIoTimingFields,
  bulkhead_wait_ms: z.number().nullable().optional(),
  dns_ms: z.number().nullable().optional(),
  connect_ms: z.number().nullable().optional(),
  connection_reused: z.boolean().nullable().optional(),
  shape_ms: z.number().nullable().optional(),
  sign_ms: z.number().nullable().optional(),
  upstream_ttfb_ms: z.number().nullable().optional(),
  upstream_body_ms: z.number().nullable().optional(),
  stream_message_start_ms: z.number().nullable().optional(),
  stream_content_block_start_ms: z.number().nullable().optional(),
  stream_first_content_delta_ms: z.number().nullable().optional(),
  stream_last_content_delta_ms: z.number().nullable().optional(),
  stream_message_stop_ms: z.number().nullable().optional(),
  stream_first_output_ms: z.number().nullable().optional(),
  stream_last_chunk_ms: z.number().nullable().optional(),
  stream_total_ms: z.number().nullable().optional(),
  sse_event_count: z.number().nullable().optional(),
  content_delta_count: z.number().nullable().optional(),
  ping_count: z.number().nullable().optional(),
  stream_inter_output_avg_ms: z.number().nullable().optional(),
  provider_session_id: z.string().nullable().optional(),
  provider_connection_id: z.string().nullable().optional(),
  inter_token_avg_ms: z.number().nullable().optional(),
  error_code: z.string().nullable().optional(),
});

export const FinalRequestEventUpdateSchema = z.object({
  event: z
    .looseObject({
      ...requestSetupTimingFields,
      ...requestLifecycleTimingFields,
      ...requestIoTimingFields,
      thinking_level: z.string().nullable().optional(),
      cost_source: RequestCostSourceSchema.nullable().optional(),
      media_usage: MediaUsageSchema.nullable().optional(),
      harness_identity: HarnessIdentitySchema.nullable().optional(),
      server_side_tool_usage: z
        .record(z.string(), z.number())
        .nullable()
        .optional(),
    })
    .transform((event) => event as unknown as RequestEvent),
  cursor: z.number(),
});

export const RequestEventUpdateSchema = z.discriminatedUnion('phase', [
  z.object({
    phase: z.literal('partial'),
    payload: RequestEventPartialSchema,
  }),
  z.object({
    phase: z.literal('final'),
    payload: FinalRequestEventUpdateSchema,
  }),
]);

export type RequestEventPartial = z.infer<typeof RequestEventPartialSchema>;
export type FinalRequestEventUpdate = z.infer<
  typeof FinalRequestEventUpdateSchema
>;
export type RequestEventUpdate = z.infer<typeof RequestEventUpdateSchema>;
export interface RequestNativeCacheObservation {
  provider: string;
  mode: string;
  scope?: string;
  identity_hash?: string;
  boundary?: string;
  evidence_source?: string;
  cached_tokens?: number;
  write_tokens?: number;
  evidence: 'unreported' | 'zero' | 'positive' | 'invalid';
  retention_secs?: number;
  expires_at_unix_secs?: number;
  analysis_ms?: number;
}

export interface RequestEvent {
  ts: number | null;
  ts_ms?: number | null;
  request_id: string;
  event_id?: string;
  principal_id?: string;
  key_id?: string;
  principal_kind?: string;
  upstream_id?: string;
  upstream_name?: string;
  thread_id?: string | null;
  observed_session_id?: string | null;
  request_kind?: string | null;
  harness_identity?: HarnessIdentity | null;
  claude_agent_id?: string | null;
  claude_parent_agent_id?: string | null;
  parent_session_id?: string | null;
  client_app?: string | null;
  session_id_source?: string | null;
  model?: string;
  provider?: string | null;
  source_kind?: string;
  event_kind?: RequestEventKind | null;
  audio_activity?: AudioActivity | null;
  ingress_provider?: IngressProvider | null;
  protocol?: RequestProtocol | null;
  status: number;
  upstream_error_type?: string;
  upstream_error_code?: string | null;
  upstream_error_message?: string;
  thinking_tokens?: number;
  thinking_budget_tokens?: number;
  thinking_level?: string | null;
  reasoning_effort?: string;
  service_tier?: string;
  input_tokens?: number;
  output_tokens?: number;
  cache_creation_input_tokens?: number;
  cache_creation_input_tokens_5m?: number;
  cache_creation_input_tokens_1h?: number;
  cache_write_input_tokens?: number | null;
  cache_write_input_tokens_30m?: number | null;
  cache_write_input_tokens_12h?: number | null;
  /** Audio subsets of the counters above. Absent means unreported, not zero. */
  input_audio_tokens?: number | null;
  cache_read_audio_tokens?: number | null;
  tool_use_prompt_audio_tokens?: number | null;
  output_audio_tokens?: number | null;
  tool_use_prompt_tokens?: number | null;
  cache_read_input_tokens?: number;
  native_cache?: RequestNativeCacheObservation | null;
  media_usage?: MediaUsage | null;
  cost_usd_micros?: number | null;
  cost_input_micros?: number | null;
  cost_output_micros?: number | null;
  cost_cache_creation_5m_micros?: number | null;
  cost_cache_creation_1h_micros?: number | null;
  cost_cache_read_micros?: number | null;
  cost_cache_write_micros?: number | null;
  cost_cache_write_30m_micros?: number | null;
  cost_cache_write_12h_micros?: number | null;
  cost_source?: RequestCostSource | null;
  server_side_tool_usage?: Record<string, number> | null;
  duration_ms: number;
  elapsed_ms?: number | null;
  request_body_read_ms?: number | null;
  request_body_bytes?: number | null;
  finalize_ms?: number | null;
  request_body_first_chunk_ms?: number | null;
  request_body_receive_ms?: number | null;
  request_body_wait_ms?: number | null;
  request_body_process_ms?: number | null;
  request_body_chunk_count?: number | null;
  response_body_wait_ms?: number | null;
  response_body_process_ms?: number | null;
  response_body_downstream_poll_gap_ms?: number | null;
  retry_overhead_ms?: number | null;
  proxy_setup_ms?: number;
  shape_ms?: number;
  sign_ms?: number;
  upstream_ttfb_ms?: number;
  upstream_body_ms?: number;
  auth_ms?: number;
  route_ms?: number;
  limit_reserve_ms?: number;
  json_parse_ms?: number | null;
  cache_structure_ms?: number | null;
  cache_token_key_ms?: number | null;
  cache_count_lookup_ms?: number | null;
  cache_tokenizer_queue_ms?: number | null;
  cache_serialize_ms?: number | null;
  cache_tokenize_ms?: number | null;
  prepare_signer_ms?: number | null;
  bulkhead_wait_ms?: number;
  dns_ms?: number;
  connect_ms?: number;
  connection_reused?: boolean;
  body_chunk_count?: number;
  body_bytes?: number;
  stream_message_start_ms?: number;
  stream_content_block_start_ms?: number;
  stream_first_content_delta_ms?: number;
  stream_last_content_delta_ms?: number;
  stream_message_stop_ms?: number;
  stream_first_output_ms?: number | null;
  /** First client content to first model text, speech or transcript (Live). */
  first_meaningful_output_ms?: number | null;
  stream_last_chunk_ms?: number;
  stream_total_ms?: number;
  sse_event_count?: number;
  content_delta_count?: number;
  ping_count?: number;
  stream_inter_output_avg_ms?: number | null;
  provider_session_id?: string | null;
  provider_connection_id?: string | null;
  inter_token_avg_ms?: number;
  error_code?: string;
}

export interface RecentEventsPayload {
  events: RequestEvent[];
  /**
   * Set when the search ran out of time: every match at or after this time is
   * in `events`, and older requests are not searched yet.
   */
  searched_to_ts_ms?: number | null;
  observed: boolean;
  count: number;
  limit: number;
  cursor?: number;
}

export interface HistogramBucket {
  bucket_start_unix_secs: number;
  total_count: number;
  error_count: number;
  client_error_count: number;
  server_error_count: number;
  /** Everything the errors filter matches: 4xx, 5xx and broken responses. */
  failed_count: number;
}

export interface EventsHistogramPayload {
  buckets: HistogramBucket[];
  bucket_ms: number;
  bucket_count: number;
}
export interface EventsHistogramRange {
  readonly sinceSecs: number;
  readonly untilSecs: number;
  readonly bucketMs: number;
}

export type QueryFilterValue = string | readonly string[] | undefined;

export function appendQueryParams(
  params: URLSearchParams,
  filters: Record<string, QueryFilterValue>,
): void {
  for (const [key, value] of Object.entries(filters)) {
    if (Array.isArray(value)) {
      for (const item of value) {
        if (item) params.append(key, item);
      }
    } else if (typeof value === 'string' && (value || key === 'providers')) {
      params.set(key, value);
    }
  }
}

export function fetchEventsHistogram(
  filters: Record<string, QueryFilterValue>,
  range: EventsHistogramRange,
): Promise<EventsHistogramPayload> {
  const params = new URLSearchParams();
  appendQueryParams(params, filters);
  params.set('since_unix_secs', String(range.sinceSecs));
  params.set('until_unix_secs', String(range.untilSecs));
  params.set('bucket_ms', String(range.bucketMs));
  return getJson<EventsHistogramPayload>(
    `/admin/v1/events/histogram?${params.toString()}`,
  );
}

interface ApiKeyRecord {
  key_id: string;
  label: string | null;
  issued_at_unix_secs: number;
  revoked_at_unix_secs: number | null;
  last_4: string;
  last_used_at_unix_secs?: number | null;
}

export interface KeyListResponse {
  keys: ApiKeyRecord[];
}

export interface ConfigValidationIssue {
  path: string;
  code: string;
  message: string;
  severity: 'error' | 'warning';
}

export interface ConfigValidationResult {
  valid: boolean;
  issues: ConfigValidationIssue[];
}

export interface ConfigValidationReport {
  revision: number;
  file: ConfigValidationResult;
  effective: ConfigValidationResult;
  filesystem: ConfigValidationIssue[];
  overrides: ConfigValidationIssue[];
}

export interface ConfigOverrideInfo {
  path: string;
  source: 'env' | 'special_env' | 'cli';
  name: string;
  sensitive: boolean;
  effective_value?: unknown;
}

export interface ConfigFileInfo {
  path: string;
  exists: boolean;
  mode: 'writable' | 'read_only';
  reason: string | null;
  fingerprint: string | null;
}

export interface ConfigEditorResponse {
  schema: Record<string, unknown>;
  default_config: Record<string, unknown>;
  file_config: Record<string, unknown>;
  effective_config: Record<string, unknown>;
  draft: Record<string, unknown> | null;
  revision: number;
  last_validated_revision: number | null;
  last_validation: ConfigValidationReport | null;
  saved_at_unix_secs: number | null;
  file: ConfigFileInfo;
  overrides: ConfigOverrideInfo[];
}

export interface ConfigDraftSavedResponse {
  revision: number;
  saved_at_unix_secs: number;
}

export interface ConfigFileSavedResponse {
  revision: number;
  saved_at_unix_secs: number;
  fingerprint: string;
}

export interface ConfigHistoryItem {
  revision: number;
  saved_at_unix_secs: number;
  /** Its contents can be opened. Older servers never stored them. */
  has_config?: boolean;
}

/** A saved config file. Its secrets are the same marker as in the editor. */
export interface ConfigVersionResponse {
  revision: number;
  saved_at_unix_secs: number;
  config: Record<string, unknown>;
}

export interface ConfigHistoryResponse {
  entries: ConfigHistoryItem[];
}

// ─── Provider API-key access ────────────────────────────────────────────────
// One contract for every API-key surface: the connect dialog's preflight,
// the upstream pane's Access section and the usage card's provenance. The
// backend implements these under `crates/cc-lb-admin/src/v1/upstreams.rs`.

/** What the key is, as classified by prefix and the `count_tokens` probe. */
export type ApiKeyClass =
  | 'admin'
  | 'enterprise'
  | 'oauth_token'
  | 'workspace_bound'
  | 'org_scoped'
  | 'unknown';
/** Inference probe result: `unverified` when Anthropic was not asked. */
export type ApiKeyInference =
  'ok' | 'denied' | 'unverified' | 'subscription_only';
/**
 * Org Admin API capability: `denied` = 401/403 (a permission verdict);
 * `error` = any other answer or a timeout (temporary, re-check later);
 * `not_applicable` for keys that can never call it.
 */
export type ApiKeyOrgCapability = 'ok' | 'denied' | 'error' | 'not_applicable';
/** Console's key owner type; `null` when it could not be introspected. */
export type ApiKeyType = 'personal' | 'service_account' | 'workspace';

export const AnthropicWorkspaceSchema = z.object({
  id: z.string(),
  name: z.string(),
});
export type AnthropicWorkspace = z.infer<typeof AnthropicWorkspaceSchema>;

/**
 * `bound`: a check found the key works without a workspace header; `id` is
 * set when Anthropic named the workspace.
 * `selected`: cc-lb sends the chosen `anthropic-workspace-id` (`id`).
 * `required`: no `id`. The key needs a workspace, or no check has worked
 * yet (never checked, rejected, or unreachable).
 */
export const ApiKeyWorkspaceSchema = z.object({
  mode: z.enum(['bound', 'required', 'selected']),
  id: z.string().optional(),
  name: z.string().optional(),
});
export type ApiKeyWorkspace = z.infer<typeof ApiKeyWorkspaceSchema>;

export const ApiKeyProviderSchema = z.enum([
  'anthropic',
  'openai',
  'gemini',
  'xai',
  'muse',
]);
export type ApiKeyProvider = z.infer<typeof ApiKeyProviderSchema>;
export const ProviderReportStateSchema = z.enum([
  'reported',
  'estimated',
  'not_configured',
  'unavailable',
  'denied',
  'not_applicable',
  'stale',
  'failed',
]);
export type ProviderReportState = z.infer<typeof ProviderReportStateSchema>;

/**
 * The single remediation vocabulary (plan §5): preflight `remediation[].code`,
 * create/update `error.code` and usage `fix.code` all carry these, and every
 * code maps to exactly one UI surface. Order and spelling match the Rust
 * `RemediationCode::ALL` (`src/lib/__contract__/remediation_codes.json`).
 */
export const REMEDIATION_CODES = [
  'key_admin',
  'key_enterprise_scoped',
  'key_oat',
  'key_invalid',
  'key_forbidden',
  'workspace_required',
  'workspace_not_found',
  'workspace_id_malformed',
  'workspace_list_denied',
  'key_workspace_scoped_usage_unavailable',
  'role_insufficient',
  'key_id_unresolved',
  'usage_never_checked',
  'non_anthropic_base_url',
  'probe_unreachable',
  'usage_poll_failed',
] as const;
export type RemediationCode = (typeof REMEDIATION_CODES)[number];

/** Stored capability snapshot; Anthropic fields remain backward-compatible. */
export const ApiKeyAccessSchema = z.object({
  /** False until a probe succeeds: migrated keys and "Save without checking". */
  verified: z.boolean(),
  checked_at_unix_secs: z.number().int().nonnegative().nullable(),
  key_class: z.enum([
    'admin',
    'enterprise',
    'oauth_token',
    'workspace_bound',
    'org_scoped',
    'unknown',
  ]),
  /** `subscription_only`: Meta accepts this key from Muse Code only. */
  inference: z.enum(['ok', 'denied', 'unverified', 'subscription_only']),
  workspace: ApiKeyWorkspaceSchema,
  workspace_list: z.enum(['ok', 'denied', 'error', 'not_applicable']),
  usage_report: z.enum(['ok', 'denied', 'error', 'not_applicable']),
  key_type: z.enum(['personal', 'service_account', 'workspace']).nullable(),
  /** Recognizable non-secret fragment, when the provider supplies one. */
  key_hint: z.string().nullable().optional(),
  /** Remediation for the last failed probe, when known. */
  last_error: z.enum(REMEDIATION_CODES).nullable(),
  provider: ApiKeyProviderSchema.nullable().optional(),
  project_id: z.string().nullable().optional(),
  project_source: z
    .enum(['configured', 'admin_resolved', 'unverified'])
    .nullable()
    .optional(),
  openai_org_id: z.string().nullable().optional(),
  provider_report_state: ProviderReportStateSchema.nullable().optional(),
  /** Redacted backend metadata; never rendered as raw provider output. */
  provider_report_status_metadata: z.string().nullable().optional(),
});
export type ApiKeyAccess = z.infer<typeof ApiKeyAccessSchema>;

export interface Remediation {
  code: RemediationCode;
}

/**
 * `POST /admin/v1/upstreams/preflight`: checks a candidate key and saves
 * nothing. The inference probes run against `base_url` (the key travels with
 * every proxied request anyway). Only the org Admin API probes — workspaces
 * list, usage report, api_keys resolution — are restricted to
 * `https://api.anthropic.com`; a custom `base_url` answers
 * `non_anthropic_base_url` for those, with usage staying estimated.
 */
export interface PreflightRequest {
  api_key_value?: string;
  kind?: Extract<
    UpstreamKind,
    | 'anthropic_api_key'
    | 'openai_api_key'
    | 'gemini_api_key'
    | 'xai_api_key'
    | 'muse_api_key'
    | 'vertex_api_key'
    | 'vertex_credential'
  >;
  workspace_id?: string;
  base_url?: string;
  project_id?: string;
  location?: string;
  express?: boolean;
  google_credential?: string;
  api_version?: 'v1' | 'v1beta1';
}

export type PreflightVerdict =
  'ok' | 'needs_workspace' | 'rejected' | 'unreachable';

const ApiKeyOrgCapabilitySchema = z.enum([
  'ok',
  'denied',
  'error',
  'not_applicable',
]);

/**
 * Preflight wire envelope (plan §7), shared by the candidate and the stored
 * key re-check. Always HTTP 200: the verdict is data. Parsed before
 * `normalizePreflight` so a contract drift fails loudly.
 */
export const PreflightWireResponseSchema = z.object({
  verdict: z.enum(['ok', 'needs_workspace', 'rejected', 'unreachable']),
  /** Recognizable fragment such as `sk-ant-api03-…AbCd`; never the key. */
  key_hint: z.string().nullable(),
  classification: z.object({
    key_class: ApiKeyAccessSchema.shape.key_class,
    needs_workspace: z.boolean(),
    workspace: ApiKeyWorkspaceSchema,
    key_type: ApiKeyAccessSchema.shape.key_type,
  }),
  /** `items` is filled when `state` is `ok`. */
  workspaces: z.object({
    state: ApiKeyOrgCapabilitySchema,
    items: z.array(AnthropicWorkspaceSchema),
  }),
  capabilities: z.object({
    /** `ok_limited`: `count_tokens` answered 429 — the key works. */
    inference: z.enum([
      'ok',
      'ok_limited',
      'denied',
      'unverified',
      'subscription_only',
    ]),
    workspace_list: ApiKeyOrgCapabilitySchema,
    usage_report: ApiKeyOrgCapabilitySchema,
    /** Whether usage can be attributed to this key (`api_keys` hint match). */
    api_key_resolution: z.enum(['resolved', 'unresolved', 'not_applicable']),
  }),
  remediation: z.array(z.object({ code: z.enum(REMEDIATION_CODES) })),
  detail: z.string().nullable().optional(),
  /** Unix seconds. */
  checked_at: z.number().int().nonnegative(),
});
export type PreflightWireResponse = z.infer<typeof PreflightWireResponseSchema>;

/** The connect dialog's flat view of a preflight; see `normalizePreflight`. */
export interface PreflightResponse {
  verdict: PreflightVerdict;
  key_class: ApiKeyClass;
  inference: ApiKeyInference;
  workspace: ApiKeyWorkspace;
  /** Present when `workspace_list` is `ok`. */
  workspaces?: AnthropicWorkspace[];
  workspace_list: ApiKeyOrgCapability;
  usage_report: ApiKeyOrgCapability;
  key_type: ApiKeyType | null;
  remediation: Remediation[];
  detail?: string | null;
}

/** The one adapter from the preflight wire envelope to the UI's flat view. */
export function normalizePreflight(
  wire: PreflightWireResponse,
): PreflightResponse {
  const { classification, capabilities } = wire;
  return {
    verdict: wire.verdict,
    key_class: classification.key_class,
    inference:
      capabilities.inference === 'ok_limited' ? 'ok' : capabilities.inference,
    workspace: classification.workspace,
    workspaces:
      wire.workspaces.state === 'ok' ? wire.workspaces.items : undefined,
    workspace_list: capabilities.workspace_list,
    usage_report: capabilities.usage_report,
    key_type: classification.key_type,
    remediation: wire.remediation,
    ...(wire.detail !== undefined ? { detail: wire.detail } : {}),
  };
}

export async function preflightApiKey(
  body: PreflightRequest,
): Promise<PreflightResponse> {
  return normalizePreflight(
    PreflightWireResponseSchema.parse(
      await postJson<unknown, PreflightRequest>(
        '/admin/v1/upstreams/preflight',
        body,
      ),
    ),
  );
}

/**
 * `POST /admin/v1/upstreams/{id}/preflight`: re-probes the stored key; the
 * server persists the new `api_key_access`.
 */
export async function recheckApiKey(
  upstreamId: string,
): Promise<PreflightResponse> {
  return normalizePreflight(
    PreflightWireResponseSchema.parse(
      await postJson<unknown, Record<string, never>>(
        `/admin/v1/upstreams/${upstreamId}/preflight`,
        {},
      ),
    ),
  );
}

const IntegratedWifRecheckSchema = PreflightWireResponseSchema.extend({
  wif_exchange_verified: z.boolean().optional(),
});

const WifRecheckAcceptedSchema = z.object({
  recheck_id: z.string(),
  status: z.literal('pending'),
});

const WifRecheckStatusSchema = z.object({
  recheck_id: z.string(),
  status: z.enum(['pending', 'ok', 'rejected', 'unreachable', 'superseded']),
});

type WifRecheckResult = Exclude<
  z.infer<typeof WifRecheckStatusSchema>['status'],
  'pending'
>;

async function waitForWifRecheckPoll(
  interval: number,
  signal: AbortSignal,
): Promise<void> {
  signal.throwIfAborted();
  const { promise, resolve, reject } = Promise.withResolvers<void>();
  const abort = () => {
    clearTimeout(timer);
    reject(signal.reason);
  };
  const timer = setTimeout(() => {
    signal.removeEventListener('abort', abort);
    resolve();
  }, interval);
  signal.addEventListener('abort', abort, { once: true });
  return promise;
}

/**
 * Integrated mode responds with a preflight verdict. Split mode accepts the
 * check for the proxy worker; only the matching receipt can finish this check.
 */
export async function recheckWif(
  id: string,
  signal: AbortSignal,
): Promise<WifRecheckResult> {
  const path = `/admin/v1/upstreams/${id}`;
  const response = await postJson<unknown, Record<string, never>>(
    `${path}/preflight`,
    {},
    { signal },
  );
  const accepted = WifRecheckAcceptedSchema.safeParse(response);
  if (!accepted.success) {
    const { verdict, wif_exchange_verified: exchanged } =
      IntegratedWifRecheckSchema.parse(response);
    if (exchanged ?? verdict === 'ok') return 'ok';
    return verdict === 'unreachable' ? 'unreachable' : 'rejected';
  }

  const recheckId = accepted.data.recheck_id;
  const receiptPath = `${path}?recheck_id=${encodeURIComponent(recheckId)}`;
  const started = Date.now();
  // Split receipts can stay pending for five minutes before the server expires them.
  const deadline = started + 305_000;
  while (Date.now() < deadline) {
    await waitForWifRecheckPoll(
      Date.now() - started < 10_000 ? 1_000 : 5_000,
      signal,
    );
    const detail = await getJson<{ wif_recheck?: unknown }>(receiptPath, {
      signal,
    });
    const receipt = WifRecheckStatusSchema.safeParse(detail.wif_recheck);
    if (
      receipt.success &&
      receipt.data.recheck_id === recheckId &&
      receipt.data.status !== 'pending'
    ) {
      return receipt.data.status;
    }
  }

  throw new Error(
    'The WIF check has not reported a result. Check again for the latest state.',
  );
}

export function wifRecheckFailureMessage(
  result: Exclude<WifRecheckResult, 'ok'>,
): string {
  switch (result) {
    case 'rejected':
      return 'Workload identity verification failed. Review the identity and provider exchange configuration.';
    case 'unreachable':
      return 'Could not reach the provider to verify workload identity. Try again.';
    case 'superseded':
      return 'This check no longer applies. Re-check the current configuration.';
  }
}

/**
 * `GET /admin/v1/upstreams/{id}/workspaces`: 403 when listing is refused —
 * `workspace_list_denied` (role), or `non_anthropic_base_url` (custom host).
 */
export interface UpstreamWorkspacesResponse {
  workspaces: AnthropicWorkspace[];
}

export const CreditGrantUsageSchema = z.object({
  total_amount_usd_micros: z.number().int().positive(),
  baseline_spent_usd_micros: z.number().int().nonnegative(),
  observed_spend_usd_micros: z.number().int().nonnegative(),
  estimated_remaining_usd_micros: z.number().int().nonnegative(),
  tracking_start_unix_secs: z.number().int().nonnegative(),
  expires_at_unix_secs: z.number().int().nonnegative().nullable().optional(),
  label: z.string().nullable().optional(),
  superseded_by_billing_stop: z.boolean(),
  updated_at_unix_secs: z.number().int().nonnegative(),
});
export type CreditGrantUsage = z.infer<typeof CreditGrantUsageSchema>;

export const OpenAiOrgReportingCredentialEntrySchema = z.object({
  organization_id: z.string(),
  label: z.string().nullable().optional(),
  redacted_hint: z.string(),
  status: z.enum(['configured', 'denied', 'unavailable', 'failed']),
  revision: z.number().int().positive(),
  created_at_unix_secs: z.number().int().nonnegative(),
  updated_at_unix_secs: z.number().int().nonnegative(),
});
export type OpenAiOrgReportingCredentialEntry = z.infer<
  typeof OpenAiOrgReportingCredentialEntrySchema
>;

/**
 * `GET /admin/v1/upstreams/{id}/usage?range=&step=` (plan §7): the usage
 * card's series for one API-key upstream.
 */
export interface UpstreamKeyUsageResponse extends DashboardUsageResponse {
  /** `real` is the legacy spelling of provider-reported token counts. */
  source: 'real' | ProviderReportState;
  /** Absent/null on legacy responses; access snapshots may supply context. */
  provider?: ApiKeyProvider | null;
  provider_report_state?: ProviderReportState | null;
  project_id?: string | null;
  report_hint?: string;
  credit_grant?: CreditGrantUsage | null;
  /**
   * `api_key`: everything the key did, including traffic outside cc-lb.
   * `workspace`: the key could not be matched (`key_id_unresolved`), so the
   * figures are the whole workspace's.
   * `service_account`: all usage by the Anthropic WIF service account.
   */
  attribution: 'api_key' | 'workspace' | 'service_account';
  /**
   * The workspace a `workspace` attribution sums: the figures' own subject,
   * which a just-saved workspace edit does not change. `null` for `api_key`.
   */
  attribution_workspace_id: string | null;
  /** The last real snapshot, kept while reports fail. */
  stale: boolean;
  /**
   * When the poller last got a usable report from Anthropic, independent of
   * `range`; `null` when no poll has succeeded.
   */
  last_reported_unix_secs: number | null;
  totals: { cost_usd_micros: number; cost_is_estimate: true };
  fix: Remediation | null;
  /** This calendar month (UTC), independent of `range`: the card's credit strip. */
  month: KeyUsageMonth;
}

/** Provider-safe reasons for active stops and historical billing rejections. */
export const KeyBillingStopKindSchema = z.enum([
  'credits_exhausted',
  'billing_error',
  'tier_spend_cap',
  'spend_limit',
  'openai_credit_balance_exhausted',
  'openai_organization_spend_limit_exceeded',
  'openai_project_spend_limit_exceeded',
  'openai_organization_usage_limit_exceeded',
  'openai_api_key_spend_limit_exceeded',
  'openai_insufficient_quota',
  'gemini_payment_required',
  'gemini_failed_precondition',
  'gemini_billing_disabled',
  'xai_spending_limit',
  'xai_zero_rpm',
  'muse_billing_error',
]);
export type KeyBillingStopKind = z.infer<typeof KeyBillingStopKindSchema>;

export interface KeyUsageMonth {
  /** 1st 00:00 UTC; later when request-log retention cuts in (estimated source). */
  start_unix_secs: number;
  /** Next 1st 00:00 UTC. */
  end_unix_secs: number;
  /** Total tokens; source/attribution/stale are the response's top-level fields. */
  tokens: number;
  /** At list price — always an estimate. */
  cost_usd_micros: number;
  pricing_completeness?: PricingCompleteness;
  priced_request_count?: number;
  unpriced_request_count?: number;
  unmetered_request_count?: number;
  billing_stop: {
    kind: KeyBillingStopKind;
    observed_at_unix_secs: number;
    last_probe_at_unix_secs?: number;
    next_probe_at_unix_secs?: number;
  } | null;
  /** Legacy WIF evidence only; not proof of a current routing stop. */
  last_billing_rejection?: {
    kind: KeyBillingStopKind;
    observed_at_unix_secs: number;
  } | null;
}

/** What the usage card needs to label its figures; see `keyUsageProvenance`. */
export interface KeyUsageProvenance {
  source: ProviderReportState;
  provider?: ApiKeyProvider;
  provider_report_state?: ProviderReportState;
  project_id?: string;
  /**
   * Reported figures are Anthropic's last snapshot, kept while reports
   * fail: still reported data, just not current.
   */
  stale: boolean;
  /**
   * Anthropic refuses the reports (401/403, `usage_poll_failed`): the Stopped
   * banner and its fix. A transient outage is `stale` without `stopped`.
   */
  stopped: boolean;
  /**
   * Reported data only: when Anthropic last answered a usage poll (the
   * stored success time, not a bucket or window edge); `null` if unknown.
   */
  last_reported_unix_secs: number | null;
  /**
   * Access says Reported but no report has landed yet: the first poll is
   * queued and the figures are still cc-lb's estimate.
   */
  pending_first_report: boolean;
  attribution: 'api_key' | 'workspace' | 'service_account';
  report_hint?: string;
  /**
   * Name (or id) of the workspace a `workspace` attribution sums, from the
   * response's own subject: the access name only when it is that workspace.
   */
  workspace: string | null;
  verified: boolean;
  key_class: ApiKeyClass;
  fix: RemediationCode | null;
}

/** The response's own workspace, named when access still describes it. */
function attributedWorkspace(
  usage: UpstreamKeyUsageResponse,
  access: ApiKeyAccess | null,
): string | null {
  const id = usage.attribution_workspace_id;
  if (id === null) return null;
  return access && access.workspace.id === id
    ? (access.workspace.name ?? id)
    : id;
}

export function keyUsageProvenance(
  usage: UpstreamKeyUsageResponse,
  access: ApiKeyAccess | null,
): KeyUsageProvenance {
  const source: ProviderReportState =
    usage.source === 'real' ? 'reported' : usage.source;
  const reported = source === 'reported' || source === 'stale';
  const provider = usage.provider ?? access?.provider ?? undefined;
  const reportState =
    usage.provider_report_state ??
    (usage.source !== 'real' &&
    usage.source !== 'reported' &&
    usage.source !== 'estimated'
      ? usage.source
      : (access?.provider_report_state ?? undefined));
  const fix = usage.fix?.code ?? null;
  return {
    source,
    ...(provider ? { provider } : {}),
    ...(reportState ? { provider_report_state: reportState } : {}),
    ...((usage.project_id ?? access?.project_id)
      ? { project_id: usage.project_id ?? access?.project_id ?? undefined }
      : {}),
    stale: reported && (usage.stale || reportState === 'stale'),
    // R2-2: only Anthropic's refusal stops reports; a 5xx streak is stale.
    stopped: fix === 'usage_poll_failed',
    last_reported_unix_secs: reported ? usage.last_reported_unix_secs : null,
    pending_first_report:
      !reported &&
      fix === null &&
      access?.usage_report === 'ok' &&
      (provider === undefined || provider === 'anthropic'),
    attribution: usage.attribution,
    ...(usage.report_hint ? { report_hint: usage.report_hint } : {}),
    workspace: attributedWorkspace(usage, access),
    verified: access ? access.verified : true,
    key_class: access?.key_class ?? 'unknown',
    fix,
  };
}

export const UpstreamKindSchema = z.enum([
  'anthropic_api_key',
  'anthropic_oauth',
  'openai_api_key',
  'openai_oauth',
  'gemini_api_key',
  'gemini_oauth',
  'xai_api_key',
  'xai_oauth',
  'muse_api_key',
  'muse_oauth',
  'vertex_api_key',
  'vertex_credential',
]);
export type UpstreamKind = z.infer<typeof UpstreamKindSchema>;

export const VertexCredentialTypeSchema = z.enum([
  'service_account',
  'authorized_user',
  'impersonated_service_account',
]);
export type VertexCredentialType = z.infer<typeof VertexCredentialTypeSchema>;

export const VertexResponseSchema = z.object({
  project_id: z.string().nullable(),
  location: z.string().nullable(),
  api_version: z.enum(['v1', 'v1beta1']).optional(),
  express: z.boolean(),
  /** Allowed locations after `location`, in order of preference. */
  fallback_locations: z.array(z.string()).optional(),
  credential_type: VertexCredentialTypeSchema.nullable(),
  quota_project_id: z.string().nullable(),
});
export type VertexResponse = z.infer<typeof VertexResponseSchema>;

export const CredentialModeSchema = z.enum(['stored_secret', 'oauth', 'wif']);
export type CredentialMode = z.infer<typeof CredentialModeSchema>;

export const OpenaiSubjectTokenTypeSchema = z.enum(['jwt', 'id_token']);
export type OpenaiSubjectTokenType = z.infer<
  typeof OpenaiSubjectTokenTypeSchema
>;

export const WifSubjectSourceSchema = z.discriminatedUnion('kind', [
  z.object({
    kind: z.literal('file'),
    path: z.string(),
  }),
  z.object({
    kind: z.literal('k8s_token_request'),
    namespace: z.string(),
    service_account: z.string(),
    audience: z.string(),
    expiration_seconds: z.number().int().positive().nullable().optional(),
  }),
  z.object({
    kind: z.literal('gcp_metadata'),
    service_account: z.string().nullable().optional(),
    audience: z.string().optional().default(''),
  }),
  z.object({
    kind: z.literal('aws_sts'),
    audience: z.string(),
    region: z.string().nullable().optional(),
  }),
  z.object({
    kind: z.literal('azure_imds'),
    resource: z.string(),
    client_id: z.string().nullable().optional(),
    object_id: z.string().nullable().optional(),
    msi_res_id: z.string().nullable().optional(),
  }),
  z.object({
    kind: z.literal('spiffe_socket'),
    audience: z.array(z.string()),
    spiffe_id: z.string().nullable().optional(),
  }),
]);
export type WifSubjectSource = z.infer<typeof WifSubjectSourceSchema>;

export const WifExchangeConfigSchema = z.discriminatedUnion('kind', [
  z.object({
    kind: z.literal('anthropic_rfc7523'),
    federation_rule_id: z.string(),
    organization_id: z.string(),
    service_account_id: z.string(),
    workspace_id: z.string().nullable().optional(),
    expected_audience: z.string().optional(),
  }),
  z.object({
    kind: z.literal('openai_rfc8693'),
    identity_provider_id: z.string(),
    service_account_id: z.string(),
    subject_token_type: OpenaiSubjectTokenTypeSchema.optional().default('jwt'),
    expected_audience: z.string().optional(),
  }),
  z.object({
    kind: z.literal('google_sts'),
    workload_identity_provider: z.string(),
    expected_audience: z.string().nullable().optional(),
    service_account_email: z.string().nullable().optional(),
    quota_project_id: z.string().nullable().optional(),
    scopes: z.array(z.string()).optional().default([]),
  }),
  z.object({
    kind: z.literal('google_direct_metadata'),
    service_account: z.string().nullable().optional(),
    quota_project_id: z.string().nullable().optional(),
    scopes: z.array(z.string()).optional().default([]),
  }),
]);
export type WifExchangeConfig = z.infer<typeof WifExchangeConfigSchema>;

export const WifConfigSchema = z.object({
  version: z.number().int().positive().optional().default(1),
  identity_id: z.string().nullable().optional(),
  audience_override: z.string().nullable().optional(),
  subject_source: WifSubjectSourceSchema.nullable().optional(),
  exchange: WifExchangeConfigSchema,
});
export type WifConfig = z.infer<typeof WifConfigSchema>;

export const WifTargetProviderSchema = z.enum([
  'anthropic',
  'openai',
  'gemini',
  'vertex',
]);
export type WifTargetProvider = z.infer<typeof WifTargetProviderSchema>;

export const WifDeploymentIdentitySchema = z.object({
  id: z.string(),
  label: z.string(),
  kind: z.enum([
    'file',
    'k8s_token_request',
    'gcp_metadata',
    'aws_sts',
    'azure_imds',
    'spiffe_socket',
  ]),
  target_summary: z.string(),
  available: z.boolean(),
  restriction_reason: z.string().nullable().optional(),
  allowed_providers: z.array(WifTargetProviderSchema).optional().default([]),
  compatible_providers: z.array(WifTargetProviderSchema).optional().default([]),
  supports_google_direct: z.boolean(),
  fixed_audience: z.string().nullable().optional(),
  issuer_url: z.string().nullable().optional(),
  jwks_public_hint: z.boolean().nullable().optional(),
  upstream_count: z.number().int().nonnegative().optional().default(0),
});
export type WifDeploymentIdentity = z.infer<typeof WifDeploymentIdentitySchema>;

export const WifRuntimeCapabilitiesSchema = z.object({
  enabled: z.boolean(),
  file_roots_configured: z.boolean(),
  k8s_token_request_enabled: z.boolean(),
  cloud_metadata_enabled: z.boolean(),
  spiffe_socket_enabled: z.boolean(),
  preflight_supported: z.boolean(),
  identities: z.array(WifDeploymentIdentitySchema).optional().default([]),
});
export type WifRuntimeCapabilities = z.infer<
  typeof WifRuntimeCapabilitiesSchema
>;

export const WifRegistrationFieldSchema = z.object({
  label: z.string(),
  value: z.string(),
  copyable: z.boolean().optional().default(false),
  hint: z.string().nullable().optional(),
});
export type WifRegistrationField = z.infer<typeof WifRegistrationFieldSchema>;

export const WifRegistrationStepSchema = z.object({
  title: z.string(),
  action: z.string(),
  fields: z.array(WifRegistrationFieldSchema).optional().default([]),
  note: z.string().nullable().optional(),
  cli_label: z.string().nullable().optional(),
  cli_command: z.string().nullable().optional(),
  cli_expanded_by_default: z.boolean().optional().default(false),
});
export type WifRegistrationStep = z.infer<typeof WifRegistrationStepSchema>;

export const WifInspectedClaimsSchema = z.object({
  iss: z.string().nullable().optional(),
  sub: z.string().nullable().optional(),
  aud: z.array(z.string()).optional().default([]),
  email: z.string().nullable().optional(),
  exp: z.number().int().nullable().optional(),
  iat: z.number().int().nullable().optional(),
  azp: z.string().nullable().optional(),
  appid: z.string().nullable().optional(),
  oid: z.string().nullable().optional(),
  google_project_id: z.string().nullable().optional(),
  k8s_namespace: z.string().nullable().optional(),
  k8s_service_account: z.string().nullable().optional(),
});

export const WifStage1InspectResponseSchema = z.object({
  identity_id: z.string(),
  provider: WifTargetProviderSchema,
  exchange_kind: z.string(),
  compatible: z.boolean(),
  incompatibility_reason: z.string().nullable().optional(),
  recommended_alternative: z.string().nullable().optional(),
  console_url: z.string(),
  console_label: z.string(),
  probe_ok: z.boolean(),
  probe_error: z.string().nullable().optional(),
  issuer_reachability: z.enum(['public', 'private', 'unknown']),
  claims: WifInspectedClaimsSchema.nullable().optional(),
  default_audience: z.string().nullable().optional(),
  requires_custom_audience: z.boolean().optional().default(false),
  warnings: z.array(z.string()).optional().default([]),
  registration_steps: z.array(WifRegistrationStepSchema).optional().default([]),
});
export type WifStage1InspectResponse = z.infer<
  typeof WifStage1InspectResponseSchema
>;

export const WifPreflightStageResultSchema = z.object({
  status: z.enum(['passed', 'failed', 'skipped', 'unverified']),
  detail: z.string(),
  summary: z.string().nullable().optional(),
});
export type WifPreflightStageResult = z.infer<
  typeof WifPreflightStageResultSchema
>;

export const WifPreflightStagesSchema = z.object({
  stage1: WifPreflightStageResultSchema,
  stage2: WifPreflightStageResultSchema,
  stage3: WifPreflightStageResultSchema,
});
export type WifPreflightStagesData = z.infer<typeof WifPreflightStagesSchema>;

export const WifCandidatePreflightResponseSchema = z.object({
  verdict: z.enum(['ok', 'failed']),
  detail: z.string(),
  checked_at: z.number().int().nonnegative(),
  stages: WifPreflightStagesSchema,
});
export type WifCandidatePreflightResponse = z.infer<
  typeof WifCandidatePreflightResponseSchema
>;

export function apiErrorWifStages(
  error: unknown,
): WifPreflightStagesData | null {
  if (
    !(error instanceof ApiError) ||
    !error.body ||
    typeof error.body !== 'object'
  ) {
    return null;
  }
  const body = error.body as Record<string, unknown>;
  const source =
    body.error && typeof body.error === 'object'
      ? (body.error as Record<string, unknown>)
      : body;
  const parsed = WifPreflightStagesSchema.safeParse(source.stages);
  return parsed.success ? parsed.data : null;
}

export async function inspectWifStage1(
  body: {
    identity_id: string;
    provider: WifTargetProvider;
    exchange_kind?: string;
  },
  options?: { signal?: AbortSignal },
): Promise<WifStage1InspectResponse> {
  const raw = await postJson<unknown, typeof body>(
    '/admin/v1/upstreams/wif/inspect-stage1',
    body,
    options,
  );
  return WifStage1InspectResponseSchema.parse(raw);
}

export async function preflightWifCandidate(body: {
  kind: UpstreamKind;
  wif_config: WifConfig;
  base_url?: string | null;
  workspace_id?: string | null;
  project_id?: string;
  location?: string;
  express?: boolean;
  api_version?: string;
}): Promise<WifCandidatePreflightResponse> {
  const raw = await postJson<unknown, typeof body>(
    '/admin/v1/upstreams/wif/preflight',
    body,
  );
  return WifCandidatePreflightResponseSchema.parse(raw);
}

export const CatalogWifDescriptorSchema = z.object({
  auth_kind_id: z.string(),
  exchange_kinds: z.array(z.string()),
  token_endpoint: z.string().nullable().optional(),
  default_audience: z.string().nullable().optional(),
  supports_live_websocket: z.boolean(),
  default_upstream_hosts: z.array(z.string()),
  summary: z.string(),
});
export type CatalogWifDescriptor = z.infer<typeof CatalogWifDescriptorSchema>;

export const UpstreamCatalogKindEntrySchema = z.object({
  kind: UpstreamKindSchema,
  provider: z.string(),
  default_mode: CredentialModeSchema,
  supported_modes: z.array(CredentialModeSchema),
  supports_wif: z.boolean(),
  supports_warmup: z.boolean(),
  wif_descriptors: z.array(CatalogWifDescriptorSchema),
});
export type UpstreamCatalogKindEntry = z.infer<
  typeof UpstreamCatalogKindEntrySchema
>;

export const UpstreamCatalogSchema = z.object({
  wif_runtime: WifRuntimeCapabilitiesSchema,
  kinds: z.array(UpstreamCatalogKindEntrySchema),
});
export type UpstreamCatalog = z.infer<typeof UpstreamCatalogSchema>;

const OAuthReconnectProjectionSchema = z.object({
  has_credentials: z.boolean(),
  status: z.string(),
  expires_at_unix_secs: z.number().nullable(),
  refresh_token_present: z.boolean(),
  refresh_token_expires_at_unix_secs: z.number().nullable(),
  mode: z.enum(['long_lived_365d', 'refreshing']).nullable(),
  can_refresh: z.boolean(),
});

export type OAuthReconnectProjection = z.infer<
  typeof OAuthReconnectProjectionSchema
>;

const WifPrincipalIdentitySchema = z.object({
  id: z.string(),
  name: z.string(),
  organization_role: z.string().optional(),
});

const WifPrincipalSchema = z.object({
  scopes: z.array(z.string()),
  service_account: WifPrincipalIdentitySchema.optional(),
  organization: WifPrincipalIdentitySchema.optional(),
  workspace: WifPrincipalIdentitySchema.optional(),
  checked_at_unix_secs: z.number(),
});

export const UpstreamLinkRelationSchema = z.enum(['subscription_credits']);
export type UpstreamLinkRelation = z.infer<typeof UpstreamLinkRelationSchema>;

export const UpstreamLinkDirectionSchema = z.enum(['outgoing', 'incoming']);
export type UpstreamLinkDirection = z.infer<typeof UpstreamLinkDirectionSchema>;

export const UpstreamLinkSchema = z.object({
  peer_id: z.string(),
  peer_name: z.string(),
  peer_kind: UpstreamKindSchema,
  peer_credential_mode: CredentialModeSchema,
  peer_enabled: z.boolean(),
  direction: UpstreamLinkDirectionSchema,
  relation: UpstreamLinkRelationSchema,
  note: z.string().nullable().optional(),
  created_at_unix_secs: z.number().int().nonnegative(),
});
export type UpstreamLink = z.infer<typeof UpstreamLinkSchema>;

export const WIF_RECONFIGURATION_REQUIRED = 'wif_reconfiguration_required';

export const UpstreamSchema = z.object({
  id: z.string(),
  name: z.string(),
  kind: UpstreamKindSchema,
  credential_mode: CredentialModeSchema.optional(),
  enabled: z.boolean(),

  base_url: z.string().nullable(),

  vertex: VertexResponseSchema.nullable().optional(),

  workspace_id: z.string().nullable().optional(),

  wif_config: WifConfigSchema.nullable().optional(),
  wif_principal: WifPrincipalSchema.optional(),
  links: z.array(UpstreamLinkSchema).optional(),

  /** All API-key upstream kinds; absent on rows never checked. */
  api_key_access: ApiKeyAccessSchema.nullable().optional(),
  key_hint: z.string().optional(),
  openai_org_id: z.string().nullable().optional(),
  openai_project_id: z.string().nullable().optional(),
  /** Inventory only, omitted without permission to read OAuth account status. */
  oauth_reconnect: OAuthReconnectProjectionSchema.optional(),
  /** Inventory only, omitted when unknown or without permission to read accounts. */
  account_email: z.string().nullable().optional(),
  /** Inventory only. Null means no known plan; omission also covers older servers. */
  subscription_plan: z
    .object({
      plan: z.string().optional(),
      plan_name: z.string().optional(),
      organization_metadata: z
        .object({
          organization_type: z.string().nullable(),
          rate_limit_tier: z.string().nullable(),
        })
        .optional(),
    })
    .nullable()
    .optional(),
  warmup_enabled: z.boolean(),
  warmup_dialect_plugin: z
    .object({
      wasm_registry_id: z.string(),
      wire_version: z.number().int().optional(),
      config_set: z.boolean(),
    })
    .nullable(),
  spec_revision: z.number().int().nonnegative(),
  status: z.object({
    last_apply_error: z.string().nullable(),
    last_apply_at_unix_secs: z.number().int().nonnegative().nullable(),
    last_warmup_at_unix_secs: z.number().int().nonnegative().nullable(),
  }),
});

export type Upstream = z.infer<typeof UpstreamSchema>;

/** Snapshot of an API-key upstream saved before key checks existed. */
export const API_KEY_ACCESS_NOT_CHECKED: ApiKeyAccess = {
  verified: false,
  checked_at_unix_secs: null,
  key_class: 'unknown',
  inference: 'unverified',
  workspace: { mode: 'required' },
  workspace_list: 'not_applicable',
  usage_report: 'not_applicable',
  key_type: null,
  key_hint: null,
  last_error: null,
};

/**
 * An API-key upstream's capability snapshot; a missing one reads as never
 * checked (unverified). `null` for OAuth and WIF upstreams.
 */
export function apiKeyAccessOf(upstream: Upstream): ApiKeyAccess | null {
  if (upstream.credential_mode === 'wif') return null;
  switch (upstream.kind) {
    case 'anthropic_api_key':
    case 'openai_api_key':
    case 'gemini_api_key':
    case 'xai_api_key':
    case 'muse_api_key':
    case 'vertex_api_key':
    case 'vertex_credential':
      return upstream.api_key_access ?? API_KEY_ACCESS_NOT_CHECKED;
    default:
      return null;
  }
}

export type OAuthTokenMode = NonNullable<OAuthReconnectProjection['mode']>;

// Why a long-lived 365-day request fell back to a refreshing credential:
// 'rejected' = the token endpoint refused the custom expires_in outright,
// 'clamped' = it accepted but granted a materially shorter lifetime,
// 'scope_rejected' = refused because oauth.anthropic.scopes asks for a scope
// Anthropic will not issue a year-long token for.
export type OAuthFallbackReason = 'rejected' | 'clamped' | 'scope_rejected';

export interface UpstreamOAuthStatusResponse extends OAuthReconnectProjection {
  upstream_id: string;
  kind: string;
  scopes: string[];
  account_email?: string | null;
  account_name?: string | null;
  account_id?: string | null;
  plan?: string | null;
  plan_name?: string | null;
  account_team_name?: string | null;
  project_id?: string | null;
}

export interface SubscriptionMetadataInner {
  upstream_id: string;
  organization_uuid: string | null;
  organization_role: string | null;
  workspace_role: string | null;
  observed_at_unix_millis: number;
  last_error: string | null;
  raw_roles: string | null;
  raw_bootstrap: string | null;
}

export interface OrganizationMetadataInner {
  organization_uuid: string;
  organization_name: string | null;
  organization_type: string | null;
  rate_limit_tier: string | null;
  has_extra_usage_enabled: boolean | null;
  billing_type: string | null;
  subscription_created_at_unix_secs: number | null;
  account_email: string | null;
  account_display_name: string | null;
  account_uuid: string | null;
  overage_credit_amount_minor_units: number | null;
  overage_credit_currency: string | null;
  overage_credit_granted: boolean | null;
  overage_credit_eligible: boolean | null;
  claude_code_trial_ends_at?: number | null;
  payment_auth_hosted_invoice_url?: string | null;
  observed_at_unix_millis: number;
  last_error: string | null;
  raw_profile: string | null;
  raw_overage_grant: string | null;
}

export interface SubscriptionMetadataResponse {
  upstream_id: string;
  subscription_metadata: SubscriptionMetadataInner | null;
  organization_metadata: OrganizationMetadataInner | null;
  account_email?: string | null;
  account_name?: string | null;
  account_id?: string | null;
  plan?: string | null;
  plan_name?: string | null;
  project_id?: string | null;
  account_team_name?: string | null;
  xai_credit_balances?: XaiCreditBalances;
}

export interface XaiCreditBalances {
  prepaid_usd_cents?: number;
  on_demand_used_usd_cents?: number;
  on_demand_cap_usd_cents?: number;
}

export function triggerSubscriptionMetadataRefresh(
  upstreamId: string,
): Promise<SubscriptionMetadataResponse> {
  return postJson<SubscriptionMetadataResponse, Record<string, never>>(
    `/admin/v1/upstreams/${upstreamId}/subscription-metadata/refresh`,
    {},
  );
}

export type AuditCategory = 'write' | 'read' | 'auth';

/** An entry returned when the audit query is restricted to admin actions. */
export interface AuditEntry {
  ts: number | null;
  ts_ms?: number | null;
  request_id: string;
  principal_id: string;
  route: string;
  upstream: string;
  model: string | null;
  status: number;
  input_tokens: number;
  output_tokens: number;
  duration_ms: number;
  agent_label: string | null;
  actor: string | null;
  actor_authority?: string | null;
  actor_subject?: string | null;
  actor_kind?: string | null;
  actor_email?: string | null;
  admin_action: string;
  category: AuditCategory;
  payload?: Record<string, unknown>;
}

export interface AuditQueryResponse {
  entries: AuditEntry[];
  next_cursor: string | null;
}

/**
 * Quota windows the web UI knows how to present. `unified` is rendered as
 * Codex credits when the snapshot carries credit state.
 */
export type SubscriptionQuotaWindow =
  | '5h'
  | '7d'
  | 'gemini_5h'
  | 'gemini_7d'
  | 'third_party_5h'
  | 'third_party_7d'
  | 'xai_weekly'
  | 'xai_monthly'
  | 'muse_5h'
  | 'muse_7d'
  | '7d_sonnet'
  | '7d_opus'
  | '7d_fable'
  | 'overage'
  | 'unified';

export const XAI_QUOTA_WINDOWS = [
  'xai_weekly',
  'xai_monthly',
] as const satisfies readonly SubscriptionQuotaWindow[];

export const MUSE_QUOTA_WINDOWS = [
  'muse_5h',
  'muse_7d',
] as const satisfies readonly SubscriptionQuotaWindow[];

export function isXaiQuotaWindow(
  window: string,
): window is (typeof XAI_QUOTA_WINDOWS)[number] {
  return XAI_QUOTA_WINDOWS.some((candidate) => candidate === window);
}

export interface WindowLabelOptions {
  /** Use the complete model-family name for titles and accessible names. */
  long?: boolean;
}

/** Canonical names for every quota window on the wire. */
export const WINDOW_LABELS: Record<SubscriptionQuotaWindow, string> = {
  '5h': '5h',
  '7d': '7d',
  gemini_5h: 'Gemini models · 5-hour limit',
  gemini_7d: 'Gemini models · weekly limit',
  third_party_5h: 'Claude and GPT-OSS models · 5-hour limit',
  third_party_7d: 'Claude and GPT-OSS models · weekly limit',
  xai_weekly: 'Weekly limit',
  xai_monthly: 'Monthly limit',
  muse_5h: 'Muse Code · 5-hour limit',
  muse_7d: 'Muse Code · weekly limit',
  '7d_sonnet': '7d (Sonnet)',
  '7d_opus': '7d (Opus)',
  '7d_fable': '7d (Fable)',
  unified: 'Credits',
  overage: 'Extra usage',
};

const WINDOW_SHORT_LABELS: Partial<Record<SubscriptionQuotaWindow, string>> = {
  gemini_5h: 'Gemini 5h',
  gemini_7d: 'Gemini 7d',
  third_party_5h: 'Claude·OSS 5h',
  third_party_7d: 'Claude·OSS 7d',
  xai_weekly: '7d',
  xai_monthly: '1mo',
  muse_5h: '5h',
  muse_7d: '7d',
};

/**
 * Returns the compact label used in quota UI, or its complete name for titles
 * and accessible names.
 */
export function windowLabel(
  window: string,
  { long = false }: WindowLabelOptions = {},
): string {
  if (window in WINDOW_LABELS) {
    return long
      ? WINDOW_LABELS[window as keyof typeof WINDOW_LABELS]
      : (WINDOW_SHORT_LABELS[window as SubscriptionQuotaWindow] ??
          WINDOW_LABELS[window as keyof typeof WINDOW_LABELS]);
  }
  return window;
}

export type SubscriptionQuotaDataState =
  'fresh' | 'stale' | 'absent' | 'unobserved';

export interface QuotaCredits {
  has_credits: boolean | null;
  unlimited: boolean | null;
  limit_reached: boolean | null;
  balance: string | null;
  approx_local_messages: number[] | null;
  approx_cloud_messages: number[] | null;
  observations?: Partial<
    Record<
      'has_credits' | 'unlimited' | 'limit_reached' | 'balance',
      {
        observed_at_unix_millis: number;
        source: 'header' | 'api';
        request_order?: { publisher: string; sequence: number };
      }
    >
  >;
}

export interface QuotaSnapshot {
  window: SubscriptionQuotaWindow;
  state: SubscriptionQuotaDataState;
  source: string | null;
  utilization: number | null;
  status: string | null;
  resets_at_unix_secs: number | null;
  surpassed_threshold: boolean | null;
  representative_claim: string | null;
  disabled_reason: string | null;
  extra_usage_enabled: boolean | null;
  credits?: QuotaCredits | null;
  fallback_available?: boolean | null;
  extra_usage_monthly_limit: number | null;
  extra_usage_used_credits: number | null;
  observed_at_unix_millis: number | null;
  age_secs: number | null;
}

/** Provider quota with a remaining reading but no reported window duration. */
export interface PeriodUnknownQuotaMeter {
  group: 'gemini' | 'third_party';
  model_id?: string | null;
  bucket_id?: string | null;
  known_period?: string | null;
  remaining_fraction: number;
  utilization: number;
  reset_time_unix_secs: number | null;
  remaining_amount?: string | null;
  origin: 'retrieve_user_quota' | 'retrieve_user_quota_summary';
  source: 'api';
  state: 'fresh' | 'stale';
  observed_at_unix_millis: number;
  age_secs: number;
}

export interface UpstreamLatestSnapshots {
  upstream_id: string;
  upstream_name: string;
  windows: QuotaSnapshot[];
  period_unknown_meters?: PeriodUnknownQuotaMeter[];
}

export interface LatestResponse {
  now_unix_secs: number;
  max_staleness_secs: number;
  upstreams: UpstreamLatestSnapshots[];
}

export interface SeriesBucketResponse {
  bucket_start_unix_secs: number;
  utilization_last: number | null;
}

export interface SeriesMarkerResponse {
  kind: string;
  at_unix_secs?: number;
  from_unix_secs?: number;
  to_unix_secs?: number;
  /** First reading after an xAI account gap, as a 0–1 fraction. */
  resume_utilization?: number;
}

export interface SeriesResponseItem {
  upstream_id: string;
  upstream_name: string;
  window: string;
  buckets: SeriesBucketResponse[];
  markers: SeriesMarkerResponse[];
}

export interface SeriesResponse {
  since_unix_secs: number;
  until_unix_secs: number;
  bucket_secs: number;
  source: string;
  series: SeriesResponseItem[];
}

export interface PoolHistoryPoint {
  snapshot_at_unix_secs: number;
  utilization: number | null;
  utilization_percent: number | null;
  contributing_upstreams: number;
  eligible_upstreams: number;
  stale_upstreams: number;
  max_observed_at_unix_millis: number | null;
  /** Live provider readout only; historical snapshots do not retain these fields. */
  oldest_observed_at_unix_millis?: number | null;
  max_staleness_secs?: number;
  missing_observation_upstreams?: number;
}

export interface PoolHistorySeriesPoint {
  snapshot_at_unix_secs: number;
  utilization_percent: number | null;
}

export interface PoolHistoryCurrent extends PoolHistoryPoint {
  pool_pace_fraction: number | null;
  next_reset_unix_secs: number | null;
  confidence?: string | null;
  missing_metadata_upstreams?: number;
  header_contributing_upstreams?: number;
  api_contributing_upstreams?: number;
}

export interface PoolHistoryWindowResponse {
  window: string;
  latest: PoolHistoryPoint | null;
  /** Live readout, separate from recorded series in the Overview projection. */
  current?: PoolHistoryCurrent | null;
  series: PoolHistorySeriesPoint[];
}

export interface CreditHistoryPoint {
  at_unix_millis: number;
  balance: string | null;
  observed_at_unix_millis: number | null;
  contributing_upstreams: number;
  eligible_upstreams: number;
}

export interface CreditUpstreamHistory {
  upstream_id: string;
  latest: {
    balance: string | null;
    observed_at_unix_millis: number | null;
    state: 'fresh' | 'stale' | 'unknown' | 'unlimited';
  };
  series: CreditHistoryPoint[];
}

export interface CreditPoolHistory {
  latest: CreditHistoryPoint;
  series: CreditHistoryPoint[];
}

export interface CreditHistoryResponse {
  now_unix_secs: number;
  since_unix_secs: number;
  until_unix_secs: number;
  max_staleness_secs: number;
  upstreams: CreditUpstreamHistory[];
  pool: CreditPoolHistory;
}

export interface PoolHistoryResponse {
  now_unix_secs: number;
  range_secs?: number;
  weighting?: 'plan' | 'equal';
  windows: PoolHistoryWindowResponse[];
  credits?: CreditPoolHistory;
}
export type OAuthProvider = ApiKeyProvider;
export type OAuthFlow = 'paste_code' | 'device_code' | 'browser';
export type OAuthStartFlow = 'device_code' | 'browser';

export interface OAuthStartResponse {
  authorize_url: string | null;
  state_token: string;
  provider: OAuthProvider;
  flow: OAuthFlow;
  verification_url?: string;
  user_code?: string;
  poll_interval_secs?: number;
  expires_at_unix_secs?: number;
}

export interface DraftCompleteResponse {
  state_token: string;
  suggested_name: string;
  subscription_metadata: SubscriptionMetadataInner | null;
  organization_metadata: OrganizationMetadataInner | null;
  /** Null when the provider reports no token lifetime (Muse). */
  mode: OAuthTokenMode | null;
  long_lived_fallback: boolean;
  fallback_reason: OAuthFallbackReason | null;
  granted_expires_in_secs: number | null;
  provider?: OAuthProvider;
  account_email?: string | null;
  account_name?: string | null;
  account_id?: string | null;
  plan?: string | null;
  plan_name?: string | null;
  account_team_name?: string | null;
  project_id?: string | null;
}

export type OAuthCompletePendingResponse = {
  status: 'pending';
  poll_interval_secs: number;
};

export function startOauthDraft(
  provider: OAuthProvider = 'anthropic',
  flow?: OAuthStartFlow,
): Promise<OAuthStartResponse> {
  return postJson('/admin/v1/oauth/draft/start', {
    provider,
    ...(flow ? { flow } : {}),
  });
}

export function completeOauthDraft(body: {
  state_token: string;
  code?: string;
}): Promise<DraftCompleteResponse | OAuthCompletePendingResponse> {
  return postJson('/admin/v1/oauth/draft/complete', body);
}

export type UpstreamDestinationRequest =
  | { base_url: string; clear_base_url?: never }
  | { clear_base_url: true; base_url?: never };

export async function updateUpstreamDestination(
  id: string,
  revision: number,
  body: UpstreamDestinationRequest,
): Promise<Upstream> {
  const response = await putJson<unknown, UpstreamDestinationRequest>(
    `/admin/v1/upstreams/${id}/destination`,
    body,
    { ifMatch: revision },
  );
  return UpstreamSchema.parse(response);
}

export async function createUpstreamFromOauthDraft(body: {
  state_token: string;
  name: string;
  base_url?: string | null;
}): Promise<Upstream> {
  const response = await postJson<unknown, typeof body>(
    '/admin/v1/upstreams/from-oauth-draft',
    body,
  );
  return UpstreamSchema.parse(response);
}

// ─── Federation ─────────────────────────────────────────────────────────────

export type FederationMappingMode = 'explicit_principal' | 'jit_human';
export type FederationSigningKeyStatus = 'active' | 'verify_only' | 'retired';

export interface FederationIssuer {
  id: string;
  name: string;
  issuer_url: string;
  jwks_uri?: string | null;
  inline_jwks?: string | null;
  proxy_header?: string | null;
  fallback_subject_claim?: string | null;
  audiences: string[];
  enabled: boolean;
  seeded_by_config: boolean;
  revision: number;
  created_at_unix_secs: number;
  updated_at_unix_secs: number;
}

export interface CreateFederationIssuerInput {
  id?: string;
  name: string;
  issuer_url: string;
  jwks_uri?: string | null;
  inline_jwks?: string | null;
  proxy_header?: string | null;
  fallback_subject_claim?: string | null;
  audiences: string[];
  enabled: boolean;
}

export interface UpdateFederationIssuerInput {
  name?: string;
  issuer_url?: string;
  jwks_uri?: string | null;
  inline_jwks?: string | null;
  proxy_header?: string | null;
  fallback_subject_claim?: string | null;
  audiences?: string[];
  enabled?: boolean;
}

/** Which issuers the Connect page starts with and leaves out. */
export interface FederationConnectBody {
  default_issuer_id: string | null;
  hidden_issuer_ids: string[];
}

export interface FederationConnect extends FederationConnectBody {
  revision: number;
}

export interface FederationMatchClaims {
  sub_exact?: string | null;
  sub_prefix?: string | null;
  email?: string | null;
  email_domain?: string | null;
  groups_any?: string[];
  audiences_any?: string[];
  exact_claims?: Record<string, string>;
  allow_unverified_email?: boolean;
  allow_fallback_subject?: boolean;
}

export interface FederationJitLimit {
  kind:
    | 'requests'
    | 'input_tokens'
    | 'output_tokens'
    | 'total_tokens'
    | 'cost_usd'
    | 'concurrent';
  window_secs: number;
  cap_micros: number;
}

export type FederationJitNameSource = 'email' | 'email_local' | 'sub';

export interface FederationJitTemplate {
  name_prefix?: string | null;
  name_source?: FederationJitNameSource;
  allowed_models: string[];
  allowed_upstreams: string[];
  default_limits: FederationJitLimit[];
}

export interface FederationRule {
  id: string;
  issuer_id: string;
  name: string;
  match_claims: FederationMatchClaims;
  mapping_mode: FederationMappingMode;
  target_principal_id?: string | null;
  jit_template?: FederationJitTemplate | null;
  token_ttl_secs: number;
  enabled: boolean;
  seeded_by_config: boolean;
  revision: number;
  created_at_unix_secs: number;
  updated_at_unix_secs: number;
}

export interface CreateFederationRuleInput {
  id?: string;
  issuer_id: string;
  name: string;
  match_claims: FederationMatchClaims;
  mapping_mode: FederationMappingMode;
  target_principal_id?: string | null;
  jit_template?: FederationJitTemplate | null;
  token_ttl_secs: number;
  enabled: boolean;
}

export interface UpdateFederationJitTemplateInput {
  name_prefix?: string | null;
  name_source?: FederationJitNameSource;
  allowed_models?: string[];
  allowed_upstreams?: string[];
  default_limits?: FederationJitLimit[];
}

export interface UpdateFederationRuleInput {
  name?: string;
  match_claims?: FederationMatchClaims;
  mapping_mode?: FederationMappingMode;
  target_principal_id?: string | null;
  jit_template?: UpdateFederationJitTemplateInput | null;
  token_ttl_secs?: number;
  enabled?: boolean;
}

export interface FederationExternalIdentity {
  id: string;
  authority: string;
  subject: string;
  principal_id: string;
  issuer_id?: string | null;
  rule_id?: string | null;
  email_snapshot?: string | null;
  created_at_unix_secs: number;
  last_seen_unix_secs: number;
}

export interface FederationSigningKey {
  kid: string;
  algorithm: string;
  public_key_b64: string;
  status: FederationSigningKeyStatus;
  created_at_unix_secs: number;
  rotated_at_unix_secs?: number | null;
  retired_at_unix_secs?: number | null;
}

export function listFederationIssuers(options?: {
  signal?: AbortSignal;
}): Promise<{ issuers: FederationIssuer[] }> {
  return getJson('/admin/v1/federation/issuers', options);
}

export function createFederationIssuer(
  body: CreateFederationIssuerInput,
): Promise<FederationIssuer> {
  return postJson('/admin/v1/federation/issuers', body);
}

export function updateFederationIssuer(
  id: string,
  revision: number,
  body: UpdateFederationIssuerInput,
): Promise<FederationIssuer> {
  return patchJson(
    `/admin/v1/federation/issuers/${encodeURIComponent(id)}`,
    body,
    {
      ifMatch: revision,
    },
  );
}

export function deleteFederationIssuer(
  id: string,
  revision: number,
): Promise<unknown> {
  return deleteJson(`/admin/v1/federation/issuers/${encodeURIComponent(id)}`, {
    ifMatch: revision,
  });
}

export function getFederationConnect(options?: {
  signal?: AbortSignal;
}): Promise<FederationConnect> {
  return getJson('/admin/v1/federation/connect', options);
}

export function updateFederationConnect(
  revision: number,
  body: FederationConnectBody,
): Promise<FederationConnect> {
  return putJson('/admin/v1/federation/connect', body, { ifMatch: revision });
}

export type ConnectIssuer = Pick<
  FederationIssuer,
  'id' | 'name' | 'issuer_url' | 'proxy_header' | 'audiences'
>;
export type ConnectRule = Pick<
  FederationRule,
  'id' | 'issuer_id' | 'name' | 'mapping_mode' | 'token_ttl_secs'
>;

/**
 * What the Connect page needs, for every role. Holds only the providers and
 * rules it may offer: none while federation is switched off in the config.
 */
export interface ConnectOffer {
  public_proxy_url?: string | null;
  proxy_keys_disabled: boolean;
  has_principals: boolean;
  /** The switch in the config file. */
  federation_enabled: boolean;
  default_issuer_id: string | null;
  issuers: ConnectIssuer[];
  rules: ConnectRule[];
}

export function listFederationRules(
  issuerId?: string,
  options?: { signal?: AbortSignal },
): Promise<{ rules: FederationRule[] }> {
  const params = new URLSearchParams();
  if (issuerId) params.set('issuer_id', issuerId);
  const qs = params.toString();
  const path = qs
    ? `/admin/v1/federation/rules?${qs}`
    : '/admin/v1/federation/rules';
  return getJson(path, options);
}

export function createFederationRule(
  body: CreateFederationRuleInput,
): Promise<FederationRule> {
  return postJson('/admin/v1/federation/rules', body);
}

export function updateFederationRule(
  id: string,
  revision: number,
  body: UpdateFederationRuleInput,
): Promise<FederationRule> {
  return patchJson(
    `/admin/v1/federation/rules/${encodeURIComponent(id)}`,
    body,
    {
      ifMatch: revision,
    },
  );
}

export function deleteFederationRule(
  id: string,
  revision: number,
): Promise<unknown> {
  return deleteJson(`/admin/v1/federation/rules/${encodeURIComponent(id)}`, {
    ifMatch: revision,
  });
}

export function listFederationIdentities(
  params?: { principalId?: string; limit?: number; offset?: number },
  options?: { signal?: AbortSignal },
): Promise<{ identities: FederationExternalIdentity[] }> {
  const search = new URLSearchParams();
  if (params?.principalId) search.set('principal_id', params.principalId);
  if (params?.limit !== undefined) search.set('limit', String(params.limit));
  if (params?.offset !== undefined) search.set('offset', String(params.offset));
  const qs = search.toString();
  const path = qs
    ? `/admin/v1/federation/identities?${qs}`
    : '/admin/v1/federation/identities';
  return getJson(path, options);
}

export function deleteFederationIdentity(id: string): Promise<unknown> {
  return deleteJson(
    `/admin/v1/federation/identities/${encodeURIComponent(id)}`,
  );
}

export function listFederationSigningKeys(options?: {
  signal?: AbortSignal;
}): Promise<{ signing_keys: FederationSigningKey[] }> {
  return getJson('/admin/v1/federation/signing-keys', options);
}

export function rotateFederationSigningKey(): Promise<{
  signing_key: FederationSigningKey;
}> {
  return postJson('/admin/v1/federation/signing-keys/rotate', {});
}

export function retireFederationSigningKey(kid: string): Promise<{
  signing_key: FederationSigningKey;
}> {
  return postJson(
    `/admin/v1/federation/signing-keys/${encodeURIComponent(kid)}/retire`,
    {},
  );
}
