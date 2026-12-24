import { describe, expect, test } from 'vitest';
import { permissionSummary } from './permissions';

const CATALOG_SIZE = 51;
const VIEWER = [
  'plugins:read',
  'principals:read',
  'quotas:read',
  'status:read',
  'upstreams:read',
  'usage:read',
];

describe('permissionSummary', () => {
  test.each([
    ['Viewer', VIEWER, null],
    [
      'Key manager',
      [
        'principal_keys:issue',
        'principal_keys:list',
        'principal_keys:revoke',
        'principals:create',
        'principals:read',
        'principals:update',
        'usage:read',
      ],
      'Changes principals and keys.',
    ],
    [
      'Platform operator',
      [
        ...VIEWER,
        'admin_role_bindings:read',
        'admin_roles:read',
        'audit_logs:read',
        'cache_keepalive:read',
        'cache_keepalive:update',
        'config:read',
        'federation_identities:read',
        'federation_issuers:read',
        'federation_rules:read',
        'federation_signing_keys:read',
        'openai_org_credential:read',
        'plugin_chains:read',
        'principal_keys:issue',
        'principal_keys:list',
        'principal_keys:revoke',
        'principals:update',
        'request_events:get',
        'request_events:list',
        'upstreams:claim_limit_reset',
        'upstreams:probe',
        'upstreams:read_account',
        'upstreams:update',
        'upstreams:warmup',
      ],
      'Changes upstreams, principals and keys.',
    ],
    [
      'Security auditor',
      [
        'admin_role_bindings:read',
        'admin_roles:read',
        'audit_logs:read',
        'cache_keepalive:read',
        'federation_identities:read',
        'federation_issuers:read',
        'federation_rules:read',
        'federation_signing_keys:read',
        'openai_org_credential:read',
        'plugin_chains:read',
        'plugins:read',
        'principal_keys:list',
        'principals:read',
        'quotas:read',
        'request_events:get',
        'request_events:list',
        'status:read',
        'upstreams:read',
        'upstreams:read_account',
        'usage:read',
      ],
      null,
    ],
  ])('%s', (_role, permissions, summary) => {
    expect(permissionSummary(permissions, CATALOG_SIZE)).toBe(summary);
  });

  test('Admin holds the whole catalog', () => {
    const all = Array.from({ length: CATALOG_SIZE }, (_, i) => `area:${i}`);
    expect(permissionSummary(all, CATALOG_SIZE)).toBe(
      'Everything, including who can open and change this console.',
    );
  });

  test.each([
    [['principals:read', 'principal_keys:revoke'], 'Can revoke proxy keys.'],
    [['upstreams:read', 'upstreams:warmup'], 'Can start a warm-up.'],
    [['config:read', 'config:export'], 'Can download the settings file.'],
    [['newer:thing'], 'Can use 1 other permission.'],
    [[], 'Allows nothing yet.'],
  ])('names a lone change itself: %j', (permissions, summary) => {
    expect(permissionSummary(permissions, CATALOG_SIZE)).toBe(summary);
  });
});
