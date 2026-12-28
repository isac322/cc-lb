import {
  type ActorAssignment,
  ADMIN,
  MANAGER_PERMISSIONS,
  type RbacRole,
  VIEWER,
} from '../../lib/rbac';
import { count, listWords } from './permissions';

type Actor = ActorAssignment['actor'];

function roleRank(roleId: string): number {
  return roleId === VIEWER ? 0 : roleId === ADMIN ? 1 : 2;
}

/**
 * For a role this session cannot read. The end of the ID tells roles apart;
 * IDs made at the same moment start alike.
 */
function fallbackRoleName(roleId: string): string {
  return roleId === VIEWER
    ? 'Viewer'
    : roleId === ADMIN
      ? 'Admin'
      : `Custom role\u00a0…${roleId.slice(-6)}`;
}

export function sortRoles(roles: readonly RbacRole[]): RbacRole[] {
  return [...roles].sort(
    (a, b) =>
      roleRank(a.id) - roleRank(b.id) ||
      a.name.localeCompare(b.name) ||
      a.key.localeCompare(b.key),
  );
}

/** Names a role; two roles with one name also show their key. */
export type RoleNames = (roleId: string) => string;

export function roleNames(roles: readonly RbacRole[]): RoleNames {
  const uses = new Map<string, number>();
  for (const { name } of roles) uses.set(name, (uses.get(name) ?? 0) + 1);
  const names = new Map(
    roles.map((role) => [
      role.id,
      (uses.get(role.name) ?? 0) > 1 ? `${role.name} (${role.key})` : role.name,
    ]),
  );
  return (id) => names.get(id) ?? fallbackRoleName(id);
}

export function sortRoleIds(
  ids: Iterable<string>,
  nameOf: RoleNames,
): string[] {
  return [...ids].sort(
    (a, b) => roleRank(a) - roleRank(b) || nameOf(a).localeCompare(nameOf(b)),
  );
}

export function personName(actor: Actor): string {
  return actor.display_name || actor.email || actor.subject;
}

export function canSignIn({ actor }: ActorAssignment): boolean {
  return actor.disabled_at_unix_secs === null;
}

export function heldRoleIds({ bindings }: ActorAssignment): string[] {
  return bindings.map((binding) => binding.role_id);
}

/** People by name, then services, then everyone whose sign-in is off. */
export function sortPeople(
  records: readonly ActorAssignment[],
): ActorAssignment[] {
  const rank = (record: ActorAssignment) =>
    canSignIn(record) ? (record.actor.kind === 'service' ? 1 : 0) : 2;
  return [...records].sort(
    (a, b) =>
      rank(a) - rank(b) ||
      personName(a.actor).localeCompare(personName(b.actor)),
  );
}

/** "3 people and 1 service" */
export function headcount(records: readonly ActorAssignment[]): string {
  const services = records.filter(
    ({ actor }) => actor.kind === 'service',
  ).length;
  const people = records.length - services;
  return listWords([
    ...(people > 0 || services === 0
      ? [count(people, 'person', 'people')]
      : []),
    ...(services > 0 ? [count(services, 'service')] : []),
  ]);
}

export function permissionsOf(
  roleIds: Iterable<string>,
  roles: readonly RbacRole[],
): Set<string> {
  const held = new Set(roleIds);
  return new Set(
    roles.flatMap((role) => (held.has(role.id) ? role.permissions : [])),
  );
}

export function managesAccess(permissions: ReadonlySet<string>): boolean {
  return MANAGER_PERMISSIONS.every((name) => permissions.has(name));
}
