import { useRouterState } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import { PAGE_TITLE_SELECTOR } from './pageTitle';

/**
 * A menu of the top bar. It closes when another page opens under it, and then
 * hands focus to that page's title instead of its own button.
 */
export function usePageMenu() {
  const [open, setOpen] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const leave = () => {
    setLeaving(true);
    setOpen(false);
  };
  const path = useRouterState({ select: ({ location }) => location.pathname });
  const seen = useRef(path);
  useEffect(() => {
    if (seen.current === path) return;
    seen.current = path;
    setLeaving(true);
    setOpen(false);
  }, [path]);
  return {
    /** For the `Popover`. */
    menu: {
      open,
      onOpenChange: (next: boolean) => {
        if (next) setLeaving(false);
        setOpen(next);
      },
    },
    /** For a link in the menu, also to the page that is open. */
    leave,
    /** For the `PopoverContent`. */
    finalFocus: leaving ? PAGE_TITLE_SELECTOR : ('trigger' as const),
  };
}
