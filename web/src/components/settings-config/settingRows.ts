import type {
  ConfigEditorResponse,
  ConfigOverrideInfo,
  ConfigValidationIssue,
  ConfigValidationReport,
} from '../../lib/api';
import {
  ANTIGRAVITY_CLIENT_SECRET_PATH,
  type CONFIG_EDITOR_CATEGORIES,
  type ConfigEditorLeaf,
  type ConfigEditorModel,
  type ConfigPath,
  type ConfigSchema,
  checkConfigScalar,
  classifyConfigLeaf,
  configKeyLabel,
  configMinimum,
  configSettingName,
  configSettingText,
  getConfigSchemaVariants,
  getConfigValue,
  HIDDEN_URL_MARKER,
  isNullableConfigSchema,
  isRetiredSetting,
  OPAQUE_STORAGE_URL_SENTINEL,
  parseConfigPath,
  resolveConfigSchema,
  setConfigValue,
  unsetConfigValue,
} from '../../lib/configEditorModel';
import { exact } from '../../lib/numbers';
import {
  isJsonObject,
  isSameJson,
  type JsonObject,
  objectProperties,
} from './schema';

export const ADMIN_PROVIDERS_PATH = 'admin.auth.providers';
export const RECURRING_JOBS_PATH = 'scheduler.recurring_jobs';
const WIF_PATH = 'upstream_wif';

export const SECRET_PATHS = [
  'storage.url',
  'storage.pool.listener_url',
  ANTIGRAVITY_CLIENT_SECRET_PATH,
] as const;
export type SecretPath = (typeof SECRET_PATHS)[number];

export function isSecretPath(path: string): path is SecretPath {
  return (SECRET_PATHS as readonly string[]).includes(path);
}

export function pathContains(parent: string, path: string): boolean {
  return (
    path === parent ||
    path.startsWith(`${parent}.`) ||
    path.startsWith(`${parent}[`)
  );
}

// ─── Places ─────────────────────────────────────────────────────────────────

/** Side navigation. The first list writes the config file. */
export const CONFIG_PLACES = [
  { id: 'network', label: 'Network' },
  { id: 'data', label: 'Storage' },
  { id: 'scheduling', label: 'Scheduling' },
  { id: 'routing', label: 'Routing' },
  { id: 'identity', label: 'Sign-in' },
  { id: 'quota', label: 'Pricing' },
  { id: 'runtime', label: 'Runtime' },
] as const satisfies readonly {
  id: (typeof CONFIG_EDITOR_CATEGORIES)[number]['id'];
  label: string;
}[];

export const OTHER_PLACES = [
  { id: 'credentials', label: 'Provider credentials' },
  { id: 'history', label: 'History and backup' },
  { id: 'display', label: 'Display' },
] as const;

/** The places that work without permission to read the server settings. */
export function mayOpenPlace(
  id: OtherPlaceId,
  can: (permission: string) => boolean,
): boolean {
  if (id === 'credentials')
    return can('upstreams:read') || can('openai_org_credential:read');
  return id === 'display' || can('resources:export');
}

export type ConfigPlaceId = (typeof CONFIG_PLACES)[number]['id'];
export type OtherPlaceId = (typeof OTHER_PLACES)[number]['id'];
export type PlaceId = ConfigPlaceId | OtherPlaceId;

export function isConfigPlace(id: string): id is ConfigPlaceId {
  return CONFIG_PLACES.some((place) => place.id === id);
}

export function isPlace(id: string | undefined): id is PlaceId {
  return (
    id !== undefined &&
    (isConfigPlace(id) || OTHER_PLACES.some((place) => place.id === id))
  );
}

interface GroupMetadata {
  id: string;
  label: string;
  description?: string;
  /** Section IDs of the config model that this group shows. */
  sections: readonly string[];
  /** Rarely changed: closed behind a one-line summary until something is set. */
  quiet?: true;
}

const GROUPS: Record<ConfigPlaceId, readonly GroupMetadata[]> = {
  network: [
    {
      id: 'addresses',
      label: 'Addresses',
      sections: ['listener-endpoints', 'tls', 'openai-public-api'],
    },
    {
      id: 'request-limits',
      label: 'Size and time limits',
      sections: ['request-body-limits', 'timeouts'],
    },
  ],
  data: [
    {
      id: 'database',
      label: 'Where data is kept',
      sections: ['primary-storage'],
    },
    {
      id: 'database-pool',
      label: 'Database connections',
      sections: ['database-pool'],
      quiet: true,
    },
    {
      id: 'secrets-history',
      label: 'Secrets and history',
      sections: ['encryption', 'retention'],
    },
    {
      id: 'events',
      label: 'Updates between instances',
      sections: ['event-transport'],
      quiet: true,
    },
  ],
  scheduling: [
    {
      id: 'jobs',
      label: 'Background jobs',
      sections: ['recurring-jobs'],
    },
    {
      id: 'warm-up',
      label: 'Warm-up models',
      sections: ['warmup-models'],
    },
    {
      id: 'workers',
      label: 'Workers',
      sections: ['concurrency', 'dead-letter-retention'],
    },
    {
      id: 'scheduler-pool',
      label: 'Database connections for jobs',
      description: 'Used with PostgreSQL.',
      sections: ['separate-scheduler-pool'],
      quiet: true,
    },
  ],
  routing: [
    {
      id: 'stay',
      label: 'Staying on one upstream',
      sections: ['affinity', 'prompt-cache-shadow'],
    },
    {
      id: 'protect',
      label: 'Protecting upstreams',
      sections: ['bulkhead', 'circuit-breaker'],
    },
    {
      id: 'reservations',
      label: 'Cap reservations',
      sections: ['limit-reservations'],
    },
    {
      id: 'readings',
      label: 'Limit readings',
      sections: ['subscription-quota-freshness', 'writer-pipeline'],
    },
    {
      id: 'openai-compat',
      label: 'OpenAI options on ChatGPT subscriptions',
      description: 'Principals can override each one.',
      sections: ['openai-oauth-compat'],
      quiet: true,
    },
  ],
  identity: [
    {
      id: 'admin-sign-in',
      label: 'Admin sign-in',
      sections: ['admin-auth-providers'],
    },
    {
      id: 'client-sign-in',
      label: 'Client sign-in',
      sections: ['proxy-keys', 'proxy-federation'],
    },
    {
      id: 'provider-sign-in',
      label: 'Provider sign-in',
      sections: ['upstream-wif', 'anthropic-oauth'],
    },
  ],
  quota: [{ id: 'prices', label: 'Model prices', sections: ['price-catalog'] }],
  runtime: [
    {
      id: 'logs',
      label: 'Logs and privacy',
      sections: ['observability', 'runtime-paths'],
    },
    {
      id: 'plugins',
      label: 'Plugin limits',
      sections: ['wasmtime-behavior', 'wire-bounds'],
      quiet: true,
    },
    {
      id: 'plugin-memory',
      label: 'Plugin memory',
      sections: ['wasmtime-memory'],
      quiet: true,
    },
  ],
};

