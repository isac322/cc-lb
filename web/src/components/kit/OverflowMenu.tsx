import { Link, type LinkProps } from '@tanstack/react-router';
import {
  Menu,
  MenuContent,
  MenuItem,
  MenuItemIcon,
  MenuTrigger,
} from '@ui-sdk/react/menu';
import { Ellipsis } from 'lucide-react';
import { type ReactNode, useCallback, useState } from 'react';
import { cx, Hint } from '../ui/primitives';

export type OverflowMenuItem = {
  id: string;
  label: string;
  icon?: ReactNode;
  description?: ReactNode;
  tone?: 'default' | 'danger';
  /** Keeps the item readable but inert, with the reason under its label. */
  disabledReason?: ReactNode;
} & (
  | { onSelect: () => void; to?: undefined }
  | { to: LinkProps; onSelect?: undefined }
);

const HOME_SELECTOR = 'main, dialog, [role="dialog"], [role="alertdialog"]';

/** The "more actions" menu of an object. `label` names the object. */
export function OverflowMenu({
  label,
  items,
  className,
}: {
  /** E.g. "More actions for claude-max-platform". */
  label: string;
  items: readonly OverflowMenuItem[];
  className?: string;
}) {
  // The menu opens inside the landmark or dialog of its button.
  const [home, setHome] = useState<HTMLElement | null>(null);
  const findHome = useCallback((trigger: HTMLElement | null) => {
    if (trigger) setHome(trigger.closest<HTMLElement>(HOME_SELECTOR));
  }, []);
  if (items.length === 0) return null;
  return (
    <Menu>
      <Hint label={label} showsName>
        <MenuTrigger
          ref={findHome}
          aria-label={label}
          className={cx(
            'inline-flex size-11 shrink-0 items-center justify-center rounded-md bg-raise text-text-muted transition-colors press hover:bg-raise-2 hover:text-text data-[open]:bg-raise-2 data-[open]:text-text lg:size-8',
            'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
            className,
          )}
        >
          <Ellipsis aria-hidden="true" className="size-4" strokeWidth={1.75} />
        </MenuTrigger>
      </Hint>
      <MenuContent
        align="end"
        sideOffset={6}
        collisionPadding={8}
        container={
          home ?? (typeof document === 'undefined' ? undefined : document.body)
        }
        className="glass-strong z-50 max-h-[var(--available-height)] min-w-[min(13rem,calc(100vw-1rem))] max-w-[min(20rem,calc(100vw-1rem))] overflow-y-auto rounded-md p-1 outline-none"
      >
        {items.map((item) => {
          const disabled = item.disabledReason != null;
          const detail = item.disabledReason ?? item.description;
          return (
            <MenuItem
              key={item.id}
              value={item.id}
              label={item.label}
              aria-disabled={disabled || undefined}
              closeOnSelect={!disabled}
              onSelect={disabled ? undefined : item.onSelect}
              render={!disabled && item.to ? <Link {...item.to} /> : undefined}
              className={cx(
                'press flex min-h-11 items-start gap-2.5 rounded-sm px-2.5 py-3 text-body no-underline outline-none data-[highlighted]:bg-raise-2 lg:min-h-8 lg:py-1.5',
                disabled
                  ? 'cursor-not-allowed text-text-faint'
                  : 'cursor-pointer',
                !disabled &&
                  (item.tone === 'danger' ? 'text-danger-text' : 'text-text'),
              )}
            >
              {item.icon ? (
                <MenuItemIcon className="mt-0.5 flex size-4 shrink-0 items-center justify-center [&_svg]:size-4 [&_svg]:stroke-[1.75]">
                  {item.icon}
                </MenuItemIcon>
              ) : null}
              <span className="min-w-0">
                <span className="block">{item.label}</span>
                {detail ? (
                  <span className="mt-0.5 block text-caption text-text-faint wrap-anywhere">
                    {detail}
                  </span>
                ) : null}
              </span>
            </MenuItem>
          );
        })}
      </MenuContent>
    </Menu>
  );
}
