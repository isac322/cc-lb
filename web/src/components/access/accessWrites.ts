import {
  type QueryClient,
  type UseMutationResult,
  useIsMutating,
  useMutation,
  useQueryClient,
} from '@tanstack/react-query';
import { toast } from 'sonner';
import * as z from 'zod';
import { ApiError } from '../../lib/api';
import {
  type ActorAssignment,
  policyErrorMessage,
  RBAC,
  RBAC_QUERY_KEY,
  type RbacRole,
  type RbacUpdate,
  rbacQueries,
  updateRbac,
} from '../../lib/rbac';
import { undoToast } from '../kit/undoToast';
import { heldRoleIds, personName } from './people';

const WRITE_KEY = ['rbac', 'write'] as const;
const WrittenSchema = z.object({ etag: z.number().int().nonnegative() });

/** Some of several changes were saved before one failed. */
class PartialSaveError extends Error {}

export function accessErrorMessage(error: unknown): string {
  if (error instanceof PartialSaveError) return error.message;
  if (error instanceof ApiError) {
    switch (error.code) {
      case 'last_standing_manager':
        return 'This would leave nobody who can manage console access. Give another person the Admin role first.';
      case 'standing_manager_required':
        return 'Permissions can only be enforced once a person who can sign in has the Admin role.';
      case 'actor_disabled':
        return 'Sign-in is off for this person. Turn it on first.';
    }
  }
  return policyErrorMessage(error);
}

interface WriteJob {
  run: () => Promise<void>;
  /** Called once the saved state is on screen. */
  done: () => void;
}
export type AccessWrite = UseMutationResult<void, Error, WriteJob>;

/**
 * Runs one access change at a time and reloads people, roles, policy and the
 * session afterwards, also after a failure: a change that needs several
 * requests may have been saved in part.
 */
export function useAccessWrite(
  refreshSession: () => Promise<void>,
): AccessWrite {
  const queryClient = useQueryClient();
  const refresh = () =>
    Promise.all([
      queryClient.invalidateQueries({ queryKey: RBAC_QUERY_KEY }),
      refreshSession(),
    ]);
  return useMutation({
    mutationKey: WRITE_KEY,
    scope: { id: 'rbac' },
    mutationFn: ({ run }: WriteJob) => run(),
    meta: { inlineError: true },
    onSuccess: async (_result, { done }) => {
      await refresh();
      done();
    },
    onError: async () => {
      await refresh();
    },
  });
}

export function useAccessWriting(): boolean {
  return useIsMutating({ mutationKey: WRITE_KEY }) > 0;
}

type RoleStep = Extract<RbacUpdate, { kind: 'bind' | 'replace' | 'unbind' }>;

function roleSteps(
  { actor, bindings }: ActorAssignment,
  next: ReadonlySet<string>,
  roles: readonly RbacRole[],
): RoleStep[] {
  const base = { actorId: actor.id, etag: actor.etag };
  const roleById = new Map(roles.map((role) => [role.id, role]));
  const removed = bindings.filter((binding) => !next.has(binding.role_id));
  const held = new Set(bindings.map((binding) => binding.role_id));
  const heldBuiltin = bindings.find(
    (binding) => roleById.get(binding.role_id)?.kind === 'builtin',
  );
  const early: RoleStep[] = [];
  const late: RoleStep[] = [];
  // Someone who edits their own roles keeps the right to finish the save.
  const place = (step: RoleStep, removedRoleId: string | undefined) => {
    const losesAccess =
      removedRoleId !== undefined &&
      roleById.get(removedRoleId)?.permissions.includes(RBAC.bindingsWrite);
    (losesAccess ? late : early).push(step);
  };
  let replacedId: string | undefined;
  for (const id of next) {
    const role = roleById.get(id);
    if (!role || held.has(id)) continue;
    // A person has at most one built-in role; the server swaps it in one step.
    const replaces = role.kind === 'builtin' && heldBuiltin !== undefined;
    if (replaces) replacedId = heldBuiltin.id;
    place(
      {
        ...base,
        kind: replaces ? 'replace' : 'bind',
        role: { role_id: role.id, role_etag: role.etag },
      },
      replaces ? heldBuiltin.role_id : undefined,
    );
  }
  for (const binding of removed) {
    if (binding.id === replacedId) continue;
    place({ ...base, kind: 'unbind', bindingId: binding.id }, binding.role_id);
  }
  return [...early, ...late];
}

