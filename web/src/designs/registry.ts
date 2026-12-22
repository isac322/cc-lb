import { useRouterState } from '@tanstack/react-router';
import { NAV_GROUPS, NAV_ITEMS } from '../components/layout/navItems';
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
  return NAV_ITEMS.find(
    ({ path }) =>
      pathname === path || (path !== '/' && pathname.startsWith(`${path}/`)),
  );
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
