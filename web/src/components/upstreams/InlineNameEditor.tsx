import { Input } from '@ui-sdk/react/input';
import { Pencil } from 'lucide-react';
import { type KeyboardEvent, useEffect, useId, useRef, useState } from 'react';
import { toast } from 'sonner';
import { ApiError } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import {
  isStaleRevision,
  reportFailure,
  serverSentence,
} from '../../lib/errors';
import { type Upstream, useUpdateUpstream } from '../../lib/queries';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { undoToast } from '../kit/undoToast';
import { cx, Spinner } from '../ui/primitives';
import { useUndoUpstream } from './undoUpstream';

type Props = {
  upstream: Upstream;
  className?: string;
};

/** Why a rename failed, in words; undefined when the server gave none. */
function renameProblem(error: unknown): string | undefined {
  const taken =
    error instanceof ApiError &&
    error.status === 409 &&
    !isStaleRevision(error);
  return taken
    ? 'Another upstream already uses this name.'
    : serverSentence(error);
}

export function InlineNameEditor({ upstream, className }: Props) {
  const canEdit = useOrdinaryPermission()('upstreams:update');
  const [isEditing, setIsEditing] = useState(false);
  const [name, setName] = useState(upstream.name);
  const [failure, setFailure] = useState<{ name: string; text: string }>();
  const errorId = useId();
  const inputRef = useRef<HTMLInputElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const returnFocusRef = useRef(false);
  // The ref stops a second save in the same event; the state feeds the guard.
  const saveStartedRef = useRef(false);
  const [saving, setSaving] = useState(false);
  const mountedRef = useRef(true);
  const updateUpstream = useUpdateUpstream({ inlineError: true });
  const undoUpstream = useUndoUpstream();

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (isEditing) inputRef.current?.focus();
    else if (returnFocusRef.current) {
      returnFocusRef.current = false;
      buttonRef.current?.focus({ preventScroll: true });
    }
  }, [isEditing]);

  /** Focus goes back to the name, unless the reader has already left it. */
  const stopEditing = () => {
    returnFocusRef.current = document.activeElement === inputRef.current;
    setFailure(undefined);
    setIsEditing(false);
  };

  const typed = name.trim();
  // Leaving without a blur (Back, a shortcut) would drop a typed name; a save
  // on its way reports its own outcome.
  const guard = useDirtyGuard({
    dirty: isEditing && !saving && typed !== '' && typed !== upstream.name,
    onDiscard: stopEditing,
    searchKeys: ['selectedId', 'view'],
  });

  useEffect(() => {
    if (!isEditing) {
      setName(upstream.name);
    }
  }, [upstream.name, isEditing]);

  const save = async (newName: string) => {
    const previous = upstream.name;
    try {
      const saved = await updateUpstream.mutateAsync({
        id: upstream.id,
        body: { name: newName },
        spec_revision: upstream.spec_revision,
      });
      undoToast({
        key: `upstream:${upstream.id}:name`,
        message: `${previous} renamed to ${newName}`,
        onUndo: () => {
          undoUpstream(
            saved,
            (now) => now.name === newName,
            (spec_revision) =>
              updateUpstream.mutateAsync({
                id: upstream.id,
                body: { name: previous },
                spec_revision,
              }),
          ).catch((error: unknown) =>
            reportFailure(`${newName} was not renamed back`, error),
          );
        },
      });
      setSaving(false);
      stopEditing();
    } catch (error) {
      setSaving(false);
      const problem = renameProblem(error);
      // Opening another upstream saves on blur and removes this field.
      if (!mountedRef.current) {
        toast.error(`${upstream.name} was not renamed`, {
          description: problem,
        });
        return;
      }
      saveStartedRef.current = false;
      setFailure({
        name: newName,
        text: problem ?? 'The name was not changed.',
      });
    }
  };

  const handleSave = () => {
    if (saveStartedRef.current) return;
    saveStartedRef.current = true;
    if (!typed || typed === upstream.name) {
      stopEditing();
      setName(upstream.name);
      return;
    }
    setFailure(undefined);
    setSaving(true);
    void save(typed);
  };

  // Leaving the field must not send the refused name again, nor answer the
  // question about unsaved changes that just took the focus.
  const handleBlur = () => {
    if (!guard.asking && typed !== failure?.name) handleSave();
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      handleSave();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      // A running save cannot be taken back; it reports its outcome.
      if (saving) return;
      guard.guardClose(() => {
        saveStartedRef.current = true;
        setName(upstream.name);
        stopEditing();
        // Discarding has already put the name back; the question had focus.
        buttonRef.current?.focus({ preventScroll: true });
      });
    }
  };

  if (!canEdit) return <span className={className}>{upstream.name}</span>;

  if (isEditing) {
    // The control must keep reading as the title, not as a boxed form field:
    // same title-page type and line box, auto-sized to the current text by an
    // invisible sizer so typing never shifts the layout, and the same dotted
    // underline the resting title hints at on hover.
    return (
      <span className="flex min-w-0 flex-col items-start gap-1">
        <span className={cx('relative inline-grid max-w-full', className)}>
          <span
            aria-hidden="true"
            className="invisible col-start-1 row-start-1 block min-w-0 overflow-hidden whitespace-pre text-title-page"
          >
            {name.length > 0 ? name : ' '}
          </span>
          <Input
            className={cx(
              'col-start-1 row-start-1 w-full min-w-0 rounded-sm border-b border-dotted border-text-faint bg-transparent text-title-page text-text transition-colors',
              'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
              updateUpstream.isPending && 'cursor-not-allowed opacity-50',
            )}
            // Not disabled while the save runs: focus stays for a correction.
            readOnly={updateUpstream.isPending}
            aria-busy={updateUpstream.isPending || undefined}
            aria-invalid={failure ? true : undefined}
            aria-describedby={failure ? errorId : undefined}
            onBlur={handleBlur}
            onChange={(e) => {
              setName(e.target.value);
              setFailure(undefined);
            }}
            onKeyDown={handleKeyDown}
            ref={inputRef}
            type="text"
            aria-label="Upstream name"
            value={name}
          />
          {updateUpstream.isPending && (
            <Spinner className="absolute right-0 top-1/2 size-4 -translate-y-1/2 text-text-faint" />
          )}
        </span>
        {failure ? (
          <span
            id={errorId}
            role="alert"
            className="font-normal text-body-sm text-danger-text"
          >
            {failure.text}
          </span>
        ) : null}
        <DirtyGuardDialog guard={guard} subject={upstream.name} />
      </span>
    );
  }

  return (
    <button
      ref={buttonRef}
      type="button"
      title="Rename"
      className={cx(
        'group/name inline-flex max-w-full items-baseline gap-2 rounded-sm text-left text-title-page text-text wrap-anywhere focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-lg:min-h-11 max-lg:items-center',
        className,
      )}
      onClick={() => {
        saveStartedRef.current = false;
        setFailure(undefined);
        setName(upstream.name);
        setIsEditing(true);
      }}
    >
      {upstream.name}
      <Pencil
        aria-hidden="true"
        strokeWidth={1.75}
        className="size-4 shrink-0 self-center text-text-faint group-hover/name:text-text"
      />
    </button>
  );
}
