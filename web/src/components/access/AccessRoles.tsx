import { ChevronRight, Eye } from 'lucide-react';
import { type ReactNode, useId, useMemo, useState } from 'react';
import { toast } from 'sonner';
import {
  type ActorAssignment,
  analyzeDefaultRoleRisk,
  type RbacRole,
} from '../../lib/rbac';
import {
  Button,
  buttonClassName,
  cx,
  EmptyState,
  SECTION_LINK_CLASS,
} from '../ui/primitives';
import { PermissionAreas } from './PermissionList';
import { headcount, heldRoleIds, roleNames, sortRoles } from './people';
import { count, permissionSummary } from './permissions';

/** Every role: who holds it, what it allows, and how the console looks with it. */
export function AccessRoles({
  roles,
  catalogSize,
  actors,
  defaultRoleId,
  starred,
  viewAsRoleId,
  onViewAs,
  onShowHolders,
  updateFor,
}: {
  roles: readonly RbacRole[];
  /** How many permissions exist, to tell "everything" from "a lot". */
  catalogSize: number;
  actors: readonly ActorAssignment[] | undefined;
  defaultRoleId: string | null | undefined;
  starred: ReadonlySet<string>;
  viewAsRoleId: string | null;
  onViewAs: (roleId: string) => Promise<void>;
  onShowHolders: (roleId: string) => void;
  /** The waiting update of a built-in role, if any. */
  updateFor: (role: RbacRole) => ReactNode;
}) {
  const ordered = useMemo(() => sortRoles(roles), [roles]);
  const nameOf = useMemo(() => roleNames(roles), [roles]);
  const [switchingTo, setSwitchingTo] = useState<string | null>(null);

  if (ordered.length === 0) {
    return (
      <EmptyState
        title="No roles"
        description="cc-lb returned no roles, not even the built-in ones. Check the server log."
      />
    );
  }
  return (
    <ul className="@container flex flex-col divide-y divide-border-row border-y border-border-row">
      {ordered.map((role) => (
        <RoleItem
          key={role.id}
          role={role}
          name={nameOf(role.id)}
          summary={permissionSummary(role.permissions, catalogSize)}
          holders={actors?.filter((record) =>
            heldRoleIds(record).includes(role.id),
          )}
          isDefault={defaultRoleId === role.id}
          starred={starred}
          viewing={viewAsRoleId === role.id}
          switching={switchingTo === role.id}
          disabled={switchingTo !== null}
          onViewAs={() => {
            setSwitchingTo(role.id);
            onViewAs(role.id)
              .catch(() =>
                toast.error(`Could not preview ${nameOf(role.id)}. Try again.`),
              )
              .finally(() => setSwitchingTo(null));
          }}
          onShowHolders={() => onShowHolders(role.id)}
          update={updateFor(role)}
        />
      ))}
    </ul>
  );
}

function RoleItem({
  role,
  name,
  summary,
  holders,
  isDefault,
  starred,
  viewing,
  switching,
  disabled,
  onViewAs,
  onShowHolders,
  update,
}: {
  role: RbacRole;
  name: string;
  summary: string | null;
  holders: readonly ActorAssignment[] | undefined;
  isDefault: boolean;
  starred: ReadonlySet<string>;
  viewing: boolean;
  switching: boolean;
  disabled: boolean;
  onViewAs: () => void;
  onShowHolders: () => void;
  update: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const headingId = useId();
  const listId = useId();
  const risk = analyzeDefaultRoleRisk(role, starred);
  return (
    <li
      aria-labelledby={headingId}
      className="flex flex-col gap-1.5 pt-4 pb-2.5"
    >
      <div className="flex flex-col gap-x-6 gap-y-2 @2xl:flex-row @2xl:items-start @2xl:justify-between">
        <div className="min-w-0 max-w-[70ch]">
          <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5">
            <h2
              id={headingId}
              className="min-w-0 text-title-card text-text wrap-break-word"
            >
              {name}
            </h2>
            <span className="text-body-sm text-text-faint">
              {role.kind === 'builtin' ? 'Built-in' : 'Custom'}
            </span>
            {isDefault ? (
              <span
                className={cx(
                  'text-body-sm',
                  risk.accessManagement.length > 0
                    ? 'text-danger-text'
                    : risk.starred.length > 0
                      ? 'text-warn-text'
                      : 'text-text-muted',
                )}
              >
                Given to new people
              </span>
            ) : null}
          </div>
          {summary ? (
            <p className="mt-1 text-body text-text-muted">{summary}</p>
          ) : null}
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-1">
          {holders === undefined ? null : holders.length > 0 ? (
            <button
              type="button"
              aria-label={`Show who has ${name}: ${headcount(holders)}`}
              onClick={onShowHolders}
              className={SECTION_LINK_CLASS}
            >
              {headcount(holders)}
            </button>
          ) : (
            <span className="text-body text-text-faint">Nobody has it</span>
          )}
          {viewing ? (
            <span className="text-body text-warn-text">Previewing</span>
          ) : (
            <Button
              iconLeft={<Eye aria-hidden="true" strokeWidth={1.75} />}
              aria-label={`View as ${name}`}
              loading={switching}
              disabled={disabled}
              onClick={onViewAs}
            >
              View as
            </Button>
          )}
        </div>
      </div>
      {update ? <div className="my-1.5">{update}</div> : null}
      <div>
        <button
          type="button"
          aria-expanded={open}
          aria-controls={open ? listId : undefined}
          aria-label={`${count(role.permissions.length, 'permission')} of ${name}`}
          onClick={() => setOpen((shown) => !shown)}
          className={cx(buttonClassName('ghost'), '-ml-3')}
        >
          <ChevronRight
            aria-hidden="true"
            strokeWidth={1.75}
            className={cx(
              'transition-transform motion-reduce:transition-none',
              open && 'rotate-90',
            )}
          />
          {count(role.permissions.length, 'permission')}
        </button>
        {open ? (
          <div id={listId} className="pt-3 pb-4 pl-5.5">
            {role.permissions.length > 0 ? (
              <PermissionAreas
                permissions={role.permissions}
                starred={starred}
                headingLevel={3}
                code
                columns
              />
            ) : (
              <p className="text-body text-text-muted">
                This role allows nothing.
              </p>
            )}
          </div>
        ) : null}
      </div>
    </li>
  );
}
