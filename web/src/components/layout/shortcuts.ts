const APPLE =
  typeof navigator !== 'undefined' &&
  /Mac|iPhone|iPad/.test(navigator.userAgent);

/** `K` → `⌘K` on Apple platforms, `Ctrl K` elsewhere. */
export function modShortcut(key: string): string {
  return APPLE ? `⌘${key}` : `Ctrl ${key}`;
}

/**
 * Whether the pressed keys are `modShortcut(letter)` and nothing more. Other
 * scripts put their own letter on the key, so there its place decides.
 */
export function isModShortcut(event: KeyboardEvent, letter: string): boolean {
  const [mod, other] = APPLE
    ? [event.metaKey, event.ctrlKey]
    : [event.ctrlKey, event.metaKey];
  if (!mod || other || event.altKey || event.shiftKey) return false;
  return /^[a-z]$/i.test(event.key)
    ? event.key.toUpperCase() === letter
    : event.code === `Key${letter}`;
}

/** Moves focus to the notification list, where Undo is. */
export const NOTIFICATIONS_HOTKEY = ['altKey', 'KeyT'];

export const SHORTCUTS: readonly { keys: string; does: string }[] = [
  { keys: modShortcut('K'), does: 'Search or jump to anything' },
  {
    keys: modShortcut('B'),
    does: 'Collapse or expand the side navigation',
  },
  {
    keys: APPLE ? '⌥T' : 'Alt T',
    does: 'Go to notifications',
  },
  { keys: '↑ ↓', does: 'Move through a list or table' },
  { keys: '← →', does: 'Move between the controls in a table row' },
  { keys: 'Enter', does: 'Open the list entry or table row you are on' },
  { keys: 'Esc', does: 'Close a menu, dialog or panel' },
];
