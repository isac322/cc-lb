import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import {
  type ActorAssignment,
  ADMIN,
  MANAGER_PERMISSIONS,
  RBAC,
  type RbacRole,
  type ReviewedProposal,
  VIEWER,
} from '../../lib/rbac';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
import { AccessMode } from './AccessMode';
import {
  AccessActorRow,
  AccessDefaultRole,
  AccessPeopleTable,
} from './AccessPeople';
import { AccessRelease } from './AccessRelease';
import { AccessRolesList } from './AccessRoles';

const actor: ActorAssignment = {
  actor: {
    id: 'actor-1',
    authority: 'https://access.example.test',
    subject: 'operator',
    display_name: 'Ada',
    email: 'ada@example.test',
    kind: 'human',
    disabled_at_unix_secs: null,
    etag: 7,
  },
  bindings: [
    { id: 'viewer-binding', role_id: VIEWER },
    { id: 'custom-binding', role_id: 'custom:history' },
  ],
};
const viewer: RbacRole = {
  id: VIEWER,
  key: 'viewer',
  name: 'Viewer',
  kind: 'builtin',
  permissions: ['usage:read'],
  etag: 2,
  proposal_pending: true,
  unresolved_permission_count: 0,
};
const admin: RbacRole = {
  ...viewer,
  id: ADMIN,
  key: 'admin',
  name: 'Admin',
  kind: 'builtin',
  permissions: ['usage:read', RBAC.escalate],
  etag: 5,
};
const developer: RbacRole = {
  id: 'custom:developer',
  key: 'developer',
  name: 'Developer',
  kind: 'custom',
  permissions: [
    'usage:read',
    'upstreams:update',
    'upstream_credentials:update',
  ],
  etag: 9,
  proposal_pending: false,
  unresolved_permission_count: 0,
};

const canManage = (name: string) =>
  (MANAGER_PERMISSIONS as readonly string[]).includes(name);

afterEach(cleanup);

const emptyStarred = new Set<string>();

test('lists all assigned built-in and custom roles and adds or removes via popover', async () => {
  const user = userEvent.setup();
  const onChange = vi.fn();
  const historyRole: RbacRole = {
    ...developer,
    id: 'custom:history',
    key: 'history',
    name: 'History',
    etag: 4,
  };
  render(
    <table>
      <tbody>
        <AccessActorRow
          record={actor}
          roles={[viewer, admin, developer, historyRole]}
          starred={emptyStarred}
          editable
          pending={false}
          can={canManage}
          onChange={onChange}
        />
      </tbody>
    </table>,
  );
  expect(screen.getByText('Viewer')).toBeDefined();
  expect(screen.getByText('History')).toBeDefined();

  // Remove button uses cursor-pointer and applies control-disabled only when disabled.
  const removeHistory = screen.getByRole('button', {
    name: 'Remove History from Ada',
  });
  expect(removeHistory.className).toContain('cursor-pointer');
  expect(removeHistory.className).toContain('disabled:control-disabled');
  expect(removeHistory.className).not.toMatch(/(^|\s)control-disabled(\s|$)/);

  const trigger = screen.getByRole('button', {
    name: 'Manage roles for Ada',
  });
  await user.click(trigger);

  const devItem = await screen.findByRole('checkbox', {
    name: /Developer/,
  });
  expect(devItem.getAttribute('aria-checked')).toBe('false');
  await user.click(devItem);
  expect(onChange).toHaveBeenLastCalledWith({
    kind: 'bind',
    actorId: 'actor-1',
    etag: 7,
    role: { role_id: developer.id, role_etag: 9 },
  });

  // Switching from Viewer to Admin uses atomic built-in replacement.
  const adminItem = screen.getByRole('checkbox', {
    name: /Admin.*Replaces Viewer/,
  });
  await user.click(adminItem);
  expect(onChange).toHaveBeenLastCalledWith({
    kind: 'replace',
    actorId: 'actor-1',
    etag: 7,
    role: { role_id: ADMIN, role_etag: 5 },
  });

  await user.click(removeHistory);
  expect(onChange).toHaveBeenLastCalledWith({
    kind: 'unbind',
    actorId: 'actor-1',
    etag: 7,
    bindingId: 'custom-binding',
  });
});

