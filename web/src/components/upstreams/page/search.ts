import { getRouteApi } from '@tanstack/react-router';
import { useCallback, useEffect } from 'react';
import * as z from 'zod';
import { PROVIDER_FAMILIES } from '../../../lib/providers';
import {
  TIME_PRESETS,
  type TimePreset,
  useSharedTimeRange,
} from '../../../lib/timePresets';

/** Older links carried one filter for status and credential type together. */
const LEGACY_FILTERS = [
  'all',
  'attention',
  'disabled',
  'oauth',
  'api_key',
  'credential',
  'wif',
] as const;
const STATUS_FILTERS = ['all', 'attention', 'near_limit', 'disabled'] as const;
const AUTH_FILTERS = ['all', 'oauth', 'api_key', 'credential', 'wif'] as const;
const PROVIDER_FILTERS = ['all', ...PROVIDER_FAMILIES] as const;
const SORTS = ['attention', 'usage', 'name'] as const;
/** `requests` is a place in the Usage tab; `setup` is the Connection tab. */
const VIEWS = ['usage', 'requests', 'setup'] as const;
const METRICS = ['tokens', 'cost'] as const;

export type StatusFilter = (typeof STATUS_FILTERS)[number];
export type AuthFilter = (typeof AUTH_FILTERS)[number];
export type ProviderFilter = (typeof PROVIDER_FILTERS)[number];
export type UpstreamSort = (typeof SORTS)[number];

export const UPSTREAM_SEARCH_DEFAULTS = {
  q: '',
  filter: 'all',
  status: 'all',
  auth: 'all',
  providerFilter: 'all',
  sort: 'attention',
  view: 'usage',
  metric: 'tokens',
  compare: false,
} as const;

export const upstreamSearchSchema = z.object({
  selectedId: z.string().optional(),
  action: z.enum(['new', 'reconnect']).optional().catch(undefined),
  wifIdentity: z.string().optional(),
  wifProvider: z.enum(PROVIDER_FAMILIES).optional().catch(undefined),
  q: z.string().default('').catch(''),
  filter: z.enum(LEGACY_FILTERS).default('all').catch('all'),
  status: z.enum(STATUS_FILTERS).default('all').catch('all'),
  auth: z.enum(AUTH_FILTERS).default('all').catch('all'),
  providerFilter: z.enum(PROVIDER_FILTERS).default('all').catch('all'),
  sort: z.enum(SORTS).default('attention').catch('attention'),
  /** Which part of the open upstream shows. */
  view: z.enum(VIEWS).default('usage').catch('usage'),
  /** What the usage chart of an API upstream counts. */
  metric: z.enum(METRICS).default('tokens').catch('tokens'),
  /** The request open in the feed of the Usage tab. */
  request: z.string().optional().catch(undefined),
  /** The list as a full-width comparison of every limit. */
  compare: z.boolean().default(false).catch(false),
  /** Its column sort, which overrides `sort`: `7d` upwards, `-7d` downwards. */
  column: z.string().optional().catch(undefined),
  range: z.enum(TIME_PRESETS).optional().catch(undefined),
});

export type UpstreamSearch = z.infer<typeof upstreamSearchSchema>;

export const upstreamsRoute = getRouteApi('/upstreams');

export interface UpstreamFacets {
  status: StatusFilter;
  auth: AuthFilter;
  provider: ProviderFilter;
}

/** The chosen filters, with an older `filter` link read into them. */
export function facetsOf(search: Partial<UpstreamSearch>): UpstreamFacets {
  const legacy = search.filter ?? 'all';
  const status = search.status ?? 'all';
  const auth = search.auth ?? 'all';
  return {
    status:
      status === 'all' && (legacy === 'attention' || legacy === 'disabled')
        ? legacy
        : status,
    auth:
      auth === 'all' &&
      legacy !== 'all' &&
      legacy !== 'attention' &&
      legacy !== 'disabled'
        ? legacy
        : auth,
    provider: search.providerFilter ?? 'all',
  };
}

/** The shared chart range; a link with `?range=` sets it. */
export function useUpstreamsRange(): {
  range: TimePreset;
  setRange: (range: TimePreset) => void;
} {
  const { range: shared, setRange: persist } = useSharedTimeRange();
  const { range: linked } = upstreamsRoute.useSearch();
  const navigate = upstreamsRoute.useNavigate();
  useEffect(() => {
    if (linked) persist(linked);
  }, [linked, persist]);
  const setRange = useCallback(
    (range: TimePreset) => {
      persist(range);
      void navigate({
        replace: true,
        resetScroll: false,
        search: (previous) => ({ ...previous, range }),
      });
    },
    [navigate, persist],
  );
  return { range: linked ?? shared, setRange };
}
