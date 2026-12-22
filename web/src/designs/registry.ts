import { useRouterState } from '@tanstack/react-router';
import { NAV_GROUPS, NAV_ITEMS } from '../components/layout/navItems';
import { useOrdinaryPermission } from '../lib/authSession';
import { usePreviewInstallation } from '../lib/previewControls';
import {
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
} from '../lib/providers';
import defaultDesign from './default';
import type { Design, NavItem } from './types';

export { defaultDesign };

/** Shared administration pages always use the incumbent design. */
export function useDesign(): Design {
  return defaultDesign;
}

const PROVIDER_PREFIX = '/providers/';

/** Provider scopes are views of Overview, not places of their own. */
export function navItemFor(pathname: string): NavItem | undefined {
  if (pathname.startsWith(PROVIDER_PREFIX)) return NAV_ITEMS[0];
  const page = pathname.replace(/(?<=.)\/$/, '');
  return NAV_ITEMS.find(({ path }) => path === page);
}

export type PageAccess = 'open' | 'limited' | 'locked';

/** What the signed-in or previewed role gets to see of a page. */
export function usePageAccess(): (item: NavItem) => PageAccess {
  const can = useOrdinaryPermission();
  return ({ permissions, partlyOpen }) =>
    permissions.length === 0 || permissions.some(can)
      ? 'open'
      : partlyOpen
        ? 'limited'
        : 'locked';
}

/** One navigation model drives the rail, the bar, the phone bar and titles. */
export function useDesignNavigation() {
  const installation = usePreviewInstallation();
  const pathname = useRouterState({
    select: (state) => state.location.pathname,
  });
  const scope = PROVIDER_FAMILIES.find(
    (provider) => pathname === `${PROVIDER_PREFIX}${provider}`,
  );
  /** Provider scopes offered on Overview; one provider needs no scopes. */
  const scopes: readonly ProviderFamily[] =
    installation.mode === 'multi' ? installation.providers : [];
  return {
    groups: NAV_GROUPS,
    items: NAV_ITEMS,
    current: navItemFor(pathname),
    scopes,
    scopeLabel: scope ? PROVIDER_LABELS[scope] : undefined,
  };
}
