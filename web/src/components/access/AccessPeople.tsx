import { Input } from '@ui-sdk/react/input';
import { Search, Wrench } from 'lucide-react';
import { useMemo, useState } from 'react';
import type { AdminSession } from '../../lib/authSession';
import type { ActorAssignment, RbacRole } from '../../lib/rbac';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { Inspector } from '../kit/Inspector';
import {
  Button,
  cx,
  EmptyState,
  INPUT_SM_CLASS,
  Notice,
  ToggleSwitch,
} from '../ui/primitives';
import { Select } from '../ui/Select';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../ui/Table';
import { AccessPerson, isRoleDraftDirty, type RoleDraft } from './AccessPerson';
import { AccessStatusDialog } from './AccessStatusDialog';
import { useAccessWriting } from './accessWrites';
import {
  canSignIn,
  headcount,
  heldRoleIds,
  personName,
  roleNames,
  sortPeople,
  sortRoleIds,
} from './people';

/** Filter values that are not a role ID. */
const NO_ROLE = 'none';
const SIGN_IN_OFF = 'off';

export type PeopleView = {
  /** Open person. */
  person?: string | undefined;
  /** Role ID, `none` or `off`. */
  role?: string | undefined;
  q?: string | undefined;
};

function matches(
  { actor, bindings }: ActorAssignment,
  { role, q }: PeopleView,
): boolean {
  if (role === SIGN_IN_OFF) {
    if (actor.disabled_at_unix_secs === null) return false;
  } else if (role === NO_ROLE) {
    if (bindings.length > 0) return false;
  } else if (role && !bindings.some((binding) => binding.role_id === role)) {
    return false;
  }
  const needle = q?.trim().toLowerCase();
  return (
    !needle ||
    [actor.display_name, actor.email, actor.subject, actor.authority].some(
      (text) => text?.toLowerCase().includes(needle),
    )
  );
}

/** People and services that signed in: who they are, their roles, sign-in. */
export function AccessPeople({
  actors,
  roles,
  starred,
  session,
  editable,
  view,
  onView,
}: {
  actors: readonly ActorAssignment[];
  roles: readonly RbacRole[];
  starred: ReadonlySet<string>;
  session: AdminSession;
  editable: boolean;
  view: PeopleView;
  onView: (change: PeopleView) => void;
}) {
  const [draft, setDraft] = useState<RoleDraft | null>(null);
  const [statusId, setStatusId] = useState<string | null>(null);
  const writing = useAccessWriting();
  const nameOf = useMemo(() => roleNames(roles), [roles]);
  const people = useMemo(() => sortPeople(actors), [actors]);
  // Held roles too: they can be filtered by even when roles cannot be read.
  const roleIds = useMemo(
    () =>
      sortRoleIds(
        new Set([
          ...roles.map((role) => role.id),
          ...actors.flatMap(heldRoleIds),
        ]),
        nameOf,
      ),
    [roles, actors, nameOf],
  );
  const shown = people.filter((record) => matches(record, view));
  const open = view.person
    ? actors.find(({ actor }) => actor.id === view.person)
    : undefined;
  const statusRecord = actors.find(({ actor }) => actor.id === statusId);
  const guard = useDirtyGuard({
    dirty: !writing && isRoleDraftDirty(open, draft, roles),
    onDiscard: () => setDraft(null),
    searchKeys: ['person', 'tab'],
  });
  const filtered = Boolean(view.role || view.q?.trim());

  const step = (direction: 1 | -1) => {
    const at = shown.findIndex(({ actor }) => actor.id === view.person);
    const next = shown[at + direction];
    if (next) onView({ person: next.actor.id });
  };

  return (
    <>
      <Inspector
        open={open !== undefined}
        onClose={() => onView({ person: undefined })}
        onStep={step}
        title={open ? personName(open.actor) : ''}
        meta={
          open?.actor.id === session.actor_id && open
            ? 'You'
            : open?.actor.kind === 'service'
              ? 'Service'
              : undefined
        }
        ariaLabel="Person details"
        content={
          open ? (
            <AccessPerson
              key={open.actor.id}
              record={open}
              actors={actors}
              roles={roles}
              starred={starred}
              session={session}
              editable={editable}
              draft={draft?.actorId === open.actor.id ? draft : null}
              onDraft={setDraft}
              onStatus={() =>
                guard.guardClose(() => setStatusId(open.actor.id))
              }
            />
          ) : null
        }
      >
        <div className="flex flex-wrap items-center gap-x-3 gap-y-3">
          <div className="relative min-w-0 flex-1 basis-60 sm:max-w-80">
            <Search
              className="pointer-events-none absolute inset-y-0 left-2.5 my-auto size-4 text-text-faint"
              strokeWidth={1.75}
              aria-hidden="true"
            />
            <Input
              type="search"
              aria-label="Filter people"
              value={view.q ?? ''}
              onChange={(event) =>
                onView({ q: event.target.value || undefined })
              }
              placeholder="Filter by name or email"
              className={cx(INPUT_SM_CLASS, 'pl-8')}
            />
          </div>
          <div className="w-44 max-sm:w-full">
            <Select
              aria-label="Filter by role"
              size="sm"
              allLabel="All roles"
              value={view.role ?? ''}
              onChange={(role) => onView({ role: role || undefined })}
              options={[
                ...roleIds.map((id) => ({ value: id, label: nameOf(id) })),
                { value: NO_ROLE, label: 'No role' },
                { value: SIGN_IN_OFF, label: 'Sign-in off' },
              ]}
            />
          </div>
          <p role="status" className="text-body text-text-faint sm:ml-auto">
            {filtered
              ? `${shown.length} of ${headcount(people)}`
              : 'People appear here after they first sign in.'}
          </p>
        </div>

        {view.person && !open ? (
          <Notice
            className="mt-4"
            title="This person no longer exists"
            action={
              <Button onClick={() => onView({ person: undefined })}>
                Show everyone
              </Button>
            }
          >
            The link is old or comes from another cc-lb server.
          </Notice>
        ) : null}

        {shown.length > 0 ? (
          <div className="@container mt-3">
            <Table aria-label="People and services" className="@max-xl:block">
              <TableHead sticky={false} className="@max-xl:sr-only">
                <tr>
                  <TableHeadCell className="w-[42%]">Name</TableHeadCell>
                  <TableHeadCell>Roles</TableHeadCell>
                  <TableHeadCell className="w-28">Can sign in</TableHeadCell>
                </tr>
              </TableHead>
              <tbody className="@max-xl:block">
                {shown.map((record) => (
                  <PersonRow
                    key={record.actor.id}
                    record={record}
                    roleLabels={sortRoleIds(heldRoleIds(record), nameOf).map(
                      nameOf,
                    )}
                    isSelf={record.actor.id === session.actor_id}
                    selected={record.actor.id === view.person}
                    editable={editable}
                    rolesKnown={roles.length > 0}
                    disabled={writing}
                    onOpen={() => onView({ person: record.actor.id })}
                    onStatus={() => setStatusId(record.actor.id)}
                  />
                ))}
              </tbody>
            </Table>
          </div>
        ) : (
          <EmptyState
            title="Nobody matches"
            description="Try another name, or clear the filters to see everyone."
            action={
              <Button onClick={() => onView({ role: undefined, q: undefined })}>
                Clear filters
              </Button>
            }
          />
        )}
      </Inspector>
      {statusRecord ? (
        <AccessStatusDialog
          key={statusRecord.actor.id}
          record={statusRecord}
          actors={actors}
          roles={roles}
          session={session}
          onClose={() => setStatusId(null)}
        />
      ) : null}
      <DirtyGuardDialog
        guard={guard}
        subject={open ? `the roles of ${personName(open.actor)}` : undefined}
      />
    </>
  );
}

