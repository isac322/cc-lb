import { analyzeDefaultRoleRisk, type RbacRole } from '../../lib/rbac';

type Area =
  | 'Usage and logs'
  | 'Upstreams'
  | 'Principals and keys'
  | 'Federation'
  | 'Plugins'
  | 'Settings'
  | 'Console access'
  | 'Other';

const AREAS: readonly Area[] = [
  'Usage and logs',
  'Upstreams',
  'Principals and keys',
  'Federation',
  'Plugins',
  'Settings',
  'Console access',
  'Other',
];

/** What each permission lets a person do, in the order an area lists them. */
const PERMISSIONS: Record<string, readonly [area: Area, phrase: string]> = {
  'usage:read': ['Usage and logs', 'See usage and cost'],
  'status:read': ['Usage and logs', 'See whether cc-lb is healthy'],
  'request_events:list': ['Usage and logs', 'See the request list'],
  'request_events:get': ['Usage and logs', 'Open and follow single requests'],
  'audit_logs:read': ['Usage and logs', 'See the audit log'],
  'upstreams:read': ['Upstreams', 'See upstreams'],
  'quotas:read': ['Upstreams', 'See limits and their history'],
  'upstreams:read_account': [
    'Upstreams',
    'See account details and limit resets',
  ],
  'upstreams:create': ['Upstreams', 'Add upstreams'],
  'upstreams:update': ['Upstreams', 'Change upstreams'],
  'upstreams:delete': ['Upstreams', 'Delete upstreams'],
  'upstreams:probe': ['Upstreams', 'Test new credentials'],
  'upstreams:probe_stored': ['Upstreams', 'Recheck saved credentials'],
  'upstreams:warmup': ['Upstreams', 'Start a warm-up'],
  'upstreams:claim_limit_reset': ['Upstreams', 'Use a limit reset'],
  'upstream_credentials:update': ['Upstreams', 'Replace upstream credentials'],
  'openai_org_credential:read': ['Upstreams', 'See the OpenAI reporting key'],
  'openai_org_credential:update': [
    'Upstreams',
    'Replace the OpenAI reporting key',
  ],
  'principals:read': ['Principals and keys', 'See principals'],
  'principals:create': ['Principals and keys', 'Add principals'],
  'principals:update': ['Principals and keys', 'Change principals'],
  'principals:delete': ['Principals and keys', 'Delete principals'],
  'principal_keys:list': ['Principals and keys', 'See proxy keys'],
  'principal_keys:issue': ['Principals and keys', 'Issue proxy keys'],
  'principal_keys:revoke': ['Principals and keys', 'Revoke proxy keys'],
  'cache_keepalive:read': ['Principals and keys', 'See keepalive settings'],
  'cache_keepalive:update': [
    'Principals and keys',
    'Change keepalive settings',
  ],
  'federation_issuers:read': ['Federation', 'See identity providers'],
  'federation_issuers:write': ['Federation', 'Change identity providers'],
  'federation_rules:read': ['Federation', 'See sign-in rules'],
  'federation_rules:write': ['Federation', 'Change sign-in rules'],
  'federation_identities:read': ['Federation', 'See who signed in'],
  'federation_identities:delete': ['Federation', 'Unlink sign-ins'],
  'federation_signing_keys:read': ['Federation', 'See signing keys'],
  'federation_signing_keys:rotate': ['Federation', 'Rotate the signing key'],
  'federation_signing_keys:retire': ['Federation', 'Retire signing keys'],
  'plugins:read': ['Plugins', 'See plugins'],
  'plugins:upload': ['Plugins', 'Upload plugins'],
  'plugins:update': ['Plugins', 'Change plugin details'],
  'plugins:delete': ['Plugins', 'Delete plugins'],
  'plugin_chains:read': ['Plugins', 'See where plugins are used'],
  'plugin_chains:update': ['Plugins', 'Change where plugins are used'],
  'config:read': ['Settings', 'See server settings'],
  'config:update': ['Settings', 'Change server settings'],
  'config:export': ['Settings', 'Download the settings file'],
  'resources:export': ['Settings', 'Export upstreams and principals'],
  'admin_roles:read': ['Console access', 'See roles'],
  'admin_role_bindings:read': ['Console access', 'See people and their roles'],
  'admin_role_bindings:write': ['Console access', 'Change who has which role'],
  'admin_roles:write': ['Console access', 'Change roles'],
  'admin_roles:escalate': [
    'Console access',
    'Give permissions they do not have themselves',
  ],
};
const ORDER = new Map(
  Object.keys(PERMISSIONS).map((name, index) => [name, index]),
);
const READ_ONLY = /:(?:read|read_account|list|get)$/;

/** A newer server may name permissions this console has no words for. */
export function permissionPhrase(name: string): string {
  return PERMISSIONS[name]?.[1] ?? name;
}

export function permissionAreas(
  names: Iterable<string>,
): { area: Area; permissions: string[] }[] {
  const byArea = new Map<Area, string[]>();
  for (const name of names) {
    const area = PERMISSIONS[name]?.[0] ?? 'Other';
    const list = byArea.get(area);
    if (list) list.push(name);
    else byArea.set(area, [name]);
  }
  return AREAS.flatMap((area) => {
    const permissions = byArea.get(area);
    return permissions
      ? [
          {
            area,
            permissions: permissions.sort(
              (a, b) =>
                (ORDER.get(a) ?? ORDER.size) - (ORDER.get(b) ?? ORDER.size) ||
                a.localeCompare(b),
            ),
          },
        ]
      : [];
  });
}

