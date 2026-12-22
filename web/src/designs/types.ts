import type { LucideIcon } from 'lucide-react';
import type { FC, ReactNode } from 'react';

export type { Installation, ProviderFamily } from '../lib/providers';

export interface NavItem {
  path:
    | '/'
    | '/upstreams'
    | '/principals'
    | '/logs'
    | '/plugins'
    | '/federation'
    | '/access'
    | '/settings'
    | '/audit'
    | '/connect';
  label: string;
  Icon: LucideIcon;
  /** One plain sentence fragment shown beside the page in search. */
  description: string;
  /** Other words people look for this page by. */
  keywords: readonly string[];
  /** Reading any one of these fills the page; none means everyone can use it. */
  permissions: readonly string[];
  /** Some of the page works for every role, even without `permissions`. */
  partlyOpen?: boolean;
  /** `range: undefined` drops the retained time range on this link. */
  search?: { range: undefined };
}

export interface NavGroup {
  id: 'daily' | 'clients' | 'admin';
  /** Null for the daily pages, which stand without a heading. */
  label: string | null;
  items: readonly NavItem[];
}

/** Shared design hooks used by administration pages. */
export interface Design {
  id: 'default';
  label: string;
  OverviewPage: FC;
  PrincipalsActivity?: FC<{ principalId: string; logsAction?: ReactNode }>;
}
