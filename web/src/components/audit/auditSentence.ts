import { UpstreamKindSchema } from '../../lib/api';
import { upstreamKindLabel } from '../../lib/providers';
import {
  AUDIT_TARGET_NOUN,
  type AuditEntryLike,
  type AuditTarget,
  auditActorLabel,
  auditFacts,
  auditTargets,
  humanizeAuditAction,
  keyEnding,
  type NameMaps,
  type ParsedAction,
} from './auditEntry';

/** Plain words, or a name to set apart (`mono` for a machine string). */
export type SentencePart =
  string | { name: string; mono?: boolean; target?: AuditTarget };

const FIELD: Record<string, string> = {
  allowed_models: 'allowed models',
  allowed_upstreams: 'allowed upstreams',
  api_key_ciphertext: 'API key',
  api_version: 'API version',
  base_url: 'address',
  cache_keepalive: 'keepalive',
  credential_mode: 'credential type',
  default_limits: 'caps',
  enabled: 'on/off switch',
  location: 'region',
  name: 'name',
  openai_oauth_compat: 'OpenAI compatibility',
  openai_org_id: 'OpenAI organization',
  project_id: 'Google Cloud project',
  router_terminal_strategy: 'upstream strategy',
  vertex_credential_type: 'Vertex credential type',
  vertex_quota_project_id: 'Vertex quota project',
  warmup_dialect_plugin: 'warm-up plugin',
  warmup_enabled: 'warm-up switch',
  workspace_id: 'workspace',
};

const PRINCIPAL_KIND: Record<string, string> = {
  human: 'person',
  machine: 'service',
  admin: 'admin client',
};

const LIMIT: Record<string, string> = {
  '5h': '5-hour',
  '7d': 'weekly',
  '7d_fable': 'weekly Fable',
  '1mo': 'monthly',
};

const REASON: Record<string, string> = {
  missing_credentials: 'it carried no sign-in',
  invalid_token: 'its token was not valid',
  ambiguous_actor: 'it carried more than one identity',
  not_configured: 'admin sign-in is not set up',
};

/** `a`, `a and b`, `a, b and c`. */
export function listText(items: readonly string[]): string {
  if (items.length < 2) return items[0] ?? '';
  return `${items.slice(0, -1).join(', ')} and ${items.at(-1)}`;
}

export function fieldLabel(field: string): string {
  return FIELD[field] ?? field.replaceAll('_', ' ');
}

function upstreamKind(kind: string): string {
  const known = UpstreamKindSchema.safeParse(kind);
  return known.success
    ? upstreamKindLabel(known.data).replace('Subscription', 'subscription')
    : words(kind);
}

// Plurals and proper names, which take no article in "changed ... for".
const NO_ARTICLE = new Set([
  'allowed_models',
  'allowed_upstreams',
  'cache_keepalive',
  'default_limits',
  'openai_oauth_compat',
]);

function changedFields(fields: readonly string[]): string {
  return listText(
    fields.map((field) =>
      NO_ARTICLE.has(field) ? fieldLabel(field) : `the ${fieldLabel(field)}`,
    ),
  );
}

function words(code: string): string {
  return REASON[code] ?? code.replaceAll('_', ' ');
}

/** A target as a name; an unknown one as its kind and short ID. */
export function targetParts(
  target: AuditTarget | undefined,
  fallback: string,
): SentencePart[] {
  if (!target) return [fallback];
  if (target.resolved) return [{ name: target.name, target }];
  return [
    `${AUDIT_TARGET_NOUN[target.kind]} `,
    { name: target.name.slice(0, 8), mono: true, target },
  ];
}

/**
 * What an entry records, as one sentence that starts with who did it. Values
 * appear only when the entry holds them. An action this build does not know
 * keeps its own name.
 */
export function auditSentence(
  entry: AuditEntryLike,
  parsed: ParsedAction,
  maps: NameMaps,
): SentencePart[] {
  // cc-lb turns such a request away; the entry's author is whoever sent it.
  const actor: SentencePart = {
    name: parsed.name === 'auth_rejected' ? 'cc-lb' : auditActorLabel(entry),
  };
  const rest = predicate(entry, parsed, maps);
  if (rest) {
    // "added principal " before "principal 9b5bb06f" would say it twice.
    const said = rest.filter(
      (part, index) =>
        index === 0 ||
        typeof part !== 'string' ||
        part === '' ||
        !String(rest[index - 1]).endsWith(` ${part}`),
    );
    return [actor, ' ', ...said];
  }
  const target = auditTargets(entry, parsed, maps)[0];
  return [
    actor,
    ': ',
    humanizeAuditAction(parsed.name) || 'Unnamed action',
    ...(target ? [' for ', ...targetParts(target, '')] : []),
  ];
}

