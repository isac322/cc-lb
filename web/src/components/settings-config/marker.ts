import { useSyncExternalStore } from 'react';
import { useConfigHistory, useStatus } from '../../lib/queries';

/**
 * What the shell shows about Settings on every page. Kept apart from the
 * editor, whose schema model is too large for the shell's bundle.
 */
interface MarkerState {
  /** Settings edited but not written to the config file. */
  readonly unsaved: number;
  /** The Settings page is open; its save bar already tells the count. */
  readonly pageOpen: boolean;
  /** Edits exist only in this tab, not in the server's saved draft. */
  readonly onlyInThisTab: boolean;
  /** Settings whose saved value is not the running one, once known. */
  readonly pendingRestart: number | null;
  /** When this tab last wrote the config file. */
  readonly savedAtUnixSecs: number;
}

let state: MarkerState = {
  unsaved: 0,
  pageOpen: false,
  onlyInThisTab: false,
  pendingRestart: null,
  savedAtUnixSecs: 0,
};
const listeners = new Set<() => void>();

const askBeforeUnload = (event: BeforeUnloadEvent) => event.preventDefault();

export function updateSettingsMarker(patch: Partial<MarkerState>) {
  const next = { ...state, ...patch };
  if (
    next.unsaved === state.unsaved &&
    next.pageOpen === state.pageOpen &&
    next.onlyInThisTab === state.onlyInThisTab &&
    next.pendingRestart === state.pendingRestart &&
    next.savedAtUnixSecs === state.savedAtUnixSecs
  )
    return;
  // Edits live in memory across pages; only leaving the app would lose them.
  if (next.onlyInThisTab && !state.onlyInThisTab)
    window.addEventListener('beforeunload', askBeforeUnload);
  if (!next.onlyInThisTab && state.onlyInThisTab)
    window.removeEventListener('beforeunload', askBeforeUnload);
  state = next;
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const read = () => state;

/** Whether the config file was written after this cc-lb process started. */
export function useRestartPending(): {
  pending: boolean;
  count: number | null;
  savedAtUnixSecs: number;
} {
  const marker = useSyncExternalStore(subscribe, read, read);
  const history = useConfigHistory();
  const status = useStatus();
  const savedAtUnixSecs = (history.data?.entries ?? []).reduce(
    (latest, entry) => Math.max(latest, entry.saved_at_unix_secs),
    marker.savedAtUnixSecs,
  );
  const pending =
    status.data !== undefined &&
    savedAtUnixSecs > Math.floor(Date.now() / 1000) - status.data.uptime_secs;
  return { pending, count: marker.pendingRestart, savedAtUnixSecs };
}

/** The Settings item's marker: unsaved edits first, then a due restart. */
export function useSettingsMarker(): {
  label: string | null;
  tone: 'neutral' | 'warn';
  srLabel: string | null;
} {
  const { unsaved, pageOpen } = useSyncExternalStore(subscribe, read, read);
  const { pending } = useRestartPending();
  if (unsaved > 0 && !pageOpen)
    return {
      label: `${unsaved} unsaved`,
      tone: 'neutral',
      srLabel: `${unsaved} unsaved ${unsaved === 1 ? 'change' : 'changes'}`,
    };
  if (pending)
    return {
      label: 'Restart',
      tone: 'warn',
      srLabel: 'Restart cc-lb to apply saved settings',
    };
  return { label: null, tone: 'neutral', srLabel: null };
}