/** Applies steps that share one revision; each answer carries the next one. */
async function writeInOrder(steps: readonly RbacUpdate[]): Promise<void> {
  let etag = steps[0]?.etag;
  for (const [index, step] of steps.entries()) {
    try {
      const written = await updateRbac({ ...step, etag: etag ?? step.etag });
      ({ etag } = WrittenSchema.parse(written));
    } catch (error) {
      if (index === 0) throw error;
      throw new PartialSaveError(
        `Only ${index} of ${steps.length} changes were saved. ${accessErrorMessage(error)}`,
      );
    }
  }
}

export function saveRoles(
  record: ActorAssignment,
  next: ReadonlySet<string>,
  roles: readonly RbacRole[],
): Promise<void> {
  return writeInOrder(roleSteps(record, next, roles));
}

export function savePolicy(
  steps: readonly Extract<RbacUpdate, { kind: 'mode' | 'default' }>[],
): Promise<void> {
  return writeInOrder(steps);
}

/** Offers to put `previous` back, unless the roles changed again meanwhile. */
export function offerRoleUndo({
  queryClient,
  write,
  record,
  saved,
  message,
}: {
  queryClient: QueryClient;
  write: AccessWrite;
  record: ActorAssignment;
  saved: ReadonlySet<string>;
  message: string;
}) {
  const name = personName(record.actor);
  const previous = new Set(heldRoleIds(record));
  const run = async () => {
    const [{ actors }, { roles }] = await Promise.all([
      queryClient.fetchQuery({ ...rbacQueries.actors(), staleTime: 0 }),
      queryClient.fetchQuery({ ...rbacQueries.roles(), staleTime: 0 }),
    ]);
    const now = actors.find(({ actor }) => actor.id === record.actor.id);
    const held = now ? heldRoleIds(now) : [];
    if (
      !now ||
      held.length !== saved.size ||
      !held.every((id) => saved.has(id))
    ) {
      throw new PartialSaveError(
        `The roles of ${name} changed again, so nothing was undone.`,
      );
    }
    await saveRoles(now, previous, roles);
  };
  undoToast({
    key: `access:${record.actor.id}:roles`,
    message,
    onUndo: () => undo(write, run, `The roles of ${name} are back as before.`),
  });
}

export function offerDefaultRoleUndo({
  queryClient,
  write,
  previousRoleId,
  savedRoleId,
  message,
}: {
  queryClient: QueryClient;
  write: AccessWrite;
  previousRoleId: string | null;
  savedRoleId: string | null;
  message: string;
}) {
  const run = async () => {
    const [settings, { roles }] = await Promise.all([
      queryClient.fetchQuery({ ...rbacQueries.settings(), staleTime: 0 }),
      queryClient.fetchQuery({ ...rbacQueries.roles(), staleTime: 0 }),
    ]);
    const role = roles.find(({ id }) => id === previousRoleId);
    if (
      settings.default_role_id !== savedRoleId ||
      (previousRoleId !== null && !role)
    ) {
      throw new PartialSaveError(
        'The role for new people changed again, so nothing was undone.',
      );
    }
    await updateRbac({
      kind: 'default',
      etag: settings.etag,
      role: role ? { role_id: role.id, role_etag: role.etag } : null,
    });
  };
  undoToast({
    key: 'access:default-role',
    message,
    onUndo: () =>
      undo(write, run, 'The role for new people is back as before.'),
  });
}

function undo(write: AccessWrite, run: () => Promise<void>, message: string) {
  write
    .mutateAsync({ run, done: () => toast.success(message) })
    .catch((error: unknown) =>
      toast.error('Undo did not work', {
        description: accessErrorMessage(error),
      }),
    );
}