export function listWords(words: readonly string[]): string {
  return words.length < 2
    ? words.join('')
    : `${words.slice(0, -1).join(', ')} and ${words.at(-1)}`;
}

export function count(value: number, one: string, many = `${one}s`): string {
  return `${value} ${value === 1 ? one : many}`;
}

/**
 * One word of the summary. `see` and `change` list every permission the word
 * promises; `also` names finer rights the word already covers.
 */
type Topic = {
  word: string;
  see: readonly string[];
  change?: readonly string[];
  also?: readonly string[];
};

const TOPICS: readonly Topic[] = [
  { word: 'usage', see: ['usage:read'] },
  { word: 'service health', see: ['status:read'] },
  { word: 'logs', see: ['request_events:list'], also: ['request_events:get'] },
  { word: 'the audit log', see: ['audit_logs:read'] },
  {
    word: 'upstreams',
    see: ['upstreams:read'],
    change: ['upstreams:update'],
    also: [
      'upstreams:read_account',
      'upstreams:create',
      'upstreams:delete',
      'upstreams:probe',
      'upstreams:probe_stored',
      'upstreams:warmup',
      'upstreams:claim_limit_reset',
      'upstream_credentials:update',
      'openai_org_credential:read',
      'openai_org_credential:update',
    ],
  },
  { word: 'limits', see: ['quotas:read'] },
  {
    word: 'principals',
    see: ['principals:read'],
    change: ['principals:update'],
    also: [
      'principals:create',
      'principals:delete',
      'cache_keepalive:read',
      'cache_keepalive:update',
    ],
  },
  {
    word: 'keys',
    see: ['principal_keys:list'],
    change: ['principal_keys:issue', 'principal_keys:revoke'],
  },
  {
    word: 'federation',
    see: ['federation_issuers:read', 'federation_rules:read'],
    change: ['federation_issuers:write', 'federation_rules:write'],
    also: [
      'federation_identities:read',
      'federation_identities:delete',
      'federation_signing_keys:read',
      'federation_signing_keys:rotate',
      'federation_signing_keys:retire',
    ],
  },
  {
    word: 'plugins',
    see: ['plugins:read'],
    change: ['plugins:upload', 'plugins:update'],
    also: ['plugins:delete', 'plugin_chains:read', 'plugin_chains:update'],
  },
  {
    word: 'settings',
    see: ['config:read'],
    change: ['config:update'],
    also: ['config:export'],
  },
  {
    word: 'console access',
    see: ['admin_roles:read', 'admin_role_bindings:read'],
    change: ['admin_roles:write', 'admin_role_bindings:write'],
    also: ['admin_roles:escalate'],
  },
];
const PHRASES_SHOWN = 3;

/**
 * "Changes principals and keys. Sees usage." A word appears only when the
 * role holds all it promises; a right outside those words is named itself.
 */
export function permissionSummary(
  names: readonly string[],
  catalogSize: number,
): string {
  if (names.length === 0) return 'Allows nothing yet.';
  if (names.length === catalogSize) {
    return 'Everything, including who can open and change this console.';
  }
  const unsaid = new Set(names);
  const has = (name: string) => names.includes(name);
  const changes: string[] = [];
  const sees: string[] = [];
  for (const { word, see, change = [], also = [] } of TOPICS) {
    if (!see.every(has)) continue;
    const changing = change.length > 0 && change.every(has);
    (changing ? changes : sees).push(word);
    for (const name of [...see, ...change, ...also]) {
      if (changing || READ_ONLY.test(name)) unsaid.delete(name);
    }
  }
  const phrases = [...unsaid]
    .filter((name) => PERMISSIONS[name])
    .sort((a, b) => (ORDER.get(a) ?? 0) - (ORDER.get(b) ?? 0))
    .slice(0, PHRASES_SHOWN)
    .map((name) => {
      const phrase = permissionPhrase(name);
      return phrase.charAt(0).toLowerCase() + phrase.slice(1);
    });
  const rest = unsaid.size - phrases.length;
  if (rest > 0) {
    phrases.push(
      phrases.length > 0
        ? count(rest, 'more action')
        : `use ${count(rest, 'other permission')}`,
    );
  }
  return [
    changes.length ? `Changes ${listWords(changes)}.` : '',
    sees.length ? `Sees ${listWords(sees)}.` : '',
    phrases.length ? `Can ${listWords(phrases)}.` : '',
  ]
    .filter(Boolean)
    .join(' ');
}

/** The one-word reason a role deserves a second look. */
export function roleRiskLabel(
  role: RbacRole,
  starred: ReadonlySet<string>,
): string | null {
  const risk = analyzeDefaultRoleRisk(role, starred);
  if (risk.accessManagement.length > 0) return 'Manages console access';
  return risk.starred.length > 0
    ? count(risk.starred.length, 'high-risk permission')
    : null;
}
