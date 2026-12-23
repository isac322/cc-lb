import './shell.css';

import { useNavigate, useRouterState } from '@tanstack/react-router';
import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  navItemFor,
  providerPage,
  useDesignNavigation,
  usePageAccess,
} from '../../designs/registry';
import {
  type AdminSession,
  useAuthSessionContext,
} from '../../lib/authSession';
import { usePreviewVariant } from '../../lib/previewVariants';
import { PROVIDER_LABELS } from '../../lib/providers';
import { cx } from '../ui/primitives';
import { useConnection } from './connection';
import { NavRail } from './NavRail';
import { NAV_ITEMS } from './navItems';
import { PhoneBar } from './PhoneBar';
import { PAGE_TITLE_ID } from './pageTitle';
import { RolePreviewBar } from './RolePreviewBar';
import { useRegisteredShellTitle } from './shellTitle';
import { NavBar, type ShellLayout, TitleBar, TitleRow } from './TopBar';
import { DESKTOP_QUERY, SHORT_QUERY, useMediaQuery } from './useMediaQuery';
import { useNeedsActionCount } from './useNeedsActionCount';
import { useShellMetrics } from './useShellMetrics';

const SIDEBAR_KEY = 'cclb.sidebar.collapsed';
const MAIN_ID = 'main-content';
/** Below this a list and its detail need the rail's room more than its words. */
const NARROW_DESKTOP_QUERY = '(max-width: 79.98rem)';

function useRailCollapsed() {
  const narrow = useMediaQuery(NARROW_DESKTOP_QUERY);
  const [choice, setChoice] = useState(() => localStorage.getItem(SIDEBAR_KEY));
  const collapsed = choice === null ? narrow : choice === '1';
  const toggle = useCallback(() => {
    const next = collapsed ? '0' : '1';
    localStorage.setItem(SIDEBAR_KEY, next);
    setChoice(next);
  }, [collapsed]);
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'b') {
        event.preventDefault();
        toggle();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [toggle]);
  return { collapsed, toggle };
}

/**
 * "(3) claude-max-platform · Upstreams · cc-lb": the count first, so a
 * background tab still says that something needs an administrator.
 */
function useDocumentTitle(title: string, object: string | null) {
  const attention = useNeedsActionCount().count ?? 0;
  useEffect(() => {
    const parts = [object, title, 'cc-lb'].filter(
      (part, index, all) => part && all.indexOf(part) === index,
    );
    document.title = `${attention > 0 ? `(${attention}) ` : ''}${parts.join(' · ')}`;
  }, [title, object, attention]);
}

/**
 * Moves focus to the title when another page opens, so assistive tech hears
 * where it is and Tab starts from the top. A dialog that the page opens on
 * arrival keeps its focus.
 */
function useFocusTitleOnPageChange() {
  const page = useRouterState({
    select: (state) => {
      const { pathname } = state.resolvedLocation ?? state.location;
      return providerPage(pathname) ?? navItemFor(pathname)?.path;
    },
  });
  const previous = useRef(page);
  useEffect(() => {
    if (previous.current === page) return;
    previous.current = page;
    if (document.activeElement?.closest('[role="dialog"],[role="alertdialog"]'))
      return;
    document.getElementById(PAGE_TITLE_ID)?.focus({ preventScroll: true });
  }, [page]);
}

/**
 * A role preview starts on the first page the role can open. It is chosen on
 * Console access, which most roles cannot. A reload during a preview stays put.
 */
function useOpenPageOfPreviewedRole(session: AdminSession | null) {
  const navigate = useNavigate();
  const accessOf = usePageAccess();
  const role = session?.view_as?.role_id;
  const previous = useRef(role);
  useEffect(() => {
    if (previous.current === role) return;
    previous.current = role;
    if (role === undefined) return;
    // Connect is open to everyone, so it is the last resort.
    const page =
      NAV_ITEMS.find(
        (item) => item.path !== '/connect' && accessOf(item) === 'open',
      ) ?? navItemFor('/connect');
    if (page) void navigate({ to: page.path, search: page.search });
  }, [role, accessOf, navigate]);
}

export function AppShell({
  children,
  onCommandPalette,
}: {
  children: ReactNode;
  onCommandPalette: () => void;
}) {
  const navigation = usePreviewVariant('nav');
  const pageWidth = usePreviewVariant('width');
  const selection = usePreviewVariant('selection');
  // On <html>, because menus and dialogs render outside the shell.
  useLayoutEffect(() => {
    document.documentElement.dataset.selection = selection;
  }, [selection]);
  const desktop = useMediaQuery(DESKTOP_QUERY);
  const short = useMediaQuery(SHORT_QUERY);
  const layout: ShellLayout = desktop ? navigation : 'phone';
  const { collapsed, toggle } = useRailCollapsed();
  const { current, provider } = useDesignNavigation();
  const registered = useRegisteredShellTitle();
  const { version } = useConnection();
  const session = useAuthSessionContext();
  const previewing = session?.view_as != null;
  useOpenPageOfPreviewedRole(session);
  const title = provider
    ? PROVIDER_LABELS[provider]
    : (registered.title ?? current?.label ?? 'cc-lb');
  useDocumentTitle(title, registered.object);
  useFocusTitleOnPageChange();

  const roleRef = useRef<HTMLDivElement>(null);
  const topRef = useRef<HTMLDivElement>(null);
  const titleRef = useRef<HTMLDivElement>(null);
  const tabsRef = useRef<HTMLElement>(null);
  useShellMetrics(
    { role: roleRef, top: topRef, title: titleRef, tabs: tabsRef },
    { short, layoutKey: `${layout}:${previewing}` },
  );
  return (
    <div
      data-shell={layout}
      data-page-width={pageWidth}
      className="min-h-dvh bg-ground text-text"
    >
      <a
        href={`#${MAIN_ID}`}
        onClick={(event) => {
          // Move focus without touching the router-owned URL.
          event.preventDefault();
          document.getElementById(MAIN_ID)?.focus();
        }}
        className="surface-overlay fixed left-3 top-2 z-[60] inline-flex h-9 -translate-y-16 items-center rounded-md px-3 text-body text-text focus:translate-y-0 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
      >
        Skip to content
      </a>
      <RolePreviewBar ref={roleRef} />
      <div className="flex">
        {layout === 'rail' ? (
          <NavRail
            collapsed={collapsed}
            onToggleCollapsed={toggle}
            version={version}
          />
        ) : null}
        <div className="flex min-h-[calc(100dvh-var(--shell-role,0px))] min-w-0 flex-1 flex-col">
          {layout === 'bar' ? (
            <>
              <NavBar ref={topRef} onCommandPalette={onCommandPalette} />
              <TitleRow ref={titleRef} title={title} />
            </>
          ) : (
            <TitleBar
              ref={topRef}
              title={title}
              layout={layout}
              onCommandPalette={onCommandPalette}
            />
          )}
          {layout === 'phone' ? <PhoneBar ref={tabsRef} /> : null}
          {/* The document scrolls; the sheet grows with its page and clears
              the phone bar. */}
          <main
            id={MAIN_ID}
            tabIndex={-1}
            className={cx(
              'flex min-w-0 flex-1 flex-col bg-bg outline-none',
              layout === 'phone'
                ? 'pb-[var(--shell-bottom)]'
                : 'mb-[var(--shell-inset)] mr-[var(--shell-inset)] rounded-b-[10px]',
              layout === 'bar' && 'ml-[var(--shell-inset)]',
            )}
          >
            {children}
          </main>
        </div>
      </div>
    </div>
  );
}
