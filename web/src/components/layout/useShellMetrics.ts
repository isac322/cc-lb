import { type RefObject, useLayoutEffect } from 'react';

const VARIABLES = [
  '--shell-role',
  '--shell-top',
  '--shell-bottom',
  '--shell-chrome',
] as const;

interface ShellParts {
  /** Role-preview bar. */
  role: RefObject<HTMLElement | null>;
  /** Pinned top bar, including the sheet's top inset. */
  top: RefObject<HTMLElement | null>;
  /** Title row that scrolls with the page (bar navigation only). */
  title: RefObject<HTMLElement | null>;
  /** Phone bar. */
  tabs: RefObject<HTMLElement | null>;
}

/**
 * Publishes the real heights of the shell's bars on <html>. They change with
 * wrapped titles, larger text, the role preview and the navigation layout.
 * `layoutKey` names the set of bars on screen, so a new set is observed again.
 */
export function useShellMetrics(
  { role, top, title, tabs }: ShellParts,
  { short, layoutKey }: { short: boolean; layoutKey: string },
) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: `layoutKey` mounts and unmounts the measured elements.
  useLayoutEffect(() => {
    const root = document.documentElement;
    const height = (ref: RefObject<HTMLElement | null>) =>
      ref.current ? Math.ceil(ref.current.getBoundingClientRect().height) : 0;
    const publish = () => {
      const roleHeight = short ? 0 : height(role);
      const pinned = short ? 0 : roleHeight + height(top);
      const bottom = short ? 0 : height(tabs);
      const values = [
        `${roleHeight}px`,
        `${pinned}px`,
        `${bottom}px`,
        short
          ? '0px'
          : `calc(${pinned + height(title) + bottom}px + var(--shell-inset))`,
      ];
      VARIABLES.forEach((name, index) => {
        const value = values[index] ?? '';
        if (root.style.getPropertyValue(name) !== value) {
          root.style.setProperty(name, value);
        }
      });
    };
    publish();
    const observer =
      typeof ResizeObserver === 'undefined'
        ? undefined
        : new ResizeObserver(publish);
    for (const ref of [role, top, title, tabs]) {
      if (ref.current) observer?.observe(ref.current);
    }
    return () => {
      observer?.disconnect();
      for (const name of VARIABLES) root.style.removeProperty(name);
    };
  }, [role, top, title, tabs, short, layoutKey]);
}
