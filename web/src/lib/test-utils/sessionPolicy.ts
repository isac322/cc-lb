import type { AuthSession } from '../api';

export const ENROLLED_SESSION_POLICY = {
  permissions: [],
  catalog_epoch: 1,
  mode: 'off',
  actor_id: 'enrolled-fixture',
  actor_etag: 0,
  settings_etag: 1,
} satisfies Pick<
  AuthSession,
  | 'permissions'
  | 'catalog_epoch'
  | 'mode'
  | 'actor_id'
  | 'actor_etag'
  | 'settings_etag'
>;

/** A signed-in person whose grants are enforced. */
export function sessionWith(permissions: string[]): AuthSession {
  return {
    ...ENROLLED_SESSION_POLICY,
    authority: 'issuer',
    subject: 'operator',
    kind: 'human',
    provider_id: 'access',
    auth_mode: 'external',
    mode: 'enforce',
    permissions,
    email: null,
    display_name: null,
    expires_at_unix_secs: null,
  };
}
