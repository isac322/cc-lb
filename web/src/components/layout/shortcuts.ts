const APPLE =
  typeof navigator !== 'undefined' &&
  /Mac|iPhone|iPad/.test(navigator.platform);

/** `K` → `⌘K` on Apple platforms, `Ctrl K` elsewhere. */
export function modShortcut(key: string): string {
  return APPLE ? `⌘${key}` : `Ctrl ${key}`;
}

/** Moves focus to the notification list, where Undo is. */
export const NOTIFICATIONS_HOTKEY = ['altKey', 'KeyT'];

export const SHORTCUTS: readonly {
  keys: string;
  does: string;
  /** Only while the side navigation exists. */
  railOnly?: boolean;
}[] = [
  { keys: modShortcut('K'), does: 'Search or jump to anything' },
  {
    keys: modShortcut('B'),
    does: 'Collapse or expand the side navigation',
    railOnly: true,
  },
  {
    keys: APPLE ? '⌥T' : 'Alt T',
    does: 'Go to notifications, for example to undo',
  },
  { keys: '↑ ↓', does: 'Move through a list or table; nothing opens yet' },
  { keys: '← →', does: 'Move between the controls in a table row' },
  { keys: 'Enter', does: 'Open the list entry or table row you are on' },
  { keys: 'Esc', does: 'Close a menu, dialog or panel' },
];
