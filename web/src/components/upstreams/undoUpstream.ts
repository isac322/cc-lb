import { useQueryClient } from '@tanstack/react-query';
import { qk, type Upstream } from '../../lib/queries';
import { undoOnCurrent } from '../../lib/undoOnCurrent';

/**
 * Undoes one setting of an upstream. Edits of its other settings since then,
 * here or elsewhere, stay; a setting that no longer holds what was saved here
 * is left alone and the server refuses the write.
 */
export function useUndoUpstream() {
  const client = useQueryClient();
  return (
    saved: Upstream,
    unchanged: (now: Upstream) => boolean,
    write: (specRevision: number) => Promise<unknown>,
  ): Promise<void> =>
    undoOnCurrent({
      client,
      queryKey: qk.upstreams,
      find: (list: { upstreams: Upstream[] }) =>
        list.upstreams.find(({ id }) => id === saved.id),
      saved,
      write: (now) =>
        write(unchanged(now) ? now.spec_revision : saved.spec_revision),
    });
}