test('disambiguates duplicate role display names using role keys', async () => {
  const user = userEvent.setup();
  const customAdmin: RbacRole = {
    ...developer,
    id: 'custom:ops-admin',
    key: 'ops-admin',
    name: 'Admin',
    etag: 12,
  };
  render(
    <table>
      <tbody>
        <AccessActorRow
          record={{
            ...actor,
            bindings: [{ id: 'custom-admin-b', role_id: customAdmin.id }],
          }}
          roles={[viewer, admin, customAdmin]}
          starred={emptyStarred}
          editable
          pending={false}
          can={canManage}
          onChange={vi.fn()}
        />
      </tbody>
    </table>,
  );
  expect(
    screen.getByRole('button', { name: 'Remove Admin (ops-admin) from Ada' }),
  ).toBeDefined();
  await user.click(
    screen.getByRole('button', { name: 'Manage roles for Ada' }),
  );
  expect(
    await screen.findByRole('checkbox', { name: /Admin \(admin\)/ }),
  ).toBeDefined();
});

test('keeps unbinding available without possession of unassigned roles', async () => {
  const user = userEvent.setup();
  const onChange = vi.fn();
  render(
    <table>
      <tbody>
        <AccessActorRow
          record={actor}
          roles={[viewer, admin, developer]}
          starred={emptyStarred}
          editable
          pending={false}
          can={(name) => name === 'usage:read'}
          onChange={onChange}
        />
      </tbody>
    </table>,
  );
  await user.click(
    screen.getByRole('button', { name: 'Manage roles for Ada' }),
  );
  const adminItem = (await screen.findByRole('checkbox', {
    name: /Admin/,
  })) as HTMLButtonElement;
  expect(adminItem.disabled).toBe(true);

  await user.click(
    screen.getByRole('button', { name: 'Remove Viewer from Ada' }),
  );
  expect(onChange).toHaveBeenCalledWith({
    kind: 'unbind',
    actorId: 'actor-1',
    etag: 7,
    bindingId: 'viewer-binding',
  });
});

test('filters people by search and role and inspects role permissions', async () => {
  const user = userEvent.setup();
  const sdk = createSdkTestAgent();
  const secondActor: ActorAssignment = {
    actor: {
      ...actor.actor,
      id: 'actor-2',
      subject: 'dev-user',
      display_name: 'Grace',
      email: 'grace@example.test',
    },
    bindings: [{ id: 'b-dev', role_id: developer.id }],
  };
  render(
    <div>
      <AccessPeopleTable
        actors={[actor, secondActor]}
        roles={[viewer, admin, developer]}
        starred={new Set(['upstream_credentials:update'])}
        editable
        pending={false}
        can={canManage}
        onChange={vi.fn()}
      />
      <AccessRolesList
        roles={[viewer, admin, developer]}
        actors={[actor, secondActor]}
        defaultRoleId={developer.id}
        starred={new Set(['upstream_credentials:update'])}
      />
    </div>,
  );
  expect(screen.getByText('Ada')).toBeDefined();
  expect(screen.getByText('Grace')).toBeDefined();

  await user.type(
    screen.getByRole('searchbox', { name: 'Filter people' }),
    'grace',
  );
  expect(screen.queryByText('Ada')).toBeNull();
  expect(screen.getByText('Grace')).toBeDefined();

  // The role disclosure starts expanded and supports both native button keys.
  const disclosure = screen.getByRole('button', {
    name: /^Developer/,
    expanded: true,
  });
  expect(screen.getByText('upstream_credentials')).toBeDefined();
  disclosure.focus();
  await user.keyboard('{Enter}');
  expect(disclosure.getAttribute('aria-expanded')).toBe('false');
  expect(screen.queryByText('upstream_credentials')).toBeNull();
  await user.keyboard(' ');
  expect(disclosure.getAttribute('aria-expanded')).toBe('true');
  expect(screen.getByText('upstream_credentials')).toBeDefined();

  const [roleFilter] = await sdk.query({
    kind: 'select',
    text: 'Filter by role',
  });
  expect(roleFilter).toMatchObject({
    items: expect.arrayContaining([
      { value: VIEWER, label: 'Viewer' },
      { value: developer.id, label: 'Developer' },
    ]),
  });
  await sdk.act([{ ref: roleFilter!.ref, action: 'setValue', args: [VIEWER] }]);
  expect(screen.getByText('No matching identities')).toBeDefined();
  expect(screen.queryByText('Grace')).toBeNull();

  await sdk.act([
    { ref: roleFilter!.ref, action: 'setValue', args: [developer.id] },
  ]);
  expect(screen.getByText('Grace')).toBeDefined();
  expect(screen.queryByText('Ada')).toBeNull();
  expect(sdk.snapshot()).toContainEqual(
    expect.objectContaining({ ref: roleFilter!.ref, value: developer.id }),
  );
});

