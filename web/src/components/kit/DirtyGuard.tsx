import {
  type AnyRouter,
  type RouterHistory,
  useRouter,
} from '@tanstack/react-router';
import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { flushSync } from 'react-dom';
import { ConfirmDialog } from '../ui/primitives';
import { afterOverlayEntry, useOverlayHistory } from './useOverlayHistory';

type Search = Record<string, unknown>;
interface Place {
  pathname: string;
  search: object;
}

/** One mounted editor, as the others see it. */
interface Editor {
  dirty: boolean;
  onDiscard: (() => void) | undefined;
  leaves: (before: Search, after: Search) => boolean;
  /** One navigation may pass after Discard or a save, before `dirty` settles. */
  released: boolean;
}

/** Every mounted editor: a navigation that leaves several asks once. */
const editors = new Set<Editor>();

function isLeft(editor: Editor, current: Place, next: Place): boolean {
  return (
    editor.dirty &&
    (current.pathname !== next.pathname ||
      editor.leaves(current.search as Search, next.search as Search))
  );
}

const FIELD_SELECTOR =
  ':is(input:not([type="search"], [type="hidden"]), textarea, select, [contenteditable="true"], [role="combobox"], [role="radio"], [role="switch"], [role="checkbox"]):not([aria-hidden="true"])';

/** The field that was changed last; "Keep editing" goes back to it. */
let editedField: HTMLElement | null = null;

/** The visible field an event belongs to. */
function fieldOf(target: EventTarget | null): Element | null {
  if (!(target instanceof Element)) return null;
  // An option is picked in a popup that is gone afterwards; its field stays.
  const list = target.closest('[role="listbox"]');
  return list?.id
    ? document.querySelector(
        `[role="combobox"][aria-controls="${CSS.escape(list.id)}"]`,
      )
    : target.closest(FIELD_SELECTOR);
}

function noteEditedField({ target }: Event) {
  // A select picked from by keyboard reports only through its hidden input.
  const hidden =
    target instanceof Element && target.matches('[aria-hidden="true"]');
  const field = fieldOf(hidden ? document.activeElement : target);
  if (field instanceof HTMLElement) editedField = field;
}

function addEditor(editor: Editor): () => void {
  if (editors.size === 0) {
    for (const type of ['input', 'change', 'click'] as const) {
      document.addEventListener(type, noteEditedField, true);
    }
  }
  editors.add(editor);
  return () => {
    editors.delete(editor);
    if (editors.size > 0) return;
    editedField = null;
    for (const type of ['input', 'change', 'click'] as const) {
      document.removeEventListener(type, noteEditedField, true);
    }
  };
}

export interface DirtyGuard {
  /** True while the discard question is on screen. */
  readonly asking: boolean;
  /** The question covers other open editors too. */
  readonly several: boolean;
  /**
   * Runs `leave` now when nothing changed, otherwise after the user chooses
   * to discard. Use it for Esc, the backdrop, Back and row changes. An
   * explicit Cancel does not ask: it closes the editor directly.
   */
  readonly guardClose: (leave: () => void) => void;
  /** Lets the next navigation through; call it right after a save succeeded. */
  readonly release: () => void;
  readonly keepEditing: () => void;
  readonly discard: () => void;
}

type Blocked = Parameters<
  Parameters<RouterHistory['block']>[0]['blockerFn']
>[0];

/** Does what was held back, after the question has left the history. */
function resume(
  router: AnyRouter,
  { action, currentLocation, nextLocation }: Blocked,
) {
  if (action !== 'PUSH' && action !== 'REPLACE') {
    router.history.go(
      nextLocation.state.__TSR_index - currentLocation.state.__TSR_index,
      { ignoreBlocker: true },
    );
    return;
  }
  const { pathname, search, hash } = router.parseLocation(nextLocation);
  void router.navigate({
    to: pathname,
    search,
    hash,
    // A link in an overlay was to take the place of the overlay's entry, which
    // may be gone by now: `manageOverlayEntries` decides again.
    state: {
      ...nextLocation.state,
      fromOverlay: undefined,
      overlayEntry: undefined,
    },
    replace: action === 'REPLACE' && !nextLocation.state.fromOverlay,
    resetScroll: pathname !== currentLocation.pathname,
    ignoreBlocker: true,
  } as Parameters<AnyRouter['navigate']>[0]);
}

const DEFAULT_SEARCH_KEYS = ['selectedId'] as const;

/**
 * The one unsaved-work guard. Blocks route changes and changes of the
 * `searchKeys` params (which row is open), and asks before the tab closes.
 * Leaving several unsaved editors at once asks one question for all of them.
 * Render `<DirtyGuardDialog guard={guard} />` once beside the form.
 */
