import type {
  ConfigEditorResponse,
  ConfigOverrideInfo,
  ConfigValidationIssue,
} from './api';

export type ConfigPathSegment = string | number;
export type ConfigPath = readonly ConfigPathSegment[];
export type ConfigSchema = Record<string, unknown>;

export const OPAQUE_STORAGE_URL_SENTINEL =
  '__CC_LB_STORAGE_URL_UNCHANGED__' as const;
export const ANTIGRAVITY_CLIENT_SECRET_PATH = 'oauth.antigravity.client_secret';

export type ConfigEditorLeafKind =
  'string' | 'integer' | 'number' | 'boolean' | 'enum' | 'array' | 'unknown';

export interface ConfigEditorCategoryMetadata {
  id: string;
  label: string;
  description: string;
  roots: readonly string[];
}

export const CONFIG_EDITOR_CATEGORIES = [
  {
    id: 'network',
    label: 'Network & requests',
    description: 'Listeners, request bodies, and request deadlines.',
    roots: ['listener', 'body', 'timeouts', 'openai_public_api'],
  },
  {
    id: 'data',
    label: 'Storage & data',
    description: 'Primary storage, encryption, event transport, and retention.',
    roots: ['storage', 'aead', 'event_bus', 'request_event_retention_days'],
  },
  {
    id: 'scheduling',
    label: 'Scheduling',
    description:
      'Worker pools, recurring jobs, scheduler concurrency, and warm-up models.',
    roots: ['scheduler', 'warmup'],
  },
  {
    id: 'routing',
    label: 'Routing & resilience',
    description:
      'Affinity, circuit breaking, bulkheads, caching, and reservations.',
    roots: [
      'upstream_affinity',
      'circuit_breaker',
      'bulkhead',
      'prompt_cache_shadow',
      'limit_reservation_ttl',
    ],
  },
  {
    id: 'identity',
    label: 'Identity & access',
    description:
      'Admin authentication, proxy keys, inbound federation (OIDC), upstream workload identity (WIF), and OAuth.',
    roots: [
      'admin',
      'proxy_keys',
      'federation',
      'upstream_wif',
      'oauth',
      'openai_oauth_compat',
    ],
  },
  {
    id: 'quota',
    label: 'Pricing & quotas',
    description: 'Price catalog and subscription quota collection.',
    roots: ['price_catalog', 'subscription_quota'],
  },
  {
    id: 'runtime',
    label: 'Runtime & observability',
    description: 'Process runtime and observability behavior.',
    roots: ['runtime', 'observability'],
  },
] as const satisfies readonly ConfigEditorCategoryMetadata[];
/**
 * Glob-style path matcher. `*` matches exactly one path segment (including
 * array indexes and map keys), `**` as a whole segment matches zero or more
 * segments, and `*` inside a segment matches any characters (`*_secs`).
 */
export type ConfigPathMatcher = string;

export interface ConfigEditorDanger {
  path: ConfigPathMatcher;
  impact: string;
}

export interface ConfigEditorSectionMetadata {
  id: string;
  categoryId: string;
  label: string;
  description: string;
  paths: readonly ConfigPathMatcher[];
  advancedPaths: readonly ConfigPathMatcher[];
  danger: readonly ConfigEditorDanger[];
}

export const CONFIG_EDITOR_UNASSIGNED_SECTION_ID = 'other' as const;
export const CONFIG_EDITOR_UNASSIGNED_LABEL = 'Other settings' as const;

