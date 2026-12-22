import { useBlocker } from '@tanstack/react-router';
import {
  type ReactNode,
  useCallback,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { ConfirmDialog } from '../ui/primitives';

export interface DirtyGuard {
  /** True while the discard question is on screen. */
  readonly asking: boolean;
  /**
   * Runs `leave` now when nothing changed, otherwise after the user chooses
   * to discard. Use it for Close, Esc, backdrop and row changes.
   */
  readonly guardClose: (leave: () => void) => void;
  /** Lets the next navigation through; call it right after a save succeeded. */
  readonly release: () => void;
  readonly keepEditing: () => void;
  readonly discard: () => void;
}

/**
 * The one unsaved-work guard. Blocks route changes and changes of the
 * `searchKeys` params (which row is open), and asks before the tab closes.
 * Render `<DirtyGuardDialog guard={guard} />` once beside the form.
 */
export function useDirtyGuard({
  dirty,
  onDiscard,
  searchKeys = ['selectedId'],
}: {
  dirty: boolean;
  onDiscard?: () => void;
  /** Search params whose change leaves the edited object. */
  searchKeys?: readonly string[];
}): DirtyGuard {
  const [leave, setLeave] = useState<(() => void) | null>(null);
  const latest = useRef({ dirty, onDiscard, searchKeys });
  // One navigation may pass after Discard or a save, before `dirty` settles.
  const released = useRef(false);

  useLayoutEffect(() => {
    latest.current = { dirty, onDiscard, searchKeys };
    if (!dirty) released.current = false;
  });

  const shouldBlockFn = useCallback(
    ({
      current,
      next,
    }: {
      current: { pathname: string; search: object };
      next: { pathname: string; search: object };
    }) => {
      if (!latest.current.dirty) return false;
      const before = current.search as Record<string, unknown>;
      const after = next.search as Record<string, unknown>;
      const leaves =
        current.pathname !== next.pathname ||
        latest.current.searchKeys.some((key) => before[key] !== after[key]);
      if (!leaves) return false;
      if (released.current) {
        released.current = false;
        return false;
      }
      return true;
    },
    [],
  );
  const enableBeforeUnload = useCallback(() => latest.current.dirty, []);
  const blocker = useBlocker({
    shouldBlockFn,
    enableBeforeUnload,
    withResolver: true,
  });
  const { status, proceed, reset } = blocker;

  const release = useCallback(() => {
    released.current = true;
  }, []);
  const guardClose = useCallback((next: () => void) => {
    if (latest.current.dirty) setLeave(() => next);
    else next();
  }, []);
  const keepEditing = useCallback(() => {
    setLeave(null);
    reset?.();
  }, [reset]);
  const discard = useCallback(() => {
    setLeave(null);
    latest.current.onDiscard?.();
    if (proceed) {
      proceed();
      return;
    }
    if (!leave) return;
    // Let the question close and hand focus back to the editor first. Closing
    // both at once leaves focus on the page body instead of the opener.
    setTimeout(() => {
      released.current = true;
      leave();
    }, 0);
  }, [leave, proceed]);

  const asking = leave !== null || status === 'blocked';
  return useMemo(
    () => ({ asking, guardClose, release, keepEditing, discard }),
    [asking, guardClose, release, keepEditing, discard],
  );
}

/** Asks once before unsaved work is lost. Focus starts on "Keep editing". */
export function DirtyGuardDialog({
  guard,
  subject,
  description,
}: {
  guard: DirtyGuard;
  /** What is being edited, e.g. "claude-max-platform". */
  subject?: string;
  description?: ReactNode;
}) {
  return (
    <ConfirmDialog
      open={guard.asking}
      onOpenChange={(open) => {
        if (!open) guard.keepEditing();
      }}
      title="Discard unsaved changes?"
      description={
        description ??
        (subject
          ? `Your changes to ${subject} have not been saved.`
          : 'Your changes have not been saved.')
      }
      cancelLabel="Keep editing"
      confirmLabel="Discard changes"
      destructive
      closeOnConfirm={false}
      onConfirm={guard.discard}
    />
  );
}
