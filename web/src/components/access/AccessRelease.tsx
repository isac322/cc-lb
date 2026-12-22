import { useState } from 'react';
import { toast } from 'sonner';
import type { AdminSession } from '../../lib/authSession';
import {
  type ActorAssignment,
  ADMIN,
  mayApply,
  type RbacRole,
  type ReviewedProposal,
  updateRbac,
} from '../../lib/rbac';
import { ImpactDialog } from '../kit/ImpactDialog';
import { Button, Modal, Notice } from '../ui/primitives';
import {
  accessErrorMessage,
  useAccessWrite,
  useAccessWriting,
} from './accessWrites';
import { PermissionChange } from './PermissionList';
import { headcount, heldRoleIds, personName } from './people';
import { count } from './permissions';

const NAMES_SHOWN = 5;

/** A new release wants to change a built-in role: one line and a review. */
export function AccessRelease({
  role,
  review,
  actors,
  starred,
  session,
}: {
  role: RbacRole;
  review: ReviewedProposal;
  actors: readonly ActorAssignment[] | undefined;
  starred: ReadonlySet<string>;
  session: AdminSession;
}) {
  const [open, setOpen] = useState(false);
  const write = useAccessWrite(session.refreshSession);
  const writing = useAccessWriting();
  const proposal = review.proposal;
  if (!proposal) return null;

  const { release, additions, removals } = proposal;
  const name = role.id === ADMIN ? 'Admin' : 'Viewer';
  const holders = actors?.filter((record) =>
    heldRoleIds(record).includes(role.id),
  );
  const change = [
    additions.length > 0 ? `adds ${count(additions.length, 'permission')}` : '',
    removals.length > 0
      ? `removes ${count(removals.length, 'permission')}`
      : '',
  ]
    .filter(Boolean)
    .join(' and ');
  const allowed = mayApply(role, review, session.can);
  const close = () => {
    write.reset();
    setOpen(false);
  };
  const title = `Update the ${name} role to ${release}?`;
  const applies =
    holders === undefined
      ? 'Changes what everyone with this role can do.'
      : holders.length === 0
        ? 'Nobody has this role now. People who get it later get the new permissions.'
        : `Changes what ${holderNames(holders)} can do, as soon as you apply it.`;
  const missesOut =
    role.id === ADMIN && additions.length > 0 && session.mode === 'enforce'
      ? 'Until you apply it, people with the Admin role cannot use what this release added.'
      : null;
  const details = (
    <div className="flex flex-col gap-5">
      {additions.length > 0 ? (
        <PermissionChange
          title="Adds"
          permissions={additions}
          starred={starred}
          code
        />
      ) : null}
      {removals.length > 0 ? (
        <PermissionChange
          title="Removes"
          permissions={removals}
          starred={starred}
          code
        />
      ) : null}
      {proposal.release_notes ? (
        <section>
          <h3 className="text-label text-text">Release notes</h3>
          <p className="mt-1.5 text-body text-text-muted whitespace-pre-wrap wrap-anywhere">
            {proposal.release_notes}
          </p>
        </section>
      ) : null}
    </div>
  );

  return (
    <>
      <Notice
        title={`Update to ${release} is waiting`}
        action={
          <Button
            aria-label={`Review update of the ${name} role`}
            onClick={() => setOpen(true)}
          >
            Review update
          </Button>
        }
      >
        {change ? `It ${change}.` : 'It changes no permissions.'}
        {missesOut ? ` ${missesOut}` : null}
      </Notice>
      {allowed && !proposal.requires_clear_default ? (
        <ImpactDialog
          open={open}
          title={title}
          stops={[applies, ...(missesOut ? [missesOut] : [])]}
          lost={[`cc-lb cannot go back to the current ${name} permissions.`]}
          tone={
            removals.length > 0 || additions.some((item) => starred.has(item))
              ? 'danger'
              : 'neutral'
          }
          confirmLabel={
            holders && holders.length > 0
              ? `Apply to ${headcount(holders)}`
              : `Update the ${name} role`
          }
          pending={write.isPending}
          error={write.error ? accessErrorMessage(write.error) : undefined}
          onCancel={close}
          onConfirm={() => {
            if (writing) return;
            write.mutate({
              run: async () => {
                await updateRbac({
                  kind: 'apply',
                  roleId: review.role_id,
                  etag: review.etag,
                  epoch: proposal.epoch,
                  release,
                });
              },
              done: () => {
                toast.success(`The ${name} role is updated to ${release}`);
                setOpen(false);
              },
            });
          }}
        >
          {details}
        </ImpactDialog>
      ) : (
        <Modal
          open={open}
          onOpenChange={(next) => {
            if (!next) close();
          }}
          title={`${name} role update ${release}`}
          description={applies}
          footer={<Button onClick={close}>Close</Button>}
        >
          <div className="flex flex-col gap-5">
            <Notice tone="warning">
              {allowed
                ? 'Set the role for new people to No role before you apply this update.'
                : 'You can read this update. Applying it needs permission to change roles and access, and every permission it adds.'}
            </Notice>
            {details}
          </div>
        </Modal>
      )}
    </>
  );
}

function holderNames(holders: readonly ActorAssignment[]): string {
  const names = holders.map(({ actor }) => personName(actor));
  const rest = names.length - NAMES_SHOWN;
  return rest > 0
    ? `${names.slice(0, NAMES_SHOWN).join(', ')} and ${rest} more`
    : names.length > 1
      ? `${names.slice(0, -1).join(', ')} and ${names.at(-1)}`
      : (names[0] ?? '');
}
