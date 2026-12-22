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
        permissions: ['usage:read', 'quotas:read', 'upstreams:read'],
        label: 'Overview',
        Icon: LayoutDashboard,
        description: 'Limits, traffic, cost and what needs action',
        keywords: ['home', 'dashboard', 'usage', 'cost', 'limits', 'quota'],
      },
      {
        path: '/upstreams',
        permissions: ['upstreams:read'],
        label: 'Upstreams',
        Icon: Server,
        description: 'Provider accounts and API keys requests go through',
        keywords: ['accounts', 'providers', 'subscriptions', 'limits', 'quota'],
      },
      {
        path: '/principals',
        permissions: ['principals:read'],
        label: 'Principals',
        Icon: Users,
        description: 'People and services that send requests',
        keywords: ['users', 'clients', 'keys', 'caps', 'team'],
      },
      {
        path: '/logs',
        permissions: ['request_events:list'],
        label: 'Logs',
        Icon: ScrollText,
        description: 'Every request, with its result, time and cost',
        keywords: ['requests', 'events', 'errors', 'traffic', 'live tail'],
        // Contextual links to Logs and Audit keep the shared range; these open
        // the page at its own default.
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
        permissions: [],
        label: 'Connect',
        Icon: Plug,
        description: 'Point a coding tool or SDK at cc-lb',
        keywords: ['setup', 'local client', 'claude code', 'codex', 'install'],
      },
      {
        path: '/federation',
        permissions: ['federation_issuers:read'],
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
        permissions: ['plugins:read'],
        label: 'Plugins',
        Icon: Blocks,
        description: 'Add-ons that choose an upstream or change a request',
        keywords: ['wasm', 'router', 'shape', 'filters'],
      },
      {
        path: '/audit',
        permissions: ['audit_logs:read'],
        label: 'Audit',
        Icon: FileClock,
        description: 'Who changed what in this console',
        keywords: ['history', 'changes', 'activity'],
        search: { range: undefined },
      },
      {
        path: '/access',
        permissions: ['admin_role_bindings:read', 'admin_roles:read'],
        label: 'Console access',
        Icon: ShieldUser,
        description: 'Who can open and change this console',
        keywords: ['roles', 'permissions', 'rbac', 'administrators', 'people'],
      },
      {
        path: '/settings',
        permissions: ['config:read'],
        partlyOpen: true,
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
