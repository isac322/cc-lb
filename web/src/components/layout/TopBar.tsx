import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  Menu,
  MenuContent,
  MenuItem,
  MenuItemIcon,
  MenuTrigger,
} from '@ui-sdk/react/menu';
import { ChevronDown, Search } from 'lucide-react';
import type { Ref } from 'react';
import {
  type PageAccess,
  useDesignNavigation,
  usePageAccess,
} from '../../designs/registry';
import type { NavGroup, NavItem, ProviderFamily } from '../../designs/types';
import { PROVIDER_LABELS } from '../../lib/providers';
import { ProviderLogo } from '../ui/ProviderLogo';
import { cx } from '../ui/primitives';
import { AccountMenu } from './AccountMenu';
import { BrandMark } from './BrandMark';
import { CONNECTION_COPY, useConnection } from './connection';
import { HelpMenu } from './HelpMenu';
import { NavMark } from './NavMark';
import { PAGE_TITLE_ID } from './pageTitle';
import { SettingsBadge } from './SettingsBadge';
import { modShortcut } from './shortcuts';

export type ShellLayout = 'rail' | 'bar' | 'phone';

const FOCUS =
  'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** The page's only h1. It wraps when it must; a title is never cut short. */
function PageTitle({ title }: { title: string }) {
  return (
    <h1
      id={PAGE_TITLE_ID}
      tabIndex={-1}
      className={cx(
        'wrap-break-word min-w-0 flex-[1_1_min-content] rounded-xs text-title-page text-text',
        FOCUS,
      )}
    >
      {title}
    </h1>
  );
}

/** Says so only when the admin API is in trouble; healthy needs no words. */
function ConnectionStatus() {
  const { connection, settling } = useConnection();
  const { status, dot } = CONNECTION_COPY[connection];
  const quiet = connection === 'live' || settling;
  return (
    <div role="status" className="shrink-0">
      {quiet ? null : (
        <span
          className={cx(
            'inline-flex items-center gap-2 whitespace-nowrap text-body-sm',
            connection === 'down' ? 'text-danger-text' : 'text-text-muted',
          )}
        >
          <span aria-hidden="true" className={cx('status-dot', dot)} />
          {status}
        </span>
      )}
    </div>
  );
}

function Tools({
  layout,
  onCommandPalette,
}: {
  layout: ShellLayout;
  onCommandPalette: () => void;
}) {
  const { connection, version } = useConnection();
  return (
    <div
      className={cx(
        'ml-auto flex items-center justify-end gap-1 lg:gap-2',
        layout === 'bar' ? 'min-w-0 flex-1' : 'max-w-full flex-wrap',
      )}
    >
      <ConnectionStatus />
      {layout === 'phone' ? (
        <SdkButton
          type="button"
          aria-label="Open command palette"
          onClick={onCommandPalette}
          className={cx(
            'inline-flex size-[44px] items-center justify-center rounded-md text-text-muted transition-colors hover:bg-raise hover:text-text',
            FOCUS,
          )}
        >
          <Search
            className="size-[min(1.25rem,24px)]"
            strokeWidth={1.75}
            aria-hidden="true"
          />
        </SdkButton>
      ) : (
        <>
          <SdkButton
            type="button"
            aria-haspopup="dialog"
            onClick={onCommandPalette}
            className={cx(
              'shell-search flex h-8 items-center gap-2 rounded-md bg-raise px-2.5 text-body text-text-faint transition-colors hover:bg-raise-2 hover:text-text-muted',
              layout === 'rail' ? 'w-80' : 'min-w-0 max-w-80 flex-1',
              FOCUS,
            )}
          >
            <span className="truncate">Search or jump to</span>
            <kbd className="ml-auto font-sans text-caption font-medium">
              {modShortcut('K')}
            </kbd>
          </SdkButton>
          <HelpMenu />
        </>
      )}
      <AccountMenu connection={connection} version={version} />
    </div>
  );
}

/** Top bar of the sheet: beside the rail, and the whole header on phones. */
export function TitleBar({
  title,
  layout,
  onCommandPalette,
  ref,
}: {
  title: string;
  layout: 'rail' | 'phone';
  onCommandPalette: () => void;
  ref: Ref<HTMLDivElement>;
}) {
  return (
    <div
      ref={ref}
      className="shell-sticky sticky top-[var(--shell-role,0px)] z-30 bg-ground pt-[var(--shell-inset)] pr-[var(--shell-inset)]"
    >
      <header className="@container/shell page-title-row flex min-h-13 flex-wrap items-center gap-x-3 border-b border-subtle bg-bg py-1 pr-2 md:pr-6 lg:rounded-t-[10px] lg:pr-7">
        <PageTitle title={title} />
        <Tools layout={layout} onCommandPalette={onCommandPalette} />
      </header>
    </div>
  );
}

const BAR_ITEM = cx(
  'gate gate-across relative inline-flex h-8 items-center gap-1.5 whitespace-nowrap rounded-sm px-2.5 text-body font-medium transition-colors hover:text-text xl:px-3',
  FOCUS,
);

function BarLink({
  item,
  isCurrent,
  access,
}: {
  item: NavItem;
  /** `true` when a page nested under this one is open. */
  isCurrent: 'page' | true | undefined;
  access: PageAccess;
}) {
  return (
    <Link
      to={item.path}
      search={item.search}
      aria-current={isCurrent}
      className={cx(
        BAR_ITEM,
        isCurrent ? 'text-text' : 'text-text-muted hover:bg-overlay-5',
      )}
    >
      {item.label}
      <NavMark item={item} access={access} />
    </Link>
  );
}