export const CONFIG_EDITOR_SECTIONS = [
  {
    id: 'listener-endpoints',
    categoryId: 'network',
    label: 'Listener endpoints',
    description: 'Bind addresses for the proxy, admin, and metrics listeners.',
    paths: ['listener.*'],
    advancedPaths: [],
    danger: [
      {
        path: 'listener.admin_addr',
        impact:
          'Changing the admin bind address can cut off access to this console.',
      },
      {
        path: 'listener.proxy_addr',
        impact:
          'Changing the proxy bind address moves every client-facing endpoint.',
      },
    ],
  },
  {
    id: 'tls',
    categoryId: 'network',
    label: 'TLS',
    description: 'Certificate, key, and SIGHUP reload behavior.',
    paths: ['listener.tls.**'],
    advancedPaths: [],
    danger: [
      {
        path: 'listener.tls.*_path',
        impact:
          'A wrong certificate or key path prevents the proxy listener from starting.',
      },
    ],
  },
  {
    id: 'request-body-limits',
    categoryId: 'network',
    label: 'Request body limits',
    description: 'Caps on inbound request payload sizes.',
    paths: ['body.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'timeouts',
    categoryId: 'network',
    label: 'Timeouts',
    description: 'Upstream request and shutdown drain deadlines.',
    paths: ['timeouts.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'primary-storage',
    categoryId: 'data',
    label: 'Primary storage',
    description: 'Storage backend, connection URL, and database file.',
    paths: ['storage.*'],
    advancedPaths: [],
    danger: [
      {
        path: 'storage.kind',
        impact:
          'Switching the storage backend does not migrate data; existing state stays in the old backend.',
      },
      {
        path: 'storage.url',
        impact:
          'A wrong storage URL prevents the proxy from reaching its state store.',
      },
      {
        path: 'storage.path',
        impact:
          'A wrong database path prevents the proxy from finding its state store.',
      },
    ],
  },
  {
    id: 'database-pool',
    categoryId: 'data',
    label: 'Database pool',
    description: 'PostgreSQL connection pool sizing and lifecycle.',
    paths: ['storage.pool.max_connections', 'storage.pool.min_connections'],
    advancedPaths: ['storage.pool.**'],
    danger: [
      {
        path: 'storage.pool.listener_url',
        impact:
          'A wrong listener URL breaks LISTEN/NOTIFY sync or prevents migrations and startup validation.',
      },
    ],
  },
  {
    id: 'encryption',
    categoryId: 'data',
    label: 'Encryption',
    description: 'Key used to encrypt stored secrets.',
    paths: ['aead.*'],
    advancedPaths: [],
    danger: [
      {
        path: 'aead.key_env',
        impact:
          'A wrong key variable makes previously stored secrets undecryptable.',
      },
    ],
  },
  {
    id: 'event-transport',
    categoryId: 'data',
    label: 'Event transport',
    description: 'How storage change events reach running instances.',
    paths: [
      'event_bus.broadcast_capacity',
      'event_bus.pg_notify_channel',
      'event_bus.storage_tail_poll_interval_ms',
    ],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'retention',
    categoryId: 'data',
    label: 'Retention',
    description:
      'How long request events are kept, and which request event fields are stored.',
    paths: ['request_event_retention_days'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'recurring-jobs',
    categoryId: 'scheduling',
    label: 'Recurring jobs',
    description: 'Per-job enablement and cadence.',
    paths: ['scheduler.recurring_jobs.**'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'warmup-models',
    categoryId: 'scheduling',
    label: 'Warm-up models',
    description: 'Models used for OpenAI and Gemini OAuth warm-up requests.',
    paths: [
      'warmup.openai_model',
      'warmup.gemini_model',
      'warmup.gemini_antigravity_model',
      'warmup.gemini_third_party_model',
    ],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'concurrency',
    categoryId: 'scheduling',
    label: 'Concurrency and timeouts',
    description: 'Scheduler parallelism limits and keepalive dispatch timeout.',
    paths: [
      'scheduler.*_concurrency',
      'scheduler.keepalive_dispatch_timeout_secs',
    ],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'dead-letter-retention',
    categoryId: 'scheduling',
    label: 'Dead-letter retention',
    description: 'How long dead-lettered work is kept.',
    paths: ['scheduler.dlq_retention_days'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'separate-scheduler-pool',
    categoryId: 'scheduling',
    label: 'Separate scheduler pool',
    description: 'Dedicated PostgreSQL pool for scheduled work.',
    paths: [
      'scheduler.separate_pool.max_connections',
      'scheduler.separate_pool.min_connections',
    ],
    advancedPaths: ['scheduler.separate_pool.**'],
    danger: [],
  },
  {
    id: 'affinity',
    categoryId: 'routing',
    label: 'Affinity',
    description: 'How long upstream affinity is remembered.',
    paths: ['upstream_affinity.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'circuit-breaker',
    categoryId: 'routing',
    label: 'Circuit breaker',
    description: 'Failure thresholds that stop traffic to an upstream.',
    paths: ['circuit_breaker.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'bulkhead',
    categoryId: 'routing',
    label: 'Bulkhead',
    description: 'Per-upstream concurrency isolation.',
    paths: ['bulkhead.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'prompt-cache-shadow',
    categoryId: 'routing',
    label: 'Prompt cache shadow',
    description: 'Shared observation store used for cache-aware routing.',
    paths: ['prompt_cache_shadow.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'limit-reservations',
    categoryId: 'routing',
    label: 'Limit reservations',
    description: 'Sweeper that refunds stale limit reservations.',
    paths: ['limit_reservation_ttl.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'admin-auth-providers',
    categoryId: 'identity',
    label: 'Admin auth providers',
    description: 'How administrators authenticate to this console.',
    paths: ['admin.**'],
    advancedPaths: [],
    danger: [
      {
        path: 'admin.**',
        impact:
          'A broken provider list can lock every administrator out of this console.',
      },
    ],
  },
  {
    id: 'anthropic-oauth',
    categoryId: 'identity',
    label: 'Anthropic OAuth',
    description: 'OAuth client used for Anthropic sign-in.',
    paths: ['oauth.**'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'price-catalog',
    categoryId: 'quota',
    label: 'Price catalog',
    description: 'Model price catalog source and cache location.',
    paths: ['price_catalog.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'subscription-quota-freshness',
    categoryId: 'quota',
    label: 'Subscription quota freshness',
    description: 'How fresh subscription quota data must be for routing.',
    paths: ['subscription_quota.routing_max_staleness_secs'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'writer-pipeline',
    categoryId: 'quota',
    label: 'Writer pipeline',
    description: 'Batching for the subscription quota writer.',
    paths: ['subscription_quota.writer_*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'observability',
    categoryId: 'runtime',
    label: 'Observability',
    description: 'Tracing level, telemetry endpoint, and log redaction.',
    paths: ['observability.*'],
    advancedPaths: [],
    danger: [
      {
        path: 'observability.log_redaction',
        impact:
          'Disabling log redaction can write credentials and tokens to logs.',
      },
      {
        path: 'observability.user_prompt_redaction',
        impact:
          'Disabling prompt redaction stores user prompt text in plain form.',
      },
    ],
  },
  {
    id: 'runtime-paths',
    categoryId: 'runtime',
    label: 'Runtime paths',
    description: 'Filesystem locations the runtime uses.',
    paths: ['runtime.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'wasmtime-behavior',
    categoryId: 'runtime',
    label: 'Wasmtime behavior',
    description:
      'Plugin allocation strategy, execution timeout, and origin policy.',
    paths: [
      'runtime.wasmtime.allocation_strategy',
      'runtime.wasmtime.execution_timeout_ms',
      'runtime.wasmtime.shape_origin_policy',
      'runtime.wasmtime.cookie_redaction',
    ],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'wasmtime-memory',
    categoryId: 'runtime',
    label: 'Wasmtime memory',
    description: 'Memory limits and pooling for plugin instances.',
    paths: ['runtime.wasmtime.memory_*', 'runtime.wasmtime.pool_total_*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'wire-bounds',
    categoryId: 'runtime',
    label: 'Wire bounds',
    description: 'Upper bounds on plugin wire I/O.',
    paths: ['runtime.wasmtime.wire_bounds.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'openai-public-api',
    categoryId: 'network',
    label: 'OpenAI public API',
    description:
      'Public OpenAI origin used by realtime operations on subscription upstreams.',
    paths: ['openai_public_api.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'openai-oauth-compat',
    categoryId: 'identity',
    label: 'OpenAI API compatibility',
    description:
      'How public OpenAI API options are handled on ChatGPT subscription upstreams.',
    paths: ['openai_oauth_compat.*'],
    advancedPaths: [],
    danger: [],
  },
  {
    id: 'proxy-federation',
    categoryId: 'identity',
    label: 'Proxy federation (OIDC)',
    description:
      'Bootstrap configuration for RFC 7523 federated proxy authentication and local test JWKS overrides.',
    paths: ['federation.**'],
    advancedPaths: [],
    danger: [
      {
        path: 'federation.allow_loopback_jwks_http',
        impact:
          'Allowing loopback HTTP OIDC/JWKS URLs is intended for local testing only.',
      },
    ],
  },
  {
    id: 'upstream-wif',
    categoryId: 'identity',
    label: 'Upstream workload identity (WIF)',
    description:
      'Deployment-owned security boundaries for two-stage upstream workload identity federation.',
    paths: ['upstream_wif.**'],
    advancedPaths: [],
    danger: [
      {
        path: 'upstream_wif.allow_cloud_metadata',
        impact:
          'Allows reading cloud instance metadata endpoints for workload tokens.',
      },
      {
        path: 'upstream_wif.allowed_upstream_hosts',
        impact:
          'Permits overriding default upstream provider HTTPS token/API hosts.',
      },
    ],
  },
  {
    id: 'proxy-keys',
    categoryId: 'identity',
    label: 'Proxy keys',
    description:
      'Control whether static proxy keys can authenticate or be issued.',
    paths: ['proxy_keys.*'],
    advancedPaths: [],
    danger: [
      {
        path: 'proxy_keys.disabled',
        impact:
          'Enabling this blocks all static proxy key authentication and prevents issuing new proxy keys until disabled again. Existing keys are preserved and not revoked.',
      },
    ],
  },
] as const satisfies readonly ConfigEditorSectionMetadata[];

const CONFIG_EDITOR_SECTION_LIST: readonly ConfigEditorSectionMetadata[] =
  CONFIG_EDITOR_SECTIONS;

function matchSegmentGlob(pattern: string, segment: string): boolean {
  if (pattern === '*') return true;
  if (!pattern.includes('*')) return pattern === segment;
  const source = pattern
    .split('*')
    .map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
    .join('[^.]*');
  return new RegExp(`^${source}$`).test(segment);
}

function matchPathSegments(
  pattern: readonly string[],
  segments: readonly ConfigPathSegment[],
): boolean {
  if (pattern.length === 0) return segments.length === 0;
  const [head, ...rest] = pattern;
  if (head === '**') {
    for (let skip = 0; skip <= segments.length; skip += 1) {
      if (matchPathSegments(rest, segments.slice(skip))) return true;
    }
    return false;
  }
  const [segment, ...remaining] = segments;
  if (segment === undefined) return false;
  if (!matchSegmentGlob(head ?? '', String(segment))) return false;
  return matchPathSegments(rest, remaining);
}

export function matchConfigPath(
  pattern: ConfigPathMatcher,
  path: string | ConfigPath,
): boolean {
  return matchPathSegments(pattern.split('.'), parseConfigPath(path));
}

export type ConfigLeafPresentation =
  | 'boolean'
  | 'enum'
  | 'duration'
  | 'bytes'
  | 'count'
  | 'address'
  | 'url'
  | 'path'
  | 'env'
  | 'string'
  | 'array'
  | 'unknown';

export type ConfigLeafUnit = 'ms' | 'secs' | 'days' | 'bytes';

export interface ConfigLeafClassification {
  categoryId: string;
  sectionId: string | null;
  advanced: boolean;
  dangerous: boolean;
  dangerImpact: string | null;
  presentation: ConfigLeafPresentation;
  unit: ConfigLeafUnit | null;
}

const PRESENTATION_RULES: readonly {
  pattern: ConfigPathMatcher;
  kinds: readonly ConfigEditorLeafKind[];
  presentation: ConfigLeafPresentation;
  unit: ConfigLeafUnit | null;
}[] = [
  {
    pattern: '**.*_addr',
    kinds: ['string'],
    presentation: 'address',
    unit: null,
  },
  {
    pattern: '**.*_env',
    kinds: ['string'],
    presentation: 'env',
    unit: null,
  },
  {
    pattern: '**.*_url',
    kinds: ['string'],
    presentation: 'url',
    unit: null,
  },
  { pattern: '**.url', kinds: ['string'], presentation: 'url', unit: null },
  {
    pattern: '**.*_uri',
    kinds: ['string'],
    presentation: 'url',
    unit: null,
  },
  {
    pattern: '**.*_endpoint',
    kinds: ['string'],
    presentation: 'url',
    unit: null,
  },
  {
    pattern: '**.*_origin',
    kinds: ['string'],
    presentation: 'url',
    unit: null,
  },
  {
    pattern: '**.*_path',
    kinds: ['string'],
    presentation: 'path',
    unit: null,
  },
  { pattern: '**.path', kinds: ['string'], presentation: 'path', unit: null },
  {
    pattern: '**.*_dir',
    kinds: ['string'],
    presentation: 'path',
    unit: null,
  },
  {
    pattern: '**.*_bytes',
    kinds: ['integer', 'number'],
    presentation: 'bytes',
    unit: 'bytes',
  },
  {
    pattern: '**.*_secs',
    kinds: ['integer', 'number'],
    presentation: 'duration',
    unit: 'secs',
  },
  {
    pattern: '**.*_ms',
    kinds: ['integer', 'number'],
    presentation: 'duration',
    unit: 'ms',
  },
  {
    pattern: '**.*_days',
    kinds: ['integer', 'number'],
    presentation: 'duration',
    unit: 'days',
  },
];

const KIND_PRESENTATION: Record<ConfigEditorLeafKind, ConfigLeafPresentation> =
  {
    boolean: 'boolean',
    enum: 'enum',
    integer: 'count',
    number: 'count',
    string: 'string',
    array: 'array',
    unknown: 'unknown',
  };

export function classifyConfigLeaf(
  path: string | ConfigPath,
  kind?: ConfigEditorLeafKind,
): ConfigLeafClassification {
  const segments = parseConfigPath(path);
  let sectionId: string | null = null;
  let advanced = false;
  for (const section of CONFIG_EDITOR_SECTION_LIST) {
    if (
      section.paths.some((pattern) =>
        matchPathSegments(pattern.split('.'), segments),
      )
    ) {
      sectionId = section.id;
      break;
    }
    if (
      section.advancedPaths.some((pattern) =>
        matchPathSegments(pattern.split('.'), segments),
      )
    ) {
      sectionId = section.id;
      advanced = true;
      break;
    }
  }
  const section = sectionId
    ? CONFIG_EDITOR_SECTION_LIST.find((entry) => entry.id === sectionId)
    : undefined;
  const root = segments[0];
  const categoryId =
    section?.categoryId ??
    (typeof root === 'string'
      ? (CONFIG_EDITOR_CATEGORIES.find((category) =>
          (category.roots as readonly string[]).includes(root),
        )?.id ??
        CONFIG_EDITOR_CATEGORIES.at(-1)?.id ??
        'runtime')
      : (CONFIG_EDITOR_CATEGORIES.at(-1)?.id ?? 'runtime'));
  let dangerImpact: string | null = null;
  for (const entry of CONFIG_EDITOR_SECTION_LIST) {
    for (const danger of entry.danger) {
      if (matchPathSegments(danger.path.split('.'), segments)) {
        dangerImpact = danger.impact;
        break;
      }
    }
    if (dangerImpact !== null) break;
  }
  let presentation: ConfigLeafPresentation | null = null;
  let unit: ConfigLeafUnit | null = null;
  for (const rule of PRESENTATION_RULES) {
    if (kind !== undefined && !rule.kinds.includes(kind)) continue;
    if (matchPathSegments(rule.pattern.split('.'), segments)) {
      presentation = rule.presentation;
      unit = rule.unit;
      break;
    }
  }
  if (presentation === null) {
    presentation = KIND_PRESENTATION[kind ?? 'unknown'];
  }
  return {
    categoryId,
    sectionId,
    advanced,
    dangerous: dangerImpact !== null,
    dangerImpact,
    presentation,
    unit,
  };
}

/** What a scalar leaf's local on-blur check enforces. */
export type ConfigScalarCheck =
  | { kind: 'address' }
  | {
      kind: 'integer' | 'number';
      minimum?: number;
      maximum?: number;
    }
  | { kind: 'string'; required: boolean };

const HOSTNAME_LABEL = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/;

function isValidIpv6(host: string): boolean {
  if (!/^[0-9A-Fa-f:.]+$/.test(host) || !host.includes(':')) return false;
  try {
    new URL(`http://[${host}]/`);
    return true;
  } catch {
    return false;
  }
}

function isValidHost(host: string): boolean {
  if (/^[\d.]+$/.test(host)) {
    const octets = host.split('.');
    return (
      octets.length === 4 &&
      octets.every((octet) => /^\d{1,3}$/.test(octet) && Number(octet) <= 255)
    );
  }
  return (
    host.length <= 253 &&
    host.split('.').every((label) => HOSTNAME_LABEL.test(label))
  );
}

const ADDRESS_FORMAT_MESSAGE =
  'Enter host:port, e.g. 127.0.0.1:8080, [::1]:8080, or localhost:8080.';

/**
 * Local check for a `host:port` socket address: IPv4, bracketed IPv6, or a
 * hostname, with a port in 1–65535. Returns an error message, or null.
 */
function checkSocketAddress(input: string): string | null {
  let host: string;
  let port: string;
  if (input.startsWith('[')) {
    const match = /^\[([^\]]*)\]:([^:]*)$/.exec(input);
    if (!match) return ADDRESS_FORMAT_MESSAGE;
    host = match[1] ?? '';
    port = match[2] ?? '';
    if (!isValidIpv6(host)) return ADDRESS_FORMAT_MESSAGE;
  } else {
    const separator = input.lastIndexOf(':');
    if (separator <= 0) return ADDRESS_FORMAT_MESSAGE;
    host = input.slice(0, separator);
    port = input.slice(separator + 1);
    if (!isValidHost(host)) return ADDRESS_FORMAT_MESSAGE;
  }
  if (!/^\d{1,5}$/.test(port)) return ADDRESS_FORMAT_MESSAGE;
  const portNumber = Number(port);
  if (portNumber < 1 || portNumber > 65535) {
    return 'Port must be between 1 and 65535.';
  }
  return null;
}

/**
 * The local, pre-Validate check a scalar field runs on blur. Unset values
 * inherit and are never flagged here; the server validation owns the rest.
 */
export function checkConfigScalar(
  value: unknown,
  check: ConfigScalarCheck,
): string | null {
  if (value === undefined || value === null) return null;
  switch (check.kind) {
    case 'address':
      return typeof value === 'string'
        ? checkSocketAddress(value)
        : ADDRESS_FORMAT_MESSAGE;
    case 'string':
      return check.required && (typeof value !== 'string' || !value.trim())
        ? 'Enter a value.'
        : null;
    case 'integer':
    case 'number': {
      if (typeof value !== 'number' || !Number.isFinite(value)) {
        return 'Enter a number.';
      }
      if (check.kind === 'integer' && !Number.isInteger(value)) {
        return 'Enter a whole number.';
      }
      const { minimum, maximum } = check;
      if (
        (minimum !== undefined && value < minimum) ||
        (maximum !== undefined && value > maximum)
      ) {
        return minimum !== undefined && maximum !== undefined
          ? `Enter a value between ${minimum} and ${maximum}.`
          : minimum !== undefined
            ? `Enter a value of at least ${minimum}.`
            : `Enter a value of at most ${maximum}.`;
      }
      return null;
    }
  }
}

export type ConfigImpactDimension =
  | 'availability'
  | 'cost'
  | 'cpu'
  | 'durability'
  | 'latency'
  | 'memory'
  | 'network'
  | 'observability'
  | 'security'
  | 'storage'
  | 'throughput';

/**
 * Operational guidance for one config field or recurring job: a short purpose
 * sentence plus the trade-off of moving the value in either direction (or
 * toggling it). Produced by {@link resolveConfigFieldGuidance}.
 */
export interface ConfigFieldGuidance {
  /** What the field controls, in one sentence. */
  description: string;
  /** Effect of setting a numeric/duration/bytes value lower. */
  lower?: string;
  /** Effect of setting a numeric/duration/bytes value higher. */
  higher?: string;
  /** Effect of enabling a boolean field. */
  enabled?: string;
  /** Effect of disabling a boolean field. */
  disabled?: string;
  /** Operational recommendation or enum-choice guidance. */
  recommendation?: string;
  /** Operational dimensions the field affects. */
  impactDimensions?: readonly ConfigImpactDimension[];
}

/** Table entries may omit any field; the resolver backfills from fallbacks. */
type ConfigFieldGuidanceOverride = Partial<ConfigFieldGuidance>;

type ConfigFieldGuidanceFactory = (
  segments: readonly ConfigPathSegment[],
) => ConfigFieldGuidanceOverride;

export interface ConfigRecurringJobMetadata {
  key: string;
  label: string;
  purpose: string;
}

/**
 * Built-in recurring jobs registered by the scheduler
 * (`default_scheduler_recurring_jobs` in cc-lb-config). Unknown job keys in
 * the config file fail validation but are still rendered so they can be
 * removed.
 */
export const CONFIG_RECURRING_JOBS = [
  {
    key: 'anthropic_compat_refresh',
    label: 'Anthropic compat refresh',
    purpose:
      'Refreshes Anthropic compatibility metadata such as supported client versions.',
  },
  {
    key: 'apalis_housekeeping',
    label: 'Apalis housekeeping',
    purpose:
      'Reclaims finished and stale job-queue rows so the scheduler queue stays small.',
  },
  {
    key: 'oauth_refresh_watchdog',
    label: 'OAuth refresh watchdog',
    purpose:
      'Detects OAuth tokens nearing expiry and enqueues refresh jobs for them.',
  },
  {
    key: 'oauth_usage_poll',
    label: 'OAuth usage poll',
    purpose:
      'Polls upstream OAuth usage endpoints to keep per-upstream quota state current.',
  },
  {
    key: 'pool_quota_snapshot',
    label: 'Pool quota snapshot',
    purpose:
      'Snapshots per-pool quota state so routing decisions use fresh limits.',
  },
  {
    key: 'price_catalog_refresh',
    label: 'Price catalog refresh',
    purpose:
      'Fetches the latest model price catalog and stores a new version when it changes.',
  },
  {
    key: 'prompt_cache_purge',
    label: 'Prompt cache purge',
    purpose:
      'Removes expired prompt-cache observations so shadow-cache state stays bounded.',
  },
  {
    key: 'upstream_affinity_purge',
    label: 'Upstream affinity purge',
    purpose: 'Deletes upstream-affinity records that are past their TTL.',
  },
  {
    key: 'usage_prune',
    label: 'Usage prune',
    purpose:
      'Deletes request events, rollups, and audit records older than their retention windows.',
  },
  {
    key: 'usage_rollup',
    label: 'Usage rollup',
    purpose:
      'Aggregates raw request events into usage buckets for metering and quota accounting.',
  },
  {
    key: 'warmup_watchdog',
    label: 'Warmup watchdog',
    purpose:
      'Checks that upstream warmup cycles are being enqueued and re-enqueues missing ones.',
  },
] as const satisfies readonly ConfigRecurringJobMetadata[];

export function recurringJobMetadata(
  key: string,
): ConfigRecurringJobMetadata | null {
  return CONFIG_RECURRING_JOBS.find((job) => job.key === key) ?? null;
}

function recurringJobFieldGuidance(
  field: 'enabled' | 'interval_secs' | 'jitter_secs',
): ConfigFieldGuidanceFactory {
  return (segments) => {
    const job = recurringJobMetadata(String(segments[2] ?? ''));
    const label = job?.label ?? 'this recurring job';
    switch (field) {
      case 'enabled':
        return {
          description: `Whether ${label} runs on its schedule.`,
          impactDimensions: ['availability'],
        };
      case 'interval_secs':
        return {
          description: `How often ${label} runs.`,
          lower:
            'Runs more often — fresher results but more database and upstream load.',
          higher: 'Runs less often — lighter load but staler results.',
          impactDimensions: ['throughput', 'latency'],
        };
      case 'jitter_secs':
        return {
          description: `Random extra delay added to each ${label} run.`,
          lower:
            'Runs closer to the exact interval; jobs may fire in synchronized bursts.',
          higher:
            'Spreads runs over a wider window, smoothing load but delaying each run.',
          impactDimensions: ['throughput'],
        };
    }
  };
}

const CONFIG_FIELD_GUIDANCE: readonly {
  pattern: ConfigPathMatcher;
  guidance: ConfigFieldGuidanceOverride | ConfigFieldGuidanceFactory;
}[] = [
  {
    pattern: 'admin.auth.providers.*.audiences',
    guidance: {
      description:
        'Audience tags this provider accepts when validating admin requests.',
      recommendation:
        'Cloudflare Access providers need the application audience tag; static token providers ignore this.',
      impactDimensions: ['security'],
    },
  },
  {
    pattern: 'admin.auth.providers.*.header',
    guidance: {
      description:
        'HTTP header that carries the Cloudflare Access JWT assertion.',
      recommendation:
        'Must match the header Cloudflare sends; the default works for standard Access deployments.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'admin.auth.providers.*.id',
    guidance: {
      description:
        'Unique identifier for this provider, used in logs and session records.',
      impactDimensions: ['observability'],
    },
  },
  {
    pattern: 'admin.auth.providers.*.kind',
    guidance: {
      description: 'Authentication mechanism for this provider.',
      recommendation:
        "'static_token' checks a shared bearer token; 'cloudflare' validates Cloudflare Access JWTs against the team domain.",
      impactDimensions: ['security'],
    },
  },
  {
    pattern: 'admin.auth.providers.*.team_domain',
    guidance: {
      description:
        'Cloudflare Access team domain, used as the JWT issuer and JWKS base URL.',
      recommendation:
        'Format is `<team>.cloudflareaccess.com`; a wrong domain makes every admin login fail.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'admin.auth.providers.*.token_env',
    guidance: {
      description:
        'Environment variable holding the static admin bearer token.',
      recommendation:
        'The variable must be set before startup; a missing value locks out static-token admin access.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'aead.key_env',
    guidance: {
      description:
        'Environment variable holding the master key that encrypts stored secrets.',
      recommendation:
        'Losing or rotating this key without re-encrypting makes stored credentials unreadable.',
      impactDimensions: ['security', 'durability'],
    },
  },
  {
    pattern: 'body.files_cap_bytes',
    guidance: {
      description:
        'Maximum total size of file attachments accepted in one request body.',
      lower: 'Rejects large file uploads sooner and bounds memory per request.',
      higher:
        'Accepts bigger uploads but raises peak memory and parsing cost per request.',
      impactDimensions: ['memory', 'availability'],
    },
  },
  {
    pattern: 'body.messages_cap_bytes',
    guidance: {
      description:
        'Maximum size of the messages payload accepted in one request body.',
      lower: 'Rejects oversized prompts sooner and bounds per-request memory.',
      higher:
        'Accepts larger prompts at the cost of higher peak memory per request.',
      impactDimensions: ['memory', 'availability'],
    },
  },
  {
    pattern: 'bulkhead.max_conns_per_upstream',
    guidance: {
      description:
        'Maximum idle connections retained per upstream host in the shared HTTP client pool.',
      lower:
        'Reduces idle sockets held open per upstream host at the cost of more TCP/TLS handshakes.',
      higher:
        'Keeps more warm HTTP sockets pooled per host to avoid handshake latency under bursts.',
      impactDimensions: ['throughput', 'availability'],
    },
  },
  {
    pattern: 'bulkhead.semaphore_per_upstream',
    guidance: {
      description:
        'Maximum concurrent in-flight HTTP requests and active WebSocket connections permitted per upstream UUID (enforced in separate HTTP and WebSocket registries).',
      lower:
        'Sheds load earlier, protecting each upstream from concurrency spikes at the cost of more rejected requests.',
      higher:
        'Admits more concurrent HTTP requests and WebSocket connections per upstream UUID.',
      impactDimensions: ['throughput', 'availability'],
    },
  },
  {
    pattern: 'circuit_breaker.failures_to_open',
    guidance: {
      description:
        'Sequential CUSUM sensitivity threshold (equivalent consecutive failures; default 3) before isolating an overloaded or unreachable upstream.',
      lower:
        'Trips sooner, failing fast on overloaded upstreams but risking false positives.',
      higher:
        'Tolerates more overload responses before tripping, keeping traffic flowing to a degraded upstream longer.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'circuit_breaker.half_open_after_secs',
    guidance: {
      description:
        'Base cooldown duration (T0) before a single Half-Open probe request is permitted; repeated probe failures back off exponentially up to 16× T0.',
      lower:
        'Retries recovery sooner but may probe a still-overloaded upstream more often.',
      higher:
        'Gives overloaded upstreams longer to recover at the cost of extended isolation periods.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'circuit_breaker.window_secs',
    guidance: {
      description:
        'Deprecated legacy rolling window setting (ignored by sequential Bernoulli CUSUM overload detection; kept for TOML backwards compatibility).',
      lower: 'No runtime effect.',
      higher: 'No runtime effect.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'event_bus.broadcast_capacity',
    guidance: {
      description:
        'Event slots buffered per broadcast subscriber before events are dropped.',
      lower: 'Slow consumers drop events sooner, keeping memory bounded.',
      higher:
        'Tolerates slower consumers at the cost of more buffered events in memory.',
      impactDimensions: ['memory', 'availability'],
    },
  },
  {
    pattern: 'event_bus.pg_notify_channel',
    guidance: {
      description:
        'Postgres NOTIFY channel used to fan out partial events between instances.',
      recommendation:
        'Must be identical on every instance sharing the database; a typo silently splits the event bus.',
      impactDimensions: ['availability', 'network'],
    },
  },
  {
    pattern: 'event_bus.storage_tail_poll_interval_ms',
    guidance: {
      description:
        'How often the event bus polls storage for events it may have missed.',
      lower: 'Catches missed events faster but queries storage more often.',
      higher: 'Reduces polling load but delays recovery of missed events.',
      impactDimensions: ['latency', 'storage'],
    },
  },
  {
    pattern: 'limit_reservation_ttl.tick_secs',
    guidance: {
      description: 'How often the sweeper releases expired limit reservations.',
      lower: 'Frees stale reservations sooner but runs the sweep more often.',
      higher: 'Sweeps less often, leaving stale reservations held longer.',
      impactDimensions: ['availability', 'storage'],
    },
  },
  {
    pattern: 'limit_reservation_ttl.ttl_secs',
    guidance: {
      description:
        'How long a quota reservation is held while waiting for confirmation.',
      lower:
        'Releases quota faster after abandoned requests but may expire slow confirmations.',
      higher:
        'Gives slow requests more time but ties up quota longer when requests die.',
      impactDimensions: ['availability', 'throughput'],
    },
  },
  {
    pattern: 'listener.admin_addr',
    guidance: {
      description: 'Bind address for the admin API and dashboard.',
      recommendation:
        'Keep it on loopback or a private interface; binding publicly exposes the admin surface.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'listener.metrics_addr',
    guidance: {
      description: 'Bind address for the Prometheus metrics endpoint.',
      recommendation:
        'Expose only where the scraper can reach it; metrics can reveal internal topology.',
      impactDimensions: ['security', 'observability'],
    },
  },
  {
    pattern: 'listener.proxy_addr',
    guidance: {
      description: 'Bind address for the public proxy listener.',
      recommendation:
        'Use a wildcard address to serve external traffic; loopback restricts the proxy to local clients.',
      impactDimensions: ['availability', 'network'],
    },
  },
  {
    pattern: 'listener.public_proxy_url',
    guidance: {
      description:
        'Optional public base URL for the proxy listener (for example https://proxy.example.com) used as the default Proxy origin in Connect and Federation.',
      recommendation:
        'Set via CC_LB_LISTENER__PUBLIC_PROXY_URL when Admin and Proxy are exposed on separate hostnames so every team member gets the proxy URL by default.',
      impactDimensions: ['network', 'availability'],
    },
  },
  {
    pattern: 'listener.tls.cert_path',
    guidance: {
      description:
        'Filesystem path to the PEM certificate chain served to TLS clients.',
      recommendation:
        'Must be readable by the process; a wrong path disables TLS or fails startup.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'listener.tls.key_path',
    guidance: {
      description:
        'Filesystem path to the PEM private key for the TLS certificate.',
      recommendation:
        'Must match the certificate and be readable only by the service account.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'listener.tls.reload_on_sighup',
    guidance: {
      description:
        'Reload the TLS certificate and key when the process receives SIGHUP.',
      enabled: 'Certificate rotation applies on SIGHUP without a restart.',
      disabled: 'Certificate changes require a full process restart.',
      impactDimensions: ['availability', 'security'],
    },
  },
  {
    pattern: 'oauth.anthropic.auth_url',
    guidance: {
      description:
        'Anthropic OAuth authorization endpoint users are redirected to.',
      recommendation:
        'Only change for a compatible OAuth deployment; a wrong URL breaks sign-in.',
      impactDimensions: ['availability', 'security'],
    },
  },
  {
    pattern: 'oauth.anthropic.client_id',
    guidance: {
      description:
        'OAuth client ID registered with Anthropic for this deployment.',
      recommendation:
        'Must match the registered application; a wrong ID fails authorization.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'oauth.anthropic.redirect_uri',
    guidance: {
      description: 'Redirect URI Anthropic returns authorization codes to.',
      recommendation:
        'Must exactly match the URI registered with Anthropic or authorization is rejected.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'oauth.anthropic.scopes',
    guidance: {
      description: 'OAuth scopes requested on every Anthropic authorization.',
      recommendation:
        'The default inference-only set (user:profile, user:inference) is what lets Anthropic grant a year-long token; adding API-key, Remote Control, or connector scopes shortens the granted lifetime and forces the refreshing fallback.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'oauth.anthropic.token_url',
    guidance: {
      description:
        'Anthropic OAuth endpoint used to exchange codes and refresh tokens.',
      recommendation:
        'Only change for a compatible OAuth deployment; a wrong URL breaks token refresh.',
      impactDimensions: ['availability', 'security'],
    },
  },
  {
    pattern: 'observability.log_redaction',
    guidance: {
      description: 'Redact secrets and credential-like values from log output.',
      enabled:
        'Logs mask sensitive values, reducing leak risk at slight context cost.',
      disabled:
        'Logs include raw values — useful for debugging but may expose secrets.',
      impactDimensions: ['security', 'observability'],
    },
  },
  {
    pattern: 'observability.otlp_endpoint',
    guidance: {
      description:
        'OTLP collector endpoint that receives exported traces and metrics.',
      recommendation:
        'Leave unset to disable export; a wrong endpoint drops telemetry silently.',
      impactDimensions: ['observability', 'network'],
    },
  },
  {
    pattern: 'observability.request_diagnostics_log',
    guidance: {
      description:
        'Write one cc_lb.request_diagnostics.v1 JSON line per persisted request event to stdout, carrying cache breakpoints, routing trace, iterations, and internal errors. Renewal rows whose lifecycle events were dropped or that were finalized after the assembler stopped get no line; their diagnostic fields are empty.',
      enabled:
        'Diagnostics reach your log pipeline for analysis; stdout volume grows by roughly 2–25 KiB per request.',
      disabled:
        'No diagnostics lines are written. Log-only diagnostics are discarded; request outcomes and timings remain in the database.',
      impactDimensions: ['observability', 'cost'],
    },
  },
  {
    pattern: 'observability.tracing_level',
    guidance: {
      description:
        'Minimum severity for emitted traces and logs (error, warn, info, debug, trace).',
      recommendation:
        "'debug' and 'trace' increase volume sharply; keep 'info' in production.",
      impactDimensions: ['observability', 'cost'],
    },
  },
  {
    pattern: 'observability.user_prompt_redaction',
    guidance: {
      description: 'Redact user prompt content from logs and traces.',
      enabled:
        'Prompt text is masked, protecting user data but limiting prompt debugging.',
      disabled:
        'Prompt text appears in telemetry — helpful for debugging, risky for privacy.',
      impactDimensions: ['security', 'observability'],
    },
  },
  {
    pattern: 'price_catalog.cache_path',
    guidance: {
      description:
        'Local file where the downloaded price catalog is cached between refreshes.',
      recommendation:
        'Must be writable; a bad path forces every read to fall back to the last fetch.',
      impactDimensions: ['cost', 'durability'],
    },
  },
  {
    pattern: 'price_catalog.url',
    guidance: {
      description:
        'URL of the LiteLLM-compatible price catalog fetched by the refresh job.',
      recommendation:
        'Point at a trusted mirror to control update cadence; a wrong URL stops price updates.',
      impactDimensions: ['cost', 'availability'],
    },
  },
  {
    pattern: 'prompt_cache_shadow.grace_margin_secs',
    guidance: {
      description:
        'Optional shortening of the provider TTL anchored at request dispatch; the default 0 preserves the full dispatch-anchored TTL.',
      lower:
        'Keep 0 to preserve the full dispatch-anchored TTL; values below 0 are not available.',
      higher:
        'Expires entries earlier than the dispatch-anchored TTL, resulting in fewer warm hits.',
      impactDimensions: ['latency'],
    },
  },
  {
    pattern: 'proxy_keys.disabled',
    guidance: {
      description:
        'Blocks all static proxy-key authentication on the proxy path and prevents issuing new proxy keys in the admin console without revoking existing keys.',
      recommendation:
        'Leave false to allow static proxy keys. Set to true when enforcing Federation-only authentication; re-enabling later restores existing unrevoked keys immediately.',
      impactDimensions: ['security', 'availability'],
    },
  },
  {
    pattern: 'request_event_retention_days',
    guidance: {
      description:
        'How long request event records are kept before the prune job deletes them.',
      lower:
        'Deletes history sooner, saving storage but shortening the audit window.',
      higher: 'Keeps a longer audit trail at steadily growing storage cost.',
      impactDimensions: ['storage', 'durability'],
    },
  },
  {
    pattern: 'runtime.data_dir',
    guidance: {
      description:
        'Directory for runtime state, caches, and plugin working data.',
      recommendation:
        'Must be writable and persistent; an ephemeral or read-only path loses state on restart.',
      impactDimensions: ['durability', 'availability'],
    },
  },
  {
    pattern: 'runtime.wasmtime.allocation_strategy',
    guidance: {
      description: 'How Wasm instances and memories are allocated for plugins.',
      recommendation:
        "'ondemand' creates instances per request with lower idle memory; 'pooling' pre-allocates warm instances for lower latency at higher baseline memory.",
      impactDimensions: ['memory', 'latency'],
    },
  },
  {
    pattern: 'runtime.wasmtime.cookie_redaction',
    guidance: {
      description:
        'Strip cookie headers from request data visible to Wasm plugins.',
      enabled:
        'Plugins never see cookies, reducing the credential-leak surface.',
      disabled:
        'Plugins receive cookies — needed only by plugins that inspect them.',
      impactDimensions: ['security'],
    },
  },
  {
    pattern: 'runtime.wasmtime.execution_timeout_ms',
    guidance: {
      description:
        'Per-call Wasmtime epoch preemption timeout in milliseconds (default 1000ms, valid range 10..=30000; 10ms ticker rounds up to ceil(timeout/10)+1 ticks for 10ms phase rounding and partial initial tick, plus OS scheduling delay).',
      lower:
        'Aborts runaway plugins sooner but may interrupt complex legitimate hooks.',
      higher:
        'Allows slower plugin hooks to finish at the cost of holding worker capacity longer.',
      impactDimensions: ['latency', 'availability'],
    },
  },
  {
    pattern: 'runtime.wasmtime.memory_guard_bytes',
    guidance: {
      description: 'Guard region reserved around each Wasm linear memory.',
      lower: 'Saves address space but narrows the out-of-bounds safety margin.',
      higher:
        'Widens the safety margin at the cost of more reserved address space.',
      impactDimensions: ['memory', 'security'],
    },
  },
  {
    pattern: 'runtime.wasmtime.memory_max_pages',
    guidance: {
      description:
        'Maximum Wasm memory pages a single plugin may allocate (64 KiB each).',
      lower: 'Caps plugin memory tightly but can fail memory-hungry plugins.',
      higher:
        'Allows larger plugin memories at a higher per-plugin memory ceiling.',
      impactDimensions: ['memory', 'availability'],
    },
  },
  {
    pattern: 'runtime.wasmtime.memory_reservation_bytes',
    guidance: {
      description:
        'Virtual address space reserved for each Wasm linear memory.',
      lower:
        'Reserves less address space but limits how far a memory can grow.',
      higher: 'Allows more in-place growth at the cost of larger reservations.',
      impactDimensions: ['memory'],
    },
  },
  {
    pattern: 'runtime.wasmtime.pool_total_core_instances',
    guidance: {
      description: 'Core instances kept warm in the pooling allocator.',
      lower:
        'Lower warm-pool memory but slower cold-start allocation under burst.',
      higher: 'More instances ready instantly at higher idle memory.',
      impactDimensions: ['memory', 'latency'],
    },
  },
  {
    pattern: 'runtime.wasmtime.pool_total_memories',
    guidance: {
      description: 'Memories kept warm in the pooling allocator.',
      lower: 'Lower warm-pool footprint but more allocation on demand.',
      higher: 'More pre-allocated memories at higher baseline memory use.',
      impactDimensions: ['memory', 'latency'],
    },
  },
  {
    pattern: 'runtime.wasmtime.shape_origin_policy',
    guidance: {
      recommendation:
        "'unrestricted' preserves historical behavior; 'selected_upstream_origin' rejects plugin URLs whose origin differs from the chosen upstream.",
      impactDimensions: ['security'],
    },
  },
  {
    pattern: 'runtime.wasmtime.wire_bounds.max_header_value_bytes',
    guidance: {
      description:
        'Maximum size of a single header value crossing the plugin boundary.',
      lower:
        'Rejects oversized headers sooner but may break plugins needing large values.',
      higher: 'Allows larger header values at higher per-message memory.',
      impactDimensions: ['memory', 'availability'],
    },
  },
  {
    pattern: 'runtime.wasmtime.wire_bounds.max_headers',
    guidance: {
      description:
        'Maximum number of headers allowed on a plugin wire message.',
      lower: 'Bounds parsing work but may truncate header-heavy messages.',
      higher: 'Accepts header-heavy messages at slightly higher parsing cost.',
      impactDimensions: ['memory', 'availability'],
    },
  },
  {
    pattern: 'runtime.wasmtime.wire_bounds.output_body_bytes',
    guidance: {
      description: 'Maximum body size a plugin may return on the wire.',
      lower: 'Bounds response memory but rejects large plugin outputs.',
      higher: 'Allows larger plugin outputs at higher memory per response.',
      impactDimensions: ['memory', 'availability'],
    },
  },
  {
    pattern: 'runtime.wasmtime.wire_bounds.reason_bytes',
    guidance: {
      description:
        'Maximum size of a reason or diagnostic string on the plugin wire.',
      lower: 'Bounds message size but truncates long diagnostic strings.',
      higher: 'Preserves longer diagnostics at marginally higher memory.',
      impactDimensions: ['memory', 'observability'],
    },
  },
  {
    pattern: 'scheduler.dlq_retention_days',
    guidance: {
      description: 'How long dead-lettered jobs are kept before deletion.',
      lower:
        'Dead letters disappear sooner, saving storage but shortening the debugging window.',
      higher: 'Keeps failed jobs longer for inspection at higher storage cost.',
      impactDimensions: ['storage', 'observability'],
    },
  },
  {
    pattern: 'scheduler.entity_concurrency',
    guidance: {
      description:
        'Worker slots for per-entity jobs such as per-upstream refreshes.',
      lower:
        'Runs fewer entity jobs in parallel, smoothing load but slowing completion.',
      higher:
        'Processes more entities at once at higher CPU and database load.',
      impactDimensions: ['throughput', 'cpu'],
    },
  },
  {
    pattern: 'scheduler.keepalive_concurrency',
    guidance: {
      description:
        'Worker slots for keepalive jobs that hold pooled resources warm.',
      lower:
        'Fewer parallel keepalives, reducing load but risking stale pools.',
      higher: 'More parallel keepalives at higher background load.',
      impactDimensions: ['throughput', 'cpu'],
    },
  },
  {
    pattern: 'scheduler.keepalive_dispatch_timeout_secs',
    guidance: {
      description:
        'How long one prompt-cache keepalive renewal waits for the provider before it counts as timed out. Must stay below the 60-second scheduler job timeout.',
      lower:
        'Gives up sooner on slow upstreams, so more renewals time out and the cached prefix can expire.',
      higher:
        'Tolerates slow upstreams, but a stuck renewal holds a keepalive worker slot longer.',
      impactDimensions: ['availability', 'cost', 'latency'],
    },
  },
  {
    pattern: 'scheduler.recurring_jobs',
    guidance: {
      description:
        'Per-job enablement and cadence for the built-in maintenance jobs.',
    },
  },
  {
    pattern: 'scheduler.recurring_jobs.*',
    guidance: (segments) => {
      const job = recurringJobMetadata(String(segments[2] ?? ''));
      if (job) {
        return {
          description: job.purpose,
          impactDimensions: ['availability'],
        };
      }
      return {
        description:
          'Recurring job declared in the config file. This key is not a built-in job and fails validation.',
        recommendation: 'Remove the entry or rename it to a built-in job key.',
        impactDimensions: ['availability'],
      };
    },
  },
  {
    pattern: 'scheduler.recurring_jobs.*.enabled',
    guidance: recurringJobFieldGuidance('enabled'),
  },
  {
    pattern: 'scheduler.recurring_jobs.*.interval_secs',
    guidance: recurringJobFieldGuidance('interval_secs'),
  },
  {
    pattern: 'scheduler.recurring_jobs.*.jitter_secs',
    guidance: recurringJobFieldGuidance('jitter_secs'),
  },
  {
    pattern: 'scheduler.separate_pool.acquire_timeout_secs',
    guidance: {
      description:
        'How long the scheduler waits for a pool connection before failing.',
      lower:
        'Fails faster under pool exhaustion but may abort under brief contention.',
      higher:
        'Waits longer for a free connection, masking exhaustion as latency.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'scheduler.separate_pool.idle_timeout_secs',
    guidance: {
      description:
        'How long an idle scheduler connection is kept before being closed.',
      lower: 'Releases idle connections sooner, freeing database slots.',
      higher:
        'Keeps connections warm longer, avoiding reconnect cost but holding slots.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'scheduler.separate_pool.max_connections',
    guidance: {
      description:
        'Maximum connections the scheduler pool may open to the database.',
      lower:
        'Bounds database load but can starve scheduler work under concurrency.',
      higher:
        'Allows more parallel scheduler work at higher database connection usage.',
      impactDimensions: ['throughput', 'availability'],
    },
  },
  {
    pattern: 'scheduler.separate_pool.min_connections',
    guidance: {
      description: 'Connections the scheduler pool keeps open even when idle.',
      lower: 'Frees database slots when idle but pays reconnect cost on wake.',
      higher:
        'Keeps connections warm for instant scheduling at constant slot usage.',
      impactDimensions: ['latency', 'availability'],
    },
  },
  {
    pattern: 'scheduler.separate_pool.sslmode',
    guidance: {
      description:
        'TLS mode for scheduler database connections (disable, allow, prefer, require, verify-ca, verify-full).',
      recommendation:
        "'require' or stronger protects credentials in transit; use 'disable' only on trusted networks.",
      impactDimensions: ['security', 'network'],
    },
  },
  {
    pattern: 'scheduler.separate_pool.statement_timeout_secs',
    guidance: {
      description:
        'Maximum runtime of a single scheduler query before it is cancelled.',
      lower:
        'Cancels runaway queries sooner but may abort legitimate long work.',
      higher:
        'Allows longer queries at the risk of holding connections on slow statements.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'scheduler.singleton_concurrency',
    guidance: {
      description:
        'Worker slots for singleton jobs that run once cluster-wide.',
      lower:
        'Runs fewer singleton jobs in parallel, serializing maintenance work.',
      higher: 'Overlaps more singleton jobs at higher database and CPU load.',
      impactDimensions: ['throughput', 'cpu'],
    },
  },
  {
    pattern: 'storage.kind',
    guidance: {
      description: 'Storage backend for primary data.',
      recommendation:
        "'sqlite' runs embedded against a local file; 'postgres' uses an external database and unlocks pooling and multi-instance deployments.",
      impactDimensions: ['durability', 'availability'],
    },
  },
  {
    pattern: 'storage.path',
    guidance: {
      description: 'Filesystem path of the SQLite database file.',
      recommendation:
        'Must be writable and persistent; a wrong path creates an empty database elsewhere.',
      impactDimensions: ['durability', 'availability'],
    },
  },
  {
    pattern: 'storage.pool.acquire_timeout_secs',
    guidance: {
      description:
        'How long a request waits for a pooled connection before failing.',
      lower:
        'Fails faster under exhaustion but may abort during brief contention.',
      higher:
        'Waits longer for a connection, surfacing exhaustion as latency instead of errors.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'storage.pool.idle_timeout_secs',
    guidance: {
      description:
        'How long an idle pooled connection is kept before being closed.',
      lower: 'Releases idle connections sooner, freeing database slots.',
      higher:
        'Keeps connections warm longer at the cost of held database slots.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'storage.pool.listener_url',
    guidance: {
      description:
        'Direct PostgreSQL connection URL bypassing PgBouncer for LISTEN/NOTIFY, migrations, and advisory locks.',
      recommendation:
        'Contains credentials — treat it as a secret; required when PgBouncer transaction pooling is enabled.',
      impactDimensions: ['durability', 'security', 'availability'],
    },
  },
  {
    pattern: 'storage.pool.max_connections',
    guidance: {
      description: 'Maximum connections the pool may open to the database.',
      lower: 'Bounds database load but queues requests when traffic spikes.',
      higher:
        'Serves more parallel queries at higher database connection usage.',
      impactDimensions: ['throughput', 'availability'],
    },
  },
  {
    pattern: 'storage.pool.max_lifetime_secs',
    guidance: {
      description: 'Maximum age of a pooled connection before it is recycled.',
      lower:
        'Recycles connections more often, picking up server-side changes sooner.',
      higher:
        'Reuses connections longer, saving reconnect cost but holding stale sessions.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'storage.pool.min_connections',
    guidance: {
      description: 'Connections kept open even when the pool is idle.',
      lower:
        'Frees database slots when idle but pays reconnect cost on the next request.',
      higher:
        'Keeps connections warm for instant queries at constant slot usage.',
      impactDimensions: ['latency', 'availability'],
    },
  },
  {
    pattern: 'storage.pool.pgbouncer_transaction_pooling',
    guidance: {
      description:
        'Enable when storage.url connects through PgBouncer in transaction pooling mode.',
      enabled:
        'Skips session-level SET in after_connect and requires listener_url for LISTEN/NOTIFY and migrations.',
      disabled:
        'Uses direct session configuration (statement_timeout and idle_in_transaction_session_timeout).',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'storage.pool.sslmode',
    guidance: {
      description:
        'TLS mode for database connections (disable, allow, prefer, require, verify-ca, verify-full).',
      recommendation:
        "'require' or stronger protects credentials in transit; use 'disable' only on trusted networks.",
      impactDimensions: ['security', 'network'],
    },
  },
  {
    pattern: 'storage.pool.statement_cache_capacity',
    guidance: {
      description:
        'SQLx prepared-statement cache capacity per PostgreSQL connection.',
      lower:
        'Zero disables caching (rejected under PgBouncer transaction pooling); smaller limits bound PostgreSQL memory.',
      higher:
        'Caches more statements per connection (defaults to 100 under PgBouncer transaction pooling).',
      impactDimensions: ['latency', 'availability'],
    },
  },
  {
    pattern: 'storage.pool.statement_timeout_secs',
    guidance: {
      description:
        'Maximum runtime of a single query before the database cancels it.',
      lower:
        'Cancels runaway queries sooner but may abort legitimate slow reads.',
      higher:
        'Allows longer queries at the risk of holding connections on slow statements.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'storage.pool.test_before_acquire',
    guidance: {
      description: 'Health-check each pooled connection before handing it out.',
      enabled:
        'Stale connections are detected before use, adding a small checkout latency.',
      disabled:
        'Checkout is faster but a dead connection can surface as a request error.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'storage.url',
    guidance: {
      description: 'Postgres connection URL for primary storage.',
      recommendation:
        'Contains credentials — treat it as a secret; a wrong URL prevents startup or silently targets another database.',
      impactDimensions: ['durability', 'security', 'availability'],
    },
  },
  {
    pattern: 'subscription_quota.routing_max_staleness_secs',
    guidance: {
      description:
        'How old cached subscription-quota state may be before routing treats it as stale.',
      lower: 'Routing uses fresher quota data but re-fetches more often.',
      higher:
        'Tolerates staler quota data, reducing reads but risking outdated limit decisions.',
      impactDimensions: ['availability', 'cost'],
    },
  },
  {
    pattern: 'subscription_quota.writer_batch_max_records',
    guidance: {
      description: 'Maximum quota records flushed per writer batch.',
      lower:
        'Smaller batches flush sooner with less memory but more write round-trips.',
      higher:
        'Bigger batches amortize writes at higher memory and longer flush latency.',
      impactDimensions: ['throughput', 'storage'],
    },
  },
  {
    pattern: 'subscription_quota.writer_channel_capacity',
    guidance: {
      description:
        'Buffered quota records the writer channel holds before producers block or drop.',
      lower: 'Bounds memory but back-pressures or drops records under burst.',
      higher: 'Absorbs bigger bursts at higher memory cost.',
      impactDimensions: ['memory', 'throughput'],
    },
  },
  {
    pattern: 'subscription_quota.writer_flush_ms',
    guidance: {
      description:
        'Maximum time quota records wait in the buffer before a flush.',
      lower:
        'Flushes sooner, keeping quota state fresh at higher write frequency.',
      higher: 'Batches longer, reducing writes but delaying quota visibility.',
      impactDimensions: ['latency', 'storage'],
    },
  },
  {
    pattern: 'timeouts.drain_secs',
    guidance: {
      description:
        'Grace period for in-flight requests to finish during shutdown.',
      lower: 'Shuts down faster but cuts off requests still in flight.',
      higher:
        'Gives requests more time to complete at the cost of slower restarts.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'timeouts.upstream_total_secs',
    guidance: {
      description:
        'Total deadline for a single upstream request, including retries.',
      lower:
        'Fails slow upstreams sooner, freeing capacity but aborting long requests.',
      higher:
        'Allows slower upstream responses at the cost of longer-held connections.',
      impactDimensions: ['latency', 'availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.store_true',
    guidance: {
      description: 'Handling for requests that set store to true.',
      recommendation:
        'Coercion serves the request with storage disabled; rejection preserves strict client feedback.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.sampling',
    guidance: {
      description: 'Handling for temperature and top-p sampling controls.',
      recommendation:
        'Dropping unsupported controls keeps requests flowing with upstream defaults.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.logprobs',
    guidance: {
      description: 'Handling for log-probability request and include fields.',
      recommendation:
        'Dropping these fields serves ordinary responses; rejection makes unsupported output explicit.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.truncation_auto',
    guidance: {
      description: 'Handling for automatic context truncation.',
      recommendation:
        'Emulation trims the oldest items and retries; dropping skips the feature without rejecting.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'openai_oauth_compat.prompt_cache_in_memory',
    guidance: {
      description: 'Handling for in-memory prompt-cache retention requests.',
      recommendation:
        'Dropping the unsupported retention request preserves normal inference.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.prompt_cache_breakpoint',
    guidance: {
      description:
        'Handling for plain prompt-cache breakpoint markers on default prompt-cache requests.',
      recommendation:
        'Dropping removes markers the subscription upstream rejects and keeps automatic caching; passthrough forwards them unchanged. Requests with explicit, TTL, or unknown cache options always keep their markers.',
      impactDimensions: ['availability', 'cost'],
    },
  },
  {
    pattern: 'openai_oauth_compat.prompt_cache_options',
    guidance: {
      description:
        'Handling for prompt-cache options that are empty or only set the implicit mode.',
      recommendation:
        'Dropping keeps automatic caching without sending options the subscription upstream rejects; passthrough forwards them unchanged. Explicit, TTL, or unknown options are always kept.',
      impactDimensions: ['availability', 'cost'],
    },
  },
  {
    pattern: 'openai_oauth_compat.system_message_type',
    guidance: {
      description:
        'Handling for the optional message type on system-role input items.',
      recommendation:
        'Dropping removes only the type field and keeps role, content, and order; passthrough forwards it unchanged.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.service_tier',
    guidance: {
      description: 'Handling for auto and flex service-tier requests.',
      recommendation:
        'Coercion maps them to the supported default tier; rejection preserves strict feedback.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.web_search_preview',
    guidance: {
      description: 'Handling for the preview web-search tool.',
      recommendation:
        'Coercion maps it to the supported web-search tool; rejection fails unsupported requests.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.metadata',
    guidance: {
      description: 'Handling for metadata, user, and safety identifier fields.',
      recommendation:
        'Drop-and-echo preserves client metadata in the response while omitting it upstream.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.max_tool_calls',
    guidance: {
      description: 'Handling for the maximum tool calls limit.',
      recommendation:
        'Dropping the unsupported limit keeps tool requests flowing.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.background',
    guidance: {
      description:
        'Handling for background responses without an API-key upstream.',
      recommendation:
        'Dropping the background flag serves a foreground response instead.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.hosted_tools',
    guidance: {
      description: 'Handling for file search and code interpreter tools.',
      recommendation:
        'Dropping the hosted tool keeps the rest of the request usable; rejection is stricter.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.compact',
    guidance: {
      description: 'Handling for the responses compact endpoint.',
      recommendation:
        'Emulation serves compact requests where possible; rejection makes the unsupported endpoint explicit.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.chat_n',
    guidance: {
      description:
        'Handling for Chat Completions requests with multiple choices.',
      recommendation:
        'Emulation fans out requests to preserve n; rejection avoids extra upstream work.',
      impactDimensions: ['availability', 'throughput'],
    },
  },
  {
    pattern: 'openai_oauth_compat.chat_stop',
    guidance: {
      description: 'Handling for stop sequences in Chat Completions.',
      recommendation:
        'Emulation preserves stop behavior; dropping serves with upstream defaults.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.chat_seed_penalties',
    guidance: {
      description:
        'Handling for chat seed and frequency or presence penalties.',
      recommendation:
        'Dropping unsupported controls keeps Chat Completions requests flowing.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'openai_oauth_compat.transcription',
    guidance: {
      description:
        'Whether audio transcription is served through the subscription dictation endpoint.',
      recommendation:
        'The upstream keeps submitted audio for 30 days; enable only when that retention is acceptable.',
      impactDimensions: ['availability', 'storage'],
    },
  },
  {
    pattern: 'openai_public_api.realtime_origin',
    guidance: {
      description:
        'Origin used for realtime hangup, sideband, and WebSocket operations with ChatGPT-subscription upstreams.',
      recommendation:
        'Use the public OpenAI origin unless a controlled gateway or test endpoint is required. Changes take effect after restart.',
      impactDimensions: ['network', 'availability'],
    },
  },
  {
    pattern: 'upstream_affinity.ttl_days',
    guidance: {
      description:
        'How long an upstream affinity record is kept before the purge job removes it.',
      lower:
        'Affinity expires sooner, rebalancing traffic but losing stickiness.',
      higher:
        'Keeps clients pinned to upstreams longer at higher storage and imbalance risk.',
      impactDimensions: ['storage', 'latency'],
    },
  },
  {
    pattern: 'upstream_affinity.unknown_openai_reasoning',
    guidance: {
      description:
        'How OpenAI Responses requests handle unestablished encrypted reasoning items when no affinity owner is known.',
      recommendation:
        'Use hybrid (default) for multi-provider thread portability without cross-upstream failover; use fail_closed only when strict 409 rejection on foreign reasoning items is required.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'upstream_affinity.unavailable_openai_reasoning_owner',
    guidance: {
      description:
        'How OpenAI Responses requests handle encrypted reasoning items when their recorded owner upstream is disabled or ineligible (without previous_response_id, conversation, or compaction items).',
      recommendation:
        'Use strip_and_failover (default) to drop foreign-account encrypted reasoning items and reroute to another eligible OpenAI upstream; use fail_closed to reject with 409 instead.',
      impactDimensions: ['availability', 'latency'],
    },
  },
  {
    pattern: 'warmup.openai_model',
    guidance: {
      description: 'Model used for OpenAI OAuth warm-up requests.',
      recommendation:
        'Choose a model available to the connected OpenAI accounts.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'warmup.gemini_model',
    guidance: {
      description:
        'Gemini CLI model used for the primary lane of Gemini OAuth warm-up requests.',
      recommendation:
        'Choose a bare Gemini model available to the connected Gemini CLI accounts and their Gemini models quota group.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'warmup.gemini_antigravity_model',
    guidance: {
      description:
        'Antigravity model used for the primary lane of Gemini OAuth warm-up requests.',
      recommendation:
        'Choose a Gemini model available to the connected Antigravity accounts and their Gemini models quota group. A retired model ID fails every warm-up with 404 not_found.',
      impactDimensions: ['availability'],
    },
  },
  {
    pattern: 'warmup.gemini_third_party_model',
    guidance: {
      description:
        'Model used for the Claude and GPT warm-up on Antigravity Gemini upstreams. It must belong to that quota group (currently Claude Opus 5.5 and Claude Sonnet 5.5) and start with claude- or gpt-oss-; the default is claude-sonnet-5-5-low.',
      recommendation:
        'Keep the cheapest model in the Claude and GPT quota group. An older model such as claude-sonnet-4-6 returns 200 without starting the window.',
      impactDimensions: ['availability'],
    },
  },
];

const GENERIC_LEAF_GUIDANCE: Record<
  ConfigLeafPresentation,
  ConfigFieldGuidanceOverride & { description: string }
> = {
  boolean: {
    description: 'Boolean flag.',
  },
  enum: {
    description: 'Selects one of the supported modes.',
  },
  duration: {
    description: 'Duration that controls how quickly the system reacts.',
    lower: 'Shorter values react faster but add scheduling and I/O overhead.',
    higher: 'Longer values reduce overhead but react more slowly to change.',
  },
  bytes: {
    description: 'Size limit in bytes.',
    lower:
      'Smaller values bound memory and disk use but reject larger payloads.',
    higher:
      'Larger values accept bigger payloads at higher memory and disk cost.',
  },
  count: {
    description: 'Numeric tuning value.',
    lower: 'Lower values conserve resources but limit throughput.',
    higher: 'Higher values raise throughput at greater resource cost.',
  },
  address: {
    description:
      'Network address in host:port form; a wrong value can make the service unreachable or expose it broadly.',
  },
  url: {
    description:
      'URL of an external endpoint; a wrong value breaks the integration that depends on it.',
  },
  path: {
    description:
      'Filesystem path; a wrong value causes file-access failures at runtime.',
  },
  env: {
    description:
      'Name of an environment variable read at startup; a missing or wrong variable keeps the service from loading the value.',
  },
  string: {
    description: 'Free-form text value.',
  },
  array: {
    description: 'List of values.',
  },
  unknown: {
    description: 'Setting preserved from the config file.',
  },
};

/**
 * Resolve operational guidance for a config path. Explicit per-path metadata
 * wins first; the schema description is used when the table entry omits one;
 * presentation-based generic text backfills anything still missing, so every
 * leaf — including schema fields added later — resolves to a non-empty
 * description, and numeric leaves always carry trade-off text. Boolean
 * leaves carry enabled/disabled effects only when the table spells out
 * asymmetric operational consequences.
 *
 * Recurring job paths (`scheduler.recurring_jobs.<name>` and its fields) are
 * synthesized from {@link CONFIG_RECURRING_JOBS} plus wildcard field guidance.
 */
export function resolveConfigFieldGuidance(
  path: string | ConfigPath,
  schemaDescription?: string,
  kind?: ConfigEditorLeafKind,
): ConfigFieldGuidance {
  const segments = parseConfigPath(path);
  const generic =
    GENERIC_LEAF_GUIDANCE[classifyConfigLeaf(segments, kind).presentation];
  const schemaText =
    typeof schemaDescription === 'string' && schemaDescription.trim()
      ? schemaDescription.trim()
      : null;
  let override: ConfigFieldGuidanceOverride | null = null;
  for (const entry of CONFIG_FIELD_GUIDANCE) {
    if (!matchPathSegments(entry.pattern.split('.'), segments)) continue;
    override =
      typeof entry.guidance === 'function'
        ? entry.guidance(segments)
        : entry.guidance;
    break;
  }
  return {
    description: override?.description ?? schemaText ?? generic.description,
    lower: override?.lower ?? generic.lower,
    higher: override?.higher ?? generic.higher,
    enabled: override?.enabled ?? generic.enabled,
    disabled: override?.disabled ?? generic.disabled,
    recommendation: override?.recommendation,
    impactDimensions: override?.impactDimensions,
  };
}

const DURATION_UNITS: readonly { label: string; ms: number }[] = [
  { label: 'day', ms: 86_400_000 },
  { label: 'hour', ms: 3_600_000 },
  { label: 'minute', ms: 60_000 },
  { label: 'second', ms: 1_000 },
];

const BYTE_UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB'] as const;

function humanizeDuration(totalMs: number): string | null {
  if (!Number.isFinite(totalMs) || totalMs < 0) return null;
  if (totalMs < 1_000) return `${Math.round(totalMs)} ms`;
  const parts: string[] = [];
  let remaining = Math.round(totalMs);
  for (const { label, ms } of DURATION_UNITS) {
    if (parts.length === 2) break;
    const amount = Math.floor(remaining / ms);
    if (amount === 0) continue;
    remaining -= amount * ms;
    parts.push(`${amount} ${label}${amount === 1 ? '' : 's'}`);
  }
  if (parts.length === 0) return `${Math.round(totalMs)} ms`;
  return parts.join(' ');
}

function humanizeBytes(bytes: number): string | null {
  if (!Number.isFinite(bytes) || bytes < 0) return null;
  let value = bytes;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < BYTE_UNITS.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  const rounded =
    unitIndex === 0 ? Math.round(value) : Math.round(value * 10) / 10;
  return `${rounded} ${BYTE_UNITS[unitIndex]}`;
}

export function humanizeConfigValue(
  value: unknown,
  unit: ConfigLeafUnit | null,
): string | null {
  if (typeof value !== 'number' || !Number.isFinite(value) || unit === null) {
    return null;
  }
  switch (unit) {
    case 'bytes':
      return humanizeBytes(value);
    case 'ms':
      return humanizeDuration(value);
    case 'secs':
      return humanizeDuration(value * 1_000);
    case 'days':
      return humanizeDuration(value * 86_400_000);
  }
}

function isConfigLeafActive(
  leaf: Pick<ConfigSchemaLeaf, 'variantAlternatives'>,
  source: unknown,
): boolean {
  return leaf.variantAlternatives.some((alternative) =>
    alternative.every((constraint) => {
      const current = getConfigValue(source, constraint.path);
      return current === undefined || current === constraint.value;
    }),
  );
}

/**
 * Whole-key labels where word-by-word humanizing reads poorly (a bare unit
 * suffix would leave "Drain" or "Tick"). Units are dropped because the control
 * shows them beside the input.
 */
const CONFIG_KEY_LABELS: Record<string, string> = {
  openai_model: 'OpenAI model',
  gemini_model: 'Gemini CLI model',
  gemini_antigravity_model: 'Gemini Antigravity model',
  gemini_third_party_model: 'Gemini Claude and GPT-OSS model',
  drain_secs: 'Shutdown drain period',
  tick_secs: 'Tick interval',
  writer_flush_ms: 'Writer flush interval',
  upstream_total_secs: 'Upstream total timeout',
  half_open_after_secs: 'Half-open after',
  files_cap_bytes: 'Files size cap',
  messages_cap_bytes: 'Messages size cap',
  memory_guard_bytes: 'Memory guard',
  memory_reservation_bytes: 'Memory reservation',
  pg_notify_channel: 'PostgreSQL notify channel',
  sslmode: 'SSL mode',
  dlq_retention_days: 'Dead-letter retention',
  cloudflare_access: 'Cloudflare Access',
  ondemand: 'On demand',
  sqlite: 'SQLite',
  postgres: 'PostgreSQL',
};

/** Words that are acronyms, proper names, or abbreviations in config keys. */
const CONFIG_KEY_WORDS: Record<string, string> = {
  addr: 'address',
  aead: 'AEAD',
  api: 'API',
  cert: 'certificate',
  conns: 'connections',
  dir: 'directory',
  dlq: 'dead-letter',
  env: 'environment variable',
  http: 'HTTP',
  id: 'ID',
  jwt: 'JWT',
  oauth: 'OAuth',
  otlp: 'OTLP',
  sighup: 'SIGHUP',
  sql: 'SQL',
  tls: 'TLS',
  ttl: 'TTL',
  uri: 'URI',
  url: 'URL',
  wasmtime: 'Wasmtime',
};

/** Trailing unit words: the control renders the unit, so the label omits it. */
const CONFIG_KEY_UNIT_WORDS: Record<string, true> = {
  secs: true,
  ms: true,
  days: true,
};

/**
 * Sentence-case label for a raw config key (`admin_addr` → "Admin address",
 * `idle_timeout_secs` → "Idle timeout", `max_header_value_bytes` → "Max header
 * value size"). The raw key stays available in the field details.
 */
export function configKeyLabel(key: string): string {
  const bare = key.replace(/\[\d+\]$/, '');
  const known = CONFIG_KEY_LABELS[bare];
  if (known) return known;
  const words = bare.split('_').filter(Boolean);
  if (words.length > 1) {
    const last = words.at(-1) as string;
    if (CONFIG_KEY_UNIT_WORDS[last]) words.pop();
    else if (last === 'bytes') words[words.length - 1] = 'size';
  }
  const text = words.map((word) => CONFIG_KEY_WORDS[word] ?? word).join(' ');
  if (!text) return 'Value';
  return /^[a-z]/.test(text)
    ? text.charAt(0).toUpperCase() + text.slice(1)
    : text;
}

function configLeafLabel(
  leaf: Pick<ConfigSchemaLeaf, 'path' | 'schema'>,
): string {
  const title = leaf.schema.title;
  if (typeof title === 'string' && title) return title;
  return configKeyLabel(String(leaf.path.at(-1) ?? 'value'));
}

export interface ConfigSearchResult {
  leaf: ConfigEditorLeaf;
  path: string;
  label: string;
  categoryId: string;
  sectionId: string | null;
  breadcrumb: string;
  matched: 'label' | 'path' | 'section' | 'description';
}

export function searchConfigLeaves(
  model: ConfigEditorModel,
  query: string,
): ConfigSearchResult[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [];
  const results: { result: ConfigSearchResult; rank: number }[] = [];
  for (const leaf of model.leaves) {
    if (!leaf.active) continue;
    const label = configLeafLabel(leaf);
    const section = leaf.sectionId
      ? CONFIG_EDITOR_SECTION_LIST.find((entry) => entry.id === leaf.sectionId)
      : undefined;
    const category = CONFIG_EDITOR_CATEGORIES.find(
      (entry) => entry.id === leaf.categoryId,
    );
    const description =
      typeof leaf.schema.description === 'string'
        ? leaf.schema.description
        : '';
    const breadcrumb = section
      ? `${category?.label ?? leaf.categoryId} › ${section.label}`
      : `${category?.label ?? leaf.categoryId} › ${CONFIG_EDITOR_UNASSIGNED_LABEL}`;
    const base = {
      leaf,
      path: leaf.pathString,
      label,
      categoryId: leaf.categoryId,
      sectionId: leaf.sectionId,
      breadcrumb,
    };
    if (label.toLowerCase().includes(needle)) {
      results.push({ result: { ...base, matched: 'label' }, rank: 0 });
    } else if (leaf.pathString.toLowerCase().includes(needle)) {
      results.push({ result: { ...base, matched: 'path' }, rank: 1 });
    } else if (section?.label.toLowerCase().includes(needle)) {
      results.push({ result: { ...base, matched: 'section' }, rank: 2 });
    } else if (description.toLowerCase().includes(needle)) {
      results.push({ result: { ...base, matched: 'description' }, rank: 3 });
    }
  }
  return results
    .sort(
      (left, right) =>
        left.rank - right.rank ||
        left.result.path.localeCompare(right.result.path),
    )
    .map((entry) => entry.result);
}

export interface ConfigSchemaVariant {
  schema: ConfigSchema;
  label: string;
  tag: { property: string; value: string } | null;
}

export interface ConfigVariantConstraint {
  path: ConfigPath;
  value: string;
}

export interface ConfigSchemaLeaf {
  path: ConfigPath;
  pathString: string;
  schema: ConfigSchema;
  kind: ConfigEditorLeafKind;
  required: boolean;
  nullable: boolean;
  unknown: boolean;
  /**
   * Discriminator constraints of the tagged-union variants this leaf was
   * reached through. Each entry is one alternative (AND of constraints); the
   * leaf is active when every constraint of at least one alternative matches
   * the current editor source. An empty list means the leaf is unconditional.
   */
  variantAlternatives: readonly (readonly ConfigVariantConstraint[])[];
}

export interface ConfigValueResolution {
  editorValue: unknown;
  fileValue: unknown;
  defaultValue: unknown;
  effectiveValue: unknown;
  resolvedFileValue: unknown;
  origin: 'draft' | 'file' | 'default' | 'unset';
  override: ConfigOverrideInfo | null;
}

export interface ConfigEditorLeaf
  extends ConfigSchemaLeaf,
    ConfigValueResolution {
  modified: boolean;
  overridden: boolean;
  issues: ConfigValidationIssue[];
  /** Whether the leaf exists in the union variants active in the draft. */
  active: boolean;
  categoryId: string;
  /** Owning section, or null when the leaf falls back to Other settings. */
  sectionId: string | null;
  advanced: boolean;
  dangerous: boolean;
  dangerImpact: string | null;
  presentation: ConfigLeafPresentation;
  unit: ConfigLeafUnit | null;
}

export interface ConfigEditorCounts {
  modified: number;
  overrides: number;
  errors: number;
  warnings: number;
}

export interface ConfigEditorSection extends ConfigEditorSectionMetadata {
  /** Active primary leaves rendered directly in the section card. */
  leaves: ConfigEditorLeaf[];
  /** Active advanced leaves rendered under the section's disclosure. */
  advancedLeaves: ConfigEditorLeaf[];
  /** Every leaf matched by this section, including inactive variants. */
  matchedLeaves: ConfigEditorLeaf[];
  counts: ConfigEditorCounts;
}

export interface ConfigEditorCategory extends ConfigEditorCategoryMetadata {
  leaves: ConfigEditorLeaf[];
  sections: ConfigEditorSection[];
  counts: ConfigEditorCounts;
}

export interface ConfigEditorUnassigned {
  id: typeof CONFIG_EDITOR_UNASSIGNED_SECTION_ID;
  label: typeof CONFIG_EDITOR_UNASSIGNED_LABEL;
  leaves: ConfigEditorLeaf[];
  counts: ConfigEditorCounts;
}

export interface ConfigEditorModel {
  source: Record<string, unknown>;
  leaves: ConfigEditorLeaf[];
  categories: ConfigEditorCategory[];
  sections: ConfigEditorSection[];
  unassigned: ConfigEditorUnassigned;
  counts: ConfigEditorCounts;
}

type SchemaWalkContext = {
  root: ConfigSchema;
  sources: readonly unknown[];
  leaves: Map<string, ConfigSchemaLeaf>;
  resolving: ReadonlySet<string>;
  variantConstraints: readonly ConfigVariantConstraint[];
};

function objectValue(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function schemaRecord(value: unknown): ConfigSchema | null {
  return objectValue(value);
}

function schemaList(value: unknown): ConfigSchema[] {
  if (!Array.isArray(value)) return [];
  const schemas: ConfigSchema[] = [];
  for (const item of value) {
    const schema = schemaRecord(item);
    if (schema) schemas.push(schema);
  }
  return schemas;
}

function schemaTypes(schema: ConfigSchema): string[] {
  const type = schema.type;
  if (typeof type === 'string') return [type];
  return Array.isArray(type)
    ? type.filter((item): item is string => typeof item === 'string')
    : [];
}

function localRefTarget(root: ConfigSchema, ref: string): ConfigSchema | null {
  if (!ref.startsWith('#/')) return null;
  let value: unknown = root;
  for (const encodedSegment of ref.slice(2).split('/')) {
    const object = objectValue(value);
    if (!object) return null;
    const segment = encodedSegment.replaceAll('~1', '/').replaceAll('~0', '~');
    value = object[segment];
  }
  return schemaRecord(value);
}

export function resolveConfigSchema(
  root: ConfigSchema,
  schema: ConfigSchema,
  resolving: ReadonlySet<string> = new Set(),
): ConfigSchema {
  const ref = typeof schema.$ref === 'string' ? schema.$ref : null;
  if (!ref || resolving.has(ref)) return schema;
  const target = localRefTarget(root, ref);
  if (!target) return schema;

  const nextResolving = new Set(resolving);
  nextResolving.add(ref);
  const resolved = resolveConfigSchema(root, target, nextResolving);
  const siblings = Object.fromEntries(
    Object.entries(schema).filter(([key]) => key !== '$ref'),
  );
  return { ...resolved, ...siblings };
}

export function isNullableConfigSchema(
  root: ConfigSchema,
  schema: ConfigSchema,
): boolean {
  const resolved = resolveConfigSchema(root, schema);
  if (schemaTypes(resolved).includes('null')) return true;
  return [...schemaList(resolved.oneOf), ...schemaList(resolved.anyOf)].some(
    (branch) => schemaTypes(resolveConfigSchema(root, branch)).includes('null'),
  );
}

function nonNullVariants(
  root: ConfigSchema,
  schema: ConfigSchema,
): ConfigSchema[] {
  const resolved = resolveConfigSchema(root, schema);
  const variants = [
    ...schemaList(resolved.oneOf),
    ...schemaList(resolved.anyOf),
  ].filter(
    (branch) =>
      !schemaTypes(resolveConfigSchema(root, branch)).includes('null'),
  );
  return variants.length > 0 ? variants : [resolved];
}

function variantTag(root: ConfigSchema, schema: ConfigSchema) {
  const resolved = resolveConfigSchema(root, schema);
  const properties = schemaRecord(resolved.properties);
  if (!properties) return null;
  for (const [property, propertyValue] of Object.entries(properties)) {
    const propertySchema = schemaRecord(propertyValue);
    if (!propertySchema) continue;
    const concrete = resolveConfigSchema(root, propertySchema);
    const value =
      typeof concrete.const === 'string'
        ? concrete.const
        : Array.isArray(concrete.enum) &&
            concrete.enum.length === 1 &&
            typeof concrete.enum[0] === 'string'
          ? concrete.enum[0]
          : null;
    if (value !== null) return { property, value };
  }
  return null;
}

export function getConfigSchemaVariants(
  root: ConfigSchema,
  schema: ConfigSchema,
): ConfigSchemaVariant[] {
  return nonNullVariants(root, schema).map((branch, index) => {
    const resolved = resolveConfigSchema(root, branch);
    const tag = variantTag(root, resolved);
    return {
      schema: resolved,
      label:
        (typeof resolved.title === 'string' && resolved.title) ||
        tag?.value ||
        `Option ${index + 1}`,
      tag,
    };
  });
}

export function configPathToString(path: ConfigPath): string {
  return path.reduce<string>((result, segment) => {
    if (typeof segment === 'number') return `${result}[${segment}]`;
    if (segment === '*') return result ? `${result}.*` : '*';
    return result ? `${result}.${segment}` : segment;
  }, '');
}

export function parseConfigPath(
  path: string | ConfigPath,
): ConfigPathSegment[] {
  if (typeof path !== 'string') return [...path];
  if (!path) return [];
  const segments: ConfigPathSegment[] = [];
  for (const part of path.split('.')) {
    const property = part.match(/^[^[]+/)?.[0];
    if (property) segments.push(property);
    for (const match of part.matchAll(/\[(\d+)]/g)) {
      segments.push(Number(match[1]));
    }
  }
  return segments;
}

export function getConfigValue(
  value: unknown,
  path: string | ConfigPath,
): unknown {
  let current = value;
  for (const segment of parseConfigPath(path)) {
    if (segment === '*') return undefined;
    if (typeof segment === 'number') {
      if (!Array.isArray(current)) return undefined;
      current = current[segment];
    } else {
      const object = objectValue(current);
      if (!object) return undefined;
      current = object[segment];
    }
  }
  return current;
}

export function setConfigValue(
  value: unknown,
  path: string | ConfigPath,
  nextValue: unknown,
): unknown {
  const segments = parseConfigPath(path);
  if (segments.length === 0) return nextValue;

  const update = (current: unknown, index: number): unknown => {
    const segment = segments[index];
    if (segment === undefined || segment === '*') return current;
    const last = index === segments.length - 1;
    const object = objectValue(current);
    const clone = Array.isArray(current)
      ? [...current]
      : object
        ? { ...object }
        : typeof segment === 'number'
          ? []
          : {};
    if (typeof segment === 'number') {
      if (!Array.isArray(clone)) return current;
      clone[segment] = last ? nextValue : update(clone[segment], index + 1);
    } else {
      if (Array.isArray(clone)) return current;
      clone[segment] = last ? nextValue : update(clone[segment], index + 1);
    }
    return clone;
  };

  return update(value, 0);
}

export function unsetConfigValue(
  value: unknown,
  path: string | ConfigPath,
): unknown {
  const segments = parseConfigPath(path);
  if (segments.length === 0) return {};

  const update = (current: unknown, index: number): unknown => {
    const segment = segments[index];
    if (segment === undefined || segment === '*') return current;
    const last = index === segments.length - 1;
    if (typeof segment === 'number') {
      if (!Array.isArray(current)) return current;
      const clone = [...current];
      if (last) clone.splice(segment, 1);
      else clone[segment] = update(clone[segment], index + 1);
      return clone;
    }
    const object = objectValue(current);
    if (!object || !(segment in object)) return current;
    const clone = { ...object };
    if (last) delete clone[segment];
    else clone[segment] = update(clone[segment], index + 1);
    return clone;
  };

  return update(value, 0);
}

function schemaForProperty(
  root: ConfigSchema,
  schema: ConfigSchema,
  property: string,
): ConfigSchema | null {
  for (const variant of nonNullVariants(root, schema)) {
    const resolved = resolveConfigSchema(root, variant);
    const properties = schemaRecord(resolved.properties);
    const propertySchema = properties && schemaRecord(properties[property]);
    if (propertySchema) return propertySchema;
    const additional = schemaRecord(resolved.additionalProperties);
    if (additional) return additional;
  }
  return null;
}

function schemaForArrayItem(
  root: ConfigSchema,
  schema: ConfigSchema,
): ConfigSchema | null {
  for (const variant of nonNullVariants(root, schema)) {
    const resolved = resolveConfigSchema(root, variant);
    const items = schemaRecord(resolved.items);
    if (items) return items;
  }
  return null;
}

function normalizeValue(
  root: ConfigSchema,
  schema: ConfigSchema,
  value: unknown,
): unknown {
  if (value === null || value === undefined) return undefined;
  if (Array.isArray(value)) {
    const itemSchema = schemaForArrayItem(root, schema) ?? {};
    const normalized = value
      .map((item) => normalizeValue(root, itemSchema, item))
      .filter((item) => item !== undefined);
    return normalized;
  }
  const object = objectValue(value);
  if (!object) return value;

  const normalized: Record<string, unknown> = {};
  for (const [key, child] of Object.entries(object)) {
    const childSchema = schemaForProperty(root, schema, key) ?? {};
    const normalizedChild = normalizeValue(root, childSchema, child);
    if (normalizedChild !== undefined) normalized[key] = normalizedChild;
  }
  return normalized;
}

export function normalizeConfigDraft(
  schema: ConfigSchema,
  draft: Record<string, unknown>,
): Record<string, unknown> {
  const normalized = normalizeValue(schema, schema, draft) as Record<
    string,
    unknown
  >;
  const antigravity = objectValue(objectValue(normalized.oauth)?.antigravity);
  if (
    antigravity &&
    antigravity.client_secret !== undefined &&
    antigravity.client_secret !== ''
  ) {
    antigravity.client_secret = OPAQUE_STORAGE_URL_SENTINEL;
  }
  return normalized;
}

function inferredSchema(value: unknown): ConfigSchema {
  if (Array.isArray(value)) return { type: 'array' };
  if (objectValue(value)) return { type: 'object' };
  if (value === null) return { type: ['null', 'string'] };
  return { type: typeof value };
}

function valuesAt(sources: readonly unknown[], path: ConfigPath): unknown[] {
  return sources
    .map((source) => getConfigValue(source, path))
    .filter((value) => value !== undefined && value !== null);
}

function leafKind(
  root: ConfigSchema,
  schema: ConfigSchema,
): ConfigEditorLeafKind {
  const candidates = nonNullVariants(root, schema).map((candidate) =>
    resolveConfigSchema(root, candidate),
  );
  for (const candidate of candidates) {
    if ('const' in candidate || Array.isArray(candidate.enum)) return 'enum';
  }
  for (const candidate of candidates) {
    const type = schemaTypes(candidate).find((item) => item !== 'null');
    if (
      type === 'string' ||
      type === 'integer' ||
      type === 'number' ||
      type === 'boolean' ||
      type === 'array'
    ) {
      return type;
    }
  }
  return 'unknown';
}

function addLeaf(
  context: SchemaWalkContext,
  path: ConfigPath,
  schema: ConfigSchema,
  required: boolean,
  unknown: boolean,
): void {
  const pathString = configPathToString(path);
  const existing = context.leaves.get(pathString);
  if (existing) {
    const schemas = schemaList(existing.schema.oneOf);
    const alternatives = [...existing.variantAlternatives];
    if (
      !alternatives.some(
        (alternative) =>
          alternative.length === context.variantConstraints.length &&
          alternative.every((constraint, index) => {
            const current = context.variantConstraints[index];
            return (
              current !== undefined &&
              current.value === constraint.value &&
              current.path.length === constraint.path.length &&
              current.path.every(
                (segment, segmentIndex) =>
                  segment === constraint.path[segmentIndex],
              )
            );
          }),
      )
    ) {
      alternatives.push(context.variantConstraints);
    }
    context.leaves.set(pathString, {
      ...existing,
      schema: {
        oneOf: [...(schemas.length > 0 ? schemas : [existing.schema]), schema],
      },
      required: existing.required || required,
      nullable:
        existing.nullable || isNullableConfigSchema(context.root, schema),
      unknown: existing.unknown && unknown,
      variantAlternatives: alternatives,
    });
    return;
  }
  context.leaves.set(pathString, {
    path: [...path],
    pathString,
    schema,
    kind: leafKind(context.root, schema),
    required,
    nullable: isNullableConfigSchema(context.root, schema),
    unknown,
    variantAlternatives: [context.variantConstraints],
  });
}

function walkSchema(
  context: SchemaWalkContext,
  schema: ConfigSchema,
  path: ConfigPath,
  required: boolean,
  unknown: boolean,
): void {
  const ref = typeof schema.$ref === 'string' ? schema.$ref : null;
  if (ref && context.resolving.has(ref)) {
    addLeaf(context, path, schema, required, unknown);
    return;
  }
  const activeContext =
    ref === null
      ? context
      : {
          ...context,
          resolving: new Set(context.resolving).add(ref),
        };
  const resolved = resolveConfigSchema(activeContext.root, schema);
  const declaredVariants = [
    ...schemaList(resolved.oneOf),
    ...schemaList(resolved.anyOf),
  ].filter(
    (branch) =>
      !schemaTypes(resolveConfigSchema(activeContext.root, branch)).includes(
        'null',
      ),
  );
  if (declaredVariants.length > 0) {
    const containsObject = declaredVariants.some((variant) => {
      const concrete = resolveConfigSchema(activeContext.root, variant);
      if (
        schemaTypes(concrete).includes('object') ||
        schemaRecord(concrete.properties) !== null
      ) {
        return true;
      }
      const itemSchema = schemaRecord(concrete.items);
      return (
        schemaTypes(concrete).includes('array') &&
        itemSchema !== null &&
        nonNullVariants(activeContext.root, itemSchema).some((item) => {
          const resolvedItem = resolveConfigSchema(activeContext.root, item);
          return (
            schemaTypes(resolvedItem).includes('object') ||
            schemaRecord(resolvedItem.properties) !== null
          );
        })
      );
    });
    if (!containsObject) {
      addLeaf(activeContext, path, resolved, required, unknown);
      return;
    }
    for (const variant of declaredVariants) {
      const tag = variantTag(activeContext.root, variant);
      const variantContext: SchemaWalkContext = tag
        ? {
            ...activeContext,
            variantConstraints: [
              ...activeContext.variantConstraints,
              { path: [...path, tag.property], value: tag.value },
            ],
          }
        : activeContext;
      walkSchema(variantContext, variant, path, required, unknown);
    }
    return;
  }

  const concrete = resolved;
  const types = schemaTypes(concrete).filter((type) => type !== 'null');
  const properties = schemaRecord(concrete.properties);
  const isObject = types.includes('object') || properties !== null;
  if (isObject) {
    const requiredProperties = new Set(
      Array.isArray(concrete.required)
        ? concrete.required.filter(
            (item): item is string => typeof item === 'string',
          )
        : [],
    );
    const knownProperties = properties ?? {};
    for (const [property, propertyValue] of Object.entries(knownProperties)) {
      const propertySchema = schemaRecord(propertyValue);
      if (!propertySchema) continue;
      walkSchema(
        activeContext,
        propertySchema,
        [...path, property],
        requiredProperties.has(property),
        unknown,
      );
    }

    const sourceKeys = new Set<string>();
    for (const value of valuesAt(activeContext.sources, path)) {
      const object = objectValue(value);
      if (!object) continue;
      for (const key of Object.keys(object)) sourceKeys.add(key);
    }
    const additionalSchema = schemaRecord(concrete.additionalProperties);
    for (const key of sourceKeys) {
      if (key in knownProperties) continue;
      const samples = valuesAt(activeContext.sources, [...path, key]);
      walkSchema(
        activeContext,
        additionalSchema ?? inferredSchema(samples[0]),
        [...path, key],
        false,
        additionalSchema === null,
      );
    }
    if (additionalSchema && sourceKeys.size === 0) {
      walkSchema(activeContext, additionalSchema, [...path, '*'], false, false);
    }
    if (
      Object.keys(knownProperties).length === 0 &&
      !additionalSchema &&
      sourceKeys.size === 0
    ) {
      addLeaf(activeContext, path, concrete, required, unknown);
    }
    return;
  }

  if (types.includes('array')) {
    const itemSchema = schemaRecord(concrete.items);
    if (!itemSchema) {
      addLeaf(activeContext, path, concrete, required, unknown);
      return;
    }
    const itemTypes = nonNullVariants(activeContext.root, itemSchema).flatMap(
      (item) => schemaTypes(resolveConfigSchema(activeContext.root, item)),
    );
    const itemHasProperties = nonNullVariants(
      activeContext.root,
      itemSchema,
    ).some(
      (item) =>
        schemaRecord(
          resolveConfigSchema(activeContext.root, item).properties,
        ) !== null,
    );
    if (!itemTypes.includes('object') && !itemHasProperties) {
      addLeaf(activeContext, path, concrete, required, unknown);
      return;
    }

    const indexes = new Set<number>();
    for (const value of valuesAt(activeContext.sources, path)) {
      if (!Array.isArray(value)) continue;
      for (let index = 0; index < value.length; index += 1) indexes.add(index);
    }
    if (indexes.size === 0) {
      // Skip flattening deployment-owned identity list templates into editable wildcard rows.
      if (path.join('.') === 'upstream_wif.identities') return;
      walkSchema(activeContext, itemSchema, [...path, '*'], false, unknown);
    } else {
      for (const index of indexes) {
        walkSchema(activeContext, itemSchema, [...path, index], false, unknown);
      }
    }
    return;
  }

  addLeaf(activeContext, path, concrete, required, unknown);
}

export function expandConfigSchema(
  schema: ConfigSchema,
  ...sources: readonly unknown[]
): ConfigSchemaLeaf[] {
  const leaves = new Map<string, ConfigSchemaLeaf>();
  walkSchema(
    {
      root: schema,
      sources,
      leaves,
      resolving: new Set(),
      variantConstraints: [],
    },
    schema,
    [],
    true,
    false,
  );
  return [...leaves.values()].sort((left, right) =>
    left.pathString.localeCompare(right.pathString),
  );
}

function valuesEqual(left: unknown, right: unknown): boolean {
  if (Object.is(left, right)) return true;
  if (Array.isArray(left) && Array.isArray(right)) {
    return (
      left.length === right.length &&
      left.every((item, index) => valuesEqual(item, right[index]))
    );
  }
  const leftObject = objectValue(left);
  const rightObject = objectValue(right);
  if (leftObject && rightObject) {
    const leftKeys = Object.keys(leftObject);
    const rightKeys = Object.keys(rightObject);
    return (
      leftKeys.length === rightKeys.length &&
      leftKeys.every(
        (key) =>
          key in rightObject && valuesEqual(leftObject[key], rightObject[key]),
      )
    );
  }
  return false;
}

function overrideForPath(
  overrides: readonly ConfigOverrideInfo[],
  pathString: string,
): ConfigOverrideInfo | null {
  return (
    overrides.find(
      (override) =>
        override.path === pathString ||
        override.path.startsWith(`${pathString}.`) ||
        override.path.startsWith(`${pathString}[`) ||
        pathString.startsWith(`${override.path}.`) ||
        pathString.startsWith(`${override.path}[`),
    ) ?? null
  );
}

export function resolveConfigValue(
  path: string | ConfigPath,
  values: {
    draft: Record<string, unknown> | null;
    editor?: Record<string, unknown>;
    file: Record<string, unknown>;
    defaults: Record<string, unknown>;
    effective: Record<string, unknown>;
    overrides?: readonly ConfigOverrideInfo[];
  },
): ConfigValueResolution {
  const parsedPath = parseConfigPath(path);
  const fileValue = getConfigValue(values.file, parsedPath);
  const defaultValue = getConfigValue(values.defaults, parsedPath);
  const effectiveValue = getConfigValue(values.effective, parsedPath);
  const editorSource = values.editor ?? values.draft ?? values.file;
  const editorValue = getConfigValue(editorSource, parsedPath);
  const editorSet = editorValue !== undefined && editorValue !== null;
  const edited =
    (values.draft !== null || values.editor !== undefined) &&
    !valuesEqual(editorValue, fileValue);
  return {
    editorValue,
    fileValue,
    defaultValue,
    effectiveValue,
    resolvedFileValue: editorSet ? editorValue : defaultValue,
    origin: editorSet
      ? edited
        ? 'draft'
        : 'file'
      : defaultValue !== undefined
        ? 'default'
        : 'unset',
    override: overrideForPath(
      values.overrides ?? [],
      configPathToString(parsedPath),
    ),
  };
}

function allValidationIssues(
  response: ConfigEditorResponse,
): ConfigValidationIssue[] {
  const report = response.last_validation;
  return report
    ? [
        ...report.file.issues,
        ...report.effective.issues,
        ...report.filesystem,
        ...report.overrides,
      ]
    : [];
}

function issuesForPath(
  issues: readonly ConfigValidationIssue[],
  pathString: string,
): ConfigValidationIssue[] {
  return issues.filter(
    (issue) =>
      issue.path === pathString ||
      issue.path.startsWith(`${pathString}.`) ||
      pathString.startsWith(`${issue.path}.`) ||
      issue.path.startsWith(`${pathString}[`) ||
      pathString.startsWith(`${issue.path}[`),
  );
}

function countConfigValidationIssues(
  issues: readonly ConfigValidationIssue[],
): Pick<ConfigEditorCounts, 'errors' | 'warnings'> {
  const issueKeys = new Set<string>();
  let errors = 0;
  let warnings = 0;
  for (const issue of issues) {
    const key = `${issue.severity}\u0000${issue.path}\u0000${issue.code}\u0000${issue.message}`;
    if (issueKeys.has(key)) continue;
    issueKeys.add(key);
    if (issue.severity === 'error') errors += 1;
    else warnings += 1;
  }
  return { errors, warnings };
}

export function countConfigEditorLeaves(
  leaves: readonly ConfigEditorLeaf[],
): ConfigEditorCounts {
  const issues = leaves.flatMap((leaf) => leaf.issues);
  const validationCounts = countConfigValidationIssues(issues);
  return {
    modified: leaves.filter((leaf) => leaf.modified).length,
    overrides: new Set(
      leaves
        .map((leaf) => leaf.override?.path)
        .filter((path): path is string => path !== undefined),
    ).size,
    ...validationCounts,
  };
}

export function buildConfigEditorModel(
  response: ConfigEditorResponse,
  draft: Record<string, unknown> = response.draft ?? response.file_config,
): ConfigEditorModel {
  const source = draft;
  const issues = allValidationIssues(response);
  const leaves = expandConfigSchema(
    response.schema,
    response.default_config,
    response.file_config,
    response.effective_config,
    source,
  ).map<ConfigEditorLeaf>((leaf) => {
    const resolution = resolveConfigValue(leaf.path, {
      draft: response.draft,
      editor: source,
      file: response.file_config,
      defaults: response.default_config,
      effective: response.effective_config,
      overrides: response.overrides,
    });
    const classification = classifyConfigLeaf(leaf.pathString, leaf.kind);
    return {
      ...leaf,
      ...resolution,
      modified: !valuesEqual(resolution.editorValue, resolution.fileValue),
      overridden: resolution.override !== null,
      issues: issuesForPath(issues, leaf.pathString),
      active: isConfigLeafActive(leaf, source),
      ...classification,
    };
  });
  const sections = CONFIG_EDITOR_SECTION_LIST.map<ConfigEditorSection>(
    (metadata) => {
      const matchedLeaves = leaves.filter(
        (leaf) => leaf.sectionId === metadata.id,
      );
      const activeLeaves = matchedLeaves.filter((leaf) => leaf.active);
      return {
        ...metadata,
        leaves: activeLeaves.filter((leaf) => !leaf.advanced),
        advancedLeaves: activeLeaves.filter((leaf) => leaf.advanced),
        matchedLeaves,
        counts: countConfigEditorLeaves(matchedLeaves),
      };
    },
  );
  const unassignedLeaves = leaves.filter((leaf) => leaf.sectionId === null);
  const unassigned: ConfigEditorUnassigned = {
    id: CONFIG_EDITOR_UNASSIGNED_SECTION_ID,
    label: CONFIG_EDITOR_UNASSIGNED_LABEL,
    leaves: unassignedLeaves,
    counts: countConfigEditorLeaves(unassignedLeaves),
  };
  const categories = CONFIG_EDITOR_CATEGORIES.map((metadata) => {
    const categorySections = sections.filter(
      (section) => section.categoryId === metadata.id,
    );
    const categoryLeaves = categorySections.flatMap(
      (section) => section.matchedLeaves,
    );
    return {
      ...metadata,
      leaves: categoryLeaves,
      sections: categorySections,
      counts: countConfigEditorLeaves(categoryLeaves),
    };
  });
  const counts = countConfigEditorLeaves(leaves);
  const validationCounts = countConfigValidationIssues(issues);
  return {
    source,
    leaves,
    categories,
    sections,
    unassigned,
    counts: {
      ...counts,
      overrides: new Set(response.overrides.map((override) => override.path))
        .size,
      ...validationCounts,
    },
  };
}

// ─── Settings page wording ──────────────────────────────────────────────────

export interface ConfigSettingText {
  /** What the setting does, in plain words. The config key stays in details. */
  name: string;
  /** Replaces the schema or guidance sentence where that one says too little. */
  help?: string;
  /** The key says "disabled": the switch shows and stores the opposite. */
  inverted?: true;
  /** Replaces a risk text that is worded for the raw key. */
  risk?: string;
  /** Zero means something else than a very small value. */
  zero?: { label?: string; risk?: string };
  /** Words for enum values. */
  options?: Readonly<Record<string, string>>;
}

const COMPAT_OPTIONS = {
  coerce: 'Change to a supported value',
  reject: 'Reject the request',
  drop: 'Ignore the option',
  emulate: 'Emulate it',
  drop_echo: 'Remove, repeat in the response',
  drop_tool: 'Remove the tool',
  passthrough: 'Forward unchanged',
  disabled: 'Off',
  enabled: 'On',
} as const;

const compat = (name: string, help: string): ConfigSettingText => ({
  name,
  help,
  options: COMPAT_OPTIONS,
});

const described = (name: string, help: string): ConfigSettingText => ({
  name,
  help,
});

/** First match wins; the order of the table is the order of the rows. */
const CONFIG_SETTING_TEXT: readonly (readonly [
  ConfigPathMatcher,
  ConfigSettingText,
])[] = [
  [
    'listener.public_proxy_url',
    {
      name: 'Public proxy URL',
      help: 'The address clients use to reach the proxy. Connect and Federation put it in the setup they write.',
    },
  ],
  [
    'listener.proxy_addr',
    {
      name: 'Proxy listens on',
      help: 'The address and port on this host where the proxy takes requests. Clients use the public proxy URL instead.',
    },
  ],
  [
    'listener.admin_addr',
    {
      name: 'Admin listens on',
      help: 'The address and port on this host where this console and its API answer.',
    },
  ],
  [
    'listener.metrics_addr',
    {
      name: 'Metrics listens on',
      help: 'Where Prometheus reads metrics.',
    },
  ],
  [
    'listener.tls',
    {
      name: 'Serve over TLS',
      help: 'The proxy answers HTTPS itself. Leave it off when a load balancer in front handles HTTPS.',
    },
  ],
  ['listener.tls.cert_path', { name: 'Certificate file' }],
  ['listener.tls.key_path', { name: 'Private key file' }],
  [
    'listener.tls.handshake_timeout_secs',
    {
      name: 'TLS handshake timeout',
      help: 'How long a client may take to finish the TLS handshake.',
    },
  ],
  ['listener.tls.reload_on_sighup', { name: 'Reload certificate on SIGHUP' }],
  ['openai_public_api.realtime_origin', { name: 'OpenAI Realtime address' }],
  [
    'body.messages_cap_bytes',
    {
      name: 'Largest message request',
      help: 'Bigger requests are refused before they reach an upstream.',
      zero: { risk: '0 refuses every request that has a body.' },
    },
  ],
  [
    'body.files_cap_bytes',
    {
      name: 'Largest file upload',
      help: 'Total size of the files one request may carry.',
      zero: { risk: '0 refuses every file upload.' },
    },
  ],
  [
    'body.max_buffered_response_bytes',
    {
      name: 'Largest buffered response',
      help: 'The most of one response cc-lb holds in memory when it has to read the whole response first.',
    },
  ],
  [
    'timeouts.upstream_connect_secs',
    {
      name: 'Upstream connect timeout',
      help: 'How long cc-lb waits for a connection to a provider.',
    },
  ],
  [
    'timeouts.upstream_total_secs',
    {
      name: 'Upstream total timeout',
      zero: { risk: '0 counts as 1 second and cuts off most requests.' },
    },
  ],
  ['timeouts.drain_secs', { name: 'Wait for requests at shutdown' }],

  [
    'storage.kind',
    {
      name: 'Database',
      help: 'SQLite is one file on this host. PostgreSQL is needed to run more than one instance.',
      options: { sqlite: 'SQLite', postgres: 'PostgreSQL' },
    },
  ],
  ['storage.path', { name: 'Database file' }],
  ['storage.url', { name: 'Database URL' }],
  ['storage.pool.max_connections', { name: 'Most open connections' }],
  ['storage.pool.min_connections', { name: 'Connections kept open' }],
  ['storage.pool.acquire_timeout_secs', { name: 'Wait for a connection' }],
  ['storage.pool.idle_timeout_secs', { name: 'Close idle connections after' }],
  ['storage.pool.max_lifetime_secs', { name: 'Replace connections after' }],
  ['storage.pool.statement_timeout_secs', { name: 'Query timeout' }],
  ['storage.pool.sslmode', { name: 'Database TLS mode' }],
  [
    'storage.pool.pgbouncer_transaction_pooling',
    { name: 'Connects through PgBouncer' },
  ],
  ['storage.pool.listener_url', { name: 'Direct database URL' }],
  [
    'storage.pool.statement_cache_capacity',
    { name: 'Prepared statements per connection' },
  ],
  [
    'storage.pool.test_before_acquire',
    { name: 'Check connections before use' },
  ],
  ['aead.key_env', { name: 'Encryption key variable' }],
  [
    'request_event_retention_days',
    {
      name: 'Keep request history for',
      help: 'Older request history is deleted by a background job. 0 keeps it forever, so the database keeps growing.',
      zero: { label: 'Forever' },
    },
  ],
  [
    'event_bus.storage_tail_poll_interval_ms',
    { name: 'Check for missed events every' },
  ],
  ['event_bus.broadcast_capacity', { name: 'Events buffered per listener' }],
  ['event_bus.pg_notify_channel', { name: 'PostgreSQL channel for events' }],

  [
    'scheduler.recurring_jobs.oauth_usage_poll',
    { name: 'Read subscription limits' },
  ],
  [
    'scheduler.recurring_jobs.api_key_usage_poll',
    {
      name: 'Read API key usage',
      help: 'Asks providers for the reported usage and cost of API key upstreams.',
    },
  ],
  [
    'scheduler.recurring_jobs.oauth_refresh_watchdog',
    { name: 'Refresh expiring sign-ins' },
  ],
  ['scheduler.recurring_jobs.warmup_watchdog', { name: 'Check warm-ups' }],
  [
    'scheduler.recurring_jobs.pool_quota_snapshot',
    { name: 'Record pool history' },
  ],
  ['scheduler.recurring_jobs.usage_rollup', { name: 'Summarize usage' }],
  [
    'scheduler.recurring_jobs.price_catalog_refresh',
    { name: 'Update model prices' },
  ],
  [
    'scheduler.recurring_jobs.anthropic_compat_refresh',
    { name: 'Update Claude client versions' },
  ],
  [
    'scheduler.recurring_jobs.usage_prune',
    { name: 'Delete old request history' },
  ],
  [
    'scheduler.recurring_jobs.prompt_cache_purge',
    { name: 'Delete expired cache records' },
  ],
  [
    'scheduler.recurring_jobs.upstream_affinity_purge',
    { name: 'Forget expired upstream choices' },
  ],
  [
    'scheduler.recurring_jobs.apalis_housekeeping',
    { name: 'Clean up finished jobs' },
  ],
  ['warmup.openai_model', { name: 'OpenAI warm-up model' }],
  ['warmup.gemini_model', { name: 'Gemini CLI warm-up model' }],
  [
    'warmup.gemini_antigravity_model',
    { name: 'Antigravity warm-up model, Gemini' },
  ],
  [
    'warmup.gemini_third_party_model',
    { name: 'Antigravity warm-up model, Claude and GPT' },
  ],
  ['scheduler.entity_concurrency', { name: 'Upstream jobs at the same time' }],
  [
    'scheduler.singleton_concurrency',
    { name: 'Maintenance jobs at the same time' },
  ],
  [
    'scheduler.keepalive_concurrency',
    {
      name: 'Keepalives at the same time',
      help: 'How many prompt cache keepalives may run at once.',
    },
  ],
  ['scheduler.keepalive_dispatch_timeout_secs', { name: 'Keepalive timeout' }],
  ['scheduler.dlq_retention_days', { name: 'Keep failed jobs for' }],
  [
    'scheduler.separate_pool.max_connections',
    { name: 'Most open connections' },
  ],
  [
    'scheduler.separate_pool.min_connections',
    { name: 'Connections kept open' },
  ],
  [
    'scheduler.separate_pool.acquire_timeout_secs',
    { name: 'Wait for a connection' },
  ],
  [
    'scheduler.separate_pool.idle_timeout_secs',
    { name: 'Close idle connections after' },
  ],
  ['scheduler.separate_pool.statement_timeout_secs', { name: 'Query timeout' }],
  ['scheduler.separate_pool.sslmode', { name: 'Database TLS mode' }],

  [
    'upstream_affinity.ttl_days',
    {
      name: 'Remember the upstream for',
      help: 'A conversation returns to the upstream it started on for this long, so its prompt cache stays useful.',
    },
  ],
  [
    'upstream_affinity.unavailable_openai_reasoning_owner',
    {
      name: 'When that OpenAI upstream is off',
      help: 'Encrypted reasoning only opens on the upstream that wrote it. This decides what happens to a conversation when that upstream cannot serve.',
      options: {
        fail_closed: 'Refuse the request',
        strip_and_failover: 'Drop the reasoning and use another upstream',
      },
    },
  ],
  [
    'upstream_affinity.unknown_openai_reasoning',
    {
      name: 'When the OpenAI upstream is unknown',
      help: 'What happens to encrypted reasoning when cc-lb has no record of the upstream that wrote it.',
      options: {
        fail_closed: 'Refuse the request',
        hybrid: 'Try to continue',
      },
    },
  ],
  [
    'prompt_cache_shadow.grace_margin_secs',
    {
      name: 'Treat prompt cache as expired early by',
      help: 'Counts a cached prompt as gone this long before the provider would drop it. 0 uses the provider’s full time.',
    },
  ],
  [
    'circuit_breaker.failures_to_open',
    {
      name: 'Failures before pausing an upstream',
      help: 'About this many failures in a row stop new requests to an overloaded or unreachable upstream.',
    },
  ],
  [
    'circuit_breaker.half_open_after_secs',
    {
      name: 'Try a paused upstream after',
      help: 'The first pause before one test request goes through. Each failed test doubles the pause, up to 16 times this value.',
    },
  ],
  [
    'circuit_breaker.window_secs',
    {
      name: 'Failure window (no longer used)',
      help: 'Kept so older config files still load. Changing it has no effect.',
    },
  ],
  [
    'bulkhead.semaphore_per_upstream',
    {
      name: 'Requests per upstream at the same time',
      help: 'The most HTTP requests in progress on one upstream. WebSocket connections are counted separately with the same number.',
      zero: { risk: '0 lets no request through to any upstream.' },
    },
  ],
  [
    'bulkhead.max_conns_per_upstream',
    {
      name: 'Idle connections kept per upstream',
      help: 'Connections held open for reuse. More of them start requests faster and use more memory.',
    },
  ],
  [
    'limit_reservation_ttl.ttl_secs',
    {
      name: 'Hold a cap reservation for',
      help: 'A running request reserves part of its principal’s cap. The reservation is given back after this time if the request never reports its use.',
    },
  ],
  [
    'limit_reservation_ttl.tick_secs',
    {
      name: 'Release expired reservations every',
      help: 'How often cc-lb looks for reservations to give back.',
    },
  ],

  [
    'admin.auth.providers',
    {
      name: 'Admin sign-in providers',
      help: 'How administrators sign in to this console. They are tried in this order. Tokens are read from environment variables and never shown.',
    },
  ],
  [
    'admin.auth.providers.*.kind',
    {
      name: 'Type',
      options: {
        static_token: 'Shared token',
        cloudflare_access: 'Cloudflare Access',
      },
    },
  ],
  [
    'admin.auth.providers.*.id',
    { name: 'Name', help: 'Unique name used in logs and session records.' },
  ],
  ['admin.auth.providers.*.token_env', { name: 'Token variable' }],
  ['admin.auth.providers.*.team_domain', { name: 'Team domain' }],
  ['admin.auth.providers.*.audiences', { name: 'Audience tags' }],
  ['admin.auth.providers.*.header', { name: 'Token header' }],
  [
    'proxy_keys.disabled',
    {
      name: 'Accept proxy keys',
      help: 'When off, no proxy key can sign in and none can be issued. Existing keys are kept and work again when you turn this back on.',
      inverted: true,
      risk: 'Turning this off stops every client that signs in with a proxy key.',
    },
  ],
  [
    'federation.enabled',
    {
      name: 'Federation',
      help: 'Lets people and workloads sign in with your identity provider instead of a proxy key.',
    },
  ],
  [
    'federation.token_issuer',
    {
      name: 'Issuer name in cc-lb tokens',
      help: 'The issuer written into the short-lived tokens cc-lb gives out after a federated sign-in.',
    },
  ],
  [
    'federation.allow_loopback_jwks_http',
    {
      name: 'Allow plain HTTP keys from this host',
      help: 'Accepts identity provider addresses over HTTP on this machine. For local testing only.',
    },
  ],
  [
    'federation.issuers',
    {
      name: 'Identity providers in the file',
      help: 'Added to the ones on the Federation page when cc-lb starts.',
    },
  ],
  [
    'federation.rules',
    {
      name: 'Federation rules in the file',
      help: 'Added to the ones on the Federation page when cc-lb starts.',
    },
  ],
  ['federation.issuers.**', { name: 'Identity providers in the file' }],
  ['federation.rules.**', { name: 'Federation rules in the file' }],
  [
    'oauth.anthropic',
    {
      name: 'Own Anthropic sign-in client',
      help: 'When off, cc-lb uses its built-in client to connect Claude subscriptions.',
    },
  ],
  ['oauth.anthropic.client_id', { name: 'Anthropic client ID' }],
  ['oauth.anthropic.auth_url', { name: 'Anthropic sign-in URL' }],
  ['oauth.anthropic.token_url', { name: 'Anthropic token URL' }],
  ['oauth.anthropic.redirect_uri', { name: 'Anthropic redirect URL' }],
  ['oauth.anthropic.scopes', { name: 'Anthropic scopes' }],
  [
    'oauth.openai',
    {
      name: 'Own OpenAI sign-in client',
      help: 'When off, cc-lb uses its built-in client to connect ChatGPT subscriptions.',
    },
  ],
  [
    'oauth.openai.client_id',
    described('OpenAI client ID', 'The OAuth client registered with OpenAI.'),
  ],
  [
    'oauth.openai.authorize_url',
    described('OpenAI sign-in URL', 'Where the browser is sent to sign in.'),
  ],
  [
    'oauth.openai.token_url',
    described(
      'OpenAI token URL',
      'Where codes are exchanged and tokens refreshed.',
    ),
  ],
  [
    'oauth.openai.browser_redirect_uri',
    described(
      'OpenAI browser redirect URL',
      'Where OpenAI returns the browser after sign-in.',
    ),
  ],
  [
    'oauth.openai.device_usercode_url',
    described('OpenAI device code URL', 'Where cc-lb requests a device code.'),
  ],
  [
    'oauth.openai.device_verification_url',
    described(
      'OpenAI device sign-in page',
      'The page where the device code is entered.',
    ),
  ],
  [
    'oauth.openai.device_token_url',
    described(
      'OpenAI device token URL',
      'Where cc-lb checks if the device code was approved.',
    ),
  ],
  [
    'oauth.openai.device_redirect_uri',
    described(
      'OpenAI device redirect URL',
      'The redirect URL sent with a device sign-in.',
    ),
  ],
  [
    'oauth.gemini',
    {
      name: 'Own Gemini CLI addresses',
      help: 'When off, cc-lb uses the addresses built in for Gemini CLI sign-ins.',
    },
  ],
  [
    'oauth.gemini.code_assist_url',
    described(
      'Gemini Code Assist URL',
      'The Google service that serves Gemini CLI accounts.',
    ),
  ],
  [
    'oauth.gemini.userinfo_url',
    described(
      'Gemini account info URL',
      'Where cc-lb reads the account email.',
    ),
  ],
  [
    'oauth.antigravity',
    {
      name: 'Own Antigravity sign-in client',
      help: 'When off, cc-lb uses its built-in client to connect Antigravity accounts.',
    },
  ],
  [
    'oauth.antigravity.client_id',
    described(
      'Antigravity client ID',
      'The OAuth client registered with Google.',
    ),
  ],
  [
    'oauth.antigravity.client_secret',
    described(
      'Antigravity client secret',
      'The secret of that OAuth client. A stored secret is never shown.',
    ),
  ],
  [
    'oauth.antigravity.authorize_url',
    described(
      'Antigravity sign-in URL',
      'Where the browser is sent to sign in.',
    ),
  ],
  [
    'oauth.antigravity.token_url',
    described(
      'Antigravity token URL',
      'Where codes are exchanged and tokens refreshed.',
    ),
  ],
  [
    'oauth.antigravity.redirect_uri',
    described(
      'Antigravity redirect URL',
      'Where Google returns the browser after sign-in.',
    ),
  ],
  [
    'oauth.antigravity.scopes',
    described('Antigravity scopes', 'The access requested at sign-in.'),
  ],
  [
    'oauth.antigravity.code_assist_url',
    described(
      'Antigravity Code Assist URL',
      'The Google service that serves Antigravity accounts.',
    ),
  ],
  [
    'oauth.antigravity.userinfo_url',
    described(
      'Antigravity account info URL',
      'Where cc-lb reads the account email.',
    ),
  ],
  [
    'oauth.antigravity.user_agent',
    described(
      'Antigravity user agent',
      'The client name sent with Antigravity requests.',
    ),
  ],
  [
    'openai_oauth_compat.store_true',
    compat(
      'Requests to store responses',
      'Requests that ask OpenAI to store a response.',
    ),
  ],
  [
    'openai_oauth_compat.sampling',
    compat('Sampling controls', 'Temperature and top-p.'),
  ],
  [
    'openai_oauth_compat.logprobs',
    compat(
      'Log probabilities',
      'Log-probability fields in Responses requests.',
    ),
  ],
  [
    'openai_oauth_compat.truncation_auto',
    compat(
      'Automatic truncation',
      'truncation: auto when the context is too large.',
    ),
  ],
  [
    'openai_oauth_compat.prompt_cache_in_memory',
    compat(
      'In-memory prompt cache retention',
      'Requests that ask for in-memory prompt caching.',
    ),
  ],
  [
    'openai_oauth_compat.prompt_cache_breakpoint',
    compat(
      'Prompt cache breakpoints',
      'Plain breakpoint markers on default prompt cache requests. Markers in requests with explicit, TTL or unknown cache options are always kept.',
    ),
  ],
  [
    'openai_oauth_compat.prompt_cache_options',
    compat(
      'Implicit prompt cache options',
      'prompt_cache_options that are empty or only set mode: implicit. Explicit, TTL or unknown options are always kept.',
    ),
  ],
  [
    'openai_oauth_compat.system_message_type',
    compat(
      'System message type',
      'type: message on system input items. Role, content and order are always kept.',
    ),
  ],
  [
    'openai_oauth_compat.service_tier',
    compat('Service tier', 'Requests for the auto and flex service tiers.'),
  ],
  [
    'openai_oauth_compat.web_search_preview',
    compat(
      'Web search preview tool',
      'The preview web search tool in Responses requests.',
    ),
  ],
  [
    'openai_oauth_compat.metadata',
    compat('Request metadata', 'Metadata, user and safety identifier fields.'),
  ],
  [
    'openai_oauth_compat.max_tool_calls',
    compat('Maximum tool calls', 'The max_tool_calls request limit.'),
  ],
  [
    'openai_oauth_compat.background',
    compat(
      'Background responses',
      'Background responses when no API key upstream can take them.',
    ),
  ],
  [
    'openai_oauth_compat.hosted_tools',
    compat('Hosted tools', 'File search and code interpreter tools.'),
  ],
  [
    'openai_oauth_compat.compact',
    compat('Compact responses', 'The Responses compact endpoint.'),
  ],
  [
    'openai_oauth_compat.chat_n',
    compat(
      'Multiple chat choices',
      'Chat Completions requests with n greater than one.',
    ),
  ],
  [
    'openai_oauth_compat.chat_stop',
    compat(
      'Chat stop sequences',
      'Stop sequences in Chat Completions requests.',
    ),
  ],
  [
    'openai_oauth_compat.chat_seed_penalties',
    compat(
      'Chat seed and penalties',
      'Seed, frequency penalty and presence penalty.',
    ),
  ],
  [
    'openai_oauth_compat.transcription',
    compat(
      'Audio transcription',
      'Audio transcription through the subscription dictation endpoint. The provider keeps submitted audio for 30 days.',
    ),
  ],
  ['upstream_wif.**', { name: 'Workload identity' }],

  ['price_catalog.url', { name: 'Price list URL' }],
  ['price_catalog.cache_path', { name: 'Price list file' }],
  [
    'subscription_quota.routing_max_staleness_secs',
    {
      name: 'Trust a limit reading for',
      help: 'Older readings no longer influence which upstream is chosen.',
    },
  ],
  [
    'subscription_quota.writer_flush_ms',
    { name: 'Write readings at least every' },
  ],
  [
    'subscription_quota.writer_batch_max_records',
    { name: 'Readings per write' },
  ],
  [
    'subscription_quota.writer_channel_capacity',
    { name: 'Readings waiting to be written' },
  ],

  [
    'observability.tracing_level',
    {
      name: 'Log level',
      help: 'The least severe messages to log: error, warn, info, debug or trace.',
    },
  ],
  ['observability.log_redaction', { name: 'Hide secrets in logs' }],
  ['observability.user_prompt_redaction', { name: 'Hide prompts in logs' }],
  [
    'observability.request_diagnostics_log',
    {
      name: 'Log request diagnostics',
      help: 'Writes one JSON line per request to standard output, with cache breakpoints, the routing trace, iterations and internal errors.',
    },
  ],
  ['observability.otlp_endpoint', { name: 'OpenTelemetry address' }],
  ['runtime.data_dir', { name: 'Data directory' }],
  [
    'runtime.wasmtime.execution_timeout_ms',
    {
      name: 'Plugin timeout',
      help: 'The longest one plugin call may run. 1 second when not set.',
    },
  ],
  [
    'runtime.wasmtime.shape_origin_policy',
    {
      name: 'Where plugins may send requests',
      help: 'Whether a plugin that changes requests may point them at another host.',
      options: {
        selected_upstream_origin: 'Only the chosen upstream',
        unrestricted: 'Any address',
      },
    },
  ],
  ['runtime.wasmtime.cookie_redaction', { name: 'Hide cookies from plugins' }],
  [
    'runtime.wasmtime.allocation_strategy',
    {
      name: 'Plugin memory',
      help: 'Whether memory for plugins is reserved ahead of time.',
      options: {
        ondemand: 'Reserve when needed',
        pooling: 'Reserve at startup',
      },
    },
  ],
  ['runtime.wasmtime.memory_max_pages', { name: 'Memory pages per plugin' }],
  [
    'runtime.wasmtime.memory_reservation_bytes',
    { name: 'Address space per plugin memory' },
  ],
  [
    'runtime.wasmtime.memory_guard_bytes',
    { name: 'Guard space per plugin memory' },
  ],
  [
    'runtime.wasmtime.pool_total_core_instances',
    { name: 'Plugin instances kept ready' },
  ],
  [
    'runtime.wasmtime.pool_total_memories',
    { name: 'Plugin memories kept ready' },
  ],
  [
    'runtime.wasmtime.wire_bounds.output_body_bytes',
    { name: 'Largest body from a plugin' },
  ],
  [
    'runtime.wasmtime.wire_bounds.max_headers',
    { name: 'Headers per plugin message' },
  ],
  [
    'runtime.wasmtime.wire_bounds.max_header_value_bytes',
    { name: 'Largest header value' },
  ],
  [
    'runtime.wasmtime.wire_bounds.reason_bytes',
    { name: 'Longest plugin error message' },
  ],
];

const CONFIG_JOB_FIELD_NAMES: Readonly<Record<string, string>> = {
  enabled: 'on or off',
  interval_secs: 'how often',
  jitter_secs: 'random delay',
};

const settingTextCache = new Map<
  string,
  { order: number; text: ConfigSettingText | null }
>();

/** The wording of a config path and its place in the page's row order. */
export function configSettingText(path: string): {
  order: number;
  text: ConfigSettingText | null;
} {
  const cached = settingTextCache.get(path);
  if (cached) return cached;
  const segments = parseConfigPath(path);
  const order = CONFIG_SETTING_TEXT.findIndex(([pattern]) =>
    matchPathSegments(pattern.split('.'), segments),
  );
  const entry = CONFIG_SETTING_TEXT[order];
  const result = entry
    ? { order, text: entry[1] }
    : { order: CONFIG_SETTING_TEXT.length, text: null };
  settingTextCache.set(path, result);
  return result;
}

/** Plain name of a setting, unique enough to stand alone in search results. */
export function configSettingName(path: string): string {
  const [, jobPath, jobField] =
    /^(scheduler\.recurring_jobs\.[^.]+)(?:\.(\w+))?$/.exec(path) ?? [];
  if (jobPath) {
    const name =
      configSettingText(jobPath).text?.name ??
      configKeyLabel(jobPath.split('.').at(-1) ?? jobPath);
    return jobField
      ? `${name}, ${CONFIG_JOB_FIELD_NAMES[jobField] ?? configKeyLabel(jobField).toLowerCase()}`
      : name;
  }
  return (
    configSettingText(path).text?.name ??
    configKeyLabel(path.split('.').at(-1) ?? path)
  );
}
