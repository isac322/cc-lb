import type { AuditCategory } from '../../lib/api';

export interface AuditEntryLike {
  request_id: string;
  ts?: number | null;
  ts_ms?: number | null;
  principal_id?: string | null;
  route?: string | null;
  upstream?: string | null;
  status: number;
  actor?: string | null;
  actor_authority?: string | null;
  actor_subject?: string | null;
  actor_kind?: string | null;
  actor_email?: string | null;
  admin_action?: string | null;
  payload?: Record<string, unknown> | null;
}

export type AuditTypeFilter = AuditCategory | 'all';

export const AUDIT_TYPE_FILTERS = ['write', 'read', 'auth', 'all'] as const;

export const AUDIT_TYPE_LABEL: Record<AuditTypeFilter, string> = {
  write: 'Changes',
  read: 'Reads',
  auth: 'Sign-ins',
  all: 'All',
};

/** One entry of the type, for the inspector. */
export const AUDIT_CATEGORY_LABEL: Record<AuditCategory, string> = {
  write: 'Change',
  read: 'Read',
  auth: 'Sign-in',
};

export interface ParsedAction {
  name: string;
  params: Array<[string, string]>;
}

/** Splits `upstream_update(id=…, fields=a,b)` into its name and parameters. */
export function parseAuditAction(entry: AuditEntryLike): ParsedAction {
  const raw = entry.admin_action ?? '';
  const match = /^([^(]+)\((.*)\)$/s.exec(raw);
  if (!match) return { name: raw, params: [] };
  const params: Array<[string, string]> = [];
  for (const part of (match[2] ?? '').split(/, (?=[A-Za-z_]+=)/)) {
    const eq = part.indexOf('=');
    if (eq <= 0) continue;
    params.push([part.slice(0, eq), part.slice(eq + 1)]);
  }
  return { name: match[1] ?? raw, params };
}

// Past tense for the verbs the server uses in action names.
const PAST_TENSE: Record<string, string> = {
  add: 'added',
  apply: 'applied',
  attempt: 'attempted',
  claim: 'claimed',
  clean: 'cleaned',
  complete: 'completed',
  create: 'created',
  delete: 'deleted',
  disable: 'disabled',
  discard: 'discarded',
  download: 'downloaded',
  enable: 'enabled',
  export: 'exported',
  fire: 'fired',
  import: 'imported',
  install: 'installed',
  issue: 'issued',
  list: 'listed',
  poll: 'polled',
  put: 'saved',
  query: 'queried',
  read: 'read',
  refresh: 'refreshed',
  remove: 'removed',
  rename: 'renamed',
  reorder: 'reordered',
  reset: 'reset',
  restore: 'restored',
  retire: 'retired',
  revoke: 'revoked',
  rotate: 'rotated',
  save: 'saved',
  start: 'started',
  unlink: 'unlinked',
  update: 'updated',
  upload: 'uploaded',
  validate: 'validated',
};

// A trailing outcome word already carries the tense ("Config save failed").
const OUTCOME: Record<string, string> = {
  attempt: 'attempt',
  failed: 'failed',
  failure: 'failed',
  success: 'succeeded',
};

const WORD: Record<string, string> = {
  api: 'API',
  auth: 'Authentication',
  authz: 'Authorization',
  id: 'ID',
  oauth: 'OAuth',
  pnl: 'PnL',
  sha256: 'SHA-256',
  wasm: 'WASM',
  wif: 'WIF',
};

// Names whose words do not read as an event.
const TITLE: Record<string, string> = {
  default_principal_plugin_chain_update: 'Defaults for new principals changed',
  upstream_limit_reset_claim: 'Limit reset used',
  upstream_oauth_complete: 'Upstream sign-in finished',
  upstream_oauth_start: 'Upstream sign-in started',
  upstream_preflight: 'API key tested',
  upstream_recheck: 'API key checked again',
  upstream_warmup_fire_now: 'Warm-up request sent',
};

/**
 * Sentence-case label for an action name: `plugin_chain_update` becomes
 * "Plugin chain updated". The raw name stays visible as the machine ID.
 */
export function humanizeAuditAction(name: string): string {
  const title = TITLE[name];
  if (title) return title;
  const words = name.split('_').filter(Boolean);
  if (words.length === 0) return name;
  const last = words[words.length - 1] ?? '';
  const outcome = words.length > 1 ? OUTCOME[last] : undefined;
  if (outcome) {
    words[words.length - 1] = outcome;
  } else {
    const verb = words.findIndex(
      (word, index) => index > 0 && PAST_TENSE[word],
    );
    if (verb > 0) words[verb] = PAST_TENSE[words[verb] ?? ''] ?? '';
  }
  const text = words
    .map((word, index) => {
      const known = WORD[word];
      if (!known) return word;
      // Acronyms keep their case; the auth words are ordinary words.
      return index > 0 && (word === 'auth' || word === 'authz')
        ? known.toLowerCase()
        : known;
    })
    .join(' ');
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export type AuditTargetKind =
  | 'principal'
  | 'upstream'
  | 'plugin'
  | 'actor'
  | 'role'
  | 'issuer'
  | 'rule'
  | 'settings';

export const AUDIT_TARGET_NOUN: Record<AuditTargetKind, string> = {
  principal: 'principal',
  upstream: 'upstream',
  plugin: 'plugin',
  actor: 'person',
  role: 'role',
  issuer: 'identity provider',
  rule: 'sign-in rule',
  settings: 'settings',
};

type Names = ReadonlyMap<string, string>;

/** Names of the objects this session may list, by ID. */
export interface NameMaps {
  principals: Names;
  /** Holds `id -> name` and an identity `name -> name`. */
  upstreams: Names;
  plugins?: Names;
  /** Uploads record the file hash; this finds the plugin that has it now. */
  pluginIdsBySha256?: Names;
  actors?: Names;
  roles?: Names;
  issuers?: Names;
}

export interface AuditTarget {
  kind: AuditTargetKind;
  /** Resolved display name, or the raw id when the entity is unknown. */
  name: string;
  id: string | null;
  resolved: boolean;
}

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;

function namesOf(kind: AuditTargetKind, maps: NameMaps): Names | undefined {
  switch (kind) {
    case 'principal':
      return maps.principals;
    case 'upstream':
      return maps.upstreams;
    case 'plugin':
      return maps.plugins;
    case 'actor':
      return maps.actors;
    case 'role':
      return maps.roles;
    case 'issuer':
      return maps.issuers;
    default:
      return undefined;
  }
}

function lookup(
  kind: AuditTargetKind,
  id: string,
  maps: NameMaps,
  recordedName?: string,
): AuditTarget {
  const name = namesOf(kind, maps)?.get(id) ?? recordedName;
  return { kind, name: name ?? id, id, resolved: name != null };
}

/**
 * Some entries record the upstream by name rather than id. The upstream map
 * holds both `id -> name` and an identity `name -> name`, so the id is the key
 * that maps to the name without being the name itself. With no such key the
 * id stays null so the target renders as text instead of a broken link.
 */
function upstreamByRecordedValue(
  recorded: string,
  maps: NameMaps,
): AuditTarget {
  const mapped = maps.upstreams.get(recorded);
  if (mapped != null && mapped !== recorded) {
    return { kind: 'upstream', name: mapped, id: recorded, resolved: true };
  }
  let id: string | null = null;
  for (const [key, value] of maps.upstreams) {
    if (value === recorded && key !== recorded) {
      id = key;
      break;
    }
  }
  return { kind: 'upstream', name: recorded, id, resolved: true };
}

/** The upstream column, without the placeholders of entries that have none. */
function recordedUpstream(entry: AuditEntryLike): string | undefined {
  const { upstream } = entry;
  return upstream && upstream !== 'admin' && upstream !== 'federation'
    ? upstream
    : undefined;
}

/** What an entry recorded, from its action parameters and its payload. */
export interface AuditFacts {
  text: (key: string) => string | undefined;
  list: (key: string) => string[];
  value: (key: string) => unknown;
}

/** `{ "UpstreamUpdate": { ... } }` wraps the payload of typed actions. */
export function auditPayload(entry: AuditEntryLike): Record<string, unknown> {
  const payload = entry.payload ?? {};
  const [only, ...rest] = Object.entries(payload);
  return only &&
    rest.length === 0 &&
    /^[A-Z]/.test(only[0]) &&
    typeof only[1] === 'object' &&
    only[1] !== null
    ? (only[1] as Record<string, unknown>)
    : payload;
}

export function auditFacts(
  entry: AuditEntryLike,
  parsed: ParsedAction,
): AuditFacts {
  const params = new Map(parsed.params);
  const payload = auditPayload(entry);
  const value = (key: string) => payload[key] ?? params.get(key);
  return {
    value,
    text: (key) => {
      const found = value(key);
      return typeof found === 'string' && found !== ''
        ? found
        : typeof found === 'number'
          ? String(found)
          : undefined;
    },
    list: (key) => {
      const found = value(key);
      if (Array.isArray(found)) return found.map(String);
      return typeof found === 'string' ? found.split(',').filter(Boolean) : [];
    },
  };
}

/**
 * Every object an entry touched, the one it acted on first. Filters, links
 * and the inspector's history all match against this list.
 */
export function auditTargets(
  entry: AuditEntryLike,
  parsed: ParsedAction,
  maps: NameMaps,
): AuditTarget[] {
  const facts = auditFacts(entry, parsed);
  const { name } = parsed;
  const targets: AuditTarget[] = [];
  const add = (kind: AuditTargetKind, id?: string | null, known?: string) => {
    if (id && !targets.some((item) => item.kind === kind && item.id === id)) {
      targets.push(lookup(kind, id, maps, known));
    }
  };

  if (name.startsWith('upstream_')) {
    const id = facts.text('id') ?? facts.text('source_upstream_id');
    if (id) {
      add('upstream', id, facts.text('name') ?? recordedUpstream(entry));
    } else {
      const recorded = recordedUpstream(entry);
      if (recorded) targets.push(upstreamByRecordedValue(recorded, maps));
    }
    add('upstream', facts.text('target_upstream_id'));
    return targets;
  }
  if (name.startsWith('rbac_')) {
    const after = facts.value('after');
    const before = facts.value('before');
    const named = [after, before].find(
      (item): item is { name: string } =>
        typeof (item as { name?: unknown } | null)?.name === 'string',
    )?.name;
    add('actor', facts.text('actor_id'));
    add('role', facts.text('role_id'), named);
    for (const side of [after, before]) {
      if (Array.isArray(side)) {
        for (const binding of side as { role_id?: string }[]) {
          add('role', binding?.role_id);
        }
      }
    }
    return targets;
  }
  if (name.startsWith('config_')) {
    return [
      { kind: 'settings', name: 'settings', id: 'config', resolved: true },
    ];
  }
  if (name.startsWith('plugin_registry_')) {
    const sha256 = facts.text('sha256');
    const id =
      facts.text('id') ??
      facts.text('wasm_registry_id') ??
      (sha256 ? maps.pluginIdsBySha256?.get(sha256) : undefined);
    const filename = facts.text('filename')?.replace(/\.wasm$/, '');
    if (id) add('plugin', id, filename);
    else if (filename) {
      targets.push({
        kind: 'plugin',
        name: filename,
        id: null,
        resolved: true,
      });
    }
    return targets;
  }

  const principal =
    (name.startsWith('principal_') ? facts.text('id') : undefined) ??
    facts.text('principal') ??
    (entry.principal_id || undefined) ??
    facts.text('principal_id') ??
    facts.text('target_principal_id');
  if (name.startsWith('federation_')) {
    add('rule', facts.text('rule_id'));
    add('issuer', facts.text('issuer_id'));
    add('principal', principal);
    return targets;
  }
  add('principal', principal);
  add('plugin', facts.text('wasm_registry_id'));
  const recorded = recordedUpstream(entry);
  if (recorded && targets.length === 0) {
    targets.push(upstreamByRecordedValue(recorded, maps));
  }
  return targets;
}

/** The object an entry acted on, named where the lists know the id. */
export function auditTarget(
  entry: AuditEntryLike,
  parsed: ParsedAction,
  maps: NameMaps,
): AuditTarget | null {
  return auditTargets(entry, parsed, maps)[0] ?? null;
}

/** Replaces ids inside a recorded value with known entity names. */
export function readableValue(value: string, maps: NameMaps): string {
  return value.replace(UUID, (id) => {
    const name = [
      maps.upstreams,
      maps.principals,
      maps.plugins,
      maps.actors,
      maps.roles,
      maps.issuers,
    ]
      .map((names) => names?.get(id))
      .find(Boolean);
    return name ? `${name} (${id.slice(0, 8)})` : id;
  });
}

/** Who made the change, in the words of the console. */
export function auditActorLabel(entry: AuditEntryLike): string {
  if (entry.actor_email) return entry.actor_email;
  if (entry.actor_kind === 'break_glass') return 'The shared admin token';
  if (entry.actor_kind === 'system' || entry.actor?.startsWith('system:')) {
    return 'cc-lb';
  }
  return entry.actor && entry.actor !== 'unknown'
    ? entry.actor
    : 'Someone unknown';
}

const ACTOR_KIND: Record<string, string> = {
  human: 'person',
  service: 'service',
  break_glass: 'emergency access',
  system: 'automatic',
  federated_oidc: 'signed in with an identity provider',
};

export function auditActorKind(entry: AuditEntryLike): string | null {
  const kind = entry.actor_kind;
  return kind ? (ACTOR_KIND[kind] ?? kind.replaceAll('_', ' ')) : null;
}

const RAW_DROP: Record<string, true> = {
  model: true,
  input_tokens: true,
  output_tokens: true,
  duration_ms: true,
  body_bytes: true,
  cost_usd_micros: true,
  cache_creation_input_tokens: true,
  cache_read_input_tokens: true,
  agent_label: true,
  api_key_id: true,
};

/** The stored entry without proxy-only columns that are always empty here. */
export function cleanAuditPayload(
  entry: AuditEntryLike,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(entry)) {
    if (RAW_DROP[k]) continue;
    if (v == null) continue;
    if (typeof v === 'number' && v === 0 && k !== 'status') continue;
    out[k] = v;
  }
  return out;
}