/** The provider pages, opened from the arrow beside Overview. */
function BarProviders({
  providers,
  current,
}: {
  providers: readonly ProviderFamily[];
  current: ProviderFamily | undefined;
}) {
  return (
    <Menu>
      <MenuTrigger
        aria-label="Provider pages"
        className={cx(
          'inline-flex h-8 w-6 items-center justify-center rounded-sm text-text-faint transition-colors hover:bg-overlay-5 hover:text-text data-[open]:bg-overlay-5 data-[open]:text-text',
          FOCUS,
        )}
      >
        <ChevronDown
          className="size-3.5"
          strokeWidth={1.75}
          aria-hidden="true"
        />
      </MenuTrigger>
      <MenuContent
        align="start"
        sideOffset={6}
        collisionPadding={8}
        className="surface-overlay z-50 min-w-48 rounded-[10px] p-1.5 outline-none"
      >
        {providers.map((provider) => (
          <MenuItem
            key={provider}
            value={provider}
            label={PROVIDER_LABELS[provider]}
            render={
              <Link
                to="/providers/$provider"
                params={{ provider }}
                aria-current={provider === current ? 'page' : undefined}
              />
            }
            className="gate relative flex min-h-9 cursor-pointer items-center gap-2.5 rounded-sm px-2.5 text-body font-medium text-text no-underline outline-none data-[highlighted]:bg-raise-2"
          >
            <ProviderLogo provider={provider} size={16} />
            {PROVIDER_LABELS[provider]}
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );
}

function BarMenu({
  group,
  current,
}: {
  group: NavGroup;
  current: NavItem | undefined;
}) {
  const accessOf = usePageAccess();
  const here = current !== undefined && group.items.includes(current);
  return (
    <Menu>
      <MenuTrigger
        data-selected={here}
        className={cx(
          BAR_ITEM,
          here
            ? 'text-text'
            : 'text-text-muted hover:bg-overlay-5 data-[open]:bg-overlay-5 data-[open]:text-text',
        )}
      >
        {group.label}
        {group.id === 'admin' ? <SettingsBadge form="dot" /> : null}
        <ChevronDown
          className="size-3.5 text-text-faint"
          strokeWidth={1.75}
          aria-hidden="true"
        />
      </MenuTrigger>
      <MenuContent
        align="start"
        sideOffset={6}
        collisionPadding={8}
        className="surface-overlay z-50 max-h-[var(--available-height)] w-80 overflow-y-auto rounded-[10px] p-1.5 outline-none"
      >
        {group.items.map((item) => (
          <MenuItem
            key={item.path}
            value={item.path}
            label={item.label}
            render={
              <Link
                to={item.path}
                search={item.search}
                aria-current={item === current ? 'page' : undefined}
              />
            }
            className="gate relative flex cursor-pointer items-start gap-2.5 rounded-sm px-2.5 py-2 text-body text-text no-underline outline-none data-[highlighted]:bg-raise-2"
          >
            <MenuItemIcon className="mt-0.5 flex size-4 shrink-0 text-text-muted">
              <item.Icon className="size-4" strokeWidth={1.75} />
            </MenuItemIcon>
            <span className="min-w-0 flex-1">
              <span className="flex items-center gap-3">
                <span className="font-medium">{item.label}</span>
                <NavMark item={item} access={accessOf(item)} />
              </span>
              <span className="block text-body-sm text-text-faint">
                {item.description}
              </span>
            </span>
          </MenuItem>
        ))}
      </MenuContent>
    </Menu>
  );
}

/** Single-bar navigation: Connect, the main links, the Admin menu, the tools. */
export function NavBar({
  onCommandPalette,
  ref,
}: {
  onCommandPalette: () => void;
  ref: Ref<HTMLDivElement>;
}) {
  const { groups, current, providers, provider } = useDesignNavigation();
  const accessOf = usePageAccess();
  return (
    <div
      ref={ref}
      className="shell-sticky sticky top-[var(--shell-role,0px)] z-30 bg-ground"
    >
      <header className="@container/shell flex min-h-13 items-center gap-2 py-1 pl-6 pr-4 xl:gap-3 xl:pl-9 xl:pr-5">
        <span className="flex items-center gap-2.5 xl:mr-3">
          <BrandMark />
          <span className="text-[1.0625rem] font-[650] leading-none tracking-[-0.01em] text-text">
            cc-lb
          </span>
        </span>
        <nav aria-label="Main">
          <ul className="flex items-center xl:gap-1">
            {groups.map((group) =>
              group.label === null ? (
                group.items.map((item) => (
                  <li
                    key={item.path}
                    className={cx(
                      'flex items-center',
                      group.id === 'connect' &&
                        "after:mx-1.5 after:h-4 after:w-px after:bg-border-strong after:content-['']",
                    )}
                  >
                    <BarLink
                      item={item}
                      isCurrent={
                        item === current
                          ? provider
                            ? true
                            : 'page'
                          : undefined
                      }
                      access={accessOf(item)}
                    />
                    {item.path === '/' && providers.length > 0 ? (
                      <BarProviders providers={providers} current={provider} />
                    ) : null}
                  </li>
                ))
              ) : (
                <li key={group.id}>
                  <BarMenu group={group} current={current} />
                </li>
              ),
            )}
          </ul>
        </nav>
        <Tools layout="bar" onCommandPalette={onCommandPalette} />
      </header>
    </div>
  );
}

/** Top edge of the full-width sheet under `NavBar`; scrolls with the page. */
export function TitleRow({
  title,
  ref,
}: {
  title: string;
  ref: Ref<HTMLDivElement>;
}) {
  return (
    <div
      ref={ref}
      className="mx-[var(--shell-inset)] flex min-h-13 items-center rounded-t-[10px] border-b border-subtle bg-bg py-1"
    >
      <div className="page-title-row flex min-w-0 flex-1">
        <PageTitle title={title} />
      </div>
    </div>
  );
}
