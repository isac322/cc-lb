import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, test } from 'vitest';
import { AuthSessionSchema } from './api';
import {
  AuthSessionProvider,
  useAuthSessionContext,
  useOrdinaryPermission,
} from './authSession';
import { ENROLLED_SESSION_POLICY } from './test-utils/sessionPolicy';

const human = {
  ...ENROLLED_SESSION_POLICY,
  authority: 'https://access.example.test',
  subject: 'observer',
  kind: 'human',
  provider_id: 'access',
  email: 'observer@example.test',
  display_name: null,
  expires_at_unix_secs: 2_000_000_000,
  auth_mode: 'external',
  permissions: ['usage:read', 'admin_roles:write'],
};

function AccessConsumer() {
  const session = useAuthSessionContext();
  const ordinary = useOrdinaryPermission();
  return (
    <output>
      {session?.can('usage:read') ? 'usage allowed' : 'usage denied'};{' '}
      {session?.can('admin_roles:read')
        ? 'role read allowed'
        : 'role read denied'}
      ; {ordinary('upstreams:create') ? 'create offered' : 'create hidden'}
    </output>
  );
}

const refreshSession = async () => {};

afterEach(cleanup);

describe('admin session policy', () => {
  test('keeps the resolved names and mutation preconditions from the wire', () => {
    const enrollment = AuthSessionSchema.parse(human);
    expect(enrollment.permissions).toEqual(['usage:read', 'admin_roles:write']);
    expect(enrollment).toMatchObject({
      mode: 'off',
      catalog_epoch: 1,
      actor_id: 'enrolled-fixture',
      actor_etag: 0,
      settings_etag: 1,
    });
    const emergency = AuthSessionSchema.parse({
      ...human,
      kind: 'break_glass',
      actor_id: null,
      actor_etag: null,
      mode: 'shadow',
    });
    expect(emergency).toMatchObject({
      kind: 'break_glass',
      actor_id: null,
      actor_etag: null,
    });
    expect(
      AuthSessionSchema.safeParse({ ...human, permissions: undefined }).success,
    ).toBe(false);
    expect(
      AuthSessionSchema.safeParse({ ...human, mode: 'disabled' }).success,
    ).toBe(false);
  });

  test('can uses current exact grants while ordinary controls respect rollout mode', () => {
    const initial = AuthSessionSchema.parse(human);
    const { rerender } = render(
      <AuthSessionProvider session={initial} refreshSession={refreshSession}>
        <AccessConsumer />
      </AuthSessionProvider>,
    );
    expect(screen.getByRole('status').textContent).toBe(
      'usage allowed; role read denied; create offered',
    );
    rerender(
      <AuthSessionProvider
        session={{
          ...initial,
          mode: 'enforce',
          permissions: ['admin_roles:read'],
        }}
        refreshSession={refreshSession}
      >
        <AccessConsumer />
      </AuthSessionProvider>,
    );
    expect(screen.getByRole('status').textContent).toBe(
      'usage denied; role read allowed; create hidden',
    );
  });
});