// ─── Rows ───────────────────────────────────────────────────────────────────

export type SettingRow =
  /** One value of the config file. */
  | { kind: 'value'; path: string; leaf: ConfigEditorLeaf }
  /** An optional block: on when the file has it, its settings follow. */
  | { kind: 'block'; path: string }
  /** The choice between alternative blocks, e.g. the database. */
  | { kind: 'choice'; path: string; block: string; variants: Variant[] }
  | { kind: 'job'; path: string; known: boolean }
  | { kind: 'providers'; path: string }
  /** A list of objects that is only readable here. */
  | { kind: 'list'; path: string }
  | { kind: 'wif'; path: string };

export interface Variant {
  kind: string;
  property: string;
  schema: ConfigSchema;
}

export interface SettingGroup extends GroupMetadata {
  rows: SettingRow[];
}

export function taggedVariants(
  root: ConfigSchema,
  schema: ConfigSchema,
): Variant[] {
  return getConfigSchemaVariants(root, schema).flatMap((variant) =>
    variant.tag
      ? [
          {
            kind: variant.tag.value,
            property: variant.tag.property,
            schema: variant.schema,
          },
        ]
      : [],
  );
}

const schemaPathCache = new WeakMap<
  ConfigSchema,
  Map<string, ConfigSchema | null>
>();

/** Every edit asks this of every setting, so each answer is worked out once. */
export function schemaAtPath(
  rootSchema: ConfigSchema,
  path: string,
): ConfigSchema | null {
  let paths = schemaPathCache.get(rootSchema);
  if (!paths) {
    paths = new Map();
    schemaPathCache.set(rootSchema, paths);
  }
  let found = paths.get(path);
  if (found === undefined) {
    found = findSchema(rootSchema, path);
    paths.set(path, found);
  }
  return found;
}

function findSchema(
  rootSchema: ConfigSchema,
  path: string,
): ConfigSchema | null {
  let current: ConfigSchema = rootSchema;
  for (const segment of parseConfigPath(path)) {
    const resolved = resolveConfigSchema(rootSchema, current);
    const candidates = [
      resolved,
      ...getConfigSchemaVariants(rootSchema, resolved).map(
        (variant) => variant.schema,
      ),
    ];
    let next: ConfigSchema | null = null;
    for (const candidate of candidates) {
      const concrete = resolveConfigSchema(rootSchema, candidate);
      const child =
        typeof segment === 'number'
          ? concrete.items
          : segment === '*'
            ? (concrete.additionalProperties ?? concrete.items)
            : isJsonObject(concrete.properties) &&
                isJsonObject(concrete.properties[segment])
              ? concrete.properties[segment]
              : concrete.additionalProperties;
      if (isJsonObject(child)) {
        next = child;
        break;
      }
    }
    if (!next) return null;
    current = next;
  }
  return current;
}

const optionalBlockCache = new WeakMap<ConfigSchema, Map<string, boolean>>();

/** Whether the path is an object that may be absent, such as `listener.tls`. */
function isOptionalBlock(rootSchema: ConfigSchema, path: string): boolean {
  let cache = optionalBlockCache.get(rootSchema);
  if (!cache) {
    cache = new Map();
    optionalBlockCache.set(rootSchema, cache);
  }
  const cached = cache.get(path);
  if (cached !== undefined) return cached;
  const node = schemaAtPath(rootSchema, path);
  const result =
    node !== null &&
    isNullableConfigSchema(rootSchema, node) &&
    getConfigSchemaVariants(rootSchema, node).some(
      (variant) =>
        Object.keys(objectProperties(rootSchema, variant.schema)).length > 0,
    );
  cache.set(path, result);
  return result;
}

function ancestorPaths(path: string): string[] {
  const parts = path.split('.');
  return parts.slice(1).map((_, index) => parts.slice(0, index + 1).join('.'));
}

