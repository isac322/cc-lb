import { useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { useId, useState } from 'react';
import { toast } from 'sonner';
import {
  type AdminSession,
  useOrdinaryPermission,
} from '../../lib/authSession';
import { auditLink } from '../../lib/links';
import { useNumbers } from '../../lib/numbers';
import {
  type ActorAssignment,
  analyzeDefaultRoleRisk,
  mayAssign,
  RBAC,
  type RbacRole,
} from '../../lib/rbac';
import { CopyField } from '../kit/CopyField';
import { ImpactDialog } from '../kit/ImpactDialog';
import { InspectorGroup } from '../kit/Inspector';
import { CheckboxInput } from '../ui/NativeControls';
import {
  Button,
  cx,
  Notice,
  SECTION_LINK_CLASS,
  ToggleSwitch,
} from '../ui/primitives';
import {
  accessErrorMessage,
  offerRoleUndo,
  saveRoles,
  useAccessWrite,
  useAccessWriting,
} from './accessWrites';
import { EditConflict } from './EditConflict';
import { PermissionAreas, PermissionChange } from './PermissionList';
import {
  canSignIn,
  heldRoleIds,
  managesAccess,
  permissionsOf,
  personName,
  roleNames,
  sortRoleIds,
  sortRoles,
} from './people';
import { count, listWords, roleRiskLabel } from './permissions';

/** Role changes that are not saved yet, and the revision they started from. */
export type RoleDraft = {
  actorId: string;
  etag: number;
  add: readonly string[];
  remove: readonly string[];
};

const sameRoles = (a: ReadonlySet<string>, b: ReadonlySet<string>) =>
  a.size === b.size && [...a].every((id) => b.has(id));

/** The roles the person would hold: the draft on top of the saved ones. */
export function draftRoles(
  record: ActorAssignment,
  draft: RoleDraft | null,
  roles: readonly RbacRole[],
): Set<string> {
  const next = new Set(heldRoleIds(record));
  if (draft?.actorId !== record.actor.id) return next;
  for (const id of draft.remove) next.delete(id);
  for (const id of draft.add) {
    pickRole(next, id, roles);
  }
  return next;
}

/** Viewer and Admin exclude each other; picking one drops the other. */
function pickRole(
  next: Set<string>,
  id: string,
  roles: readonly RbacRole[],
): void {
  if (roles.find((role) => role.id === id)?.kind === 'builtin') {
    for (const role of roles) if (role.kind === 'builtin') next.delete(role.id);
  }
  next.add(id);
}

export function isRoleDraftDirty(
  record: ActorAssignment | undefined,
  draft: RoleDraft | null,
  roles: readonly RbacRole[],
): boolean {
  return (
    record !== undefined &&
    draft !== null &&
    !sameRoles(new Set(heldRoleIds(record)), draftRoles(record, draft, roles))
  );
}

/** One identity: may it sign in, which roles, and what that allows. */
export function AccessPerson({
  record,
  actors,
  roles,
  starred,
  session,
  editable,
  draft,
  onDraft,
  onStatus,
}: {
  record: ActorAssignment;
  actors: readonly ActorAssignment[];
  roles: readonly RbacRole[];
  starred: ReadonlySet<string>;
  session: AdminSession;
  editable: boolean;
  draft: RoleDraft | null;
  onDraft: (draft: RoleDraft | null) => void;
  onStatus: () => void;
}) {
  const queryClient = useQueryClient();
  const write = useAccessWrite(session.refreshSession);
  const undoWrite = useAccessWrite(session.refreshSession);
  const writing = useAccessWriting();
  const canOpen = useOrdinaryPermission();
  const numbers = useNumbers();
  const [reviewing, setReviewing] = useState(false);
  const rolesId = useId();
  const [saving, setSaving] = useState<{
    record: ActorAssignment;
    next: ReadonlySet<string>;
  } | null>(null);
  // While saving, the panel keeps showing what is being saved.
  const shown = write.isPending && saving ? saving.record : record;
  const { actor } = shown;
  const name = personName(actor);
  const signsIn = canSignIn(shown);
  const nameOf = roleNames(roles);
  const heldIds = heldRoleIds(shown);
  const held = new Set(heldIds);
  const next =
    write.isPending && saving ? saving.next : draftRoles(shown, draft, roles);
  const dirty = !sameRoles(held, next);
  const conflict =
    dirty && !write.isPending && draft !== null && draft.etag !== actor.etag;

  const current = permissionsOf(held, roles);
  const planned = permissionsOf(next, roles);
  const gained = [...planned].filter((name) => !current.has(name));
  const lost = [...current].filter((name) => !planned.has(name));
  const removedRoles = roles.filter(({ id }) => held.has(id) && !next.has(id));
  const isSelf = actor.id === session.actor_id;

  // Everything that widens access a lot or cannot simply be put back.
  const gainRisk = analyzeDefaultRoleRisk({ permissions: gained }, starred);
  const risky = [...gainRisk.accessManagement, ...gainRisk.starred];
  const losesOwn = isSelf && removedRoles.length > 0;
  const losesLastManager =
    managesAccess(current) &&
    !managesAccess(planned) &&
    !actors.some(
      (other) =>
        other.actor.id !== actor.id &&
        other.actor.kind === 'human' &&
        canSignIn(other) &&
        managesAccess(permissionsOf(heldRoleIds(other), roles)),
    );
  const oneWay = removedRoles.filter((role) => !mayAssign(role, session.can));
  const needsReview =
    risky.length > 0 || losesOwn || losesLastManager || oneWay.length > 0;

  const toggle = (role: RbacRole, checked: boolean) => {
    const wanted = new Set(next);
    if (checked) pickRole(wanted, role.id, roles);
    else wanted.delete(role.id);
    write.reset();
    onDraft(
      sameRoles(wanted, held)
        ? null
        : {
            actorId: actor.id,
            etag: actor.etag,
            add: [...wanted].filter((id) => !held.has(id)),
            remove: heldIds.filter((id) => !wanted.has(id)),
          },
    );
  };

  const save = () => {
    const saved = new Set(next);
    setSaving({ record, next: saved });
    write.mutate({
      run: () => saveRoles(record, saved, roles),
      done: () => {
        setReviewing(false);
        onDraft(null);
        const message = changeSentence(name, held, saved, nameOf);
        if (losesOwn || oneWay.length > 0) toast.success(message);
        else {
          offerRoleUndo({
            queryClient,
            write: undoWrite,
            record,
            saved,
            message,
          });
        }
      },
    });
  };

  const secondary = [
    actor.email && actor.email !== name ? actor.email : null,
    actor.first_seen_at_unix_secs !== undefined
      ? `First sign-in: ${numbers.dayLabel(actor.first_seen_at_unix_secs)}`
      : null,
  ].filter((part) => part !== null);

  return (
    <div className="flex flex-col gap-6">
      <div>
        {secondary.map((part) => (
          <p key={part} className="text-body text-text-muted wrap-anywhere">
            {part}
          </p>
        ))}
      </div>

      {editable ? (
        <ToggleSwitch
          label="Can sign in"
          description={
            signsIn ? undefined : 'Every request to this console is refused.'
          }
          checked={signsIn}
          disabled={writing}
          onChange={onStatus}
        />
      ) : (
        <p className="text-body text-text">
          {signsIn ? 'Can sign in.' : 'Cannot sign in.'}
        </p>
      )}

      <section aria-labelledby={rolesId}>
        <h3 id={rolesId} className="text-title-card text-text">
          Roles
        </h3>
        {session.mode !== 'enforce' ? (
          <p className="mt-0.5 text-body-sm text-text-faint">
            Roles take full effect once permissions are enforced.
          </p>
        ) : null}
        {editable &&
        signsIn &&
        roles.some(
          (role) => !held.has(role.id) && !mayAssign(role, session.can),
        ) ? (
          <p className="mt-0.5 text-body-sm text-text-faint">
            You can only give roles whose permissions you have yourself.
          </p>
        ) : null}
        {editable && signsIn && roles.length > 0 ? (
          <ul className="mt-2 flex flex-col divide-y divide-border-row border-y border-border-row">
            {sortRoles(roles).map((role) => (
              <RoleChoice
                key={role.id}
                role={role}
                label={nameOf(role.id)}
                checked={next.has(role.id)}
                replaces={
                  role.kind === 'builtin' && !next.has(role.id)
                    ? sortRoles(roles)
                        .filter(
                          (other) =>
                            other.kind === 'builtin' && next.has(other.id),
                        )
                        .map((other) => nameOf(other.id))
                    : []
                }
                risk={roleRiskLabel(role, starred)}
                assignable={held.has(role.id) || mayAssign(role, session.can)}
                disabled={writing || conflict}
                onChange={(checked) => toggle(role, checked)}
              />
            ))}
          </ul>
        ) : (
          <>
            <p className="mt-1 text-body text-text">
              {held.size > 0
                ? sortRoleIds(held, nameOf).map(nameOf).join(', ')
                : 'No role'}
            </p>
            {editable && !signsIn ? (
              <p className="mt-1 text-body-sm text-text-faint">
                Turn sign-in on to give roles.
              </p>
            ) : !session.can(RBAC.rolesRead) ? (
              <p className="mt-1 text-body-sm text-text-faint">
                {editable
                  ? 'You need permission to see roles before you can change them.'
                  : 'You need permission to see role names and what they allow.'}
              </p>
            ) : null}
          </>
        )}
      </section>

      {conflict ? (
        <EditConflict
          title={`${name} changed while you were editing`}
          onKeep={
            signsIn
              ? () => {
                  setReviewing(false);
                  write.reset();
                  onDraft(draft && { ...draft, etag: actor.etag });
                }
              : undefined
          }
          onDiscard={() => {
            setReviewing(false);
            write.reset();
            onDraft(null);
          }}
        >
          {signsIn
            ? `Saved roles are now: ${held.size > 0 ? listWords(sortRoleIds(held, nameOf).map(nameOf)) : 'none'}.`
            : 'Sign-in was turned off, so roles cannot be saved.'}
        </EditConflict>
      ) : null}

      {dirty && !conflict ? (
        // Right after the roles, or at the edge of the panel while they scroll.
        <div className="sticky bottom-0 -mx-4 -my-2 flex flex-wrap items-center justify-between gap-x-3 gap-y-2 bg-bg px-4 py-2 after:absolute after:inset-x-0 after:top-full after:h-4 after:bg-bg">
          <p role="status" className="text-body-sm text-text-muted">
            Not saved yet
          </p>
          <div className="flex min-w-0 flex-wrap gap-2">
            <Button
              disabled={write.isPending}
              onClick={() => {
                write.reset();
                onDraft(null);
              }}
            >
              Cancel
            </Button>
            <Button
              variant="primary"
              loading={write.isPending && !reviewing}
              disabled={writing && !write.isPending}
              onClick={() => {
                write.reset();
                if (needsReview) setReviewing(true);
                else save();
              }}
            >
              {needsReview ? 'Review and save' : 'Save roles'}
            </Button>
          </div>
        </div>
      ) : null}

      {write.error && (!reviewing || conflict) ? (
        <Notice tone="danger" title="Not saved">
          {accessErrorMessage(write.error)}
        </Notice>
      ) : null}

      {dirty && !conflict ? (
        <section aria-label="What changes" className="flex flex-col gap-4">
          {gained.length > 0 ? (
            <PermissionChange
              title={`Gains ${count(gained.length, 'permission')}`}
              permissions={gained}
              starred={starred}
            />
          ) : null}
          {lost.length > 0 ? (
            <PermissionChange
              title={`Loses ${count(lost.length, 'permission')}`}
              permissions={lost}
              starred={starred}
            />
          ) : null}
          {gained.length + lost.length === 0 ? (
            <p className="text-body-sm text-text-muted">
              The other roles already allow the same. No permission changes.
            </p>
          ) : null}
        </section>
      ) : null}

      <div>
        {!dirty && signsIn && roles.length > 0 ? (
          <InspectorGroup
            title="Can do"
            summary={
              current.size > 0
                ? count(current.size, 'permission')
                : 'Nothing yet'
            }
          >
            {current.size > 0 ? (
              <PermissionAreas permissions={current} starred={starred} />
            ) : (
              <p className="text-body-sm text-text-muted">
                Without a role there is nothing to see in this console.
              </p>
            )}
          </InspectorGroup>
        ) : null}
        <InspectorGroup title="Technical details" summary={actor.subject}>
          <div className="flex flex-col gap-3">
            <CopyField label="Signed in through" value={actor.authority} />
            <CopyField label="Subject" value={actor.subject} />
            <CopyField label="ID" value={actor.id} />
          </div>
        </InspectorGroup>
        {canOpen('audit_logs:read') ? (
          <Link
            {...auditLink({ kind: 'actor', id: actor.id })}
            className={cx(SECTION_LINK_CLASS, 'mt-4')}
          >
            Changes to {name} in Audit
          </Link>
        ) : null}
      </div>

      <ImpactDialog
        open={reviewing && dirty && !conflict}
        title={
          gainRisk.accessManagement.length > 0
            ? `Let ${name} manage console access?`
            : `Change the roles of ${name}?`
        }
        stops={[
          `${changeSentence(name, held, next, nameOf)}.`,
          ...(gainRisk.accessManagement.length > 0
            ? [
                `${name} will be able to change who can open this console and what they can do, including your own access.`,
              ]
            : []),
          ...(losesOwn
            ? [
                `These are your own roles. ${count(lost.length, 'permission')} stop working for you at once.`,
              ]
            : []),
          ...(losesLastManager
            ? [
                'No other person manages console access, so cc-lb may refuse this.',
              ]
            : []),
        ]}
        lost={
          losesOwn && !planned.has(RBAC.bindingsWrite)
            ? [
                'You cannot give yourself these roles again. Someone else has to.',
              ]
            : oneWay.length > 0
              ? [
                  `You cannot give ${listWords(oneWay.map(({ id }) => nameOf(id)))} back, because you do not have all of its permissions yourself.`,
                ]
              : []
        }
        confirmLabel={`Change the roles of ${name}`}
        tone={
          gainRisk.accessManagement.length > 0 ||
          losesOwn ||
          losesLastManager ||
          oneWay.length > 0
            ? 'danger'
            : 'neutral'
        }
        pending={write.isPending}
        error={write.error ? accessErrorMessage(write.error) : undefined}
        onCancel={() => {
          write.reset();
          setReviewing(false);
        }}
        onConfirm={save}
      >
        {risky.length > 0 ? (
          <PermissionChange
            title="High-risk permissions gained"
            permissions={risky}
          />
        ) : null}
      </ImpactDialog>
    </div>
  );
}

function RoleChoice({
  role,
  label,
  checked,
  replaces,
  risk,
  assignable,
  disabled,
  onChange,
}: {
  role: RbacRole;
  label: string;
  checked: boolean;
  /** Built-in roles this one would take the place of. */
  replaces: readonly string[];
  risk: string | null;
  assignable: boolean;
  disabled: boolean;
  onChange: (checked: boolean) => void;
}) {
  const id = useId();
  const nameId = useId();
  const noteId = useId();
  const facts = [
    count(role.permissions.length, 'permission'),
    ...(risk ? [risk] : []),
    ...(assignable
      ? replaces.length > 0
        ? [`Replaces ${listWords(replaces)}`]
        : []
      : ['You cannot give this role']),
  ];
  return (
    <li>
      <label
        htmlFor={id}
        className={cx(
          'flex min-h-11 items-start gap-3 py-2.5',
          assignable ? 'cursor-pointer' : 'cursor-not-allowed',
        )}
      >
        <CheckboxInput
          id={id}
          className="mt-0.5 size-4 shrink-0 accent-accent"
          checked={checked}
          disabled={disabled || !assignable}
          aria-labelledby={nameId}
          aria-describedby={noteId}
          onChange={(event) => onChange(event.currentTarget.checked)}
        />
        <span className="min-w-0">
          <span
            id={nameId}
            className="block text-body font-medium text-text wrap-break-word"
          >
            {label}
          </span>
          <span id={noteId} className="block text-body-sm text-text-faint">
            {facts.join(' · ')}
          </span>
        </span>
      </label>
    </li>
  );
}

/** "Grace Lim gets Key manager and loses Viewer" */
function changeSentence(
  name: string,
  before: ReadonlySet<string>,
  after: ReadonlySet<string>,
  nameOf: (id: string) => string,
): string {
  const words = (ids: string[]) =>
    listWords(sortRoleIds(ids, nameOf).map(nameOf));
  const added = [...after].filter((id) => !before.has(id));
  const removed = [...before].filter((id) => !after.has(id));
  return `${name} ${[
    added.length > 0 ? `gets ${words(added)}` : null,
    removed.length > 0 ? `loses ${words(removed)}` : null,
  ]
    .filter(Boolean)
    .join(' and ')}`;
}
