import { useId, useLayoutEffect, useSyncExternalStore } from 'react';

interface ShellTitleEntry {
  title: string | null;
  object: string | null;
}

export interface ShellTitle {
  /** Replaces the navigation label in the h1 and the browser tab. */
  title: string | null;
  /** The open object ("claude-max-platform"), named first in the tab title. */
  object: string | null;
}

const EMPTY: ShellTitle = { title: null, object: null };
const entries = new Map<string, ShellTitleEntry>();
const listeners = new Set<() => void>();
let snapshot = EMPTY;

function publish() {
  let title: string | null = null;
  let object: string | null = null;
  // The latest registration wins, separately for the title and the object, so
  // a detail pane can name its object under the title its page registered.
  for (const entry of entries.values()) {
    title = entry.title ?? title;
    object = entry.object ?? object;
  }
  if (snapshot.title === title && snapshot.object === object) return;
  snapshot = { title, object };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/**
 * Names the page in the shell's one h1 and in the browser tab while the caller
 * is mounted. A null title keeps the navigation label.
 */
export function useShellTitle(title: string | null, object?: string) {
  const id = useId();
  useLayoutEffect(() => {
    entries.set(id, { title, object: object || null });
    publish();
  }, [id, title, object]);
  useLayoutEffect(
    () => () => {
      entries.delete(id);
      publish();
    },
    [id],
  );
}

/** What the mounted page registered; read by the top bar and the tab title. */
export function useRegisteredShellTitle(): ShellTitle {
  return useSyncExternalStore(
    subscribe,
    () => snapshot,
    () => EMPTY,
  );
}
