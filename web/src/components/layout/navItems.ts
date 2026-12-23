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
 * What people call the identity providers that Federation's automated setup
 * offers. Its own list sits with the setup texts, too large for the shell.
 */
export const IDENTITY_PROVIDER_NAMES: readonly string[] = [
  'Cloudflare Access',
  'Google Workspace',
  'Okta',
  'Microsoft Entra ID',
  'Azure AD',
  'GitHub Actions (WIF)',
  'Kubernetes',
  'Custom OIDC',
  'Keycloak',
];

/**
 * Every top-level page, grouped the way the navigation shows them. Connect
 * comes first and alone: it is for anyone adding cc-lb to their own tool, while
 * the rest is for running it. Overview is still the page the console opens on.
 */
export const NAV_GROUPS: readonly NavGroup[] = [
  {
    id: 'connect',
    label: null,
    items: [
      {
        path: '/connect',
        permissions: [],
        label: 'Connect',
        Icon: Plug,
        description: 'Add cc-lb to your own coding tool or SDK',
        keywords: [
          'setup',
          'local client',
          'claude code',
          'codex',
          'gemini',
          'install',
          'this machine',
          'copy',
        ],
      },
    ],
  },
  {
    id: 'main',
    label: null,
    items: [
      {
        path: '/',
        permissions: ['usage:read', 'quotas:read', 'upstreams:read'],
        phoneTab: true,
        label: 'Overview',
        Icon: LayoutDashboard,
        description: 'Limits, cost and what needs action',
        keywords: ['home', 'dashboard', 'usage', 'cost', 'limits', 'quota'],
      },
      {
        path: '/upstreams',
        permissions: ['upstreams:read'],
        phoneTab: true,
        label: 'Upstreams',
        Icon: Server,
        description: 'Provider accounts and API keys requests go through',
        keywords: ['accounts', 'providers', 'subscriptions', 'limits', 'quota'],
      },
      {
        path: '/principals',
        permissions: ['principals:read'],
        phoneTab: true,
        label: 'Principals',
        Icon: Users,
        description: 'People and services that send requests',
        keywords: ['users', 'clients', 'keys', 'caps', 'team'],
      },
      {
        path: '/federation',
        permissions: ['federation_issuers:read'],
        label: 'Federation',
        Icon: KeyRound,
        description: 'Company and workload sign-in, without proxy keys',
        keywords: [
          'sso oidc identity provider idp issuer rules',
          ...IDENTITY_PROVIDER_NAMES,
          'automated setup signing keys jwks',
        ],
      },
      {
        path: '/logs',
        permissions: ['request_events:list'],
        phoneTab: true,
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