/** The sentence without the actor, e.g. for a history of one object. */
function predicate(
  entry: AuditEntryLike,
  parsed: ParsedAction,
  maps: NameMaps,
): SentencePart[] | null {
  const facts = auditFacts(entry, parsed);
  const targets = auditTargets(entry, parsed, maps);
  const of = (kind: AuditTarget['kind'], fallback: string) =>
    targetParts(
      targets.find((target) => target.kind === kind),
      fallback,
    );
  const upstream = of('upstream', 'an upstream');
  const principal = of('principal', 'a principal');
  const plugin = of('plugin', 'a plugin');
  const person = of('actor', 'a person');
  const issuer = of('issuer', 'an identity provider');
  const ending = keyEnding(facts.text('key_hint'));
  const keyNote = ending ? ` (ending ${ending})` : '';
  const route = entry.route ?? '';

  switch (parsed.name) {
    case 'principal_create': {
      const kind = facts.text('kind');
      return [
        'added principal ',
        ...of('principal', ''),
        kind ? ` (${PRINCIPAL_KIND[kind] ?? kind})` : '',
      ];
    }
    case 'principal_delete':
      return ['deleted ', ...principal];
    case 'principal_update': {
      const fields = facts.list('fields');
      if (fields.join() === 'enabled') {
        if (route.endsWith('/disable')) return ['turned off ', ...principal];
        if (route.endsWith('/enable')) return ['turned on ', ...principal];
        return ['turned ', ...principal, ' on or off'];
      }
      if (fields.join() === 'name') return ['renamed ', ...principal];
      return fields.length > 0
        ? [`changed ${changedFields(fields)} for `, ...principal]
        : ['changed ', ...principal];
    }
    case 'principal_key_issue':
      return ['issued a proxy key for ', ...principal];
    case 'principal_key_revoke':
      return ['revoked a proxy key of ', ...principal];
    case 'principal_keys_list':
      return ['looked at the proxy keys of ', ...principal];

    case 'upstream_create':
    case 'upstream_create_from_oauth_draft': {
      const kind = facts.text('kind');
      return [
        'added upstream ',
        ...of('upstream', ''),
        kind ? ` (${upstreamKind(kind)})` : '',
      ];
    }
    case 'upstream_delete':
      return ['deleted ', ...upstream];
    case 'upstream_update': {
      const all = facts.list('fields_changed');
      const fields = all.length > 0 ? all : facts.list('fields');
      const [oldHost, newHost] = [
        facts.text('old_host'),
        facts.text('new_host'),
      ];
      if (fields.join() === 'api_key_ciphertext') {
        return ['replaced the API key of ', ...upstream, keyNote];
      }
      if (fields.join() === 'enabled') {
        return ['turned ', ...upstream, ' on or off'];
      }
      if (fields.join() === 'name') return ['renamed ', ...upstream];
      const moved =
        fields.includes('base_url') && (oldHost || newHost)
          ? ` (address from ${oldHost ?? 'the default'} to ${newHost ?? 'the default'})`
          : '';
      return fields.length > 0
        ? [`changed ${changedFields(fields)} for `, ...upstream, moved]
        : ['changed ', ...upstream];
    }
    case 'upstream_preflight':
      return [
        `tested an API key before saving it${keyNote}`,
        verdictText(facts.text('verdict')),
      ];
    case 'upstream_recheck':
      return [
        'checked the saved API key of ',
        ...upstream,
        verdictText(facts.text('verdict')),
      ];
    case 'upstream_link_create':
    case 'upstream_link_delete': {
      const linked = targetParts(targets[1], 'another upstream');
      return parsed.name.endsWith('create')
        ? ['linked ', ...upstream, ' to ', ...linked]
        : ['removed the link between ', ...upstream, ' and ', ...linked];
    }
    case 'upstream_oauth_start':
      return ['started a new sign-in for ', ...upstream];
    case 'upstream_oauth_complete':
      return ['signed ', ...upstream, ' in again'];
    case 'upstream_oauth_draft_start':
      return ['started the sign-in for a new upstream'];
    case 'upstream_oauth_draft_complete':
      return ['finished the sign-in for a new upstream'];
    case 'upstream_oauth_refresh_success':
      return ['renewed the sign-in of ', ...upstream];
    case 'upstream_oauth_refresh_failure': {
      const reason = facts.text('reason');
      return [
        'could not renew the sign-in of ',
        ...upstream,
        reason ? ` (${words(reason)})` : '',
      ];
    }
    case 'upstream_warmup_fire_now': {
      const outcome = facts.text('outcome');
      return [
        'sent a warm-up request through ',
        ...upstream,
        outcome && outcome !== 'success' ? ` (${words(outcome)})` : '',
      ];
    }
    case 'upstream_limit_reset_claim': {
      const result = facts.text('result');
      if (result && result !== 'reset') {
        return [
          'tried to use a limit reset on ',
          ...upstream,
          ` (${words(result)})`,
        ];
      }
      const cleared = facts
        .list('cleared')
        .map((window) => LIMIT[window] ?? window);
      return [
        'used a limit reset on ',
        ...upstream,
        cleared.length > 0
          ? `, clearing the ${listText(cleared)} ${cleared.length === 1 ? 'limit' : 'limits'}`
          : '',
      ];
    }
    case 'upstream_subscription_metadata_refresh':
      return ['refreshed the plan details of ', ...upstream];

    case 'plugin_registry_upload':
      return ['uploaded plugin ', ...of('plugin', '')];
    case 'plugin_registry_upload_attempt':
      return [
        entry.status >= 400
          ? 'tried to upload a plugin'
          : 'started a plugin upload',
      ];
    case 'plugin_registry_delete':
      return ['deleted ', ...plugin];
    case 'plugin_registry_label_update':
      return ['changed the label of ', ...plugin];
    case 'plugin_wasm_gc': {
      const removed = facts.text('removed_count') ?? facts.text('removed');
      return [
        'cleaned up old plugin uploads',
        removed ? ` (${removed} deleted)` : '',
      ];
    }
    case 'plugin_chain_update':
      return [
        `changed the ${slotsText(facts.list('slots'))} of `,
        ...principal,
      ];
    case 'default_principal_plugin_chain_update': {
      const where = `the ${slotsText(facts.list('slots'))} for new principals`;
      switch (facts.text('operation')) {
        case 'insert':
          return ['added ', ...plugin, ` to ${where}`];
        case 'delete':
        case 'remove':
          return ['removed ', ...plugin, ` from ${where}`];
        case 'reorder':
          return [`changed the order of ${where}`];
        default:
          return [`changed ${where}`];
      }
    }

    case 'federation_issuer_create':
      return ['added identity provider ', ...of('issuer', '')];
    case 'federation_issuer_update':
      return ['changed ', ...issuer];
    case 'federation_issuer_delete':
      return ['deleted ', ...issuer];
    case 'federation_connect_update':
      return ['changed which identity providers Connect offers'];
    case 'federation_rule_create':
    case 'federation_rule_update': {
      const verb = parsed.name.endsWith('create') ? 'added' : 'changed';
      const via = targets.some((target) => target.kind === 'issuer')
        ? [' from ', ...issuer]
        : [];
      if (targets.some((target) => target.kind === 'principal')) {
        return [
          `${verb} a sign-in rule${via.length > 0 ? ' that maps people or workloads' : ' for'}`,
          ...via,
          ...(via.length > 0 ? [' to '] : [' ']),
          ...principal,
        ];
      }
      return facts.text('mapping_mode') === 'jit_human'
        ? [
            `${verb} a sign-in rule that gives each person`,
            ...via,
            ' their own principal',
          ]
        : [
            `${verb} a sign-in rule`,
            ...(via.length ? [' for ', ...issuer] : []),
          ];
    }
    case 'federation_rule_delete':
      return ['deleted ', ...of('rule', 'a sign-in rule')];
    case 'federation_identity_unlink':
      return ['unlinked a signed-in identity from ', ...principal];
    case 'federation_signing_key_rotate':
      return ['rotated the key that signs federation tokens'];
    case 'federation_signing_key_retire':
      return ['retired an old federation signing key'];
    case 'federation_token_exchange':
      return ['signed in as ', ...principal];
    case 'federation_token_exchange_prepared':
      return ['started to sign in as ', ...principal];
    case 'federation_token_exchange_denied': {
      const reason = facts.text('reason') ?? facts.text('error');
      return [
        'was refused a sign-in through federation',
        reason ? ` (${words(reason)})` : '',
      ];
    }

    case 'rbac_role_create':
      return ['added role ', ...of('role', '')];
    case 'rbac_role_save':
      return ['changed the permissions of role ', ...of('role', '')];
    case 'rbac_role_delete':
      return ['deleted role ', ...of('role', '')];
    case 'rbac_builtin_apply':
      return ['applied the update of role ', ...of('role', '')];
    case 'rbac_binding_create':
    case 'rbac_binding_replace_builtin':
      return ['gave ', ...person, ' the role ', ...of('role', 'unknown')];
    case 'rbac_binding_delete':
      return [
        'took the role ',
        ...of('role', 'unknown'),
        ' away from ',
        ...person,
      ];
    case 'rbac_actor_disable':
      return ['turned off console access for ', ...person];
    case 'rbac_actor_enable':
      return ['turned on console access for ', ...person];
    case 'rbac_mode_change': {
      const after = facts.text('after');
      return [
        'changed how console permissions are applied',
        after ? ` (now ${words(after)})` : '',
      ];
    }
    case 'rbac_default_change':
      return ['changed the role that new people get'];
    case 'rbac_policy_seed':
      return ['set up the built-in console roles'];
    case 'rbac_admission_profile_replace':
      return ['replaced the console access profile'];
    case 'rbac_release_stage':
      return ['prepared role updates from a new release'];

    case 'config_draft_put':
      return ['edited a settings draft'];
    case 'config_draft_validate':
      return ['checked a settings draft'];
    case 'config_save': {
      const revision = facts.text('revision');
      return ['saved the settings', revision ? ` (revision ${revision})` : ''];
    }
    case 'config_save_failed': {
      const reason = facts.text('reason');
      return [
        'could not save the settings',
        reason ? ` (${words(reason)})` : '',
      ];
    }
    case 'config_editor_read':
      return ['opened Settings'];
    case 'config_history_read':
      return ['opened the settings history'];
    case 'config_export':
    case 'config_download':
      return ['exported the configuration'];

    case 'audit_query':
      return ['opened Audit'];
    case 'request_event_detail_read':
      return ['opened a request in Logs'];

    case 'auth_rejected': {
      const reason = facts.text('reason');
      return [
        'refused an admin request',
        reason
          ? ` because ${REASON[reason] ?? `of this error: ${words(reason)}`}`
          : '',
      ];
    }
    case 'authz_denied': {
      const permission = facts.text('permission');
      return permission
        ? ['lacked the permission ', { name: permission, mono: true }]
        : ['asked for an unknown address'];
    }
    case 'shadow_would_deny': {
      const permission = facts.text('permission');
      return [
        'would have been refused, but permissions are not enforced yet',
        ...(permission ? [': ', { name: permission, mono: true }] : []),
      ];
    }
    default:
      return null;
  }
}

export function slotsText(slots: readonly string[]): string {
  if (slots.length === 0) return 'plugins';
  return listText(
    slots.map((slot) => (slot === 'router' ? 'router filters' : slot)),
  );
}

function verdictText(verdict: string | undefined): string {
  if (!verdict) return '';
  return verdict === 'ok' ? '. It works' : `. Result: ${words(verdict)}`;
}

/**
 * How it ended, when that needs saying: a refused or failed call, or a call
 * that shadow mode let through. Null when it simply worked.
 */
export function auditOutcome(
  entry: AuditEntryLike,
): { text: string; tone: 'bad' | 'neutral' } | null {
  if (entry.admin_action === 'shadow_would_deny') {
    return { text: 'Allowed', tone: 'neutral' };
  }
  if (entry.status < 400) return null;
  if (entry.status === 401 || entry.status === 403) {
    return { text: 'Refused', tone: 'neutral' };
  }
  return { text: 'Failed', tone: 'bad' };
}

/** The sentence as plain text, for the browser tab. */
export const sentenceText = (parts: readonly SentencePart[]): string =>
  parts.map((part) => (typeof part === 'string' ? part : part.name)).join('');
