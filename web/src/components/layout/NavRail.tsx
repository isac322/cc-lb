import { Link } from '@tanstack/react-router';
import { PanelLeft } from 'lucide-react';
import { useId } from 'react';
import {
  type PageAccess,
  useDesignNavigation,
  usePageAccess,
} from '../../designs/registry';
import type { NavItem } from '../../designs/types';
import { cx, Hint, IconButton } from '../ui/primitives';
import { BrandMark } from './BrandMark';
import { ACCESS_WORDS, NavMark } from './NavMark';
import { StarOnGitHub, VersionLine } from './ProjectLinks';
import { modShortcut } from './shortcuts';

function RailLink({
  item,
  collapsed,
  isCurrent,
  access,
}: {
  item: NavItem;
  collapsed: boolean;
  isCurrent: boolean;
  access: PageAccess;
}) {
  const { path, label, Icon, search } = item;
  const link = (
    <Link
      to={path}
      search={search}
      aria-current={isCurrent ? 'page' : undefined}
      className={cx(
        'gate relative flex h-[2.125rem] items-center gap-2.5 rounded-sm text-body font-medium transition-colors hover:text-text',
        'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
        isCurrent ? 'text-text' : 'text-text-muted hover:bg-overlay-5',
        collapsed ? 'justify-center' : 'px-3',
      )}
    >
      <Icon className="size-4 shrink-0" strokeWidth={1.75} aria-hidden="true" />
      <span className={collapsed ? 'sr-only' : 'shell-label truncate'}>
        {label}
      </span>
      <NavMark item={item} access={access} corner={collapsed} />
    </Link>
  );
  return (
    <li>
      {collapsed ? (
        <Hint
          label={
            access === 'open' ? label : `${label}, ${ACCESS_WORDS[access]}`
          }
          side="right"
          stopClickPropagation={false}
        >
          {link}
        </Hint>
      ) : (
        link
      )}
    </li>
  );
}

/** Side navigation from `lg`: on the ground, beside the sheet. */
export function NavRail({
  collapsed,
  onToggleCollapsed,
  version,
}: {
  collapsed: boolean;
  onToggleCollapsed: () => void;
  version: string | null;
}) {
  const { groups, current } = useDesignNavigation();
  const accessOf = usePageAccess();
  const headingId = useId();
  return (
    <aside
      className={cx(
        'sticky top-[var(--shell-role,0px)] z-20 flex h-[calc(100dvh-var(--shell-role,0px))] shrink-0 flex-col self-start bg-ground pt-3.5 pb-3',
        collapsed ? 'w-14 px-2' : 'w-56 px-3',
      )}
    >
      {/* One tree for both widths, so the toggle keeps keyboard focus. */}
      <div
        className={cx(
          'flex shrink-0 items-center pb-3',
          collapsed ? 'flex-col gap-2' : 'justify-between pl-2.5',
        )}
      >
        <div className="flex h-8 items-center gap-2.5">
          <BrandMark />
          <span
            className={
              collapsed
                ? 'sr-only'
                : 'shell-label text-[1.0625rem] font-[650] leading-none tracking-[-0.01em] text-text'
            }
          >
            cc-lb
          </span>
        </div>
        <Hint
          label={`${collapsed ? 'Expand' : 'Collapse'} sidebar (${modShortcut('B')})`}
          side="right"
          openOnFocus={false}
        >
          <IconButton
            label={collapsed ? 'Expand sidebar' : 'Collapse sidebar'}
            aria-expanded={!collapsed}
            onClick={onToggleCollapsed}
          >
            <PanelLeft strokeWidth={1.75} aria-hidden="true" />
          </IconButton>
        </Hint>
      </div>
      <nav
        aria-label="Main"
        className="-mx-1 min-h-0 flex-1 overflow-y-auto px-1 py-1"
      >
        {groups.map((group) => (
          <div
            key={group.id}
            className={cx(
              group.label !== null &&
                (collapsed ? 'mt-3 border-t border-subtle pt-3' : 'mt-4'),
            )}
          >
            {group.label !== null ? (
              <div
                id={`${headingId}-${group.id}`}
                className={
                  collapsed
                    ? 'sr-only'
                    : 'shell-label px-3 pb-1.5 pt-0.5 text-caption text-text-faint'
                }
              >
                {group.label}
              </div>
            ) : null}
            <ul
              aria-labelledby={
                group.label === null ? undefined : `${headingId}-${group.id}`
              }
              className="space-y-0.5"
            >
              {group.items.map((item) => (
                <RailLink
                  key={item.path}
                  item={item}
                  collapsed={collapsed}
                  isCurrent={item === current}
                  access={accessOf(item)}
                />
              ))}
            </ul>
          </div>
        ))}
      </nav>
      <div
        className={cx(
          'flex shrink-0 flex-col gap-1 pt-2',
          collapsed ? 'items-center' : 'items-stretch',
        )}
      >
        <StarOnGitHub collapsed={collapsed} />
        <VersionLine collapsed={collapsed} version={version} />
      </div>
    </aside>
  );
}