test('applies read-only default roles immediately and clears to None', async () => {
  const user = userEvent.setup();
  const onChange = vi.fn();
  const { rerender } = render(
    <AccessDefaultRole
      settings={{
        mode: 'shadow',
        default_role_id: null,
        etag: 11,
      }}
      roles={[viewer, admin, developer]}
      starred={new Set(['upstream_credentials:update'])}
      editable
      pending={false}
      can={canManage}
      onChange={onChange}
    />,
  );
  await user.click(screen.getByRole('combobox', { name: 'Default role' }));
  expect(await screen.findAllByRole('option')).toHaveLength(4);
  await user.click(screen.getByRole('option', { name: 'Viewer' }));
  expect(onChange).toHaveBeenCalledWith({
    kind: 'default',
    etag: 11,
    role: { role_id: VIEWER, role_etag: 2 },
  });
  expect(screen.queryByRole('alertdialog')).toBeNull();

  rerender(
    <AccessDefaultRole
      settings={{
        mode: 'shadow',
        default_role_id: VIEWER,
        etag: 12,
      }}
      roles={[viewer, admin, developer]}
      starred={new Set(['upstream_credentials:update'])}
      editable
      pending={false}
      can={canManage}
      onChange={onChange}
    />,
  );
  await user.click(screen.getByRole('combobox', { name: 'Default role' }));
  await user.click(await screen.findByRole('option', { name: 'None' }));
  expect(onChange).toHaveBeenLastCalledWith({
    kind: 'default',
    etag: 12,
    role: null,
  });
});

