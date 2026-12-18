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
