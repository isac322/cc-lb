import { expect, test } from 'vitest';
import {
  auditTarget,
  humanizeAuditAction,
  type NameMaps,
  parseAuditAction,
} from '../components/audit/auditEntry';
import { auditSentence } from '../components/audit/auditSentence';

const UUID = '22222222-2222-4222-8222-222222222222';

test.each([
  ['plugin_chain_update', 'Plugin chain updated'],
  ['principal_key_issue', 'Principal key issued'],
  ['principal_keys_list', 'Principal keys listed'],
  ['config_draft_put', 'Config draft saved'],
  ['upstream_create_from_oauth_draft', 'Upstream created from OAuth draft'],
  ['federation_identity_unlink', 'Federation identity unlinked'],
  ['federation_signing_key_retire', 'Federation signing key retired'],
  ['config_save_failed', 'Config save failed'],
  ['upstream_oauth_refresh_failure', 'Upstream OAuth refresh failed'],
  ['upstream_oauth_refresh_success', 'Upstream OAuth refresh succeeded'],
  ['plugin_registry_upload_attempt', 'Plugin registry upload attempt'],
  ['auth_rejected', 'Authentication rejected'],
  ['authz_denied', 'Authorization denied'],
  ['unknown', 'Unknown'],
])('humanizeAuditAction(%s) is "%s"', (raw, label) => {
  expect(humanizeAuditAction(raw)).toBe(label);
});

test('omits the placeholder upstream target for a federation token exchange', () => {
  const denied = {
    request_id: 'req-fed-denied',
    status: 403,
    principal_id: '',
    upstream: 'federation',
    admin_action: 'federation_token_exchange_denied',
  };
  expect(
    auditTarget(
      denied,
      parseAuditAction(denied),
      nameMaps([[UUID, 'example-upstream']]),
    ),
  ).toBeNull();
});

function nameMaps(upstreams: Array<[string, string]>): NameMaps {
  return { principals: new Map(), upstreams: new Map(upstreams) };
}

// Entries like upstream_subscription_metadata_refresh record the upstream by
// name and carry no id param; the target still needs the id for its link.
test('auditTarget resolves a name-only upstream entry back to its id', () => {
  const entry = {
    request_id: 'req-1',
    status: 200,
    upstream: 'example-upstream',
    admin_action: 'upstream_subscription_metadata_refresh',
  };
  const maps = nameMaps([
    [UUID, 'example-upstream'],
    ['example-upstream', 'example-upstream'],
  ]);

  expect(auditTarget(entry, parseAuditAction(entry), maps)).toEqual({
    kind: 'upstream',
    name: 'example-upstream',
    id: UUID,
    resolved: true,
  });
});

test('auditTarget leaves the id null for an unknown upstream name', () => {
  const entry = {
    request_id: 'req-2',
    status: 200,
    upstream: 'ghost',
    admin_action: 'upstream_subscription_metadata_refresh',
  };

  const target = auditTarget(
    entry,
    parseAuditAction(entry),
    nameMaps([[UUID, 'example-upstream']]),
  );
  expect(target?.id).toBeNull();
  expect(target?.name).toBe('ghost');
});

// The sentence states only what the entry records.
test.each([
  [
    'an unknown action keeps its own name',
    { admin_action: 'gizmo_frobnicate' },
    'ops: Gizmo frobnicate',
  ],
  [
    'an upstream switch does not record its direction',
    { admin_action: `upstream_update(id=${UUID}, fields=enabled)` },
    'ops turned example-upstream on or off',
  ],
  [
    'a principal switch records it in the route',
    {
      admin_action: 'principal_update(id=p-1, fields=enabled)',
      route: '/admin/v1/principals/p-1/disable',
    },
    'ops turned off principal p-1',
  ],
  [
    'a limit reset that did not happen is an attempt',
    {
      admin_action: 'upstream_limit_reset_claim',
      upstream: 'example-upstream',
      payload: { id: UUID, result: 'nothing_to_reset' },
    },
    'ops tried to use a limit reset on example-upstream (nothing to reset)',
  ],
  [
    'a refused upload is an attempt',
    { admin_action: 'plugin_registry_upload_attempt', status: 400 },
    'ops tried to upload a plugin',
  ],
  [
    'a rejected sign-in is an act of cc-lb, not of its sender',
    { admin_action: 'auth_rejected', status: 401, actor: 'unknown' },
    'cc-lb refused an admin request',
  ],
])('auditSentence: %s', (_name, fields, expected) => {
  const entry = { request_id: 'req', status: 200, actor: 'ops', ...fields };
  const parts = auditSentence(
    entry,
    parseAuditAction(entry),
    nameMaps([[UUID, 'example-upstream']]),
  );
  expect(
    parts.map((part) => (typeof part === 'string' ? part : part.name)).join(''),
  ).toBe(expected);
});

test.each([
  ['...wxyz', ' (ending wxyz)'],
  ['sk-ant-api03-...wxyz', ' (ending wxyz)'],
  // Keys too short to show any of their characters.
  ['...', ''],
  ['sk-ant-api03-', ''],
  ['(hidden)', ''],
])('a key hint of %s adds "%s" to the sentence', (hint, note) => {
  const entry = {
    request_id: 'req-key',
    status: 200,
    upstream: '',
    admin_action: `upstream_preflight(key_hint=${hint})`,
  };
  const text = auditSentence(entry, parseAuditAction(entry), nameMaps([]))
    .map((part) => (typeof part === 'string' ? part : part.name))
    .join('');
  expect(text).toMatch(/API key/);
  expect(text.match(/ \(ending.*?\)/)?.[0] ?? '').toBe(note);
});