export function useDirtyGuard({
  dirty,
  onDiscard,
  searchKeys = DEFAULT_SEARCH_KEYS,
  leaves,
}: {
  dirty: boolean;
  onDiscard?: () => void;
  /** Search params whose change leaves the edited object. */
  searchKeys?: readonly string[];
  /** Decides it from the whole search instead of `searchKeys`. */
  leaves?: (before: Search, after: Search) => boolean;
}): DirtyGuard {
  const router: AnyRouter | undefined = useRouter({ warn: false });
  // What to do once the changes may go; the question shows while it is set.
  const [leave, setLeave] = useState<(() => void) | null>(null);
  const [several, setSeveral] = useState(false);
  const self = useRef<Editor>({
    dirty: false,
    onDiscard: undefined,
    leaves: () => false,
    released: false,
  });

  useLayoutEffect(() => {
    const editor = self.current;
    // A custom control may have no input event of its own.
    if (dirty && !editor.dirty && !editedField?.isConnected) {
      const active = document.activeElement;
      if (active instanceof HTMLElement && active.matches(FIELD_SELECTOR)) {
        editedField = active;
      }
    }
    editor.dirty = dirty;
    editor.onDiscard = onDiscard;
    editor.leaves =
      leaves ??
      ((before, after) => searchKeys.some((key) => before[key] !== after[key]));
    if (!dirty) editor.released = false;
  });
  useLayoutEffect(() => addEditor(self.current), []);

  // The navigation is refused and made again after "Discard", so that the
  // question can have a history entry like every other dialog.
  useEffect(
    () =>
      router &&
      (router.history as RouterHistory).block({
        enableBeforeUnload: () => self.current.dirty,
        blockerFn: (blocked) => {
          const editor = self.current;
          const current = router.parseLocation(blocked.currentLocation);
          const next = router.parseLocation(blocked.nextLocation);
          if (!isLeft(editor, current, next)) return false;
          if (editor.released) {
            editor.released = false;
            return false;
          }
          const left = [...editors].filter(
            (other) => !other.released && isLeft(other, current, next),
          );
          const ask = () => {
            setSeveral(left.length > 1);
            setLeave(() => () => {
              // The answer holds for every editor this navigation leaves.
              for (const other of left) {
                if (other !== editor) other.onDiscard?.();
              }
              resume(router, blocked);
            });
          };
          if (blocked.action === 'PUSH' || blocked.action === 'REPLACE') ask();
          // The browser has moved already and is now sent back.
          else window.addEventListener('popstate', ask, { once: true });
          return true;
        },
      }),
    [router],
  );

  const release = useCallback(() => {
    self.current.released = true;
  }, []);
  const guardClose = useCallback((next: () => void) => {
    if (!self.current.dirty) return next();
    setSeveral(false);
    setLeave(() => next);
  }, []);
  const keepEditing = useCallback(() => setLeave(null), []);
  const discard = useCallback(() => {
    // Let the question close and hand focus back to the editor first. Closing
    // both at once leaves focus on the page body instead of the opener.
    flushSync(() => setLeave(null));
    self.current.onDiscard?.();
    if (!leave) return;
    afterOverlayEntry(() => {
      self.current.released = true;
      leave();
    });
  }, [leave]);

  const asking = leave !== null;
  return useMemo(
    () => ({ asking, several, guardClose, release, keepEditing, discard }),
    [asking, several, guardClose, release, keepEditing, discard],
  );
}

/**
 * Asks once before unsaved work is lost. Focus starts on "Keep editing", which
 * returns to the field that was changed last. Back keeps editing too.
 */
export function DirtyGuardDialog({
  guard,
  subject,
  title,
  description,
  cancelLabel = 'Keep editing',
  confirmLabel = 'Discard changes',
}: {
  guard: DirtyGuard;
  /** What is being edited, e.g. "claude-max-platform". */
  subject?: string;
  /** Replaces the question, e.g. "Leave without a rule?". */
  title?: string;
  description?: ReactNode;
  cancelLabel?: string;
  confirmLabel?: string;
}) {
  const field = useRef<HTMLElement | null>(null);
  const keep = () => {
    field.current = editedField?.isConnected ? editedField : null;
    guard.keepEditing();
  };
  useOverlayHistory(guard.asking, keep);
  return (
    <ConfirmDialog
      open={guard.asking}
      onOpenChange={(open) => {
        if (!open) keep();
      }}
      title={
        guard.several
          ? 'Discard all unsaved changes?'
          : (title ??
            (subject
              ? `Discard changes to ${subject}?`
              : 'Discard unsaved changes?'))
      }
      description={description}
      cancelLabel={cancelLabel}
      confirmLabel={guard.several ? 'Discard changes' : confirmLabel}
      destructive
      closeOnConfirm={false}
      finalFocus={field}
      onConfirm={() => {
        field.current = null;
        guard.discard();
      }}
    />
  );
}
