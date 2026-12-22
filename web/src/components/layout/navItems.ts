import {
  Blocks,
  FileClock,
  KeyRound,
  LayoutDashboard,
  Plug,
  ScrollText,
  Server,
  Settings,
  ShieldUser,
  Users,
} from 'lucide-react';
import type { NavGroup, NavItem } from '../../designs/types';

/**
 * Every top-level page, grouped the way the navigation shows them. The first
 * group is daily work: it has no heading, and it fills the phone bar.
 */
export const NAV_GROUPS: readonly NavGroup[] = [
  {
    id: 'daily',
    label: null,
    items: [
      {
        path: '/',
        label: 'Overview',
        Icon: LayoutDashboard,
        description: 'Limits, traffic, cost and what needs action',
        keywords: ['home', 'dashboard', 'usage', 'cost', 'limits', 'quota'],
      },
      {
        path: '/upstreams',
        label: 'Upstreams',
        Icon: Server,
        description: 'Provider accounts and API keys requests go through',
        keywords: ['accounts', 'providers', 'subscriptions', 'limits', 'quota'],
      },
      {
        path: '/principals',
        label: 'Principals',
        Icon: Users,
        description: 'People and services that send requests',
        keywords: ['users', 'clients', 'keys', 'caps', 'team'],
      },
      {
        path: '/logs',
        label: 'Logs',
        Icon: ScrollText,
        description: 'Every request, with its result, time and cost',
        keywords: ['requests', 'events', 'errors', 'traffic', 'live tail'],
        // Contextual links to Logs keep the shared range; this one opens the
        // page at its own default.
        search: { range: undefined },
      },
    ],
  },
  {
    id: 'clients',
    label: 'Clients',
    items: [
      {
        path: '/connect',
        label: 'Connect',
        Icon: Plug,
        description: 'Point a coding tool or SDK at cc-lb',
        keywords: ['setup', 'local client', 'claude code', 'codex', 'install'],
      },
      {
        path: '/federation',
        label: 'Federation',
        Icon: KeyRound,
        description: 'Company and workload sign-in, without proxy keys',
        keywords: ['sso', 'oidc', 'identity provider', 'issuer', 'rules'],
      },
    ],
  },
  {
    id: 'admin',
    label: 'Admin',
    items: [
      {
        path: '/plugins',
        label: 'Plugins',
        Icon: Blocks,
        description: 'Add-ons that choose an upstream or change a request',
        keywords: ['wasm', 'router', 'shape', 'filters'],
      },
      {
        path: '/audit',
        label: 'Audit',
        Icon: FileClock,
        description: 'Who changed what in this console',
        keywords: ['history', 'changes', 'activity'],
      },
      {
        path: '/access',
        label: 'Console access',
        Icon: ShieldUser,
        description: 'Who can open and change this console',
        keywords: ['roles', 'permissions', 'rbac', 'administrators', 'people'],
      },
      {
        path: '/settings',
        label: 'Settings',
        Icon: Settings,
        description: 'Server configuration and display preferences',
        keywords: ['config', 'configuration', 'preferences'],
      },
    ],
  },
];

export const NAV_ITEMS: readonly NavItem[] = NAV_GROUPS.flatMap(
  (group) => group.items,
);
