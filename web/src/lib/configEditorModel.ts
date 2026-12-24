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
        impact: 'A wrong address cuts off this console.',
      },
      {
        path: 'listener.proxy_addr',
        impact: 'Every client has to use the new address.',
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
        impact: 'A wrong path stops the proxy from starting.',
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
        impact: 'Data is not moved to the new database.',
      },
      {
        path: 'storage.url',
        impact: 'A wrong URL stops cc-lb from starting.',
      },
      {
        path: 'storage.path',
        impact: 'A wrong path starts an empty database.',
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
        impact: 'A wrong URL stops startup and updates between instances.',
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
        impact: 'A wrong key makes stored secrets unreadable.',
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
        impact: 'Secrets can end up in the logs.',
      },
      {
        path: 'observability.user_prompt_redaction',
        impact: 'Prompts end up in the logs.',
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
        impact: 'For local testing only.',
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
        impact: 'Workload tokens can then read cloud instance metadata.',
      },
      {
        path: 'upstream_wif.allowed_upstream_hosts',
        impact: "Tokens can then go to hosts other than the provider's.",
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
          'Turning this off stops every client that signs in with a proxy key.',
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
  /** Only what the name does not say: a condition, a format, a consequence. */
  help?: string;
  /** The key says "disabled": the switch shows and stores the opposite. */
  inverted?: true;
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

const compat = (name: string, help?: string): ConfigSettingText => ({
  name,
  help,
  options: COMPAT_OPTIONS,
});

/** First match wins; the order of the table is the order of the rows. */
const CONFIG_SETTING_TEXT: readonly (readonly [
  ConfigPathMatcher,
  ConfigSettingText,
])[] = [
  ['listener.public_proxy_url', { name: 'Public proxy URL' }],
  [
    'listener.proxy_addr',
    {
      name: 'Proxy listens on',
      help: 'Loopback restricts the proxy to local clients.',
    },
  ],
  [
    'listener.admin_addr',
    { name: 'Admin listens on', help: 'Keep it on a private address.' },
  ],
  [
    'listener.metrics_addr',
    {
      name: 'Metrics listens on',
      help: 'Keep it private; metrics show your internal setup.',
    },
  ],
  [
    'listener.tls',
    {
      name: 'Serve over TLS',
      help: 'Leave it off behind a load balancer that handles HTTPS.',
    },
  ],
  ['listener.tls.cert_path', { name: 'Certificate file' }],
  ['listener.tls.key_path', { name: 'Private key file' }],
  ['listener.tls.handshake_timeout_secs', { name: 'TLS handshake timeout' }],
  ['listener.tls.reload_on_sighup', { name: 'Reload certificate on SIGHUP' }],
  ['openai_public_api.realtime_origin', { name: 'OpenAI Realtime address' }],
  [
    'body.messages_cap_bytes',
    {
      name: 'Largest message request',
      zero: { risk: '0 refuses every request that has a body.' },
    },
  ],
  [
    'body.files_cap_bytes',
    {
      name: 'Largest file upload',
      zero: { risk: '0 refuses every file upload.' },
    },
  ],
  ['body.max_buffered_response_bytes', { name: 'Largest buffered response' }],
  ['timeouts.upstream_connect_secs', { name: 'Upstream connect timeout' }],
  [
    'timeouts.upstream_total_secs',
    {
      name: 'Upstream total timeout',
      help: 'Includes retries.',
      zero: { risk: '0 counts as 1 second and cuts off most requests.' },
    },
  ],
  ['timeouts.drain_secs', { name: 'Wait for requests at shutdown' }],
  [
    'storage.kind',
    {
      name: 'Database',
      help: 'More than one instance needs PostgreSQL.',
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
  [
    'storage.pool.sslmode',
    {
      name: 'Database TLS mode',
      help: 'disable, allow, prefer, require, verify-ca or verify-full.',
    },
  ],
  [
    'storage.pool.pgbouncer_transaction_pooling',
    { name: 'Connects through PgBouncer' },
  ],
  [
    'storage.pool.listener_url',
    {
      name: 'Direct database URL',
      help: 'Needed with PgBouncer transaction pooling.',
    },
  ],
  [
    'storage.pool.statement_cache_capacity',
    {
      name: 'Prepared statements per connection',
      help: '0 turns it off, which PgBouncer transaction pooling refuses.',
    },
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
      help: '0 keeps it forever.',
      zero: { label: 'Forever' },
    },
  ],
  [
    'event_bus.storage_tail_poll_interval_ms',
    { name: 'Check for missed events every' },
  ],
  ['event_bus.broadcast_capacity', { name: 'Events buffered per listener' }],
  [
    'event_bus.pg_notify_channel',
    {
      name: 'PostgreSQL channel for events',
      help: 'Must be the same on every instance.',
    },
  ],
  [
    'scheduler.recurring_jobs.oauth_usage_poll',
    { name: 'Read subscription limits' },
  ],
  [
    'scheduler.recurring_jobs.api_key_usage_poll',
    { name: 'Read API key usage' },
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
    {
      name: 'Delete old request history',
      help: 'Also deletes old audit records.',
    },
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
    {
      name: 'Antigravity warm-up model, Gemini',
      help: 'A retired model fails every warm-up.',
    },
  ],
  [
    'warmup.gemini_third_party_model',
    {
      name: 'Antigravity warm-up model, Claude and GPT',
      help: 'Must start with claude- or gpt-oss-. An older model may answer without starting the window.',
    },
  ],
  ['scheduler.entity_concurrency', { name: 'Upstream jobs at the same time' }],
  [
    'scheduler.singleton_concurrency',
    { name: 'Maintenance jobs at the same time' },
  ],
  ['scheduler.keepalive_concurrency', { name: 'Keepalives at the same time' }],
  [
    'scheduler.keepalive_dispatch_timeout_secs',
    { name: 'Keepalive timeout', help: 'Must stay below 60 seconds.' },
  ],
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
  [
    'scheduler.separate_pool.sslmode',
    {
      name: 'Database TLS mode',
      help: 'disable, allow, prefer, require, verify-ca or verify-full.',
    },
  ],
  ['upstream_affinity.ttl_days', { name: 'Remember the upstream for' }],
  [
    'upstream_affinity.unavailable_openai_reasoning_owner',
    {
      name: 'When that OpenAI upstream is off',
      help: "Only that upstream can open the conversation's encrypted reasoning.",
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
      help: 'For encrypted reasoning of unknown origin.',
      options: { fail_closed: 'Refuse the request', hybrid: 'Try to continue' },
    },
  ],
  [
    'prompt_cache_shadow.grace_margin_secs',
    {
      name: 'Treat prompt cache as expired early by',
      help: "0 uses the provider's full time.",
    },
  ],
  [
    'circuit_breaker.failures_to_open',
    { name: 'Failures before pausing an upstream' },
  ],
  [
    'circuit_breaker.half_open_after_secs',
    {
      name: 'Try a paused upstream after',
      help: 'Each failed test doubles the pause, up to 16 times.',
    },
  ],
  ['circuit_breaker.window_secs', { name: 'Failure window (no longer used)' }],
  [
    'bulkhead.semaphore_per_upstream',
    {
      name: 'Requests per upstream at the same time',
      help: 'WebSocket connections are counted separately.',
      zero: { risk: '0 lets no request through to any upstream.' },
    },
  ],
  [
    'bulkhead.max_conns_per_upstream',
    { name: 'Idle connections kept per upstream' },
  ],
  [
    'limit_reservation_ttl.ttl_secs',
    {
      name: 'Hold a cap reservation for',
      help: 'Given back if a request never reports its use.',
    },
  ],
  [
    'limit_reservation_ttl.tick_secs',
    { name: 'Release expired reservations every' },
  ],
  ['admin.auth.providers', { name: 'Admin sign-in providers' }],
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
  ['admin.auth.providers.*.id', { name: 'Name' }],
  [
    'admin.auth.providers.*.token_env',
    {
      name: 'Token variable',
      help: 'Set the variable before the restart, or token sign-in fails.',
    },
  ],
  [
    'admin.auth.providers.*.team_domain',
    { name: 'Team domain', help: '<team>.cloudflareaccess.com' },
  ],
  ['admin.auth.providers.*.audiences', { name: 'Audience tags' }],
  ['admin.auth.providers.*.header', { name: 'Token header' }],
  [
    'proxy_keys.disabled',
    {
      name: 'Accept proxy keys',
      help: 'Existing keys are kept and work again when this is back on.',
      inverted: true,
    },
  ],
  ['federation.enabled', { name: 'Federation' }],
  ['federation.token_issuer', { name: 'Issuer name in cc-lb tokens' }],
  [
    'federation.allow_loopback_jwks_http',
    { name: 'Allow plain HTTP keys from this host' },
  ],
  [
    'federation.issuers',
    {
      name: 'Identity providers in the file',
      help: 'Added to the ones on the Federation page at startup.',
    },
  ],
  [
    'federation.rules',
    {
      name: 'Federation rules in the file',
      help: 'Added to the ones on the Federation page at startup.',
    },
  ],
  ['federation.issuers.**', { name: 'Identity providers in the file' }],
  ['federation.rules.**', { name: 'Federation rules in the file' }],
  [
    'oauth.anthropic',
    { name: 'Own Anthropic sign-in client', help: 'Off: built-in client.' },
  ],
  ['oauth.anthropic.client_id', { name: 'Anthropic client ID' }],
  ['oauth.anthropic.auth_url', { name: 'Anthropic sign-in URL' }],
  ['oauth.anthropic.token_url', { name: 'Anthropic token URL' }],
  [
    'oauth.anthropic.redirect_uri',
    {
      name: 'Anthropic redirect URL',
      help: 'Must match the address registered with Anthropic.',
    },
  ],
  [
    'oauth.anthropic.scopes',
    {
      name: 'Anthropic scopes',
      help: 'Extra scopes shorten how long the sign-in lasts.',
    },
  ],
  [
    'oauth.openai',
    { name: 'Own OpenAI sign-in client', help: 'Off: built-in client.' },
  ],
  ['oauth.openai.client_id', { name: 'OpenAI client ID' }],
  ['oauth.openai.authorize_url', { name: 'OpenAI sign-in URL' }],
  ['oauth.openai.token_url', { name: 'OpenAI token URL' }],
  [
    'oauth.openai.browser_redirect_uri',
    { name: 'OpenAI browser redirect URL' },
  ],
  ['oauth.openai.device_usercode_url', { name: 'OpenAI device code URL' }],
  [
    'oauth.openai.device_verification_url',
    { name: 'OpenAI device sign-in page' },
  ],
  ['oauth.openai.device_token_url', { name: 'OpenAI device token URL' }],
  ['oauth.openai.device_redirect_uri', { name: 'OpenAI device redirect URL' }],
  [
    'oauth.gemini',
    { name: 'Own Gemini CLI addresses', help: 'Off: built-in addresses.' },
  ],
  ['oauth.gemini.code_assist_url', { name: 'Gemini Code Assist URL' }],
  ['oauth.gemini.userinfo_url', { name: 'Gemini account info URL' }],
  [
    'oauth.antigravity',
    { name: 'Own Antigravity sign-in client', help: 'Off: built-in client.' },
  ],
  ['oauth.antigravity.client_id', { name: 'Antigravity client ID' }],
  ['oauth.antigravity.client_secret', { name: 'Antigravity client secret' }],
  ['oauth.antigravity.authorize_url', { name: 'Antigravity sign-in URL' }],
  ['oauth.antigravity.token_url', { name: 'Antigravity token URL' }],
  ['oauth.antigravity.redirect_uri', { name: 'Antigravity redirect URL' }],
  ['oauth.antigravity.scopes', { name: 'Antigravity scopes' }],
  [
    'oauth.antigravity.code_assist_url',
    { name: 'Antigravity Code Assist URL' },
  ],
  ['oauth.antigravity.userinfo_url', { name: 'Antigravity account info URL' }],
  ['oauth.antigravity.user_agent', { name: 'Antigravity user agent' }],
  ['openai_oauth_compat.store_true', compat('Requests to store responses')],
  [
    'openai_oauth_compat.sampling',
    compat('Sampling controls', 'Temperature and top-p.'),
  ],
  ['openai_oauth_compat.logprobs', compat('Log probabilities')],
  ['openai_oauth_compat.truncation_auto', compat('Automatic truncation')],
  [
    'openai_oauth_compat.prompt_cache_in_memory',
    compat('In-memory prompt cache retention'),
  ],
  [
    'openai_oauth_compat.prompt_cache_breakpoint',
    compat(
      'Prompt cache breakpoints',
      'Explicit, TTL or unknown markers are always kept.',
    ),
  ],
  [
    'openai_oauth_compat.prompt_cache_options',
    compat(
      'Implicit prompt cache options',
      'Explicit, TTL or unknown options are always kept.',
    ),
  ],
  [
    'openai_oauth_compat.system_message_type',
    compat('System message type', 'Role, content and order are always kept.'),
  ],
  [
    'openai_oauth_compat.service_tier',
    compat('Service tier', 'auto and flex.'),
  ],
  ['openai_oauth_compat.web_search_preview', compat('Web search preview tool')],
  [
    'openai_oauth_compat.metadata',
    compat('Request metadata', 'Metadata, user and safety identifier fields.'),
  ],
  ['openai_oauth_compat.max_tool_calls', compat('Maximum tool calls')],
  [
    'openai_oauth_compat.background',
    compat('Background responses', 'When no API key upstream can take them.'),
  ],
  [
    'openai_oauth_compat.hosted_tools',
    compat('Hosted tools', 'File search and code interpreter tools.'),
  ],
  ['openai_oauth_compat.compact', compat('Compact responses')],
  ['openai_oauth_compat.chat_n', compat('Multiple chat choices')],
  ['openai_oauth_compat.chat_stop', compat('Chat stop sequences')],
  [
    'openai_oauth_compat.chat_seed_penalties',
    compat('Chat seed and penalties'),
  ],
  [
    'openai_oauth_compat.transcription',
    compat(
      'Audio transcription',
      'The provider keeps submitted audio for 30 days.',
    ),
  ],
  ['upstream_wif.**', { name: 'Workload identity' }],
  ['price_catalog.url', { name: 'Price list URL' }],
  ['price_catalog.cache_path', { name: 'Price list file' }],
  [
    'subscription_quota.routing_max_staleness_secs',
    {
      name: 'Trust a limit reading for',
      help: 'Older readings no longer affect routing.',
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
  ['observability.tracing_level', { name: 'Log level' }],
  ['observability.log_redaction', { name: 'Hide secrets in logs' }],
  ['observability.user_prompt_redaction', { name: 'Hide prompts in logs' }],
  [
    'observability.request_diagnostics_log',
    { name: 'Log request diagnostics' },
  ],
  [
    'observability.otlp_endpoint',
    { name: 'OpenTelemetry address', help: 'Empty: nothing is exported.' },
  ],
  [
    'runtime.data_dir',
    { name: 'Data directory', help: 'Must survive a restart.' },
  ],
  [
    'runtime.wasmtime.execution_timeout_ms',
    { name: 'Plugin timeout', help: '1 second when not set.' },
  ],
  [
    'runtime.wasmtime.shape_origin_policy',
    {
      name: 'Where plugins may send requests',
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
      options: {
        ondemand: 'Reserve when needed',
        pooling: 'Reserve at startup',
      },
    },
  ],
  [
    'runtime.wasmtime.memory_max_pages',
    { name: 'Memory pages per plugin', help: '64 KiB each.' },
  ],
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

/** Kept so that older files load; changing it does nothing. */
export function isRetiredSetting(
  leaf: Pick<ConfigEditorLeaf, 'pathString' | 'fileValue' | 'defaultValue'>,
): boolean {
  return (
    leaf.pathString === 'circuit_breaker.window_secs' &&
    (leaf.fileValue === undefined || leaf.fileValue === leaf.defaultValue)
  );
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
