import { useMutation, useQueryClient } from '@tanstack/react-query';
import { ApiError, apiErrorDetail, patchJson } from '../../../lib/api';
import {
  PRINCIPAL_WRITE_MUTATION_KEY,
  type Principal,
  qk,
} from '../../../lib/queries';
import { undoOnCurrent } from '../../../lib/undoOnCurrent';
import { isEditConflict } from '../draft';

export function useSetAllowedUpstreams() {
  const client = useQueryClient();
  return useMutation({
    mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
    mutationFn: ({
      id,
      upstreams,
      expected_revision,
    }: {
      id: string;
      upstreams: string[];
      expected_revision: number;
    }) =>
      patchJson<Principal, { allowed_upstreams: string[] }>(
        `/admin/v1/principals/${id}`,
        { allowed_upstreams: upstreams },
        { ifMatch: expected_revision },
      ),
    onSuccess: () => client.invalidateQueries({ queryKey: qk.principals }),
    meta: { inlineError: true },
  });
}

/**
 * Runs a write unless another one to this principal is under way. `isPending`
 * is published a render late, so a second click in the same instant sees none.
 */
export function useSingleWrite(principalId: string) {
  const client = useQueryClient();
  return (write: () => void) => {
    const running = client.isMutating({
      mutationKey: PRINCIPAL_WRITE_MUTATION_KEY,
      predicate: ({ state }) =>
        (state.variables as { id?: string } | undefined)?.id === principalId,
    });
    if (running === 0) write();
  };
}

/** Undoes one setting of a principal, keeping every later edit of the others. */
export function useUndoOnPrincipal() {
  const client = useQueryClient();
  return (saved: Principal, write: (now: Principal) => Promise<unknown>) =>
    undoOnCurrent<{ principals: Principal[] }, Principal>({
      client,
      queryKey: qk.principals,
      find: ({ principals }) => principals.find(({ id }) => id === saved.id),
      saved,
      write,
    });
}

/** One sentence for the form that failed to save. */
export function saveErrorText(error: unknown): string {
  if (isEditConflict(error)) {
    return 'This principal changed while you were editing. Check and save again.';
  }
  if (error instanceof ApiError) {
    return apiErrorDetail(error) ?? error.message;
  }
  return error instanceof Error ? error.message : 'The change was not saved.';
}

/** After a rejected revision, reads the principal again so a retry can work. */
export function useRefreshOnConflict() {
  const client = useQueryClient();
  return (error: unknown) => {
    if (isEditConflict(error)) {
      void client.invalidateQueries({ queryKey: qk.principals });
    }
  };
}
