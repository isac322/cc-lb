import { X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { Button, IconButton } from '../ui/primitives';

const UNDO_MS = 10_000;

function UndoToast({
  id,
  message,
  onUndo,
}: {
  id: string | number;
  message: string;
  onUndo: () => void;
}) {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const [hidden, setHidden] = useState(document.hidden);
  const remaining = useRef(UNDO_MS);
  const returnTo = useRef<HTMLElement | null>(null);
  const undoRef = useRef<HTMLButtonElement>(null);
  const paused = hovered || focused || hidden;

  // Alt+T goes straight to Undo; the newest toast mounts last and wins.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.altKey || event.code !== 'KeyT') return;
      event.preventDefault();
      // After sonner's own Alt+T handler, which focuses the whole list.
      setTimeout(() => undoRef.current?.focus(), 0);
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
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
    // biome-ignore lint/a11y/noStaticElementInteractions: hover and focus only pause the timer.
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

/**
 * Announces a change that can be put back exactly. `onUndo` applies the same
 * mutation with the previous value. Stays 10 seconds of un-hovered,
 * un-focused time; Alt+T moves focus to it. Returns the toast id.
 */
export function undoToast({
  message,
  onUndo,
}: {
  message: string;
  onUndo: () => void;
}): string | number {
  return toast.custom(
    (id) => <UndoToast id={id} message={message} onUndo={onUndo} />,
    { duration: Number.POSITIVE_INFINITY },
  );
}