test('warns and requires confirmation before setting a risky custom or admin default role', async () => {
  const user = userEvent.setup();
  const sdk = createSdkTestAgent();
  const onChange = vi.fn();
  render(
    <AccessDefaultRole
      settings={{
        mode: 'shadow',
        default_role_id: developer.id,
        etag: 15,
      }}
      roles={[viewer, admin, developer]}
      starred={new Set(['upstream_credentials:update'])}
      editable
      pending={false}
      can={canManage}
      onChange={onChange}
    />,
  );
  expect(screen.getByText('Elevated default')).toBeDefined();

  // Picking Admin opens confirmation listing access management permissions; cancel does not submit.
  await user.click(screen.getByRole('combobox', { name: 'Default role' }));
  await user.click(await screen.findByRole('option', { name: 'Admin' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(within(dialog).getByText('Set Admin as default role?')).toBeDefined();
  expect(within(dialog).getByText('Access management')).toBeDefined();
  expect(within(dialog).getByText(RBAC.escalate)).toBeDefined();
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  expect(onChange).not.toHaveBeenCalled();

  const [role] = await sdk.query({ kind: 'select', text: 'Default role' });
  expect(role).toMatchObject({ value: developer.id });
  await user.click(screen.getByRole('combobox', { name: 'Default role' }));
  await user.click(await screen.findByRole('option', { name: 'Admin' }));
  const [review] = await sdk.query({
    kind: 'dialog',
    text: 'Set Admin as default role?',
  });
  expect(review).toMatchObject({ open: true });
  expect(onChange).not.toHaveBeenCalled();
  await sdk.act([{ ref: review!.ref, action: 'press', args: ['Cancel'] }]);
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(onChange).not.toHaveBeenCalled();
  expect(sdk.snapshot()).toContainEqual(
    expect.objectContaining({ ref: role!.ref, value: developer.id }),
  );

  // Confirming submits the default-role mutation.
  await user.click(screen.getByRole('combobox', { name: 'Default role' }));
  await user.click(await screen.findByRole('option', { name: 'Admin' }));
  const confirmDialog = await screen.findByRole('alertdialog');
  await user.click(
    within(confirmDialog).getByRole('button', { name: 'Set default role' }),
  );
  expect(onChange).toHaveBeenCalledWith({
    kind: 'default',
    etag: 15,
    role: { role_id: ADMIN, role_etag: 5 },
  });
});

test('shows the full proposal to readers and guards Apply with the reviewed destination and CAS', async () => {
  const user = userEvent.setup();
  const onApply = vi.fn();
  const review: ReviewedProposal = {
    role_id: VIEWER,
    etag: 2,
    proposal: {
      release: '3.0.0',
      epoch: 10,
      additions: ['plugins:upload'],
      removals: ['request_events:list'],
      requires_clear_default: true,
      release_notes: 'Admit a new plugin provider.',
    },
  };
  const starred = new Set(['plugins:upload']);
  const role = {
    ...viewer,
    permissions: [...viewer.permissions, 'request_events:list'],
  };
  const canWriteOnly = (name: string) =>
    [RBAC.rolesWrite, RBAC.bindingsWrite, 'plugins:upload'].includes(name);
  const { rerender } = render(
    <AccessRelease
      role={role}
      review={review}
      starred={starred}
      can={canWriteOnly}
      pending={false}
      onApply={onApply}
    />,
  );
  for (const text of [
    'Viewer update · 3.0.0',
    'Admit a new plugin provider.',
    'Applies to everyone with this role.',
    'plugins:upload',
    'request_events:list',
    'Higher-risk permission',
  ]) {
    expect(screen.getByText(text)).toBeDefined();
  }
  expect(
    screen.queryByRole('button', { name: 'Apply Viewer update' }),
  ).toBeNull();
  rerender(
    <AccessRelease
      role={role}
      review={review}
      starred={starred}
      can={canManage}
      pending={false}
      onApply={onApply}
    />,
  );
  const apply = screen.getByRole<HTMLButtonElement>('button', {
    name: 'Apply Viewer update',
  });
  expect(apply.disabled).toBe(true);
  expect(
    screen.getByText(/Set Default role to None before applying/),
  ).toBeDefined();
  const cleared = {
    ...review,
    proposal: { ...review.proposal!, requires_clear_default: false },
  };
  rerender(
    <AccessRelease
      role={role}
      review={cleared}
      starred={starred}
      can={canManage}
      pending={false}
      onApply={onApply}
    />,
  );
  await user.click(apply);
  expect(onApply).toHaveBeenCalledWith({
    kind: 'apply',
    roleId: VIEWER,
    etag: 2,
    epoch: 10,
    release: '3.0.0',
  });
});

test('only a human manager can advance one step and only break-glass can downgrade', async () => {
  const user = userEvent.setup();
  const onChange = vi.fn();
  const props = { etag: 3, can: canManage, pending: false, onChange } as const;
  const { rerender } = render(
    <AccessMode {...props} mode="off" sessionKind="human" />,
  );
  expect(screen.getByText('Off')).toBeDefined();
  await user.click(screen.getByRole('button', { name: 'Move to shadow' }));
  expect(onChange).not.toHaveBeenCalled();
  const confirm = await screen.findByRole('alertdialog');
  expect(screen.queryByRole('button', { name: 'Move to enforce' })).toBeNull();
  await user.click(
    within(confirm).getByRole('button', { name: 'Move to shadow' }),
  );
  expect(onChange).toHaveBeenLastCalledWith({
    kind: 'mode',
    from: 'off',
    to: 'shadow',
    etag: 3,
  });

  rerender(<AccessMode {...props} mode="shadow" sessionKind="service" />);
  expect(screen.getByText('Shadow')).toBeDefined();
  expect(screen.queryByRole('button', { name: 'Move to enforce' })).toBeNull();
  rerender(<AccessMode {...props} mode="enforce" sessionKind="human" />);
  expect(screen.queryByRole('button', { name: /^Downgrade/ })).toBeNull();
  rerender(<AccessMode {...props} mode="enforce" sessionKind="break_glass" />);
  await user.click(screen.getByRole('button', { name: 'Downgrade to shadow' }));
  const warning = await screen.findByRole('alertdialog');
  expect(
    within(warning).getByText(
      /reopens ordinary admin routes across the entire admin fleet/,
    ),
  ).toBeDefined();
  await user.click(
    within(warning).getByRole('button', { name: 'Downgrade to shadow' }),
  );
  expect(onChange).toHaveBeenLastCalledWith({
    kind: 'mode',
    from: 'enforce',
    to: 'shadow',
    etag: 3,
  });

  // Break-glass viewing as a role cannot advance or downgrade mode.
  rerender(
    <AccessMode
      {...props}
      mode="shadow"
      sessionKind="break_glass"
      isViewingAs
    />,
  );
  expect(screen.queryByRole('button', { name: 'Move to enforce' })).toBeNull();
  expect(screen.queryByRole('button', { name: /^Downgrade/ })).toBeNull();
});

test('offers View as action per role and shows Viewing badge for active role', async () => {
  const user = userEvent.setup();
  const onViewAs = vi.fn();
  const { rerender } = render(
    <AccessRolesList
      roles={[viewer, admin, developer]}
      starred={new Set(['upstream_credentials:update'])}
      activeViewAsRoleId={null}
      onViewAs={onViewAs}
    />,
  );
  await user.click(screen.getByRole('button', { name: 'View as Developer' }));
  expect(onViewAs).toHaveBeenCalledWith(developer.id);

  rerender(
    <AccessRolesList
      roles={[viewer, admin, developer]}
      starred={new Set(['upstream_credentials:update'])}
      activeViewAsRoleId={developer.id}
      onViewAs={onViewAs}
    />,
  );
  expect(screen.getByText('Viewing')).toBeDefined();
  expect(
    screen.queryByRole('button', { name: 'View as Developer' }),
  ).toBeNull();
  expect(screen.getByRole('button', { name: 'View as Viewer' })).toBeDefined();
});