/** False for keys of an alternative that `source` does not use. */
function belongsToChosenVariant(
  path: string,
  rootSchema: ConfigSchema,
  source: unknown,
): boolean {
  for (const ancestor of ancestorPaths(path)) {
    const node = schemaAtPath(rootSchema, ancestor);
    if (!node) return true;
    const variants = taggedVariants(
      rootSchema,
      resolveConfigSchema(rootSchema, node),
    );
    if (variants.length === 0) continue;
    const chosen = getConfigValue(
      source,
      `${ancestor}.${variants[0]?.property}`,
    );
    const variant = variants.find((candidate) => candidate.kind === chosen);
    if (!variant) continue;
    const key = path.slice(ancestor.length + 1).split(/[.[]/)[0];
    const has = ({ schema }: Variant) =>
      key !== undefined && key in objectProperties(rootSchema, schema);
    // A key no alternative knows belongs to none of the others.
    if (!has(variant) && variants.some(has)) return false;
  }
  return true;
}

function rowsForLeaves(
  leaves: readonly ConfigEditorLeaf[],
  rootSchema: ConfigSchema,
  source: JsonObject,
): SettingRow[] {
  const rows = new Map<string, SettingRow>();
  const add = (row: SettingRow) => {
    if (!rows.has(row.path)) rows.set(row.path, row);
  };
  for (const leaf of leaves) {
    const path = leaf.pathString;
    if (pathContains(RECURRING_JOBS_PATH, path)) {
      const key = path.slice(RECURRING_JOBS_PATH.length + 1).split('.')[0];
      if (key && key !== '*')
        add({
          kind: 'job',
          path: `${RECURRING_JOBS_PATH}.${key}`,
          // Every built-in job has defaults; the schema allows any name.
          known: leaf.defaultValue !== undefined,
        });
      continue;
    }
    if (pathContains(ADMIN_PROVIDERS_PATH, path)) {
      add({ kind: 'providers', path: ADMIN_PROVIDERS_PATH });
      continue;
    }
    if (pathContains(WIF_PATH, path)) {
      add({ kind: 'wif', path: WIF_PATH });
      continue;
    }
    if (
      !leaf.active ||
      isRetiredSetting(leaf) ||
      !belongsToChosenVariant(path, rootSchema, source)
    )
      continue;
    const listEnd = path.search(/\.\*|\[\d/);
    if (listEnd > 0) {
      add({ kind: 'list', path: path.slice(0, listEnd) });
      continue;
    }
    let hidden = false;
    for (const ancestor of ancestorPaths(path)) {
      if (!isOptionalBlock(rootSchema, ancestor)) continue;
      add({ kind: 'block', path: ancestor });
      if (!isJsonObject(getConfigValue(source, ancestor))) hidden = true;
    }
    if (hidden) continue;
    const block = path.slice(0, path.lastIndexOf('.'));
    const blockSchema = block ? schemaAtPath(rootSchema, block) : null;
    const variants = blockSchema
      ? taggedVariants(rootSchema, resolveConfigSchema(rootSchema, blockSchema))
      : [];
    add(
      variants[0] && path === `${block}.${variants[0].property}`
        ? { kind: 'choice', path, block, variants }
        : { kind: 'value', path, leaf },
    );
  }
  return [...rows.values()].sort(
    (left, right) =>
      configSettingText(left.path).order -
        configSettingText(right.path).order ||
      left.path.localeCompare(right.path),
  );
}

/** The groups and rows of one place, in reading order. */
export function buildGroups(
  model: ConfigEditorModel,
  rootSchema: ConfigSchema,
  place: ConfigPlaceId,
): SettingGroup[] {
  const groups: SettingGroup[] = GROUPS[place].map((group) => {
    const leaves = model.leaves.filter(
      (leaf) =>
        leaf.sectionId !== null && group.sections.includes(leaf.sectionId),
    );
    const rows = rowsForLeaves(leaves, rootSchema, model.source);
    // An empty provider list has no leaves, yet needs its Add button.
    if (group.sections.includes('admin-auth-providers') && rows.length === 0)
      rows.push({ kind: 'providers', path: ADMIN_PROVIDERS_PATH });
    return { ...group, rows };
  });
  const rest = model.unassigned.leaves.filter(
    (leaf) => leaf.categoryId === place,
  );
  const unknown = rest.some((leaf) => leaf.unknown);
  groups.push({
    id: 'other',
    label: 'Other settings',
    description: unknown
      ? 'cc-lb does not know these keys. They stay in the file until you remove them, and the file does not pass the check with them.'
      : undefined,
    sections: [],
    rows: rowsForLeaves(rest, rootSchema, model.source),
  });
  return groups.filter((group) => group.rows.length > 0);
}

/** The row that shows a config path: itself or its closest visible parent. */
export function rowForPath(
  groups: readonly SettingGroup[],
  path: string,
): SettingRow | null {
  let best: SettingRow | null = null;
  let bestLength = 0;
  for (const { rows } of groups)
    for (const row of rows) {
      const own = pathContains(row.path, path)
        ? row.path
        : row.kind === 'choice' && pathContains(row.block, path)
          ? row.block
          : '';
      if (own.length <= bestLength) continue;
      best = row;
      bestLength = own.length;
    }
  return best;
}

// ─── Values ─────────────────────────────────────────────────────────────────

export interface ScalarInfo {
  type: 'boolean' | 'enum' | 'number' | 'strings' | 'text' | 'unknown';
  integer: boolean;
  minimum?: number;
  maximum?: number;
  required: boolean;
  /** The server reads the text as a URL, so it cannot be empty. */
  uri?: boolean;
  options: readonly (string | number)[];
  description?: string;
}

const scalarCache = new WeakMap<ConfigSchema, ScalarInfo>();

export function scalarInfo(
  rootSchema: ConfigSchema,
  schema: ConfigSchema,
): ScalarInfo {
  const cached = scalarCache.get(schema);
  if (cached) return cached;
  const resolved = resolveConfigSchema(rootSchema, schema);
  const variants = getConfigSchemaVariants(rootSchema, resolved).map(
    (variant) => variant.schema,
  );
  // A merged leaf can list an inferred bare type before the declared one;
  // the branch with bounds is the declared one.
  const concrete =
    variants.find(
      (variant) =>
        typeof variant.minimum === 'number' ||
        typeof variant.maximum === 'number',
    ) ??
    variants[0] ??
    resolved;
  const types = Array.isArray(concrete.type) ? concrete.type : [concrete.type];
  const options = [
    ...new Set(
      [concrete, ...variants].flatMap((candidate) => [
        ...(Array.isArray(candidate.enum) ? candidate.enum : []),
        ...(candidate.const === undefined ? [] : [candidate.const]),
      ]),
    ),
  ].filter(
    (option): option is string | number =>
      typeof option === 'string' || typeof option === 'number',
  );
  const items = isJsonObject(concrete.items)
    ? resolveConfigSchema(rootSchema, concrete.items)
    : {};
  const type = types.includes('boolean')
    ? 'boolean'
    : options.length > 0
      ? 'enum'
      : types.includes('integer') || types.includes('number')
        ? 'number'
        : types.includes('array') && items.type === 'string'
          ? 'strings'
          : types.includes('string')
            ? 'text'
            : 'unknown';
  const description = [concrete.description, resolved.description].find(
    (text): text is string => typeof text === 'string',
  );
  const info: ScalarInfo = {
    type,
    integer: types.includes('integer'),
    minimum:
      typeof concrete.minimum === 'number' ? concrete.minimum : undefined,
    maximum:
      typeof concrete.maximum === 'number' ? concrete.maximum : undefined,
    required: typeof concrete.minLength === 'number' && concrete.minLength >= 1,
    uri: concrete.format === 'uri',
    options,
    description,
  };
  scalarCache.set(schema, info);
  return info;
}

/** What is wrong with a web address, by the rules cc-lb works with. */
function webUrlError(
  path: string,
  info: ScalarInfo,
  value: string,
): string | null {
  const text = value.trim();
  const isProxyUrl = path === 'listener.public_proxy_url';
  // Where the server takes any text, an empty one turns the setting off.
  if (text === '' && !info.uri && !isProxyUrl) return null;
  // The exporter has no TLS, but takes more than URLs; the server checks those.
  if (path === 'observability.otlp_endpoint')
    return /\s|^https:/i.test(text)
      ? 'Enter a URL starting with http://.'
      : null;
  // An app may be called back at an address of its own scheme.
  if (path.endsWith('redirect_uri') && !/\s/.test(text) && URL.canParse(text))
    return null;
  if (/\s/.test(text) || !/^https?:\/\/[^/]/i.test(text) || !URL.canParse(text))
    return 'Enter a full URL, starting with https:// or http://.';
  if (!isProxyUrl) return null;
  const { username, password } = new URL(text);
  if (username || password) return 'Leave out the user name and password.';
  if (/[?#]/.test(text)) return 'Leave out everything from “?” or “#” on.';
  return /[[\]{}]/.test(text.replace(/^https?:\/\/[^/]*/i, ''))
    ? 'Leave out brackets in the path.'
    : null;
}

/** The same for a new database URL, which is never part of the draft. */
export function secretError(
  path: SecretPath,
  secret: string | null,
): string | null {
  if (secret === null || path === ANTIGRAVITY_CLIENT_SECRET_PATH) return null;
  const text = secret.trim();
  return /^postgres(ql)?:\/\/[^/?#]/i.test(text) && URL.canParse(text)
    ? null
    : 'Enter a full URL, starting with postgres://.';
}

/** The draft keeps "the stored secret", as after a restore, but none is stored. */
export function isSecretMissing(
  data: ConfigEditorResponse,
  value: JsonObject,
  path: string,
): boolean {
  return (
    isSecretPath(path) &&
    getConfigValue(value, path) === OPAQUE_STORAGE_URL_SENTINEL &&
    !getConfigValue(data.file_config, path)
  );
}

/** What is wrong with a secret of the draft. */
export function secretProblem(
  data: ConfigEditorResponse,
  value: JsonObject,
  path: SecretPath,
  replacement: string | null,
): string | null {
  return replacement === null && isSecretMissing(data, value, path)
    ? 'Enter a value.'
    : secretError(path, replacement);
}

/** Where a value holds the marker of a hidden URL. */
export function hiddenUrlPaths(
  value: unknown,
  path: ConfigPath = [],
): ConfigPath[] {
  if (value === HIDDEN_URL_MARKER) return [path];
  if (Array.isArray(value))
    return value.flatMap((item, index) =>
      hiddenUrlPaths(item, [...path, index]),
    );
  return isJsonObject(value)
    ? Object.entries(value).flatMap(([key, item]) =>
        hiddenUrlPaths(item, [...path, key]),
      )
    : [];
}

/** The value to show or edit: a hidden URL is an empty text. */
export function withoutHiddenUrls(value: unknown): unknown {
  return hiddenUrlPaths(value).reduce<unknown>(
    (shown, path) => setConfigValue(shown, path, ''),
    value,
  );
}

/** The range cc-lb works with; the schema alone allows more. */
export function boundsOf(
  path: string,
  { type, minimum, maximum }: ScalarInfo,
): { minimum?: number; maximum?: number } {
  if (type !== 'number') return {};
  const working = configMinimum(path);
  return {
    minimum:
      working === undefined ? minimum : Math.max(working, minimum ?? working),
    maximum,
  };
}

/** The checks that need no server. Null when the value can be sent. */
export function localError(
  path: string,
  info: ScalarInfo,
  value: unknown,
  locale: string,
): string | null {
  if (isSecretPath(path)) return null;
  if (hiddenUrlPaths(value).length > 0) return 'Enter a value.';
  if (info.type === 'number') {
    const { minimum, maximum } = boundsOf(path, info);
    // Bounds are named in the units the value is typed in.
    if (typeof value === 'number') {
      if (minimum !== undefined && value < minimum)
        return `Enter ${formatBound(path, minimum, locale)} or more.`;
      if (maximum !== undefined && value > maximum)
        return `Enter ${formatBound(path, maximum, locale)} or less.`;
    }
    return checkConfigScalar(value, {
      kind: info.integer ? 'integer' : 'number',
    });
  }
  if (info.type !== 'text') return null;
  const options = configSettingText(path).text?.options;
  if (options)
    return typeof value !== 'string' ||
      Object.hasOwn(options, value) ||
      (path.endsWith('.sslmode') &&
        Object.hasOwn(options, value.toLowerCase().replaceAll('_', '-')))
      ? null
      : 'Choose one of the listed values.';
  const { presentation } = classifyConfigLeaf(path, 'string');
  if (presentation === 'url' && typeof value === 'string')
    return webUrlError(path, info, value);
  return checkConfigScalar(
    value,
    presentation === 'address'
      ? { kind: 'address' }
      : {
          kind: 'string',
          // The server opens or reads these at startup. Without a cache file
          // it only downloads the prices again.
          required:
            info.required ||
            presentation === 'env' ||
            (presentation === 'path' && path !== 'price_catalog.cache_path'),
        },
  );
}

const blank = (value: unknown) =>
  value === undefined ||
  value === null ||
  (typeof value === 'string' && value.trim() === '') ||
  (Array.isArray(value) && value.every(blank));

/** The server's rule for a Cloudflare Access team domain. */
function isHttpsOrigin(text: string): boolean {
  if (/[?#@\s]/.test(text) || !URL.canParse(text)) return false;
  const { protocol, pathname } = new URL(text);
  return protocol === 'https:' && pathname === '/';
}

export interface ProviderError {
  /** The field it belongs to. */
  path: string;
  message: string;
  missing: boolean;
}

/** What the server would refuse in the list of sign-in providers. */
export function providerErrors(
  rootSchema: ConfigSchema,
  value: unknown,
): ProviderError[] {
  const providers = getConfigValue(value, ADMIN_PROVIDERS_PATH);
  const list = schemaAtPath(rootSchema, ADMIN_PROVIDERS_PATH);
  if (!Array.isArray(providers) || !isJsonObject(list?.items)) return [];
  const variants = taggedVariants(
    rootSchema,
    resolveConfigSchema(rootSchema, list.items),
  );
  const names = providers.map((provider) =>
    isJsonObject(provider) && typeof provider.id === 'string'
      ? provider.id.trim()
      : '',
  );
  return providers.flatMap((provider, index) => {
    if (!isJsonObject(provider)) return [];
    const own = `${ADMIN_PROVIDERS_PATH}[${index}]`;
    const errors: ProviderError[] = [];
    const required = variants.find(
      (variant) => variant.kind === provider[variant.property],
    )?.schema.required;
    for (const key of Array.isArray(required) ? required : [])
      if (blank(provider[key]))
        errors.push({
          path: `${own}.${key}`,
          message: 'Enter a value.',
          missing: true,
        });
    if (names[index] && names.indexOf(names[index]) < index)
      errors.push({
        path: `${own}.id`,
        message: 'Another provider has this name.',
        missing: false,
      });
    const { team_domain: domain, header, token_env: variable } = provider;
    if (typeof variable === 'string' && blank(variable))
      errors.push({
        path: `${own}.token_env`,
        message: 'Enter a value.',
        missing: true,
      });
    if (typeof domain === 'string' && !blank(domain) && !isHttpsOrigin(domain))
      errors.push({
        path: `${own}.team_domain`,
        message: 'Enter https:// and the domain, without a path.',
        missing: false,
      });
    if (
      typeof header === 'string' &&
      !/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(header)
    )
      errors.push({
        path: `${own}.header`,
        message: 'Enter the name of an HTTP header.',
        missing: false,
      });
    return errors;
  });
}

export interface UnitOption {
  value: string;
  label: string;
  factor: number;
}

const SECOND_UNITS: readonly UnitOption[] = [
  { value: 'seconds', label: 'seconds', factor: 1 },
  { value: 'minutes', label: 'minutes', factor: 60 },
  { value: 'hours', label: 'hours', factor: 3_600 },
  { value: 'days', label: 'days', factor: 86_400 },
];

/** Units a value may be typed in, smallest first; the first is the stored one. */
export const UNIT_OPTIONS: Readonly<
  Record<'ms' | 'secs' | 'days' | 'bytes', readonly UnitOption[]>
> = {
  ms: [
    { value: 'ms', label: 'milliseconds', factor: 1 },
    { value: 'seconds', label: 'seconds', factor: 1_000 },
  ],
  secs: SECOND_UNITS,
  days: [{ value: 'days', label: 'days', factor: 1 }],
  bytes: [
    { value: 'bytes', label: 'bytes', factor: 1 },
    { value: 'kib', label: 'KiB', factor: 1_024 },
    { value: 'mib', label: 'MiB', factor: 1_024 ** 2 },
    { value: 'gib', label: 'GiB', factor: 1_024 ** 3 },
  ],
};

/** The largest unit that shows the value without rounding it. */
export function naturalUnit(
  value: number,
  units: readonly UnitOption[],
): UnitOption | undefined {
  return (
    units
      .filter((unit) => value !== 0 && Number.isInteger(value / unit.factor))
      .at(-1) ?? units[0]
  );
}

/** One amount in the largest unit that needs no rounding. */
function formatAmount(
  value: number,
  units: readonly UnitOption[],
  locale: string,
): string {
  const unit = naturalUnit(value, units);
  return `${new Intl.NumberFormat(locale, { maximumFractionDigits: 20 }).format(value / (unit?.factor ?? 1))} ${unit?.label ?? ''}`;
}

function formatDuration(seconds: number, locale: string): string {
  if (seconds === 0) return '0 seconds';
  const parts: string[] = [];
  let rest = seconds;
  for (const unit of [...SECOND_UNITS].reverse()) {
    const amount = unit.factor === 1 ? rest : Math.floor(rest / unit.factor);
    if (amount === 0) continue;
    rest -= amount * unit.factor;
    parts.push(
      `${new Intl.NumberFormat(locale).format(amount)} ${amount === 1 ? unit.label.slice(0, -1) : unit.label}`,
    );
  }
  return parts.join(' ');
}

/** How often a job runs: "Every 5 minutes", "Every minute". */
export function formatInterval(
  path: string,
  seconds: unknown,
  locale: string,
): string {
  // The scheduler takes 0 for 1.
  const unit = SECOND_UNITS.find(({ factor }) => factor === (seconds || 1));
  return `Every ${unit ? unit.label.slice(0, -1) : formatSetting(path, seconds, locale)}`;
}

/** A number of this setting with its unit, without the words zero may have. */
export function formatBound(
  path: string,
  value: number,
  locale: string,
): string {
  const { unit } = classifyConfigLeaf(path, 'integer');
  // Not a valid value; it reads the way it was typed.
  if (unit && (value < 0 || (unit === 'days' && value === 0)))
    return formatAmount(value, UNIT_OPTIONS[unit], locale);
  if (unit === 'secs') return formatDuration(value, locale);
  if (unit === 'days') return formatDuration(value * 86_400, locale);
  if (unit === 'ms')
    return value < 1_000
      ? `${value} ms`
      : formatDuration(value / 1_000, locale);
  if (unit === 'bytes') return formatAmount(value, UNIT_OPTIONS.bytes, locale);
  return value < 0
    ? new Intl.NumberFormat(locale).format(value)
    : exact(value, { locale });
}

/** A stored value in words: "10 minutes", "32 MiB", "On". Never rounded. */
export function formatSetting(
  path: string,
  value: unknown,
  locale: string,
): string {
  if (value === undefined || value === null) return 'Not set';
  const { text } = configSettingText(path);
  if (typeof value === 'boolean')
    return (text?.inverted ? !value : value) ? 'On' : 'Off';
  if (typeof value === 'number')
    return value === 0 && text?.zero?.label
      ? text.zero.label
      : formatBound(path, value, locale);
  if (typeof value === 'string') {
    if (value === '') return 'Empty';
    if (text?.choices) return text.choices.options[value] ?? value;
    return text?.options
      ? (text.options[value] ?? configKeyLabel(value))
      : value;
  }
  if (Array.isArray(value)) {
    if (value.length === 0) return 'None';
    if (value.every((item) => typeof item === 'string'))
      return value.length <= 3
        ? value.join(', ')
        : `${value.slice(0, 2).join(', ')} and ${value.length - 2} more`;
    return `${value.length} in the file`;
  }
  return 'On';
}

export function overrideForPath(
  overrides: readonly ConfigOverrideInfo[],
  path: string,
): ConfigOverrideInfo | undefined {
  return overrides.find(
    (override) =>
      pathContains(override.path, path) || pathContains(path, override.path),
  );
}

export function overrideSource(override: ConfigOverrideInfo): string {
  return override.source === 'cli'
    ? `the ${override.name} option`
    : `the ${override.name} variable`;
}

/** The server may add or drop a URL's last slash; that is not a difference. */
function sameValue(left: unknown, right: unknown): boolean {
  if (typeof left === 'string' && typeof right === 'string')
    return left.replace(/\/$/, '') === right.replace(/\/$/, '');
  return isSameJson(left ?? null, right ?? null);
}

export interface SettingReading {
  /** In the edited file; undefined when the setting is left out. */
  draft: unknown;
  /** In the config file on disk. */
  file: unknown;
  /** What cc-lb uses when the file leaves the setting out. */
  fallback: unknown;
  /** What the running process uses. */
  running: unknown;
  /** The value to show: the draft's, else the fallback. */
  shown: unknown;
  changed: boolean;
  isDefault: boolean;
  override?: ConfigOverrideInfo;
  /** The file on disk already differs from the running process. */
  awaitingRestart: boolean;
}

/** Everything a row says about one path. */
export function readSetting(
  data: ConfigEditorResponse,
  value: JsonObject,
  path: string,
): SettingReading {
  const unset = (raw: unknown) =>
    raw === null || (path === ANTIGRAVITY_CLIENT_SECRET_PATH && raw === '')
      ? undefined
      : raw;
  const draft = unset(getConfigValue(value, path));
  const file = unset(getConfigValue(data.file_config, path));
  const defaults = unset(getConfigValue(data.default_config, path));
  const running = unset(getConfigValue(data.effective_config, path));
  const override = overrideForPath(data.overrides, path);
  // Without a file value the running one is the built-in default, also for
  // keys the default config does not spell out.
  const fallback =
    defaults ??
    (file === undefined && !override ? running : undefined) ??
    unset(schemaAtPath(data.schema, path)?.default ?? null);
  return {
    draft,
    file,
    fallback,
    running,
    shown: draft ?? fallback,
    changed: !isSameJson(draft ?? null, file ?? null),
    isDefault: draft === undefined,
    override,
    awaitingRestart:
      !override &&
      !isSecretPath(path) &&
      (file !== undefined || defaults !== undefined) &&
      !sameValue(file ?? defaults, running),
  };
}

/** Why changing this setting needs a second look; null for most. */
export function settingRisk(path: string, value?: unknown): string | null {
  const { text } = configSettingText(path);
  const { dangerImpact, safeValue } = classifyConfigLeaf(path);
  return (
    (value === 0 ? text?.zero?.risk : undefined) ??
    (text?.choices &&
    typeof value === 'string' &&
    !Object.hasOwn(text.choices.options, value)
      ? text.choices.risk
      : undefined) ??
    (safeValue !== undefined && value === safeValue ? null : dangerImpact)
  );
}

// ─── Changes ────────────────────────────────────────────────────────────────

export interface SettingChange {
  path: string;
  name: string;
  place: ConfigPlaceId;
  before: unknown;
  after: unknown;
  /** Used where a side leaves the setting out. */
  fallback: unknown;
  secret: boolean;
  /** A hidden value is said to stay, but the file has none. */
  missing: boolean;
  /** Why this change needs a second look; null for an ordinary one. */
  risk: string | null;
  /** Set outside the file, so the file's value has no effect. */
  override?: ConfigOverrideInfo;
}

/** Paths whose values differ, one per thing a person would call a change. */
export function changedPaths(
  rootSchema: ConfigSchema,
  before: unknown,
  after: unknown,
  path = '',
): string[] {
  const left = before ?? undefined;
  const right = after ?? undefined;
  const isBlock =
    path !== ADMIN_PROVIDERS_PATH &&
    [left, right].every((side) => side === undefined || isJsonObject(side)) &&
    (left !== undefined || right !== undefined);
  if (!isBlock) return isSameJson(left ?? null, right ?? null) ? [] : [path];
  const changes: string[] = [];
  if (
    path !== '' &&
    (left === undefined) !== (right === undefined) &&
    isOptionalBlock(rootSchema, path)
  )
    changes.push(path);
  const leftObject = isJsonObject(left) ? left : {};
  const rightObject = isJsonObject(right) ? right : {};
  for (const key of new Set([
    ...Object.keys(leftObject),
    ...Object.keys(rightObject),
  ]))
    changes.push(
      ...changedPaths(
        rootSchema,
        leftObject[key],
        rightObject[key],
        path ? `${path}.${key}` : key,
      ),
    );
  return changes;
}

/** One path of the file and of the draft, side by side. */
export function describeChange(
  data: ConfigEditorResponse,
  value: JsonObject,
  path: string,
): SettingChange {
  const classification = classifyConfigLeaf(path);
  const { draft, fallback, override } = readSetting(data, value, path);
  return {
    path,
    name: configSettingName(path),
    place: isConfigPlace(classification.categoryId)
      ? classification.categoryId
      : 'runtime',
    before: getConfigValue(data.file_config, path),
    after: getConfigValue(value, path),
    fallback,
    secret: isSecretPath(path) || Boolean(override?.sensitive),
    missing:
      isSecretMissing(data, value, path) ||
      hiddenUrlPaths(getConfigValue(value, path)).length > 0,
    risk: settingRisk(path, draft ?? fallback),
    override,
  };
}

/** Everything the draft would change in the config file, risky ones first. */
export function listChanges(
  data: ConfigEditorResponse,
  value: JsonObject,
  replacements: Readonly<Record<SecretPath, string | null>>,
): SettingChange[] {
  // Another database takes the settings of the old one with it.
  const paths = new Set(
    changedPaths(data.schema, data.file_config, value).filter((path) =>
      belongsToChosenVariant(path, data.schema, value),
    ),
  );
  for (const path of SECRET_PATHS)
    if (replacements[path] !== null) paths.add(path);
  const placeOrder = CONFIG_PLACES.map((place) => place.id as string);
  return [...paths]
    .map((path) => describeChange(data, value, path))
    .sort(
      (left, right) =>
        Number(right.risk !== null) - Number(left.risk !== null) ||
        placeOrder.indexOf(left.place) - placeOrder.indexOf(right.place) ||
        configSettingText(left.path).order -
          configSettingText(right.path).order,
    );
}

/** Puts my edits (`base` to `mine`) on top of a newer version. */
export function rebase(
  rootSchema: ConfigSchema,
  base: JsonObject,
  mine: JsonObject,
  latest: JsonObject,
): { value: JsonObject; conflicts: string[] } {
  const conflicts: string[] = [];
  let value: unknown = latest;
  for (const path of changedPaths(rootSchema, base, mine)) {
    const theirs = getConfigValue(latest, path);
    const my = getConfigValue(mine, path);
    if (
      !isSameJson(theirs ?? null, getConfigValue(base, path) ?? null) &&
      !isSameJson(theirs ?? null, my ?? null)
    )
      conflicts.push(path);
    value =
      my === undefined || my === null
        ? unsetConfigValue(value, path)
        : setConfigValue(value, path, my);
  }
  return { value: value as JsonObject, conflicts };
}

/** Saved settings the running process does not use yet. */
export function countAwaitingRestart(
  data: ConfigEditorResponse,
  model: ConfigEditorModel,
): number {
  return model.leaves.filter(
    (leaf) =>
      leaf.active &&
      !leaf.unknown &&
      !leaf.pathString.includes('*') &&
      readSetting(data, data.file_config, leaf.pathString).awaitingRestart,
  ).length;
}

// ─── Validation reports ─────────────────────────────────────────────────────

export function reportIssues(
  report: ConfigValidationReport | null,
): ConfigValidationIssue[] {
  if (!report) return [];
  const unique = new Map<string, ConfigValidationIssue>();
  for (const issue of [
    ...report.file.issues,
    ...report.effective.issues,
    ...report.filesystem,
    ...report.overrides,
  ]) {
    // The setting and its change say in plain words what sets it instead.
    if (issue.code === 'active_override' && issue.severity === 'warning')
      continue;
    const key = [issue.severity, issue.path, issue.code, issue.message].join(
      '\u0000',
    );
    if (!unique.has(key)) unique.set(key, issue);
  }
  return [...unique.values()].sort(
    (left, right) =>
      Number(right.severity === 'error') - Number(left.severity === 'error'),
  );
}

export function reportIsValid(report: ConfigValidationReport | null): boolean {
  return Boolean(
    report?.file.valid &&
      report.effective.valid &&
      !report.filesystem.some((issue) => issue.severity === 'error'),
  );
}

// ─── Search ─────────────────────────────────────────────────────────────────

export interface SettingSearchResult {
  /** Unique; a config path for config settings. */
  key: string;
  label: string;
  breadcrumb: string;
  place: PlaceId;
  /** Opened and focused after the jump. */
  path?: string;
}

interface OtherSetting extends SettingSearchResult {
  place: OtherPlaceId;
  words: string;
}

/** Settings outside the config file. */
export const OTHER_SETTINGS: readonly OtherSetting[] = [
  {
    key: 'display.locale',
    label: 'Date and number format',
    breadcrumb: 'Display',
    place: 'display',
    words: 'locale language region dates numbers localization',
  },
  {
    key: 'display.timezone',
    label: 'Time zone',
    breadcrumb: 'Display',
    place: 'display',
    words: 'timezone clock utc localization',
  },
  {
    key: 'credentials.wif',
    label: 'Workload identities',
    breadcrumb: 'Provider credentials',
    place: 'credentials',
    words: 'wif upstream_wif federation kubernetes',
  },
  {
    key: 'credentials.openai',
    label: 'OpenAI reporting keys',
    breadcrumb: 'Provider credentials',
    place: 'credentials',
    words: 'organization admin key sk-admin usage cost',
  },
  {
    key: 'history.file',
    label: 'Config file',
    breadcrumb: 'History and backup',
    place: 'history',
    words: 'toml download validate path revision',
  },
  {
    key: 'history.saves',
    label: 'Saved versions',
    breadcrumb: 'History and backup',
    place: 'history',
    words: 'revision history config',
  },
  {
    key: 'history.export',
    label: 'Export configuration',
    breadcrumb: 'History and backup',
    place: 'history',
    words: 'backup snapshot json database data',
  },
];

/** The names a job's fields have inside its row. */
export const JOB_FIELD_LABELS: Readonly<Record<string, string>> = {
  enabled: 'Runs',
  interval_secs: 'Every',
  jitter_secs: 'Random delay up to',
};

/** A row of the config file, or a field that is edited inside one. */
export interface SettingIndexEntry {
  /** The row that shows it. */
  row: string;
  path: string;
  label: string;
  place: ConfigPlaceId;
  placeLabel: string;
  group: string;
  /** Config keys and other names that find it. */
  words: string[];
}

const settingIndexCache = new WeakMap<
  ConfigEditorModel,
  readonly SettingIndexEntry[]
>();

/** What Settings search and the command palette look through. */
export function indexSettings(
  model: ConfigEditorModel,
  rootSchema: ConfigSchema,
): readonly SettingIndexEntry[] {
  const cached = settingIndexCache.get(model);
  if (cached) return cached;
  const index: SettingIndexEntry[] = [];
  for (const { id: place, label: placeLabel } of CONFIG_PLACES) {
    const groups = buildGroups(model, rootSchema, place);
    const groupOf = new Map(
      groups.flatMap(({ label, rows }) =>
        rows.map((row) => [row.path, label] as const),
      ),
    );
    // A list such as the federation rules has one name for its many fields:
    // that is one entry, found by any of their keys.
    const entries = new Map<string, SettingIndexEntry>();
    const add = (row: string, path: string) => {
      const label = configSettingName(path);
      const key = path.split('.').at(-1) ?? '';
      const words = [path, configKeyLabel(key)];
      if (path !== row && pathContains(RECURRING_JOBS_PATH, path))
        words.push(JOB_FIELD_LABELS[key] ?? '');
      const known = entries.get(`${row}\u0000${label}`);
      if (known) known.words.push(...words);
      else
        entries.set(`${row}\u0000${label}`, {
          row,
          path,
          label,
          place,
          placeLabel,
          group: groupOf.get(row) ?? '',
          words,
        });
    };
    for (const row of groupOf.keys()) add(row, row);
    for (const leaf of model.leaves) {
      if (leaf.categoryId !== place || !leaf.active || isRetiredSetting(leaf))
        continue;
      const row = rowForPath(groups, leaf.pathString);
      if (row && row.path !== leaf.pathString) add(row.path, leaf.pathString);
    }
    index.push(...entries.values());
  }
  settingIndexCache.set(model, index);
  return index;
}

export function searchSettings(
  model: ConfigEditorModel | null,
  rootSchema: ConfigSchema | null,
  query: string,
): SettingSearchResult[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [];
  const rankOf = (texts: readonly (string | undefined)[]) =>
    texts.findIndex((text) => text?.toLowerCase().includes(needle));
  const hits: { rank: number; result: SettingSearchResult }[] = [];
  const rowRanks = new Map<string, number>();
  for (const entry of model && rootSchema
    ? indexSettings(model, rootSchema)
    : []) {
    const { row, path, label, place, placeLabel, group, words } = entry;
    const rank = rankOf([
      label,
      words.join(' '),
      `${placeLabel} ${group}`,
      configSettingText(path).text?.help,
    ]);
    if (rank < 0) continue;
    // A field inside a row that is found as well would only repeat it.
    if (path === row) rowRanks.set(row, rank);
    else if ((rowRanks.get(row) ?? Number.POSITIVE_INFINITY) <= rank) continue;
    hits.push({
      rank,
      result: {
        key: path,
        label,
        breadcrumb: `${placeLabel}, ${group}`,
        place,
        path,
      },
    });
  }
  for (const { words, ...result } of OTHER_SETTINGS) {
    const rank = rankOf([result.label, words, result.breadcrumb]);
    if (rank >= 0) hits.push({ rank, result });
  }
  return hits
    .sort((left, right) => left.rank - right.rank)
    .slice(0, 24)
    .map((hit) => hit.result);
}
