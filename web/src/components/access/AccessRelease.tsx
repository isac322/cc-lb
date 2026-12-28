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
import { useOverlayHistory } from '../kit/useOverlayHistory';
import { Button, Modal, Notice } from '../ui/primitives';
import {
  accessErrorMessage,
  useAccessWrite,
  useAccessWriting,
} from './accessWrites';
import { PermissionChange } from './PermissionList';
import { headcount, heldRoleIds } from './people';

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
  const allowed = mayApply(role, review, session.can);
  const appliable = allowed && !proposal?.requires_clear_default;
  const close = () => {
    write.reset();
    setOpen(false);
  };
  // The question of an update that can be applied brings its own entry.
  useOverlayHistory(open && proposal !== null && !appliable, close);
  if (!proposal) return null;

  const { release, additions, removals } = proposal;
  const name = role.id === ADMIN ? 'Admin' : 'Viewer';
  const holders = actors?.filter((record) =>
    heldRoleIds(record).includes(role.id),
  );
  const title = `Update the ${name} role to ${release}?`;
  const unused =
    holders?.length === 0 ? 'Nobody has this role now.' : undefined;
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
        {additions.length + removals.length === 0
          ? 'It changes no permissions.'
          : missesOut}
      </Notice>
      {appliable ? (
        <ImpactDialog
          open={open}
          title={title}
          stops={unused ? [unused] : []}
          lost={[`cc-lb cannot go back to the current ${name} permissions.`]}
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
          description={unused}
          footer={<Button onClick={close}>Close</Button>}
        >
          <div className="flex flex-col gap-5">
            <Notice tone="warning">
              {allowed
                ? 'Set the role for new people to No role before you apply this update.'
                : 'To apply it you need permission to change roles, and every permission it adds.'}
            </Notice>
            {details}
          </div>
        </Modal>
      )}
    </>
  );
}
