import { useQueryClient } from '@tanstack/react-query';
import { qk, type Upstream } from '../../lib/queries';

/**
 * The revision an Undo writes against. Changing another setting of the same
 * upstream raises its revision and must not refuse the Undo; a setting that
 * no longer holds what was saved here still does.
 */
export function useUndoRevision() {
  const queryClient = useQueryClient();
  return (saved: Upstream, unchanged: (now: Upstream) => boolean): number => {
    const now = queryClient
      .getQueryData<{ upstreams?: Upstream[] }>(qk.upstreams)
      ?.upstreams?.find(({ id }) => id === saved.id);
    return now && now.spec_revision > saved.spec_revision && unchanged(now)
      ? now.spec_revision
      : saved.spec_revision;
  };
}
