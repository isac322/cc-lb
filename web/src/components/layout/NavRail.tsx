import { Link } from '@tanstack/react-router';
import { PanelLeft } from 'lucide-react';
import { type ReactNode, useEffect, useId, useRef } from 'react';
import {
  type PageAccess,
  useDesignNavigation,
  usePageAccess,
} from '../../designs/registry';
import type { NavItem, ProviderFamily } from '../../designs/types';
import { PROVIDER_LABELS } from '../../lib/providers';
import { ProviderLogo } from '../ui/ProviderLogo';
import { cx, Hint, IconButton } from '../ui/primitives';
import { BrandMark } from './BrandMark';
import { ACCESS_WORDS, NavMark } from './NavMark';
import { StarOnGitHub, VersionLine } from './ProjectLinks';
import { modShortcut } from './shortcuts';

function railRow(isCurrent: boolean, collapsed: boolean) {
  return cx(
    'gate relative flex items-center gap-2.5 rounded-sm text-body font-medium transition-colors hover:text-text',
    'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
    isCurrent ? 'text-text' : 'text-text-muted hover:bg-overlay-5',
    collapsed && 'justify-center',
  );
}

/** One provider's page, one step in from Overview. */
function RailProviderLink({
  provider,
  collapsed,
  isCurrent,
}: {
  provider: ProviderFamily;
  collapsed: boolean;
  isCurrent: boolean;
}) {
  const label = PROVIDER_LABELS[provider];
  const link = (
    <Link
      to="/providers/$provider"
      params={{ provider }}
      aria-current={isCurrent ? 'page' : undefined}
      className={cx(railRow(isCurrent, collapsed), 'h-8', !collapsed && 'px-3')}
    >
      <span aria-hidden="true" className="flex shrink-0">
        <ProviderLogo provider={provider} size={16} />
      </span>
      <span className={collapsed ? 'sr-only' : 'shell-label truncate'}>
        {label}
      </span>
    </Link>
  );
  return (
    <li className={collapsed ? undefined : 'ml-[1.625rem]'}>
      {collapsed ? (
        <Hint label={label} side="right" stopClickPropagation={false}>
          {link}
        </Hint>
      ) : (
        link
      )}
    </li>
  );
}

function RailLink({
  item,
  collapsed,
  isCurrent,
  access,
  children,
}: {
  item: NavItem;
  collapsed: boolean;
  isCurrent: boolean;
  access: PageAccess;
  /** Pages nested under this one. */
  children?: ReactNode;
}) {
  const { path, label, Icon, search } = item;
  const link = (
    <Link
      to={path}
      search={search}
      aria-current={isCurrent ? 'page' : undefined}
      className={cx(
        railRow(isCurrent, collapsed),
        'h-[2.125rem]',
        !collapsed && 'px-3',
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
      {children}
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
  const { groups, current, providers, provider } = useDesignNavigation();
  const accessOf = usePageAccess();
  const headingId = useId();
  const navRef = useRef<HTMLElement>(null);
  const place = provider ?? current?.path;
  // Providers arrive later and push the pages under them down.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `providers.length` runs it again then.
  useEffect(() => {
    if (place === undefined) return;
    // A low window cuts the rail; the page that is open stays in view.
    navRef.current
      ?.querySelector('[aria-current=page]')
      ?.scrollIntoView({ block: 'nearest' });
  }, [place, providers.length]);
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
        ref={navRef}
        aria-label="Main"
        className="-mx-1 min-h-0 flex-1 overflow-y-auto px-1 py-1"
      >
        {groups.map((group, index) => (
          <div
            key={group.id}
            className={cx(
              index > 0 &&
                (collapsed || group.label === null
                  ? 'mt-3 border-t border-subtle pt-3'
                  : 'mt-4'),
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
                  isCurrent={item === current && provider === undefined}
                  access={accessOf(item)}
                >
                  {item.path === '/' && providers.length > 0 ? (
                    <ul aria-label="Providers" className="mt-0.5 space-y-0.5">
                      {providers.map((id) => (
                        <RailProviderLink
                          key={id}
                          provider={id}
                          collapsed={collapsed}
                          isCurrent={id === provider}
                        />
                      ))}
                    </ul>
                  ) : null}
                </RailLink>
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
