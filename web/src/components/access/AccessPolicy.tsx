import { useQueryClient } from '@tanstack/react-query';
import { Radio, RadioGroup, RadioIndicator } from '@ui-sdk/react/radio';
import { type ReactNode, useEffect, useId, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { RbacMode } from '../../lib/api';
import type { AdminSession } from '../../lib/authSession';
import {
  type ActorAssignment,
  analyzeDefaultRoleRisk,
  type DefaultRoleRisk,
  MANAGER_PERMISSIONS,
  mayAssign,
  RBAC,
  type RbacRole,
  type RbacSettings,
  type RbacUpdate,
} from '../../lib/rbac';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { ImpactList } from '../kit/ImpactDialog';
import { useOverlayHistory } from '../kit/useOverlayHistory';
import { Button, cx, Modal, Notice, Skeleton } from '../ui/primitives';
import { Select } from '../ui/Select';
import {
  accessErrorMessage,
  offerDefaultRoleUndo,
  savePolicy,
  useAccessWrite,
} from './accessWrites';
import { EditConflict } from './EditConflict';
import { PermissionChange } from './PermissionList';
import { canSignIn, headcount, roleNames, sortRoles } from './people';

const MODES = ['enforce', 'shadow', 'off'] as const;
const MODE_RANK: Record<RbacMode, number> = { off: 0, shadow: 1, enforce: 2 };
const MODE_LABEL: Record<RbacMode, string> = {
  enforce: 'Enforce',
  shadow: 'Shadow',
  off: 'Off',
};
const MODE_SENTENCE: Record<RbacMode, string> = {
  enforce: 'Permissions are enforced.',
  shadow: 'Permissions are checked but not enforced.',
  off: 'Permissions are not checked.',
};
const MODE_HELP: Record<RbacMode, string> = {
  enforce: 'People can do only what their roles allow.',
  shadow: 'Nothing is refused. Audit records what Enforce would refuse.',
  off: 'Everyone who can sign in can use the whole console.',
};

type NewPeopleRole = {
  text: string;
  /** Why this default deserves a second look. */
  risk: string | null;
  tone: 'warn' | 'danger' | null;
};

function describeDefault(
  settings: RbacSettings,
  roles: readonly RbacRole[],
  starred: ReadonlySet<string>,
): NewPeopleRole {
  if (!settings.default_role_id) {
    return { text: 'New people get no role.', risk: null, tone: null };
  }
  const name = roleNames(roles)(settings.default_role_id);
  const role = roles.find(({ id }) => id === settings.default_role_id);
  const risk = role ? analyzeDefaultRoleRisk(role, starred) : null;
  return {
    text:
      role || roles.length > 0
        ? `New people get the ${name} role.`
        : `New people get this role: ${name}.`,
    ...(risk?.accessManagement.length
      ? {
          risk: 'It lets every new person manage console access.',
          tone: 'danger',
        }
      : risk?.starred.length
        ? { risk: 'It includes high-risk permissions.', tone: 'warn' }
        : risk?.otherWrite.length
          ? { risk: 'It lets every new person make changes.', tone: null }
          : { risk: null, tone: null }),
  };
}

/** Who may do what, in two sentences, with one way to change both. */
export function AccessPolicy({
  session,
  settings,
  settingsState,
  roles,
  actors,
  starred,
}: {
  session: AdminSession;
  settings: RbacSettings | undefined;
  /** Shown while the role for new people is not known. */
  settingsState: ReactNode;
  roles: readonly RbacRole[];
  actors: readonly ActorAssignment[] | undefined;
  starred: ReadonlySet<string>;
}) {
  const [open, setOpen] = useState(false);
  const mode = settings?.mode ?? session.mode;
  const change = mayChange(session, mode);
  const canEdit =
    MODES.some((to) => to !== mode && change(to) === null) ||
    (settings !== undefined && session.can(RBAC.bindingsWrite));
  const newPeople = settings ? describeDefault(settings, roles, starred) : null;
  return (
    <section
      aria-label="Access policy"
      className="flex flex-wrap items-center gap-x-3 gap-y-2"
    >
      <p className="min-w-0 text-body text-text-muted">
        <span className="font-medium text-text">{MODE_SENTENCE[mode]}</span>{' '}
        {newPeople ? (
          <>
            {newPeople.text}
            {newPeople.risk ? (
              <span
                className={cx(
                  newPeople.tone === 'danger' && 'text-danger-text',
                  newPeople.tone === 'warn' && 'text-warn-text',
                )}
              >
                {' '}
                {newPeople.risk}
              </span>
            ) : null}
          </>
        ) : null}
      </p>
      {newPeople ? null : settingsState}
      <Button
        aria-label={
          canEdit ? 'Change access policy' : 'Details of access policy'
        }
        onClick={() => setOpen(true)}
      >
        {canEdit ? 'Change' : 'Details'}
      </Button>
      {open ? (
        <PolicyDialog
          session={session}
          mode={mode}
          etag={settings?.etag ?? session.settings_etag}
          settings={settings}
          roles={roles}
          actors={actors}
          starred={starred}
          canEdit={canEdit}
          onClose={() => setOpen(false)}
        />
      ) : null}
    </section>
  );
}

/** For another mode: null when this session may switch to it, else why not. */
function mayChange(session: AdminSession, mode: RbacMode) {
  return (to: RbacMode): string | null => {
    if (session.view_as) return 'Leave the role preview to change this.';
    const shared = session.kind === 'break_glass';
    if (MODE_RANK[to] < MODE_RANK[mode] && !shared) {
      return 'Only a session with the shared admin token can go back to this.';
    }
    if (
      (!shared && session.kind !== 'human') ||
      !MANAGER_PERMISSIONS.every(session.can)
    ) {
      return 'Only someone who manages console access can change this.';
    }
    return MODE_RANK[to] > MODE_RANK[mode] + 1
      ? 'Switch to Shadow first, then enforce.'
      : null;
  };
}

/** Only what the user chose, and the revision they were looking at. */
type Draft = { etag: number; mode?: RbacMode; roleId?: string };

function PolicyDialog({
  session,
  mode,
  etag,
  settings,
  roles,
  actors,
  starred,
  canEdit,
  onClose,
}: {
  session: AdminSession;
  mode: RbacMode;
  etag: number;
  settings: RbacSettings | undefined;
  roles: readonly RbacRole[];
  actors: readonly ActorAssignment[] | undefined;
  starred: ReadonlySet<string>;
  canEdit: boolean;
  onClose: () => void;
}) {
  const queryClient = useQueryClient();
  const write = useAccessWrite(session.refreshSession);
  const undoWrite = useAccessWrite(session.refreshSession);
  const currentRoleId = settings?.default_role_id ?? '';
  const [draft, setDraft] = useState<Draft | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const roleLabelId = useId();
  const roleHelpId = useId();
  const nameOf = roleNames(roles);

  const nextMode = draft?.mode ?? mode;
  const nextRoleId = draft?.roleId ?? currentRoleId;
  const modeChanged = nextMode !== mode;
  const roleChanged = nextRoleId !== currentRoleId;
  const dirty = modeChanged || roleChanged;
  const conflict =
    dirty && draft !== null && draft.etag !== etag && !write.isPending;
  const asking = reviewing && dirty && !conflict;
  const guard = useDirtyGuard({ dirty: dirty && !write.isPending });

  const target = roles.find(({ id }) => id === nextRoleId);
  const risk =
    roleChanged && target ? analyzeDefaultRoleRisk(target, starred) : null;
  const options = sortRoles(roles).map((role) => ({
    value: role.id,
    label: nameOf(role.id),
    disabled: !mayAssign(role, session.can),
  }));
  const roleReason = !session.can(RBAC.bindingsWrite)
    ? 'You need permission to change who has which role.'
    : roles.length === 0
      ? session.can(RBAC.rolesRead)
        ? 'Roles could not be loaded, so this cannot be changed now.'
        : 'You need permission to see roles.'
      : !currentRoleId && options.every((option) => option.disabled)
        ? 'You can only give roles you hold the permissions of.'
        : null;

  const edit = (change: Pick<Draft, 'mode' | 'roleId'>) => {
    setReviewing(false);
    setDraft({ etag, ...(dirty ? draft : null), ...change });
  };
  const save = () =>
    write.mutate({
      run: () => {
        const steps: Extract<RbacUpdate, { kind: 'mode' | 'default' }>[] = [];
        if (modeChanged) {
          steps.push({ kind: 'mode', from: mode, to: nextMode, etag });
        }
        if (roleChanged) {
          steps.push({
            kind: 'default',
            etag,
            role: target
              ? { role_id: target.id, role_etag: target.etag }
              : null,
          });
        }
        return savePolicy(steps);
      },
      done: () => {
        const roleText = target
          ? `New people now get the ${nameOf(target.id)} role`
          : 'New people now get no role';
        if (modeChanged) {
          toast.success(
            [MODE_SENTENCE[nextMode], roleChanged ? `${roleText}.` : null]
              .filter(Boolean)
              .join(' '),
          );
        } else {
          offerDefaultRoleUndo({
            queryClient,
            write: undoWrite,
            previousRoleId: settings?.default_role_id ?? null,
            savedRoleId: target?.id ?? null,
            message: roleText,
          });
        }
        onClose();
      },
    });

  const change = mayChange(session, mode);
  const review = asking
    ? reviewOf({
        from: mode,
        to: nextMode,
        newRoleName: roleChanged
          ? target
            ? nameOf(target.id)
            : null
          : undefined,
        risk,
        actors,
      })
    : null;
  const leaveReview = () => {
    write.reset();
    setReviewing(false);
  };
  // Back, Escape and a press outside go one step back; Close leaves.
  const requestClose = (reason?: string) => {
    if (write.isPending) return;
    if (asking && reason !== 'close-press') leaveReview();
    else guard.guardClose(onClose);
  };
  useOverlayHistory(true, requestClose);
  // The pressed button goes away with its step.
  const backRef = useRef<HTMLButtonElement>(null);
  const saveRef = useRef<HTMLButtonElement>(null);
  const wasAsking = useRef(asking);
  useEffect(() => {
    if (wasAsking.current === asking) return;
    wasAsking.current = asking;
    (asking ? backRef : saveRef).current?.focus();
  }, [asking]);
  return (
    <>
      <Modal
        open
        onOpenChange={(open, { reason }) => {
          if (!open) requestClose(reason);
        }}
        preventDismiss={write.isPending}
        title={
          review
            ? `${review.action}?`
            : canEdit
              ? 'Change access policy'
              : 'Access policy'
        }
        scrollResetKey={asking ? 1 : 0}
        footer={
          review ? (
            <>
              <Button
                ref={backRef}
                disabled={write.isPending}
                onClick={leaveReview}
              >
                Back
              </Button>
              <Button
                variant={review.risky ? 'danger-solid' : 'primary'}
                loading={write.isPending}
                onClick={save}
              >
                {review.action}
              </Button>
            </>
          ) : canEdit ? (
            <>
              <Button disabled={write.isPending} onClick={onClose}>
                Cancel
              </Button>
              <Button
                ref={saveRef}
                variant="primary"
                disabled={!dirty || conflict}
                loading={write.isPending}
                onClick={() => {
                  write.reset();
                  if (modeChanged || risk?.hasRisk) setReviewing(true);
                  else save();
                }}
              >
                {modeChanged || risk?.hasRisk ? 'Review and save' : 'Save'}
              </Button>
            </>
          ) : (
            <Button onClick={onClose}>Close</Button>
          )
        }
      >
        {review ? (
          <div className="flex flex-col gap-5">
            <ImpactList heading="What happens" items={review.stops} />
            {review.permissions}
            {write.error ? (
              <Notice tone="danger" title="Not saved">
                {accessErrorMessage(write.error)}
              </Notice>
            ) : null}
          </div>
        ) : (
          <div className="flex flex-col gap-6">
            <div>
              <h3 id={`${roleLabelId}-mode`} className="text-label text-text">
                Permission checks
              </h3>
              <RadioGroup
                value={nextMode}
                aria-labelledby={`${roleLabelId}-mode`}
                onValueChange={(next) => {
                  const picked = MODES.find((option) => option === next);
                  if (picked) edit({ mode: picked });
                }}
                className="mt-1.5 flex flex-col divide-y divide-border-row border-y border-border-row"
              >
                {MODES.map((option) => {
                  const current = option === mode;
                  const reason = current ? null : change(option);
                  return (
                    <label
                      key={option}
                      className={cx(
                        'flex items-start gap-3 py-3',
                        reason ? 'cursor-not-allowed' : 'cursor-pointer',
                      )}
                    >
                      <Radio
                        value={option}
                        disabled={reason !== null || write.isPending}
                        className="mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-full border border-subtle-strong bg-bg transition-colors data-[checked]:border-accent data-[disabled]:border-dashed focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                      >
                        <RadioIndicator className="size-2 rounded-full bg-accent" />
                      </Radio>
                      <span className="min-w-0">
                        <span className="flex flex-wrap items-baseline gap-x-2">
                          <span className="text-body font-medium text-text">
                            {MODE_LABEL[option]}
                          </span>
                          {current ? (
                            <span className="text-body-sm text-text-faint">
                              Current
                            </span>
                          ) : null}
                        </span>
                        <span className="mt-0.5 block text-body-sm text-text-muted">
                          {MODE_HELP[option]}
                        </span>
                        {reason ? (
                          <span className="mt-1 block text-body-sm text-text-faint">
                            {reason}
                          </span>
                        ) : null}
                      </span>
                    </label>
                  );
                })}
              </RadioGroup>
            </div>

            {settings ? (
              <div>
                <h3 id={roleLabelId} className="text-label text-text">
                  Role for new people
                </h3>
                <Select
                  aria-labelledby={roleLabelId}
                  aria-describedby={roleHelpId}
                  className="mt-1.5"
                  allLabel="No role"
                  value={nextRoleId}
                  options={
                    currentRoleId &&
                    !options.some((o) => o.value === currentRoleId)
                      ? [
                          ...options,
                          {
                            value: currentRoleId,
                            label: nameOf(currentRoleId),
                          },
                        ]
                      : options
                  }
                  disabled={roleReason !== null || write.isPending}
                  onChange={(roleId) => edit({ roleId })}
                />
                <p
                  id={roleHelpId}
                  className="mt-1.5 text-body-sm text-text-faint"
                >
                  {roleReason ??
                    'Given at the first sign-in. People already here keep their roles.'}
                </p>
              </div>
            ) : null}

            {conflict ? (
              <EditConflict
                title="The policy changed while you were editing"
                onKeep={() => {
                  setReviewing(false);
                  write.reset();
                  setDraft({ ...draft, etag });
                }}
                onDiscard={() => {
                  setReviewing(false);
                  write.reset();
                  setDraft(null);
                }}
              >
                It is now: {MODE_SENTENCE[mode]}{' '}
                {settings
                  ? describeDefault(settings, roles, starred).text
                  : null}
              </EditConflict>
            ) : null}
            {write.error ? (
              <Notice tone="danger" title="Not saved">
                {accessErrorMessage(write.error)}
              </Notice>
            ) : null}
          </div>
        )}
      </Modal>
      <DirtyGuardDialog guard={guard} subject="the access policy" />
    </>
  );
}

/** What the chosen policy changes, to be read before it is saved. */
function reviewOf({
  from,
  to,
  newRoleName,
  risk,
  actors,
}: {
  from: RbacMode;
  to: RbacMode;
  /** Undefined when the role for new people stays the same. */
  newRoleName: string | null | undefined;
  risk: DefaultRoleRisk | null;
  actors: readonly ActorAssignment[] | undefined;
}): {
  /** Names the action: the title asks it and the button does it. */
  action: string;
  stops: ReactNode[];
  risky: boolean;
  permissions: ReactNode;
} {
  const signedIn = actors?.filter(canSignIn);
  const withoutRole = signedIn?.filter(({ bindings }) => bindings.length === 0);
  const loosens = MODE_RANK[to] < MODE_RANK[from];
  const stops: ReactNode[] = [];
  if (from !== to) {
    if (to === 'enforce') {
      if (withoutRole?.length) {
        stops.push(
          `${headcount(withoutRole)} without a role will see nothing in this console.`,
        );
      }
    } else {
      if (loosens) {
        stops.push(
          signedIn
            ? `${headcount(signedIn)} can use the whole console again, whatever their role.`
            : 'Everyone who can sign in can use the whole console again, whatever their role.',
        );
      }
      stops.push(
        to === 'off'
          ? 'Audit stops recording requests that a role would not allow.'
          : loosens
            ? 'Nothing is refused any more; Audit records it instead.'
            : 'Audit records what Enforce would refuse.',
      );
    }
    if (!loosens) {
      stops.push('Only a session with the shared admin token can undo this.');
    }
  }
  if (newRoleName) {
    stops.push(
      `Everyone who signs in for the first time gets the ${newRoleName} role, without anyone approving it.`,
    );
  }
  const action =
    from === to
      ? `Give new people ${newRoleName ?? 'no role'}`
      : to === 'enforce'
        ? 'Enforce permissions'
        : to === 'shadow'
          ? 'Switch to Shadow'
          : 'Turn off permission checks';
  const risky = risk ? [...risk.accessManagement, ...risk.starred] : [];
  return {
    action,
    stops,
    risky: loosens || risky.length > 0,
    permissions: (
      <>
        {risky.length > 0 ? (
          <PermissionChange
            title={`High-risk permissions in ${newRoleName}`}
            permissions={risky}
          />
        ) : null}
        {risk?.otherWrite.length ? (
          <PermissionChange
            title={
              risky.length > 0
                ? 'Other changes it allows'
                : `Changes that ${newRoleName} allows`
            }
            permissions={risk.otherWrite}
          />
        ) : null}
      </>
    ),
  };
}

/** Keeps the sentence's line while the role for new people loads. */
export function NewPeopleLoading() {
  return (
    <span role="status" aria-label="Loading the role for new people">
      <Skeleton as="span" className="block h-4 w-40" />
    </span>
  );
}
