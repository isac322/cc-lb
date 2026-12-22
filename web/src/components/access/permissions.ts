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

const AREA_WORDS: Record<Area, readonly string[]> = {
  'Usage and logs': ['usage', 'logs'],
  Upstreams: ['upstreams'],
  'Principals and keys': ['principals', 'keys'],
  Federation: ['federation'],
  Plugins: ['plugins'],
  Settings: ['settings'],
  'Console access': ['console access'],
  Other: ['other things'],
};

/** "Changes upstreams and plugins. Sees settings." */
export function permissionSummary(
  names: readonly string[],
  catalogSize: number,
): string {
  if (names.length === 0) return 'Allows nothing yet.';
  if (names.length === catalogSize) {
    return 'Everything, including who can open and change this console.';
  }
  const changes: string[] = [];
  const sees: string[] = [];
  for (const { area, permissions } of permissionAreas(names)) {
    (permissions.every((name) => READ_ONLY.test(name)) ? sees : changes).push(
      ...AREA_WORDS[area],
    );
  }
  return [
    changes.length ? `Changes ${listWords(changes)}.` : '',
    sees.length ? `Sees ${listWords(sees)}.` : '',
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
