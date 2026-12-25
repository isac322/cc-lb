import type { ReactNode } from 'react';
import { ApiError } from '../../lib/api';
import { Button, Notice } from '../ui/primitives';

/** True when the server refused a write because the record moved on. */
export function isEditConflict(error: unknown): boolean {
  if (!(error instanceof ApiError)) return false;
  // Other 409s, such as a record still in use, carry their own message.
  return (
    error.status === 412 ||
    (error.status === 409 &&
      (error.code === 'stale_revision' || error.code === 'storage_conflict'))
  );
}

const same = (a: unknown, b: unknown) =>
  a === b || JSON.stringify(a) === JSON.stringify(b);

export function changedKeys<T extends object>(before: T, after: T) {
  const keys = [
    ...new Set([...Object.keys(before), ...Object.keys(after)]),
  ] as (keyof T)[];
  return keys.filter((key) => !same(before[key], after[key]));
}

/**
 * Puts my edits on top of the latest record. `clashes` are the fields that
 * were changed on both sides to different values; mine wins there.
 */
export function mergeDraft<T extends object>({
  base,
  mine,
  latest,
}: {
  base: T;
  mine: T;
  latest: T;
}): { draft: T; clashes: (keyof T)[] } {
  const edited = changedKeys(base, mine);
  const draft: Partial<T> = { ...latest };
  for (const key of edited) {
    if (mine[key] === undefined) delete draft[key];
    else draft[key] = mine[key];
  }
  const clashes = edited.filter(
    (key) => !same(base[key], latest[key]) && !same(mine[key], latest[key]),
  );
  return { draft: draft as T, clashes };
}

/** Scrolls a notice into view when it appears above a long form. */
export function reveal(element: HTMLElement | null) {
  element?.scrollIntoView?.({ block: 'nearest' });
}

/** Says a save failed, where it can be seen, next to the kept draft. */
export function SaveFailure({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  return (
    <div ref={reveal} className="scroll-m-5">
      <Notice tone="danger" title={title}>
        {children}
      </Notice>
    </div>
  );
}

/**
 * For a button that its own click takes away: focus goes on to Save when there
 * is something to save, else to the title.
 */
export function handOverFocus(from: HTMLElement) {
  const scope =
    from.closest<HTMLElement>('[role="dialog"]') ??
    from.closest<HTMLElement>('form');
  requestAnimationFrame(() => {
    if (from.isConnected) return;
    scope?.querySelector<HTMLElement>('[data-save]:not(:disabled)')?.focus();
    if (scope && !scope.contains(document.activeElement)) {
      scope.querySelector<HTMLElement>('[tabindex="-1"]')?.focus();
    }
  });
}

/** Shown when the record changed while the form was open. */
export function ConflictNotice({
  subject,
  ready,
  onKeep,
  onDiscard,
}: {
  subject: string;
  /** The latest record has been read. */
  ready: boolean;
  onKeep: () => void;
  onDiscard: () => void;
}) {
  return (
    <div ref={reveal} className="scroll-m-5">
      <Notice
        tone="warning"
        role="alert"
        title={`${subject} was changed somewhere else`}
      >
        Your edits are still here.
        <div className="mt-3 flex flex-wrap gap-2">
          <Button
            disabled={!ready}
            onClick={(event) => {
              handOverFocus(event.currentTarget);
              onKeep();
            }}
          >
            Load latest and keep my changes
          </Button>
          <Button
            variant="ghost"
            disabled={!ready}
            onClick={(event) => {
              handOverFocus(event.currentTarget);
              onDiscard();
            }}
          >
            Discard mine
          </Button>
        </div>
      </Notice>
    </div>
  );
}

/** Cancel and Save of a draft; `left` holds a quiet extra action. */
export function DraftFooter({
  dirty,
  saving,
  disabled = false,
  left,
  onCancel,
  onSave,
  form,
}: {
  dirty: boolean;
  saving: boolean;
  disabled?: boolean;
  left?: ReactNode;
  onCancel: () => void;
  onSave?: () => void;
  /** ID of the form Save submits, so Enter in its fields saves too. */
  form?: string;
}) {
  return (
    <>
      {left ? <div className="mr-auto -ml-3">{left}</div> : null}
      <Button disabled={saving} onClick={onCancel}>
        Cancel
      </Button>
      <Button
        variant="primary"
        data-save=""
        type={form ? 'submit' : 'button'}
        form={form}
        loading={saving}
        disabled={disabled || !dirty}
        onClick={onSave}
      >
        {saving ? 'Saving…' : 'Save changes'}
      </Button>
    </>
  );
}
