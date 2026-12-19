import {
  Menu,
  MenuContent,
  MenuItemIndicator,
  MenuRadioGroup,
  MenuRadioItem,
  MenuTrigger,
} from '@ui-sdk/react/menu';
import { Check, Monitor, Moon, Sun } from 'lucide-react';
import { useCallback, useRef } from 'react';
import { type Theme, useTheme } from '../lib/theme';
import { cx } from './ui/primitives';

const MENU_SIDE_OFFSET = 6;

/** Night = graphite (dark), Day = neutral daylight (light). */
const OPTIONS: { id: Theme; label: string; Icon: typeof Sun }[] = [
  { id: 'dark', label: 'Night', Icon: Moon },
  { id: 'light', label: 'Day', Icon: Sun },
  { id: 'system', label: 'Match system', Icon: Monitor },
];

/**
 * Pill naming the theme in effect ("Night" / "Day") with a half-filled
 * dial glyph; opens a menu to pick Night, Day or follow the system. On
 * phones the top bar is tight, so it is the dial alone in a 44px icon
 * button like its neighbours (the name stays in the accessible label).
 */
export function ThemeToggle() {
  const { theme, effective, setTheme } = useTheme();
  const effectiveLabel = effective === 'light' ? 'Day' : 'Night';
  const description = `Theme: ${effectiveLabel}${theme === 'system' ? ' (matching system)' : ''}`;
  const triggerRef = useRef<HTMLButtonElement>(null);
  const alignMenu = useCallback((menu: HTMLDivElement | null) => {
    const trigger = triggerRef.current;
    const header = trigger?.closest('header');
    if (!menu || !trigger || !header) return;

    let offset = 0;
    const update = () => {
      if (menu.dataset.side !== 'bottom') return;
      const { top, height } = menu.getBoundingClientRect();
      if (!height) return;

      // Native anchoring rounds to CSS pixels; the SDK fallback already snaps
      // to device pixels. Correct the native offset without changing placement.
      const nativeAnchor =
        getComputedStyle(menu).getPropertyValue('position-anchor');
      const layoutTop = top - offset;
      let alignedTop = layoutTop;
      if (nativeAnchor.startsWith('--')) {
        const desiredTop =
          trigger.getBoundingClientRect().bottom + MENU_SIDE_OFFSET;
        const ratio = window.devicePixelRatio;
        alignedTop = Math.round(desiredTop * ratio) / ratio;
      }

      offset = alignedTop - layoutTop;
      if (offset) {
        menu.style.setProperty('--theme-menu-translate', `0 ${offset}px`);
      } else {
        menu.style.removeProperty('--theme-menu-translate');
      }
      menu.style.setProperty(
        '--theme-menu-cut',
        `${header.getBoundingClientRect().bottom - alignedTop}px`,
      );
    };

    const sizes = new ResizeObserver(update);
    sizes.observe(header);
    sizes.observe(trigger);
    sizes.observe(menu);

    const placement = new MutationObserver(update);
    placement.observe(menu, { attributeFilter: ['data-side'] });
    window.addEventListener('resize', update);

    let resolution: MediaQueryList;
    function watchResolution() {
      update();
      resolution = window.matchMedia(
        `(resolution: ${window.devicePixelRatio}dppx)`,
      );
      resolution.addEventListener('change', watchResolution, { once: true });
    }
    watchResolution();

    return () => {
      sizes.disconnect();
      placement.disconnect();
      window.removeEventListener('resize', update);
      resolution.removeEventListener('change', watchResolution);
      menu.style.removeProperty('--theme-menu-translate');
      menu.style.removeProperty('--theme-menu-cut');
    };
  }, []);

  return (
    <Menu modal>
      <MenuTrigger
        ref={triggerRef}
        aria-label={description}
        className="inline-flex shrink-0 items-center justify-center gap-2 h-11 w-11 md:h-8 md:w-auto md:px-3 rounded-sm md:rounded-full md:border md:border-subtle-strong text-label text-text transition-colors hover:bg-overlay-5 md:hover:bg-panel-strong focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        title={description}
      >
        <span
          aria-hidden="true"
          className="size-2.5 rounded-full border border-text bg-[linear-gradient(90deg,var(--color-text)_50%,transparent_50%)]"
        />
        <span aria-hidden="true" className="hidden md:inline">
          {effectiveLabel}
        </span>
      </MenuTrigger>
      <MenuContent
        align="end"
        sideOffset={MENU_SIDE_OFFSET}
        collisionPadding={5}
        container={document.body}
        className="theme-menu z-50 min-w-[176px] overflow-visible glass-strong rounded-md p-1 outline-none"
        ref={alignMenu}
      >
        <MenuRadioGroup<Theme> onValueChange={setTheme} value={theme}>
          {OPTIONS.map(({ id, label, Icon }) => (
            <MenuRadioItem
              className={cx(
                'flex items-center gap-2 px-2 min-h-11 md:min-h-8 text-body rounded-sm cursor-pointer outline-none text-text',
                'data-[highlighted]:bg-overlay-5',
              )}
              key={id}
              value={id}
            >
              <Icon
                className="size-3.5 text-text-muted"
                strokeWidth={1.75}
                aria-hidden="true"
              />
              <span className="flex-1">{label}</span>
              <MenuItemIndicator className="text-accent-text">
                <Check
                  className="size-3.5"
                  strokeWidth={1.75}
                  aria-hidden="true"
                />
              </MenuItemIndicator>
            </MenuRadioItem>
          ))}
        </MenuRadioGroup>
      </MenuContent>
    </Menu>
  );
}
