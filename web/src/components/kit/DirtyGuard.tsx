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
  const [leave, setLeave] = useState<(() => void) | null>(null);
  const [several, setSeveral] = useState(false);
  const self = useRef<Editor>({
    dirty: false,
    onDiscard: undefined,
    leaves: () => false,
    released: false,
  });
  const passage = useRef<{ current: Place; next: Place } | null>(null);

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

  const shouldBlockFn = useCallback(
    ({ current, next }: { current: Place; next: Place }) => {
      const editor = self.current;
      if (!isLeft(editor, current, next)) return false;
      if (editor.released) {
        editor.released = false;
        return false;
      }
      passage.current = { current, next };
      let left = 0;
      for (const other of editors) {
        if (!other.released && isLeft(other, current, next)) left += 1;
      }
      setSeveral(left > 1);
      return true;
    },
    [],
  );
  const enableBeforeUnload = useCallback(() => self.current.dirty, []);
  const blocker = useBlocker({
    shouldBlockFn,
    enableBeforeUnload,
    withResolver: true,
  });
  const { status, proceed, reset } = blocker;

  const release = useCallback(() => {
    self.current.released = true;
  }, []);
  const guardClose = useCallback((next: () => void) => {
    if (!self.current.dirty) return next();
    setSeveral(false);
    setLeave(() => next);
  }, []);
  const keepEditing = useCallback(() => {
    setLeave(null);
    reset?.();
  }, [reset]);
  const discard = useCallback(() => {
    setLeave(null);
    if (proceed) {
      // The answer holds for every editor this navigation leaves.
      const { current, next } = passage.current ?? {};
      for (const editor of [...editors]) {
        const left =
          editor === self.current ||
          (current && next && isLeft(editor, current, next));
        if (!left) continue;
        if (editor !== self.current) editor.released = true;
        editor.onDiscard?.();
      }
      proceed();
      return;
    }
    self.current.onDiscard?.();
    if (!leave) return;
    // Let the question close and hand focus back to the editor first. Closing
    // both at once leaves focus on the page body instead of the opener.
    setTimeout(() => {
      self.current.released = true;
      leave();
    }, 0);
  }, [leave, proceed]);

  const asking = leave !== null || status === 'blocked';
  return useMemo(
    () => ({ asking, several, guardClose, release, keepEditing, discard }),
    [asking, several, guardClose, release, keepEditing, discard],
  );
}

/**
 * Asks once before unsaved work is lost. Focus starts on "Keep editing", which
 * returns to the field that was changed last.
 */
export function DirtyGuardDialog({
  guard,
  subject,
  title,
  description,
  confirmLabel = 'Discard changes',
}: {
  guard: DirtyGuard;
  /** What is being edited, e.g. "claude-max-platform". */
  subject?: string;
  /** Replaces the question, e.g. "Leave without a rule?". */
  title?: string;
  description?: ReactNode;
  confirmLabel?: string;
}) {
  const field = useRef<HTMLElement | null>(null);
  return (
    <ConfirmDialog
      open={guard.asking}
      onOpenChange={(open) => {
        if (open) return;
        field.current = editedField?.isConnected ? editedField : null;
        guard.keepEditing();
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
      cancelLabel="Keep editing"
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
