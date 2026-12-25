import { X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { Button, IconButton } from '../ui/primitives';

const UNDO_MS = 10_000;

function UndoToast({
  id,
  message,
  onUndo,
  origin,
}: {
  id: string | number;
  /** What had focus when the change was made. */
  origin: HTMLElement | null;
  message: string;
  onUndo: () => void;
}) {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [hidden, setHidden] = useState(document.hidden);
  const remaining = useRef(UNDO_MS);
  const returnTo = useRef<HTMLElement | null>(origin);
  const undoRef = useRef<HTMLButtonElement>(null);
  const paused = hovered || focused || hidden;

  // Alt+T goes straight to Undo; the newest toast mounts last and wins.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.altKey || event.code !== 'KeyT') return;
      event.preventDefault();
      // The element of the change may be gone with its dialog.
      const active = document.activeElement;
      if (
        active instanceof HTMLElement &&
        active !== document.body &&
        !active.closest('[data-sonner-toaster]')
      ) {
        returnTo.current = active;
      }
      // After sonner's own Alt+T handler, which focuses the whole list.
      setTimeout(() => undoRef.current?.focus(), 0);
    };
    // Before sonner's handler takes the focus.
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, []);

  useEffect(() => {
    const onVisibility = () => setHidden(document.hidden);
    document.addEventListener('visibilitychange', onVisibility);
    return () => document.removeEventListener('visibilitychange', onVisibility);
  }, []);

  useEffect(() => {
    if (paused) return;
    const started = performance.now();
    const timer = setTimeout(() => toast.dismiss(id), remaining.current);
    return () => {
      clearTimeout(timer);
      remaining.current -= performance.now() - started;
    };
  }, [id, paused]);

  const close = () => {
    toast.dismiss(id);
    if (returnTo.current?.isConnected) {
      returnTo.current.focus({ preventScroll: true });
    }
  };

  return (
    <div
      className="flex w-[min(22.5rem,calc(100vw-2rem))] items-center gap-1 py-2 pr-2 pl-4 text-body text-text"
      onPointerEnter={() => setHovered(true)}
      onPointerLeave={() => setHovered(false)}
      onFocus={(event) => {
        setFocused(true);
        const from = event.relatedTarget;
        if (
          from instanceof HTMLElement &&
          !from.closest('[data-sonner-toaster]')
        ) {
          returnTo.current = from;
        }
      }}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) {
          setFocused(false);
        }
      }}
      onKeyDown={(event) => {
        if (event.key !== 'Escape') return;
        event.stopPropagation();
        close();
      }}
    >
      <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{message}</span>
      <span className="sr-only">Press Alt+T to reach Undo.</span>
      <Button
        ref={undoRef}
        aria-keyshortcuts="Alt+T"
        variant="ghost"
        className="!text-accent-text"
        aria-label={`Undo: ${message}`}
        onClick={() => {
          onUndo();
          close();
        }}
      >
        Undo
      </Button>
      <IconButton label="Dismiss" onClick={close}>
        <X aria-hidden="true" strokeWidth={1.75} />
      </IconButton>
    </div>
  );
}

/** The toast now showing for each `key`. */
const showing = new Map<string, string | number>();
let serial = 0;

/**
 * Announces a change that can be put back exactly. `onUndo` applies the same
 * mutation with the previous value. Stays 10 seconds of un-hovered,
 * un-focused time; Alt+T moves focus to it. Returns the toast id.
 *
 * `key` names the object and the setting (`upstream:<id>:enabled`). A new
 * toast replaces the older one with the same key, whose Undo would put back a
 * value that is no longer the last one.
 */
export function undoToast({
  key,
  message,
  onUndo,
}: {
  key: string;
  message: string;
  onUndo: () => void;
}): string | number {
  const older = showing.get(key);
  if (older !== undefined) toast.dismiss(older);
  serial += 1;
  const id = `undo-${serial}`;
  showing.set(key, id);
  const active = document.activeElement;
  const origin =
    active instanceof HTMLElement && active !== document.body ? active : null;
  return toast.custom(
    () => (
      <UndoToast id={id} message={message} onUndo={onUndo} origin={origin} />
    ),
    {
      id,
      duration: Number.POSITIVE_INFINITY,
      onDismiss: () => {
        if (showing.get(key) === id) showing.delete(key);
      },
    },
  );
}