function PersonRow({
  record,
  roleLabels,
  isSelf,
  selected,
  editable,
  rolesKnown,
  disabled,
  onOpen,
  onStatus,
}: {
  record: ActorAssignment;
  roleLabels: readonly string[];
  isSelf: boolean;
  selected: boolean;
  editable: boolean;
  /** False when this session cannot read roles, so it cannot pick any. */
  rolesKnown: boolean;
  disabled: boolean;
  onOpen: () => void;
  onStatus: () => void;
}) {
  const { actor } = record;
  const name = personName(actor);
  const signsIn = canSignIn(record);
  const editsRoles = editable && rolesKnown && signsIn;
  const kind = isSelf ? 'You' : actor.kind === 'service' ? 'Service' : null;
  return (
    <TableRow
      onOpen={onOpen}
      selected={selected}
      className="@max-xl:gate-card @max-xl:flex @max-xl:h-auto @max-xl:flex-col @max-xl:gap-2 @max-xl:py-3"
    >
      <TableCell className="@max-xl:block @max-xl:p-0">
        <div className="flex min-w-0 flex-wrap items-center gap-x-2">
          {actor.kind === 'service' ? (
            <Wrench
              className="size-4 shrink-0 text-text-faint"
              strokeWidth={1.75}
              aria-hidden="true"
            />
          ) : null}
          <span
            className={cx(
              'min-w-0 font-medium wrap-break-word',
              signsIn ? 'text-text' : 'text-text-muted',
            )}
          >
            {name}
          </span>
          {kind ? (
            <span className="text-body-sm text-text-faint">{kind}</span>
          ) : null}
        </div>
        {actor.email && actor.email !== name ? (
          <div className="text-body-sm text-text-faint wrap-anywhere">
            {actor.email}
          </div>
        ) : null}
      </TableCell>
      <TableCell className="@max-xl:block @max-xl:p-0">
        <div className="flex flex-wrap items-center justify-between gap-x-3 @xl:flex-nowrap">
          {roleLabels.length > 0 ? (
            <span className="flex min-w-0 flex-wrap gap-x-1">
              {roleLabels.map((label, index) => (
                // A name moves to the next line whole; it never breaks in a word.
                <span
                  key={label}
                  className={cx(
                    'max-w-full wrap-break-word',
                    signsIn ? 'text-text' : 'text-text-muted',
                  )}
                >
                  {label}
                  {index < roleLabels.length - 1 ? ',' : null}
                </span>
              ))}
            </span>
          ) : (
            <span className="text-text-faint">No role</span>
          )}
          <Button
            variant="ghost"
            className="shrink-0 !text-accent-text @max-xl:-mr-3"
            aria-label={
              editsRoles ? `Edit roles of ${name}` : `Details of ${name}`
            }
            onClick={onOpen}
          >
            {editsRoles ? 'Edit roles' : 'Details'}
          </Button>
        </div>
      </TableCell>
      <TableCell className="@max-xl:flex @max-xl:min-h-6 @max-xl:items-center @max-xl:justify-between @max-xl:p-0">
        <span
          aria-hidden="true"
          className="text-body-sm text-text-faint @xl:hidden"
        >
          Can sign in
        </span>
        {editable ? (
          <ToggleSwitch
            aria-label={`${name} can sign in`}
            variant="compact"
            checked={signsIn}
            disabled={disabled}
            onChange={onStatus}
          />
        ) : (
          <span className={signsIn ? 'text-text-muted' : 'text-text'}>
            {signsIn ? 'Yes' : 'No'}
          </span>
        )}
      </TableCell>
    </TableRow>
  );
}
