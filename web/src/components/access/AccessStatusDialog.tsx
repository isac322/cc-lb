import { useState } from 'react';
import { toast } from 'sonner';
import type { AdminSession } from '../../lib/authSession';
import type { ActorAssignment, RbacRole } from '../../lib/rbac';
import { updateRbac } from '../../lib/rbac';
import { ImpactDialog } from '../kit/ImpactDialog';
import { accessErrorMessage, useAccessWrite } from './accessWrites';
import {
  canSignIn,
  heldRoleIds,
  managesAccess,
  permissionsOf,
  personName,
  roleNames,
  sortRoleIds,
} from './people';
import { count, listWords } from './permissions';

/** Asks before console sign-in is turned off or back on for one identity. */
export function AccessStatusDialog({
  record: latest,
  actors,
  roles,
  session,
  onClose,
}: {
  record: ActorAssignment;
  actors: readonly ActorAssignment[];
  roles: readonly RbacRole[];
  session: AdminSession;
  onClose: () => void;
}) {
  const write = useAccessWrite(session.refreshSession);
  const [turnOff] = useState(() => canSignIn(latest));
  // While saving, the question keeps describing what was confirmed.
  const [sent, setSent] = useState(latest);
  const record = write.isPending ? sent : latest;
  const { actor } = record;
  const name = personName(actor);
  const nameOf = roleNames(roles);
  const held = sortRoleIds(heldRoleIds(record), nameOf).map(nameOf);
  const isSelf = actor.id === session.actor_id;
  const isLastManager =
    managesAccess(permissionsOf(heldRoleIds(record), roles)) &&
    !actors.some(
      (other) =>
        other.actor.id !== actor.id &&
        other.actor.kind === 'human' &&
        canSignIn(other) &&
        managesAccess(permissionsOf(heldRoleIds(other), roles)),
    );
  const confirm = () => {
    setSent(latest);
    write.mutate({
      run: async () => {
        await updateRbac({
          kind: 'actor-status',
          actorId: actor.id,
          etag: actor.etag,
          disabled: turnOff,
        });
      },
      done: () => {
        toast.success(
          turnOff
            ? `${name} can no longer sign in`
            : held.length > 0
              ? `${name} can sign in again`
              : `${name} can sign in again, without a role`,
        );
        onClose();
      },
    });
  };

  return (
    <ImpactDialog
      open
      title={
        turnOff
          ? `Turn off sign-in for ${name}?`
          : `Turn on sign-in for ${name}?`
      }
      stops={
        turnOff
          ? [
              ...(isSelf
                ? ['This is you. You lose this console at your next request.']
                : []),
              `Every request ${name} makes to this console or its API is refused from now on.`,
              'Requests sent through cc-lb with a proxy key keep working. Those belong to a principal.',
              ...(isLastManager
                ? [
                    'No other person manages console access, so cc-lb may refuse this.',
                  ]
                : []),
            ]
          : [
              actor.kind === 'service'
                ? `${name} can use this console's API again.`
                : `${name} can sign in to this console again.`,
              held.length > 0
                ? `Still has: ${listWords(held)}.`
                : 'Roles removed when sign-in was turned off do not come back. Give the roles again afterwards.',
            ]
      }
      lost={
        turnOff && held.length > 0
          ? [
              `${count(held.length, 'role')}: ${listWords(held)}. Turning sign-in back on does not restore ${held.length === 1 ? 'it' : 'them'}.`,
            ]
          : []
      }
      confirmLabel={
        turnOff ? `Turn off sign-in for ${name}` : `Turn on sign-in for ${name}`
      }
      tone={turnOff ? 'danger' : 'neutral'}
      pending={write.isPending}
      error={write.error ? accessErrorMessage(write.error) : undefined}
      onCancel={onClose}
      onConfirm={confirm}
    />
  );
}
