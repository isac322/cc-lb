import { Popover as BasePopover } from '@base-ui/react/popover';
import { Radio as BaseRadio } from '@base-ui/react/radio';
import { RadioGroup as BaseRadioGroup } from '@base-ui/react/radio-group';
import { Tabs as BaseTabs } from '@base-ui/react/tabs';
import { useMutation, useQueryClient } from '@tanstack/react-query';
import {
  createFileRoute,
  Link,
  stripSearchParams,
  useLocation,
  useNavigate,
} from '@tanstack/react-router';
import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  ArrowUpRight,
  Ban,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  KeyRound,
  Plus,
  Search,
  SlidersHorizontal,
  Trash2,
  Unlink,
  X,
  XCircle,
} from 'lucide-react';
import React, { useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import * as z from 'zod';
import { PrincipalsListEmpty } from '../components/onboarding/ListEmptyStates';
import { DefaultPluginChainsSummary } from '../components/plugins/DefaultPluginChainsEditor';
import { CacheKeepaliveCard } from '../components/principals/cache-keepalive/CacheKeepaliveCard';
import {
  formatLimitCap,
  formatWindowSecs,
  LIMIT_KIND_LABEL,
  LimitsEditor,
  PENDING_INPUT_CLASS,
} from '../components/principals/LimitsEditor';
import {
  countOpenaiOauthCompatOverrides,
  OpenaiOauthCompatDrawer,
} from '../components/principals/openai-oauth-compat/OpenaiOauthCompatCard';
import {
  DetailHeader,
  DetailHeaderSkeleton,
  DetailPane,
  DetailSection,
  DetailSectionGrid,
} from '../components/ui/DetailPane';
import {
  EntityList,
  type EntityListView,
  type EntityListViewConfig,
  useEntityListView,
} from '../components/ui/EntityList';
import { HelpIcon } from '../components/ui/HelpIcon';
import { SplitFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Badge,
  Button,
  buttonClassName,
  ConfirmDialog,
  cx,
  Drawer,
  EmptyState,
  Field,
  Hint,
  IconButton,
  INPUT_CLASS,
  INPUT_SM_CLASS,
  Modal,
  Notice,
  SECTION_LINK_CLASS,
  Skeleton,
  SkeletonRow,
  Spinner,
  StatusBadge,
  ToggleSwitch,
} from '../components/ui/primitives';
import { RelativeTime } from '../components/ui/RelativeTime';
import { Select } from '../components/ui/Select';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../components/ui/Table';
import { useDesign } from '../designs/registry';
import { isPermissionDenied, patchJson } from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import { summarizeRuleClaims } from '../lib/federationRuleSummary';
import { formatCount } from '../lib/format';
import { useProviderScope } from '../lib/previewControls';
import { capabilitiesOf, providerOf } from '../lib/providers';
import {
  type ChainSlot,
  type FederationExternalIdentity,
  type FederationIssuer,
  type PluginEntry,
  type Principal,
  type PrincipalDefaultLimit,
  qk,
  useCreatePrincipal,
  useDeleteChainEntry,
  useDeletePrincipal,
  useFederationIdentities,
  useFederationIssuers,
  useFederationRules,
  useInsertChainEntry,
  useIssueKey,
  usePluginChain,
  usePluginRegistry,
  usePrincipalKeys,
  usePrincipals,
  usePrincipalWritePending,
  useReorderChain,
  useRevokeKey,
  useRouterTerminalStrategy,
  useSetAllowedModels,
  useStatus,
  useTogglePrincipal,
  useUnlinkFederationIdentity,
  useUpdatePrincipalDefaultLimits,
  useUpdateRouterTerminalStrategy,
  useUpstreams,
  useUsage,
} from '../lib/queries';
import {
  PRINCIPAL_LIMITS_ANCHOR,
  PRINCIPAL_ROUTER_ANCHOR,
} from '../lib/requestErrorCodes';
import { useSharedTimeRange } from '../lib/timePresets';
import { undoToast } from '../lib/undoToast';
import { useCopyButton } from '../lib/useCopyButton';

const PRINCIPAL_FILTERS = [
  'all',
  'enabled',
  'disabled',
  'human',
  'machine',
  'admin',
] as const;
const PRINCIPAL_STATUS_FILTERS = ['all', 'enabled', 'disabled'] as const;
const PRINCIPAL_KIND_FILTERS = ['all', 'human', 'machine', 'admin'] as const;
const PRINCIPAL_POLICY_FILTERS = [
  'all',
  'restricted',
  'keepalive',
  'compat',
] as const;
type PrincipalFilter = (typeof PRINCIPAL_FILTERS)[number];
type PrincipalStatusFilter = (typeof PRINCIPAL_STATUS_FILTERS)[number];
type PrincipalKindFilter = (typeof PRINCIPAL_KIND_FILTERS)[number];
type PrincipalPolicyFilter = (typeof PRINCIPAL_POLICY_FILTERS)[number];
// Principal carries no update timestamp, so there is no "Recently updated".
const PRINCIPAL_SORTS = ['name', 'active'] as const;
type PrincipalSort = (typeof PRINCIPAL_SORTS)[number];

const principalSearchSchema = z.object({
  selectedId: z.string().optional(),
  action: z.literal('new').optional(),
  q: z.string().default('').catch(''),
  filter: z.enum(PRINCIPAL_FILTERS).default('all').catch('all'),
  status: z.enum(PRINCIPAL_STATUS_FILTERS).default('all').catch('all'),
  kind: z.enum(PRINCIPAL_KIND_FILTERS).default('all').catch('all'),
  policy: z.enum(PRINCIPAL_POLICY_FILTERS).default('all').catch('all'),
  sort: z.enum(PRINCIPAL_SORTS).default('name').catch('name'),
});

const PRINCIPAL_FILTER_OPTIONS: readonly {
  value: PrincipalFilter;
  label: string;
}[] = [
  { value: 'all', label: 'All principals' },
  { value: 'enabled', label: 'Enabled' },
  { value: 'disabled', label: 'Disabled' },
  { value: 'human', label: 'Human' },
  { value: 'machine', label: 'Machine' },
  { value: 'admin', label: 'Admin' },
];
const PRINCIPAL_SORT_OPTIONS: readonly {
  value: PrincipalSort;
  label: string;
}[] = [
  { value: 'name', label: 'Name' },
  { value: 'active', label: 'Most active' },
];
const EMPTY_PRINCIPALS: readonly Principal[] = [];

function compareNames(a: { name: string }, b: { name: string }): number {
  return a.name.localeCompare(b.name, undefined, {
    numeric: true,
    sensitivity: 'base',
  });
}

function principalId(p: Principal): string {
  return p.id;
}

const PRINCIPAL_VIEW_DEFAULTS = {
  q: '',
  filter: 'all',
  status: 'all',
  kind: 'all',
  policy: 'all',
  sort: 'name',
} as const;

const PRINCIPAL_KIND_LABEL: Record<Principal['kind'], string> = {
  machine: 'Machine',
  human: 'Human',
  admin: 'Admin',
};

function pluginSupportsSlot(plugin: PluginEntry, slot: ChainSlot): boolean {
  const slots = plugin.supported_slots;
  if (!slots || slots.length === 0) {
    return false;
  }
  return slots.includes(slot);
}

function slotLabel(slot: ChainSlot): string {
  switch (slot) {
    case 'router':
      return 'Router';
    case 'shape':
      return 'Shape';
  }
}

export const Route = createFileRoute('/principals')({
  validateSearch: principalSearchSchema,
  // Defaults stay out of the address bar.
  search: { middlewares: [stripSearchParams(PRINCIPAL_VIEW_DEFAULTS)] },
  component: PrincipalsPage,
});

function PrincipalDetailLoadingShell() {
  return (
    <DetailPane
      aria-busy="true"
      aria-label="Loading principal details"
      data-testid="principal-detail-loading-shell"
      role="status"
      header={<DetailHeaderSkeleton />}
    >
      <DetailSectionGrid>
        <DetailSection
          span="full"
          title={<Skeleton as="span" className="block h-5 w-20" />}
          action={<Skeleton className="h-7 w-40" />}
        >
          <div className="grid grid-cols-2 gap-y-5 border-y border-row py-4 @2xl:grid-cols-4">
            {Array.from({ length: 4 }).map((_, index) => (
              <div key={index} className="flex flex-col gap-2 pr-5">
                <Skeleton className="h-3 w-20" />
                <Skeleton className="h-8 w-24" />
                <Skeleton className="h-3 w-28" />
              </div>
            ))}
          </div>
        </DetailSection>

        <DetailSection
          span="full"
          title={<Skeleton as="span" className="block h-5 w-24" />}
          action={<Skeleton className="h-7 w-24" />}
        >
          <div className="space-y-3">
            <Skeleton className="h-9" />
            <Skeleton className="h-9" />
          </div>
        </DetailSection>

        <DetailSection
          span="full"
          title={<Skeleton as="span" className="block h-5 w-20" />}
        >
          <Skeleton className="h-11 w-full" />
        </DetailSection>

        <DetailSection
          span="full"
          title={<Skeleton as="span" className="block h-5 w-32" />}
        >
          <div className="space-y-3">
            <Skeleton className="h-10" />
            <Skeleton className="h-10" />
          </div>
        </DetailSection>
      </DetailSectionGrid>
    </DetailPane>
  );
}

function PrincipalSidebarToolbar({
  q,
  status,
  kind,
  policy,
  sort,
  disabledCount,
  onChange,
  onClearFacets,
}: {
  q: string;
  status: PrincipalStatusFilter;
  kind: PrincipalKindFilter;
  policy: PrincipalPolicyFilter;
  sort: PrincipalSort;
  disabledCount: number;
  onChange: (patch: {
    q?: string;
    filter?: PrincipalFilter;
    status?: PrincipalStatusFilter;
    kind?: PrincipalKindFilter;
    policy?: PrincipalPolicyFilter;
    sort?: PrincipalSort;
  }) => void;
  onClearFacets: () => void;
}) {
  const [filterOpen, setFilterOpen] = useState(false);
  const [sortOpen, setSortOpen] = useState(false);

  const activeLabels = [
    status === 'disabled'
      ? 'Disabled'
      : status === 'enabled'
        ? 'Enabled'
        : null,
    kind !== 'all' ? PRINCIPAL_KIND_LABEL[kind] : null,
    policy === 'restricted'
      ? 'Restricted'
      : policy === 'keepalive'
        ? 'Keepalive'
        : policy === 'compat'
          ? 'Compat'
          : null,
  ].filter((x): x is string => x !== null);

  const sortLabel = sort === 'active' ? 'Most active' : 'Name';

  return (
    <div
      className="flex flex-col gap-2"
      data-testid="principal-sidebar-toolbar"
    >
      <label className="relative block">
        <span className="sr-only">Search principals</span>
        <Search
          aria-hidden="true"
          strokeWidth={1.75}
          className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-text-faint"
        />
        <input
          type="search"
          value={q}
          placeholder="Search principals"
          onChange={(e) => onChange({ q: e.target.value })}
          onKeyDown={(e) => {
            if (e.key === 'Escape' && q !== '') {
              e.preventDefault();
              onChange({ q: '' });
            }
          }}
          className={cx(INPUT_SM_CLASS, 'w-full pl-8 max-md:h-10')}
          data-testid="entity-list-search"
        />
      </label>

      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <BasePopover.Root open={filterOpen} onOpenChange={setFilterOpen}>
            <BasePopover.Trigger
              type="button"
              data-testid="principal-filter-trigger"
              className={cx(
                buttonClassName(
                  activeLabels.length > 0 ? 'secondary' : 'ghost',
                  'sm',
                ),
                'h-7 px-2 max-md:h-10',
              )}
            >
              <SlidersHorizontal className="size-3.5" aria-hidden="true" />
              <span>Filter</span>
            </BasePopover.Trigger>
            <BasePopover.Portal>
              <BasePopover.Positioner
                align="start"
                sideOffset={6}
                className="z-50"
              >
                <BasePopover.Popup
                  data-testid="principal-filter-popover"
                  className="glass-strong w-64 rounded-md p-2.5 shadow-overlay outline-none"
                >
                  <div className="space-y-2.5">
                    <div>
                      <div className="px-2 pb-1 text-overline text-text-faint">
                        Status
                      </div>
                      {(
                        [
                          { id: 'all', label: 'All statuses' },
                          { id: 'enabled', label: 'Enabled only' },
                          {
                            id: 'disabled',
                            label:
                              disabledCount > 0
                                ? `Disabled only (${disabledCount})`
                                : 'Disabled only',
                          },
                        ] as const
                      ).map((opt) => (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() =>
                            onChange({ filter: 'all', status: opt.id })
                          }
                          className={cx(
                            'flex w-full items-center justify-between rounded-sm px-2 py-1.5 text-left text-body-sm transition-colors',
                            status === opt.id
                              ? 'bg-selected font-medium text-text'
                              : 'text-text-muted hover:bg-hover-bg hover:text-text',
                          )}
                        >
                          <span>{opt.label}</span>
                          {status === opt.id ? (
                            <Check className="size-3.5" aria-hidden="true" />
                          ) : null}
                        </button>
                      ))}
                    </div>

                    <div className="border-t border-row pt-2">
                      <div className="px-2 pb-1 text-overline text-text-faint">
                        Kind
                      </div>
                      {(
                        [
                          { id: 'all', label: 'Any kind' },
                          { id: 'human', label: 'Human' },
                          { id: 'machine', label: 'Machine' },
                          { id: 'admin', label: 'Admin' },
                        ] as const
                      ).map((opt) => (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() =>
                            onChange({ filter: 'all', kind: opt.id })
                          }
                          className={cx(
                            'flex w-full items-center justify-between rounded-sm px-2 py-1.5 text-left text-body-sm transition-colors',
                            kind === opt.id
                              ? 'bg-selected font-medium text-text'
                              : 'text-text-muted hover:bg-hover-bg hover:text-text',
                          )}
                        >
                          <span>{opt.label}</span>
                          {kind === opt.id ? (
                            <Check className="size-3.5" aria-hidden="true" />
                          ) : null}
                        </button>
                      ))}
                    </div>

                    <div className="border-t border-row pt-2">
                      <div className="px-2 pb-1 text-overline text-text-faint">
                        Policy
                      </div>
                      {(
                        [
                          { id: 'all', label: 'Any policy' },
                          { id: 'restricted', label: 'Restricted access' },
                          { id: 'keepalive', label: 'Keepalive active' },
                          { id: 'compat', label: 'OpenAI compat overrides' },
                        ] as const
                      ).map((opt) => (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() =>
                            onChange({ filter: 'all', policy: opt.id })
                          }
                          className={cx(
                            'flex w-full items-center justify-between rounded-sm px-2 py-1.5 text-left text-body-sm transition-colors',
                            policy === opt.id
                              ? 'bg-selected font-medium text-text'
                              : 'text-text-muted hover:bg-hover-bg hover:text-text',
                          )}
                        >
                          <span>{opt.label}</span>
                          {policy === opt.id ? (
                            <Check className="size-3.5" aria-hidden="true" />
                          ) : null}
                        </button>
                      ))}
                    </div>
                  </div>
                </BasePopover.Popup>
              </BasePopover.Positioner>
            </BasePopover.Portal>
          </BasePopover.Root>

          {activeLabels.length > 0 ? (
            <span
              data-testid="principal-active-filter-pill"
              className="inline-flex h-6 max-w-[9.5rem] items-center gap-1 rounded-sm border border-accent/40 bg-selected pl-2 pr-1 text-caption text-text"
              title={activeLabels.join(' · ')}
            >
              <span className="truncate">{activeLabels.join(' · ')}</span>
              <button
                type="button"
                aria-label="Clear active filters"
                onClick={onClearFacets}
                className="inline-flex size-4 shrink-0 items-center justify-center rounded-xs text-text-faint hover:text-text"
              >
                <X className="size-3" aria-hidden="true" />
              </button>
            </span>
          ) : null}
        </div>

        <BasePopover.Root open={sortOpen} onOpenChange={setSortOpen}>
          <BasePopover.Trigger
            type="button"
            data-testid="principal-sort-trigger"
            className={cx(
              buttonClassName('ghost', 'sm'),
              'h-7 shrink-0 px-2 max-md:h-10',
            )}
          >
            <ArrowUpDown className="size-3.5" aria-hidden="true" />
            <span className="text-text-muted">
              Sort: <span className="font-medium text-text">{sortLabel}</span>
            </span>
          </BasePopover.Trigger>
          <BasePopover.Portal>
            <BasePopover.Positioner align="end" sideOffset={6} className="z-50">
              <BasePopover.Popup
                data-testid="principal-sort-popover"
                className="glass-strong w-44 rounded-md p-1.5 shadow-overlay outline-none"
              >
                {(
                  [
                    { id: 'name', label: 'Name (A–Z)' },
                    { id: 'active', label: 'Most active' },
                  ] as const
                ).map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    onClick={() => {
                      onChange({ sort: opt.id });
                      setSortOpen(false);
                    }}
                    className={cx(
                      'flex w-full items-center justify-between rounded-sm px-2 py-1.5 text-left text-body-sm transition-colors',
                      sort === opt.id
                        ? 'bg-selected font-medium text-text'
                        : 'text-text-muted hover:bg-hover-bg hover:text-text',
                    )}
                  >
                    <span>{opt.label}</span>
                    {sort === opt.id ? (
                      <Check className="size-3.5" aria-hidden="true" />
                    ) : null}
                  </button>
                ))}
              </BasePopover.Popup>
            </BasePopover.Positioner>
          </BasePopover.Portal>
        </BasePopover.Root>
      </div>
    </div>
  );
}

function PrincipalsPage() {
  const can = useOrdinaryPermission();
  const mayCreate = can('principals:create');
  const search = Route.useSearch();
  const { selectedId, action } = search;
  const legacyFilter = search.filter ?? 'all';
  const searchStatus = search.status ?? 'all';
  const searchKind = search.kind ?? 'all';
  const effectiveStatus: PrincipalStatusFilter =
    searchStatus !== 'all'
      ? searchStatus
      : legacyFilter === 'disabled'
        ? 'disabled'
        : legacyFilter === 'enabled'
          ? 'enabled'
          : 'all';
  const effectiveKind: PrincipalKindFilter =
    searchKind !== 'all'
      ? searchKind
      : legacyFilter === 'human' ||
          legacyFilter === 'machine' ||
          legacyFilter === 'admin'
        ? legacyFilter
        : 'all';
  const effectivePolicy: PrincipalPolicyFilter = search.policy ?? 'all';

  const view: EntityListView<PrincipalFilter, PrincipalSort> = {
    q: search.q ?? '',
    filter: legacyFilter,
    sort: search.sort ?? 'name',
  };
  const navigate = useNavigate({ from: Route.fullPath });
  const principals = usePrincipals();
  // The shared, persisted range (Overview/Upstream preset; default 7d) sizes
  // the per-principal request count; the step mirrors Overview's bucketing.
  const { range: usageRange } = useSharedTimeRange();
  const usage = useUsage(
    usageRange,
    usageRange === '7d' || usageRange === '24h' ? 'hour' : 'minute',
    'principal',
    undefined,
    'totals',
  );
  const [createOpen, setCreateOpen] = useState(false);

  const all = principals.data?.principals ?? EMPTY_PRINCIPALS;
  const requestsInRange = useMemo(() => {
    const byId = new Map<string, number>();
    for (const series of usage.data?.series ?? []) {
      if (!series.key) continue;
      let requests = 0;
      for (const bucket of series.buckets)
        requests += bucket.request_count ?? 0;
      byId.set(series.key, requests);
    }
    return byId;
  }, [usage.data]);
  const usagePending = usage.data === undefined && usage.isPending;

  const facetMatches = useMemo(
    () => (p: Principal) => {
      if (effectiveStatus === 'disabled' && p.enabled) return false;
      if (effectiveStatus === 'enabled' && !p.enabled) return false;
      if (effectiveKind !== 'all' && p.kind !== effectiveKind) return false;
      if (
        effectivePolicy === 'restricted' &&
        p.allowed_models.length === 0 &&
        p.allowed_upstreams.length === 0 &&
        p.default_limits.length === 0
      ) {
        return false;
      }
      if (effectivePolicy === 'keepalive' && !p.cache_keepalive?.enabled) {
        return false;
      }
      if (
        effectivePolicy === 'compat' &&
        countOpenaiOauthCompatOverrides(p.openai_oauth_compat) === 0
      ) {
        return false;
      }
      return true;
    },
    [effectiveStatus, effectiveKind, effectivePolicy],
  );

  const viewConfig = useMemo<
    EntityListViewConfig<Principal, PrincipalFilter, PrincipalSort>
  >(
    () => ({
      searchText: (p) => [p.name, p.id, PRINCIPAL_KIND_LABEL[p.kind]],
      defaultFilter: 'all',
      alwaysShowToolbar: true,
      filters: {
        all: facetMatches,
        enabled: facetMatches,
        disabled: facetMatches,
        human: facetMatches,
        machine: facetMatches,
        admin: facetMatches,
      },
      sorts: {
        name: compareNames,
        active: (a, b) =>
          (requestsInRange.get(b.id) ?? 0) - (requestsInRange.get(a.id) ?? 0) ||
          compareNames(a, b),
      },
    }),
    [facetMatches, requestsInRange],
  );
  const rawListView = useEntityListView(all, view, viewConfig);
  const hasFacetFilter =
    effectiveStatus !== 'all' ||
    effectiveKind !== 'all' ||
    effectivePolicy !== 'all' ||
    legacyFilter !== 'all';
  const listView = useMemo(
    () => ({
      ...rawListView,
      narrowed: rawListView.narrowed || hasFacetFilter,
    }),
    [rawListView, hasFacetFilter],
  );

  const selected = all.find((p) => p.id === selectedId) ?? null;
  const currentSearch = {
    q: view.q,
    filter: view.filter,
    status: effectiveStatus,
    kind: effectiveKind,
    policy: effectivePolicy,
    sort: view.sort,
  };
  // `resetScroll: false`: the router's scroll restoration would otherwise
  // snap the list pane back to its top on every selection, so arrowing to
  // a row below the fold would leave it out of view.
  const select = (id: string | undefined) =>
    navigate({
      search: { selectedId: id, ...currentSearch },
      resetScroll: false,
    });
  const changeView = (patch: Partial<typeof currentSearch>) =>
    navigate({
      replace: true,
      resetScroll: false,
      search: { selectedId, ...currentSearch, ...patch },
    });

  useEffect(() => {
    if (action !== 'new') return;
    if (mayCreate) setCreateOpen(true);
    navigate({
      search: (prev) => ({ ...prev, action: undefined }),
      replace: true,
    });
  }, [action, mayCreate, navigate]);

  // From md the detail pane is never blank: pick the first row of the
  // current sort and filter.
  const firstVisibleId = listView.visible[0]?.id;
  useEffect(() => {
    if (principals.isLoading || selected || !firstVisibleId) return;
    if (window.matchMedia('(min-width: 768px)').matches) {
      navigate({
        search: (prev) => ({ ...prev, selectedId: firstVisibleId }),
        replace: true,
        resetScroll: false,
      });
    }
  }, [principals.isLoading, selected, firstVisibleId, navigate]);

  const disabledCount = all.filter((p) => !p.enabled).length;
  const denied = isPermissionDenied(principals.error);

  return (
    <SplitFrame>
      <EntityList
        className={cx(
          'w-full shrink-0 border-r border-subtle md:w-[320px] xl:w-[320px]',
          selected ? 'hidden md:flex' : 'flex',
        )}
        title="Principals"
        noun="principals"
        countLine={
          principals.isLoading
            ? null
            : [
                `${formatCount(all.length)} ${all.length === 1 ? 'principal' : 'principals'}`,
                disabledCount > 0
                  ? `${formatCount(disabledCount)} disabled`
                  : null,
              ]
                .filter(Boolean)
                .join(' · ')
        }
        countSkeletonTestId="principal-count-skeleton"
        action={
          mayCreate && !denied ? (
            <Button
              id="btn-new-principal"
              size="sm"
              variant="primary"
              iconLeft={<Plus />}
              onClick={() => setCreateOpen(true)}
            >
              New
            </Button>
          ) : undefined
        }
        loading={principals.isLoading}
        totalCount={all.length}
        result={listView}
        toolbar={{
          view,
          filterOptions: PRINCIPAL_FILTER_OPTIONS,
          sortOptions: PRINCIPAL_SORT_OPTIONS,
          onViewChange: changeView,
          onClear: () =>
            changeView({
              q: '',
              filter: 'all',
              status: 'all',
              kind: 'all',
              policy: 'all',
            }),
        }}
        toolbarSlot={
          <PrincipalSidebarToolbar
            q={view.q}
            status={effectiveStatus}
            kind={effectiveKind}
            policy={effectivePolicy}
            sort={view.sort}
            disabledCount={disabledCount}
            onChange={changeView}
            onClearFacets={() =>
              changeView({
                filter: 'all',
                status: 'all',
                kind: 'all',
                policy: 'all',
              })
            }
          />
        }
        getId={principalId}
        renderRow={(p) => {
          const requests = requestsInRange.get(p.id) ?? 0;
          const isRestricted =
            p.allowed_models.length > 0 ||
            p.allowed_upstreams.length > 0 ||
            p.default_limits.length > 0;
          const hasCompat =
            countOpenaiOauthCompatOverrides(p.openai_oauth_compat) > 0;
          const facts = [
            PRINCIPAL_KIND_LABEL[p.kind],
            p.cache_keepalive?.enabled ? 'Keepalive' : null,
            isRestricted ? 'Restricted' : null,
            hasCompat ? 'Compat' : null,
          ]
            .filter(Boolean)
            .join(' · ');
          return {
            name: p.name,
            muted: !p.enabled,
            leading: !p.enabled ? (
              <span
                aria-hidden="true"
                className="size-1.5 shrink-0 rounded-full bg-danger"
              />
            ) : undefined,
            title: `${p.name}\n${p.enabled ? '' : 'Disabled · '}${facts}`,
            trailing: usagePending ? (
              <Skeleton as="span" className="inline-block h-3 w-6" />
            ) : requests > 0 ? (
              <span className="text-text-muted">
                {formatCount(requests)}
                <span className="sr-only"> requests in {usageRange}</span>
              </span>
            ) : (
              <EmptyValue label={`No requests in ${usageRange}`} />
            ),
            caption: (
              <span className="truncate">
                {p.enabled ? null : (
                  <span className="text-danger-text">Disabled · </span>
                )}
                {facts}
              </span>
            ),
          };
        }}
        selectedId={selectedId}
        onSelect={select}
        empty={
          <PrincipalsListEmpty
            onCreate={mayCreate ? () => setCreateOpen(true) : undefined}
          />
        }
        unavailable={denied ? <PermissionState /> : undefined}
        skeletonTestId="principal-list-skeleton"
      />

      {/* Phones show the list or the selected principal, never both; from md
          the detail sits beside the list and DetailPane owns its scroll. */}
      <div
        className={cx(
          'min-h-0 min-w-0 flex-1 flex-col bg-bg',
          denied ? 'hidden' : selected ? 'flex' : 'hidden md:flex',
        )}
        data-testid="principal-detail-pane"
      >
        {denied ? null : selected ? (
          <PrincipalDetail
            key={selected.id}
            principal={selected}
            onBack={() => select(undefined)}
          />
        ) : principals.isLoading ? (
          <PrincipalDetailLoadingShell />
        ) : (
          <div className="flex flex-1 items-center justify-center px-4 md:px-8">
            {principals.data?.principals.length ? (
              <EmptyState
                headingLevel={2}
                title="Select a principal"
                description="Pick a principal to see allowed models, default limits, plugin chain, and API keys."
              />
            ) : (
              <EmptyState
                headingLevel={2}
                title="Principal details appear here"
                description="Allowed models, limits, plugin chain, and proxy keys show here once you create a principal."
              />
            )}
          </div>
        )}
      </div>

      <CreatePrincipalModal
        open={createOpen && mayCreate && !denied}
        onOpenChange={setCreateOpen}
        onCreated={select}
      />
    </SplitFrame>
  );
}

function PrincipalDetail({
  principal,
  onBack,
}: {
  principal: Principal;
  onBack: () => void;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('principals:update');
  const canDelete = can('principals:delete');
  const { PrincipalsActivity } = useDesign();
  const { providers: scopedProviders } = useProviderScope();
  const inventory = useUpstreams();
  const supportsSubscriptionPreference =
    inventory.data?.upstreams.some((upstream) => {
      const inScope =
        scopedProviders === undefined ||
        scopedProviders.includes(providerOf(upstream.kind));
      const allowed =
        principal.allowed_upstreams.length === 0 ||
        principal.allowed_upstreams.includes(upstream.id);
      return inScope && allowed && capabilitiesOf(upstream.kind).routingQuota;
    }) ?? false;
  const supportsKeepalive =
    inventory.data?.upstreams.some((upstream) => {
      const provider = providerOf(upstream.kind);
      const inScope =
        scopedProviders === undefined || scopedProviders.includes(provider);
      const allowed =
        principal.allowed_upstreams.length === 0 ||
        principal.allowed_upstreams.includes(upstream.id);
      return inScope && allowed && capabilitiesOf(upstream.kind).cacheKeepalive;
    }) ?? false;
  const supportsOpenaiOauthCompat =
    inventory.data?.upstreams.some((upstream) => {
      const inScope =
        scopedProviders === undefined || scopedProviders.includes('openai');
      const allowed =
        principal.allowed_upstreams.length === 0 ||
        principal.allowed_upstreams.includes(upstream.id);
      return inScope && allowed && upstream.kind === 'openai_oauth';
    }) ?? false;
  const toggle = useTogglePrincipal();
  const del = useDeletePrincipal();
  const principalWritePending = usePrincipalWritePending(principal.id) > 0;
  const routerChain = usePluginChain(principal.id, 'router');
  const shapeChain = usePluginChain(principal.id, 'shape');
  const federationRules = useFederationRules();
  const targetingFederationRules = useMemo(
    () =>
      (federationRules.data?.rules ?? []).filter(
        (rule) =>
          rule.mapping_mode === 'explicit_principal' &&
          rule.target_principal_id === principal.id,
      ),
    [federationRules.data?.rules, principal.id],
  );
  const deleteChainCount =
    (routerChain.data?.entries.length ?? 0) +
    (shapeChain.data?.entries.length ?? 0);
  const deleteChainCountLoading = routerChain.isLoading || shapeChain.isLoading;
  const deleteChainCountLabel = deleteChainCountLoading ? (
    <span
      className="skeleton inline-block h-3 w-48"
      data-testid="plugin-chain-count-skeleton"
      aria-hidden="true"
    />
  ) : (
    `${deleteChainCount} plugin chain ${deleteChainCount === 1 ? 'entry' : 'entries'} will be deleted.`
  );
  const [confirmDeleteOpen, setConfirmDeleteOpen] = useState(false);
  const [confirmToggleOpen, setConfirmToggleOpen] = useState(false);
  const nextEnabled = !principal.enabled;
  const titleId = `principal-detail-title-${principal.id}`;
  return (
    <DetailPane
      aria-labelledby={titleId}
      header={
        <DetailHeader
          backLabel="All principals"
          onBack={onBack}
          title={principal.name}
          titleId={titleId}
          badge={<Badge>{PRINCIPAL_KIND_LABEL[principal.kind]}</Badge>}
          id={principal.id}
          idLabel="Principal ID"
          enabled={principal.enabled}
          onEnabledChange={() => setConfirmToggleOpen(true)}
          enabledDisabled={
            !canEdit ||
            toggle.isPending ||
            del.isPending ||
            principalWritePending
          }
          pendingLabel={
            toggle.isPending
              ? nextEnabled
                ? 'Enabling...'
                : 'Disabling...'
              : null
          }
          onDelete={() => setConfirmDeleteOpen(true)}
          deleteDisabled={
            !canDelete || toggle.isPending || principalWritePending
          }
          deleting={del.isPending}
        />
      }
    >
      <ConfirmDialog
        open={canEdit && confirmToggleOpen}
        onOpenChange={setConfirmToggleOpen}
        title={nextEnabled ? 'Enable principal?' : 'Disable principal?'}
        description={
          nextEnabled ? (
            <>
              Requests using API keys of{' '}
              <span className="font-medium text-text">{principal.name}</span>{' '}
              will be accepted again.
            </>
          ) : (
            <>
              Requests using API keys of{' '}
              <span className="font-medium text-text">{principal.name}</span>{' '}
              will be rejected with 403 until it is enabled again. Keys, limits
              and plugin chain are kept.
            </>
          )
        }
        confirmLabel={nextEnabled ? 'Enable' : 'Disable'}
        destructive={!nextEnabled}
        pending={toggle.isPending}
        confirmDisabled={del.isPending || principalWritePending}
        closeOnConfirm={false}
        onConfirm={() =>
          toggle.mutate(
            {
              id: principal.id,
              enabled: nextEnabled,
              revision: principal.revision,
            },
            {
              onSuccess: () => {
                setConfirmToggleOpen(false);
                toast.success(
                  nextEnabled ? 'Principal enabled' : 'Principal disabled',
                );
              },
            },
          )
        }
      />
      <ConfirmDialog
        open={canDelete && confirmDeleteOpen}
        onOpenChange={setConfirmDeleteOpen}
        title="Delete principal?"
        description={
          <>
            <span className="font-medium text-text">{principal.name}</span> and
            all its API keys / plugin chain entries will be permanently removed.
            <span className="block mt-2 text-text-muted">
              {deleteChainCountLabel}
            </span>
            {federationRules.isLoading && federationRules.data === undefined ? (
              <span className="block mt-2 text-text-muted">
                <span
                  className="skeleton inline-block h-3 w-52"
                  data-testid="federation-rule-count-skeleton"
                  aria-hidden="true"
                />
              </span>
            ) : federationRules.isError ? (
              <span className="block mt-2 text-warn-text">
                Could not verify whether explicit federation rules target this
                principal.
              </span>
            ) : targetingFederationRules.length > 0 ? (
              <span className="block mt-2 text-text-muted">
                {targetingFederationRules.length} explicit federation{' '}
                {targetingFederationRules.length === 1 ? 'rule' : 'rules'}{' '}
                targeting this principal will stop issuing tokens.
              </span>
            ) : null}
          </>
        }
        confirmLabel="Delete"
        destructive
        pending={del.isPending}
        confirmDisabled={principalWritePending}
        closeOnConfirm={false}
        onConfirm={() =>
          del.mutate(
            { id: principal.id, revision: principal.revision },
            {
              onSuccess: () => {
                setConfirmDeleteOpen(false);
                toast.success('Principal deleted');
                onBack();
              },
            },
          )
        }
      />

      {/* Thin Identity Record order: Usage (U1) → Proxy keys → Access → Policy
          & overrides (focused drawers) → Cache keepalive → Federation. */}
      <DetailSectionGrid>
        {PrincipalsActivity ? (
          <PrincipalsActivity
            principalId={principal.id}
            logsAction={
              <Link
                to="/logs"
                search={{ principal_id: principal.id }}
                className={SECTION_LINK_CLASS}
              >
                <span>Open in Logs</span>
                <ArrowUpRight className="size-3.5" aria-hidden="true" />
              </Link>
            }
          />
        ) : null}
        <ApiKeysCard principal={principal} />
        <AccessCard key={principal.id} principal={principal} />
        <PolicyAndOverridesCard
          principal={principal}
          showSubscriptionPreference={supportsSubscriptionPreference}
          supportsOpenaiOauthCompat={supportsOpenaiOauthCompat}
        />
        {supportsKeepalive ? (
          <fieldset className="contents" disabled={principalWritePending}>
            <CacheKeepaliveCard principal={principal} />
          </fieldset>
        ) : null}
        <PrincipalFederationCard principal={principal} />
      </DetailSectionGrid>
    </DetailPane>
  );
}

function PolicyAndOverridesCard({
  principal,
  showSubscriptionPreference,
  supportsOpenaiOauthCompat,
}: {
  principal: Principal;
  showSubscriptionPreference: boolean;
  supportsOpenaiOauthCompat: boolean;
}) {
  const can = useOrdinaryPermission();
  const canEditPrincipal = can('principals:update');
  const canEditPolicy = canEditPrincipal || can('plugin_chains:update');
  const [policyDrawerOpen, setPolicyDrawerOpen] = useState(false);
  const [compatDrawerOpen, setCompatDrawerOpen] = useState(false);
  const routerChain = usePluginChain(principal.id, 'router');
  const shapeChain = usePluginChain(principal.id, 'shape');
  const registry = usePluginRegistry();
  const terminalStrategy = useRouterTerminalStrategy(principal.id);
  const locationHash = useLocation({ select: (loc) => loc.hash });

  useEffect(() => {
    const normalized = locationHash.replace(/^#/, '');
    if (normalized === PRINCIPAL_ROUTER_ANCHOR) {
      setPolicyDrawerOpen(true);
    }
  }, [locationHash]);

  const routingLoading =
    (routerChain.isLoading && routerChain.data === undefined) ||
    (shapeChain.isLoading && shapeChain.data === undefined) ||
    (terminalStrategy.isLoading && terminalStrategy.data === undefined);
  const routingUnavailable =
    routerChain.isError || shapeChain.isError || terminalStrategy.isError;
  // Plugin chains need `plugin_chains:read`; say so instead of "unavailable".
  const routingDenied = [routerChain, shapeChain, terminalStrategy].some(
    (query) => isPermissionDenied(query.error),
  );
  const routerEntries = routerChain.data?.entries ?? [];
  const shapeEntry = shapeChain.data?.entries[0];
  const shapePluginName = shapeEntry
    ? (registry.data?.entries.find(
        (plugin) => plugin.id === shapeEntry.wasm_registry_id,
      )?.name ?? shapeEntry.wasm_registry_id)
    : null;
  const strategyLabel = terminalStrategy.data?.strategy ?? 'first-pick';
  const routingSummary = routingDenied
    ? 'Permission required to view the routing policy'
    : routingLoading
      ? 'Loading routing policy…'
      : routingUnavailable
        ? 'Routing policy unavailable'
        : [
            strategyLabel,
            routerEntries.length > 0
              ? `${routerEntries.length} ${routerEntries.length === 1 ? 'filter' : 'filters'}`
              : 'Default chain',
            shapePluginName ? `Shape: ${shapePluginName}` : 'Shape: None',
          ].join(' · ');

  const compatOverrideCount = countOpenaiOauthCompatOverrides(
    principal.openai_oauth_compat,
  );
  const compatEntries = Object.entries(
    principal.openai_oauth_compat ?? {},
  ).filter(([, value]) => value !== undefined);

  return (
    <>
      <DetailSection
        span="full"
        title="Policy & overrides"
        action={
          <Link
            to="/plugins"
            search={{ tab: 'defaults', plugin: undefined, action: undefined }}
            className={SECTION_LINK_CLASS}
          >
            <span>Default chains</span>
            <ArrowUpRight className="size-3.5" aria-hidden="true" />
          </Link>
        }
      >
        <div
          id={PRINCIPAL_ROUTER_ANCHOR}
          className="divide-y divide-border-row border-y border-border-row"
        >
          <div className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-6 gap-y-2 py-3 sm:grid-cols-[10rem_minmax(0,1fr)_auto] @lg:grid-cols-[12rem_minmax(0,1fr)_auto]">
            <div className="text-label text-text-faint">
              Routing &amp; shape
            </div>
            <div className="col-span-2 row-start-2 min-w-0 text-body-sm text-text sm:col-span-1 sm:col-start-2 sm:row-start-1">
              {routingSummary}
            </div>
            <div className="col-start-2 row-start-1 flex justify-end sm:col-start-3">
              <Button
                size="sm"
                variant="secondary"
                onClick={() => setPolicyDrawerOpen(true)}
                disabled={!canEditPolicy}
                data-testid="open-policy-drawer"
              >
                Edit policy
              </Button>
            </div>
          </div>

          {supportsOpenaiOauthCompat ? (
            <div
              className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-6 gap-y-2 py-3 sm:grid-cols-[10rem_minmax(0,1fr)_auto] @lg:grid-cols-[12rem_minmax(0,1fr)_auto]"
              data-testid="openai-oauth-compat-summary-row"
            >
              <div className="text-label text-text-faint">
                OpenAI OAuth compat
              </div>
              <div className="col-span-2 row-start-2 flex min-w-0 flex-wrap items-center gap-2 sm:col-span-1 sm:col-start-2 sm:row-start-1">
                <Badge tone={compatOverrideCount > 0 ? 'accent' : 'neutral'}>
                  {compatOverrideCount > 0
                    ? `${compatOverrideCount} override${compatOverrideCount === 1 ? '' : 's'}`
                    : 'Server defaults'}
                </Badge>
                {compatEntries.length > 0 ? (
                  <span className="truncate font-mono text-data text-text-faint">
                    {compatEntries
                      .slice(0, 3)
                      .map(([k, v]) => `${k}=${String(v)}`)
                      .join(' · ')}
                    {compatEntries.length > 3
                      ? ` · +${compatEntries.length - 3}`
                      : ''}
                  </span>
                ) : (
                  <span className="text-caption text-text-faint">
                    Inherited from server config
                  </span>
                )}
              </div>
              <div className="col-start-2 row-start-1 flex justify-end sm:col-start-3">
                <Button
                  size="sm"
                  variant={compatOverrideCount > 0 ? 'secondary' : 'ghost'}
                  onClick={() => setCompatDrawerOpen(true)}
                  disabled={!canEditPrincipal}
                  data-testid="open-openai-compat-drawer"
                >
                  {compatOverrideCount > 0 ? 'Edit overrides' : 'Override'}
                </Button>
              </div>
            </div>
          ) : null}
        </div>
      </DetailSection>

      <Drawer
        open={canEditPolicy && policyDrawerOpen}
        onOpenChange={setPolicyDrawerOpen}
        width="lg"
        title="Routing & shaping policy"
        description={principal.name}
      >
        <div
          className="flex flex-col gap-6 p-4 md:p-5"
          data-testid="principal-policy-drawer"
        >
          <RouterSlotEditor
            principal={principal}
            showSubscriptionPreference={showSubscriptionPreference}
          />
          <ShapeSlotEditor principalId={principal.id} />
        </div>
      </Drawer>

      {supportsOpenaiOauthCompat ? (
        <OpenaiOauthCompatDrawer
          principal={principal}
          open={canEditPrincipal && compatDrawerOpen}
          onOpenChange={setCompatDrawerOpen}
        />
      ) : null}
    </>
  );
}

function AllowedUpstreamsRow({ principal }: { principal: Principal }) {
  const canEdit = useOrdinaryPermission()('principals:update');
  const upstreamsQ = useUpstreams();
  const qc = useQueryClient();
  const principalWritePending = usePrincipalWritePending(principal.id) > 0;
  const [editing, setEditing] = useState(false);
  const [selectedIds, setSelectedIds] = useState<string[]>(
    principal.allowed_upstreams,
  );
  const [editRevision, setEditRevision] = useState<number | null>(null);

  const save = useMutation({
    mutationFn: (vars: { allowed_upstreams: string[]; revision: number }) =>
      patchJson<Principal, { allowed_upstreams: string[] }>(
        `/admin/v1/principals/${principal.id}`,
        { allowed_upstreams: vars.allowed_upstreams },
        { ifMatch: vars.revision },
      ),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: qk.principals });
      toast.success('Allowed upstreams updated');
      setEditing(false);
      setEditRevision(null);
    },
  });

  const allUpstreams = upstreamsQ.data?.upstreams ?? [];
  const startEditing = () => {
    setSelectedIds(principal.allowed_upstreams);
    setEditRevision(principal.revision);
    setEditing(true);
  };

  return (
    <AccessRow
      title="Allowed upstreams"
      action={
        editing ? (
          <>
            <Button
              size="sm"
              disabled={save.isPending || principalWritePending}
              onClick={() => {
                setEditing(false);
                setEditRevision(null);
              }}
            >
              Cancel
            </Button>
            <Button
              size="sm"
              variant="primary"
              loading={save.isPending}
              disabled={
                save.isPending || principalWritePending || editRevision === null
              }
              onClick={() => {
                if (editRevision === null) return;
                save.mutate({
                  allowed_upstreams: selectedIds,
                  revision: editRevision,
                });
              }}
            >
              Save
            </Button>
          </>
        ) : (
          <Button
            size="sm"
            disabled={!canEdit || principalWritePending}
            onClick={startEditing}
          >
            Edit
          </Button>
        )
      }
    >
      {editing ? (
        <div className="space-y-2">
          <div className="flex flex-wrap gap-2">
            {allUpstreams.map((u) => {
              const checked = selectedIds.includes(u.id);
              return (
                <label
                  key={u.id}
                  className="inline-flex min-h-8 max-md:min-h-10 cursor-pointer items-center gap-1.5 rounded-sm border border-subtle px-2.5 py-1.5 text-body-sm hover:bg-overlay-2"
                >
                  <input
                    type="checkbox"
                    checked={checked}
                    disabled={save.isPending}
                    onChange={() => {
                      setSelectedIds((prev) =>
                        checked
                          ? prev.filter((id) => id !== u.id)
                          : [...prev, u.id],
                      );
                    }}
                  />
                  <span>{u.name}</span>
                </label>
              );
            })}
          </div>
          <p className="text-caption text-text-faint">
            Leave all unchecked to allow all enabled upstreams.
          </p>
        </div>
      ) : principal.allowed_upstreams.length === 0 ? (
        <span className="text-text-muted">All enabled upstreams</span>
      ) : (
        <div className="flex flex-wrap gap-1.5">
          {principal.allowed_upstreams.map((id) => {
            const found = allUpstreams.find((u) => u.id === id);
            return (
              <Badge key={id} tone="neutral">
                {found?.name ?? id}
              </Badge>
            );
          })}
        </div>
      )}
    </AccessRow>
  );
}

function AccessCard({ principal }: { principal: Principal }) {
  // Adding a restriction row starts an edit; offer it only to editors.
  const canEdit = useOrdinaryPermission()('principals:update');
  const locationHash = useLocation({ select: (loc) => loc.hash });
  const hasModels = principal.allowed_models.length > 0;
  const hasUpstreams = principal.allowed_upstreams.length > 0;
  const hasLimits = principal.default_limits.length > 0;
  const [expandedRows, setExpandedRows] = useState<{
    models: boolean;
    upstreams: boolean;
    limits: boolean;
  }>(() => ({
    models: hasModels,
    upstreams: hasUpstreams,
    limits:
      hasLimits || locationHash.replace(/^#/, '') === PRINCIPAL_LIMITS_ANCHOR,
  }));

  // Pin any row that becomes non-default after mount so a subsequent refresh
  // clearing that restriction never unmounts an in-progress draft.
  useEffect(() => {
    const hashLimits =
      locationHash.replace(/^#/, '') === PRINCIPAL_LIMITS_ANCHOR;
    if (!hasModels && !hasUpstreams && !hasLimits && !hashLimits) return;
    setExpandedRows((prev) => {
      const nextModels = prev.models || hasModels;
      const nextUpstreams = prev.upstreams || hasUpstreams;
      const nextLimits = prev.limits || hasLimits || hashLimits;
      if (
        nextModels === prev.models &&
        nextUpstreams === prev.upstreams &&
        nextLimits === prev.limits
      ) {
        return prev;
      }
      return {
        models: nextModels,
        upstreams: nextUpstreams,
        limits: nextLimits,
      };
    });
  }, [hasModels, hasUpstreams, hasLimits, locationHash]);

  const showModels = principal.allowed_models.length > 0 || expandedRows.models;
  const showUpstreams =
    principal.allowed_upstreams.length > 0 || expandedRows.upstreams;
  const showLimits = principal.default_limits.length > 0 || expandedRows.limits;
  const allUnrestricted = !showModels && !showUpstreams && !showLimits;

  return (
    <DetailSection span="full" title="Access">
      {allUnrestricted ? (
        <div
          data-testid="access-unrestricted-summary"
          className="well flex flex-wrap items-center justify-between gap-3 px-3.5 py-2.5"
        >
          <span className="text-body-sm text-text-muted">
            Unrestricted · Any model · All enabled upstreams · No limits
          </span>
          {canEdit ? (
            <div className="flex flex-wrap items-center gap-1.5">
              <Button
                size="sm"
                variant="ghost"
                onClick={() =>
                  setExpandedRows((prev) => ({ ...prev, models: true }))
                }
              >
                Models
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() =>
                  setExpandedRows((prev) => ({ ...prev, upstreams: true }))
                }
              >
                Upstreams
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() =>
                  setExpandedRows((prev) => ({ ...prev, limits: true }))
                }
              >
                Limits
              </Button>
            </div>
          ) : null}
        </div>
      ) : (
        <div className="space-y-2">
          <div className="divide-y divide-border-row border-y border-border-row">
            {showModels ? <AllowedModelsRow principal={principal} /> : null}
            {showUpstreams ? (
              <AllowedUpstreamsRow principal={principal} />
            ) : null}
            {showLimits ? <DefaultLimitsRow principal={principal} /> : null}
          </div>
          {canEdit && (!showModels || !showUpstreams || !showLimits) ? (
            <div className="flex flex-wrap items-center gap-1.5">
              {!showModels ? (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() =>
                    setExpandedRows((prev) => ({ ...prev, models: true }))
                  }
                >
                  + Allowed models
                </Button>
              ) : null}
              {!showUpstreams ? (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() =>
                    setExpandedRows((prev) => ({ ...prev, upstreams: true }))
                  }
                >
                  + Allowed upstreams
                </Button>
              ) : null}
              {!showLimits ? (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() =>
                    setExpandedRows((prev) => ({ ...prev, limits: true }))
                  }
                >
                  + Default limits
                </Button>
              ) : null}
            </div>
          ) : null}
        </div>
      )}
    </DetailSection>
  );
}

/**
 * One labelled row of the Access section. Each row is its own region with
 * its own edit cycle, so the heading names the region its controls belong to.
 */
function AccessRow({
  id,
  title,
  action,
  children,
}: {
  id?: string;
  title: string;
  action: React.ReactNode;
  children: React.ReactNode;
}) {
  const headingId = React.useId();
  return (
    <section id={id} aria-labelledby={headingId} className="scroll-mt-4 py-3">
      <div className="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-4 gap-y-2 sm:grid-cols-[10rem_minmax(0,1fr)_auto] @lg:grid-cols-[12rem_minmax(0,1fr)_auto]">
        <h4
          id={headingId}
          className="col-start-1 row-start-1 self-center text-label text-text-faint sm:self-start sm:pt-1.5"
        >
          {title}
        </h4>
        <div className="col-span-2 row-start-2 min-w-0 text-body text-text sm:col-span-1 sm:col-start-2 sm:row-start-1 sm:pt-1">
          {children}
        </div>
        <div className="col-start-2 row-start-1 flex items-center justify-end gap-2 sm:col-start-3">
          {action}
        </div>
      </div>
    </section>
  );
}

function AllowedModelsRow({ principal }: { principal: Principal }) {
  const canEdit = useOrdinaryPermission()('principals:update');
  const setAllowed = useSetAllowedModels();
  const principalWritePending = usePrincipalWritePending(principal.id) > 0;
  const [models, setModels] = useState(principal.allowed_models.join(', '));
  const [editing, setEditing] = useState(false);
  const [editRevision, setEditRevision] = useState<number | null>(null);
  const saving = setAllowed.isPending;

  const startEditing = () => {
    setModels(principal.allowed_models.join(', '));
    setEditRevision(principal.revision);
    setEditing(true);
  };

  const cancelEditing = () => {
    setEditing(false);
    setEditRevision(null);
    setModels(principal.allowed_models.join(', '));
  };

  return (
    <AccessRow
      title="Allowed models"
      action={
        editing ? (
          <>
            <Button
              size="sm"
              disabled={saving || principalWritePending}
              onClick={cancelEditing}
            >
              Cancel
            </Button>
            <Button
              size="sm"
              variant="primary"
              loading={saving}
              disabled={
                saving || principalWritePending || editRevision === null
              }
              onClick={() => {
                if (editRevision === null) return;
                setAllowed.mutate(
                  {
                    id: principal.id,
                    models: models
                      .split(',')
                      .map((m) => m.trim())
                      .filter(Boolean),
                    expected_revision: editRevision,
                  },
                  {
                    onSuccess: () => {
                      toast.success('Allowed models updated');
                      setEditing(false);
                      setEditRevision(null);
                    },
                  },
                );
              }}
            >
              {saving ? 'Saving...' : 'Save'}
            </Button>
          </>
        ) : (
          <Button
            size="sm"
            disabled={!canEdit || principalWritePending}
            onClick={startEditing}
          >
            Edit
          </Button>
        )
      }
    >
      {editing ? (
        <textarea
          className={cx(
            INPUT_CLASS,
            PENDING_INPUT_CLASS,
            'min-h-[80px] py-2 font-mono text-data',
          )}
          value={models}
          onChange={(e) => setModels(e.target.value)}
          placeholder="Comma-separated model IDs"
          disabled={saving || principalWritePending}
        />
      ) : principal.allowed_models.length ? (
        <div className="flex flex-wrap gap-1.5">
          {principal.allowed_models.map((m) => (
            <Badge key={m} tone="mono">
              {m}
            </Badge>
          ))}
        </div>
      ) : (
        <p className="text-text-muted">Any model</p>
      )}
    </AccessRow>
  );
}

function DefaultLimitsRow({ principal }: { principal: Principal }) {
  const canEdit = useOrdinaryPermission()('principals:update');
  const update = useUpdatePrincipalDefaultLimits();
  const principalWritePending = usePrincipalWritePending(principal.id) > 0;
  const saving = update.isPending;
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<PrincipalDefaultLimit[]>(
    principal.default_limits,
  );
  const [editRevision, setEditRevision] = useState<number | null>(null);

  const startEditing = () => {
    setDraft(principal.default_limits.map((limit) => ({ ...limit })));
    setEditRevision(principal.revision);
    setEditing(true);
  };

  const cancelEditing = () => {
    setEditing(false);
    setEditRevision(null);
    setDraft(principal.default_limits.map((limit) => ({ ...limit })));
  };

  return (
    <AccessRow
      id={PRINCIPAL_LIMITS_ANCHOR}
      title="Default limits"
      action={
        editing ? (
          <>
            <Button
              size="sm"
              disabled={saving || principalWritePending}
              onClick={cancelEditing}
            >
              Cancel
            </Button>
            <Button
              size="sm"
              variant="primary"
              loading={saving}
              disabled={
                saving || principalWritePending || editRevision === null
              }
              onClick={() => {
                if (editRevision === null) return;
                update.mutate(
                  {
                    id: principal.id,
                    default_limits: draft,
                    expected_revision: editRevision,
                  },
                  {
                    onSuccess: () => {
                      toast.success('Default limits updated');
                      setEditing(false);
                      setEditRevision(null);
                    },
                  },
                );
              }}
            >
              {saving ? 'Saving...' : 'Save'}
            </Button>
          </>
        ) : (
          <Button
            size="sm"
            disabled={!canEdit || principalWritePending}
            onClick={startEditing}
          >
            Edit
          </Button>
        )
      }
    >
      {editing ? (
        <LimitsEditor
          value={draft}
          onChange={setDraft}
          disabled={saving || principalWritePending}
        />
      ) : principal.default_limits.length ? (
        <ul className="divide-y divide-row">
          {principal.default_limits.map((l, idx) => (
            <li
              key={`${l.kind}-${l.window_secs}-${idx}`}
              className="flex items-baseline justify-between gap-4 py-1 first:pt-0 last:pb-0"
            >
              <span>{LIMIT_KIND_LABEL[l.kind] ?? l.kind}</span>
              <span className="tabular-nums">
                {formatLimitCap(l)}
                <span className="text-text-muted">
                  {' '}
                  per {formatWindowSecs(l.window_secs)}
                </span>
              </span>
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-text-muted">None</p>
      )}
    </AccessRow>
  );
}

const PLUGIN_DRAWER_HEADING_CLASS =
  'mb-1.5 flex items-center gap-1.5 text-label text-text-muted';

// Matches the shared underline tabs: 14/500, 36px tall (40px on phones),
// 2px accent rule.
const ROUTER_TAB_CLASS =
  'h-9 max-md:h-10 px-3 text-body font-medium border-b-2 -mb-px transition-colors border-transparent text-text-muted hover:text-text data-[active]:border-accent data-[active]:text-text';

/** Radio ring shared by the slot and terminal-strategy option cards. */
function RadioMark({ isMutating }: { isMutating: boolean }) {
  return isMutating ? (
    <Spinner className="w-3 h-3 text-text-muted" />
  ) : (
    <span className="flex size-4 items-center justify-center rounded-full border border-subtle-strong">
      <BaseRadio.Indicator className="size-2 rounded-full bg-accent" />
    </span>
  );
}

function SlotRadioCard({
  value,
  name,
  desc,
  isActive,
  isMutating,
  disabled,
}: {
  value: string;
  name: string;
  desc: string;
  isActive: boolean;
  isMutating: boolean;
  disabled: boolean;
}) {
  return (
    <li role="radio" aria-checked={isActive}>
      <label
        className={cx(
          'relative flex items-start gap-3 p-3 border rounded-sm cursor-pointer transition-colors',
          isActive
            ? 'border-accent/60 bg-accent-dim'
            : 'border-subtle hover:bg-overlay-2',
          disabled ? 'pointer-events-none control-disabled' : '',
        )}
      >
        <BaseRadio.Root
          className="mt-0.5 flex items-center justify-center w-4 h-4 shrink-0"
          disabled={disabled}
          value={value}
        >
          <RadioMark isMutating={isMutating} />
        </BaseRadio.Root>
        <div className="flex-1 min-w-0">
          <div
            className={cx(
              'text-body font-medium truncate',
              disabled ? 'text-text-faint' : 'text-text',
            )}
          >
            {name}
          </div>
          <div
            className={cx(
              'text-body-sm mt-0.5',
              disabled ? 'text-text-faint' : 'text-text-muted',
            )}
          >
            {desc}
          </div>
        </div>
      </label>
    </li>
  );
}

function PluginDetailDrawer({
  plugin,
  open,
  onOpenChange,
}: {
  plugin: PluginEntry | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const { copy } = useCopyButton();
  if (!plugin) return null;

  return (
    <Drawer
      open={open}
      onOpenChange={onOpenChange}
      width="lg"
      title={plugin.name}
      description={
        <span className="flex items-center gap-2 flex-wrap mt-1">
          {plugin.is_builtin && <Badge tone="accent">Built-in</Badge>}
          {plugin.supported_slots && plugin.supported_slots.length > 0 ? (
            plugin.supported_slots.map((slot) => (
              <Badge key={slot}>{slotLabel(slot)}</Badge>
            ))
          ) : (
            <Badge tone="warn">Unknown slot</Badge>
          )}
        </span>
      }
    >
      <div className="p-4 pb-8 space-y-6 text-body text-text">
        {plugin.metadata ? (
          <>
            <section data-testid="plugin-purpose">
              <h3 className={PLUGIN_DRAWER_HEADING_CLASS}>Purpose</h3>
              <p>{plugin.metadata.purpose}</p>
            </section>

            <section data-testid="plugin-keeps">
              <h3 className={PLUGIN_DRAWER_HEADING_CLASS}>
                <CheckCircle2
                  className="w-3.5 h-3.5 text-success-text"
                  aria-hidden="true"
                />{' '}
                Keeps
              </h3>
              <p>{plugin.metadata.keeps}</p>
            </section>

            <section data-testid="plugin-drops">
              <h3 className={PLUGIN_DRAWER_HEADING_CLASS}>
                <XCircle
                  className="w-3.5 h-3.5 text-danger-text"
                  aria-hidden="true"
                />{' '}
                Drops
              </h3>
              <p>{plugin.metadata.drops}</p>
            </section>

            <section data-testid="plugin-empty-behavior">
              <h3 className={PLUGIN_DRAWER_HEADING_CLASS}>Empty behavior</h3>
              <p>{plugin.metadata.empty_behavior}</p>
            </section>

            <section data-testid="plugin-examples">
              <h3 className={PLUGIN_DRAWER_HEADING_CLASS}>Examples</h3>
              <ul className="list-disc pl-4 space-y-1">
                {plugin.metadata.examples.map((ex, i) => (
                  <li key={i}>{ex}</li>
                ))}
              </ul>
            </section>
          </>
        ) : (
          <p className="text-text-muted">
            Built by operator. No description was supplied with this plugin.
          </p>
        )}

        <section className="pt-4">
          <h3 className={PLUGIN_DRAWER_HEADING_CLASS}>Technical details</h3>
          <dl className="grid grid-cols-[7rem_minmax(0,1fr)] items-center gap-x-3 gap-y-1.5">
            {plugin.wire_version !== undefined && (
              <>
                <dt className="text-label text-text-muted">Wire version</dt>
                <dd className="tabular-nums">{plugin.wire_version}</dd>
              </>
            )}
            <dt className="text-label text-text-muted">SHA-256</dt>
            <dd className="font-mono text-data text-text-muted truncate">
              {plugin.sha256_hex.slice(0, 16)}…
            </dd>
            <dt className="text-label text-text-muted">Plugin ID</dt>
            <dd className="flex min-w-0 items-center gap-1">
              <span className="font-mono text-data text-text-muted truncate">
                {plugin.id}
              </span>
              <IconButton
                label="Copy plugin id"
                onClick={() => copy(plugin.id, 'Plugin ID')}
              >
                <Copy className="w-3 h-3" aria-hidden="true" />
              </IconButton>
            </dd>
          </dl>
        </section>
      </div>
    </Drawer>
  );
}

function useFlipReorder(
  listRef: React.RefObject<HTMLUListElement | null>,
  items: unknown[],
) {
  const oldRects = React.useRef<Record<string, DOMRect>>({});

  // biome-ignore lint/correctness/useExhaustiveDependencies: items is the trigger
  React.useLayoutEffect(() => {
    if (!listRef.current) return;
    const children = Array.from(listRef.current.children) as HTMLElement[];
    const nextRects: Record<string, DOMRect> = {};
    const measurements: Array<{
      child: HTMLElement;
      oldRect: DOMRect | undefined;
      deltaY: number;
    }> = [];

    for (const child of children) {
      const key = child.dataset.key;
      if (!key) continue;
      const newRect = child.getBoundingClientRect();
      const oldRect = oldRects.current[key];
      nextRects[key] = newRect;
      measurements.push({
        child,
        oldRect,
        deltaY: oldRect ? oldRect.top - newRect.top : 0,
      });
    }
    oldRects.current = nextRects;

    for (const { child, oldRect, deltaY } of measurements) {
      if (oldRect) {
        if (deltaY === 0) continue;
        child.style.transform = `translateY(${deltaY}px)`;
        child.style.transition = 'none';
        continue;
      }
      child.style.opacity = '0';
      child.style.transform = 'translateY(10px)';
      child.style.transition = 'none';
    }

    if (measurements.length === 0) return;
    const rafId = requestAnimationFrame(() => {
      for (const { child, oldRect } of measurements) {
        child.style.transform = '';
        if (oldRect) {
          child.style.transition =
            'transform 220ms cubic-bezier(0.4, 0, 0.2, 1)';
          continue;
        }
        child.style.opacity = '1';
        child.style.transition = 'all 220ms cubic-bezier(0.4, 0, 0.2, 1)';
      }
    });
    return () => cancelAnimationFrame(rafId);
  }, [items]);
}

const TERMINAL_STRATEGY_OPTIONS = [
  {
    value: 'first-pick',
    name: 'First eligible',
    desc: 'Always pick the first upstream in the candidate list. Predictable, easy to reason about.',
    shortDesc: 'First eligible upstream in order.',
  },
  {
    value: 'random',
    name: 'Random',
    desc: 'Pick a random upstream from the candidate list. Helps spread load when many are equivalent.',
    shortDesc: 'Random eligible upstream.',
  },
] as const;

function TerminalStrategyRadioGroup({
  name,
  value,
  isPending,
  disabled,
  pendingValue,
  onSelect,
}: {
  name: string;
  value: string;
  isPending: boolean;
  disabled: boolean;
  pendingValue: string | null;
  onSelect: (strategy: string) => void;
}) {
  return (
    <div className="space-y-2">
      <BaseRadioGroup
        aria-label="When multiple upstreams qualify, pick"
        aria-busy={isPending}
        aria-disabled={disabled}
        className="grid grid-cols-1 sm:grid-cols-2 gap-3"
        name={name}
        onValueChange={onSelect}
        value={value}
      >
        {TERMINAL_STRATEGY_OPTIONS.map((opt) => {
          const isActive = value === opt.value;
          const isMutating = isPending && pendingValue === opt.value;
          return (
            // Base UI's Radio.Root is the radio; the wrapper stays neutral so
            // assistive tech does not announce each option twice.
            <div key={opt.value} className="h-full">
              <label
                className={cx(
                  'relative flex items-start gap-3 p-3 border rounded-sm transition-colors h-full',
                  isActive
                    ? 'border-accent/60 bg-accent-dim'
                    : 'border-subtle hover:bg-overlay-2',
                  isPending
                    ? 'cursor-progress'
                    : disabled
                      ? 'cursor-not-allowed'
                      : 'cursor-pointer',
                  disabled &&
                    !isMutating &&
                    'pointer-events-none control-disabled',
                )}
              >
                <BaseRadio.Root
                  className="mt-0.5 flex items-center justify-center w-4 h-4 shrink-0"
                  disabled={disabled}
                  value={opt.value}
                >
                  <RadioMark isMutating={isMutating} />
                </BaseRadio.Root>
                <div className="flex-1 min-w-0">
                  <div
                    className={cx(
                      'text-body font-medium truncate',
                      disabled && !isMutating ? 'text-text-faint' : 'text-text',
                    )}
                  >
                    {opt.name}
                  </div>
                  <div
                    className={cx(
                      'text-body-sm mt-0.5',
                      disabled && !isMutating
                        ? 'text-text-faint'
                        : 'text-text-muted',
                    )}
                  >
                    {opt.shortDesc}
                  </div>
                </div>
              </label>
            </div>
          );
        })}
      </BaseRadioGroup>
      {isPending && (
        <p
          role="status"
          className="flex items-center gap-2 text-caption text-text-faint"
        >
          <Spinner className="w-3 h-3" />
          Updating strategy...
        </p>
      )}
    </div>
  );
}

export function RouterSlotEditor({
  principal,
  showSubscriptionPreference = true,
}: {
  principal: Principal;
  showSubscriptionPreference?: boolean;
}) {
  const can = useOrdinaryPermission();
  const { providers: scopedProviders } = useProviderScope();
  const principalId = principal.id;
  const slot = 'router' as const;
  const chain = usePluginChain(principalId, slot);
  const registry = usePluginRegistry();
  const reorder = useReorderChain();
  const insert = useInsertChainEntry();
  const del = useDeleteChainEntry();
  const terminalStrategy = useRouterTerminalStrategy(principalId);
  const updateTerminalStrategy = useUpdateRouterTerminalStrategy();
  const principalWritePending = usePrincipalWritePending(principalId) > 0;
  // Every chain write bumps sibling revisions, so one in-flight chain mutation
  // invalidates the expected_revision any other chain edit would submit.
  const isChainBusy = reorder.isPending || insert.isPending || del.isPending;
  const routingBusy =
    isChainBusy || updateTerminalStrategy.isPending || principalWritePending;
  const routerWriteBlocked = !can('plugin_chains:update') || routingBusy;
  const terminalWriteBlocked = !can('principals:update') || routingBusy;
  const insertingPluginId = insert.isPending
    ? (insert.variables?.body.wasm_registry_id ?? null)
    : null;
  const deletingEntryId = del.isPending ? (del.variables?.id ?? null) : null;
  const pendingStrategy = updateTerminalStrategy.isPending
    ? (updateTerminalStrategy.variables?.strategy ?? null)
    : null;

  const entries = useMemo(
    () => [...(chain.data?.entries ?? [])].sort((a, b) => a.order - b.order),
    [chain.data],
  );

  const subscriptionPreferencePlugin = registry.data?.entries.find(
    (e) => e.name === 'subscription-preference',
  );
  const subscriptionPreferenceEntry = entries.find(
    (e) => e.wasm_registry_id === subscriptionPreferencePlugin?.id,
  );

  const isChainMetadataLoading = chain.isLoading || registry.isLoading;
  const isBasicCompatible =
    !isChainMetadataLoading &&
    subscriptionPreferencePlugin !== undefined &&
    (entries.length === 0 ||
      (entries.length === 1 &&
        entries[0]?.wasm_registry_id === subscriptionPreferencePlugin.id));
  const isComplex = !isChainMetadataLoading && !isBasicCompatible;

  const [detailPlugin, setDetailPlugin] = useState<PluginEntry | null>(null);
  const [activeTab, setActiveTab] = useState<'basic' | 'advanced'>(
    isComplex ? 'advanced' : 'basic',
  );
  const [showMobileNotice, setShowMobileNotice] = useState(false);
  const mobileNoticeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(
    null,
  );

  const clearMobileNoticeTimer = () => {
    if (mobileNoticeTimerRef.current !== null) {
      clearTimeout(mobileNoticeTimerRef.current);
      mobileNoticeTimerRef.current = null;
    }
  };

  useEffect(
    () => () => {
      if (mobileNoticeTimerRef.current !== null) {
        clearTimeout(mobileNoticeTimerRef.current);
        mobileNoticeTimerRef.current = null;
      }
    },
    [],
  );

  useEffect(() => {
    if (isComplex && activeTab === 'basic') {
      setActiveTab('advanced');
    }
  }, [isComplex, activeTab]);

  const hasSubscriptionPreference = subscriptionPreferenceEntry !== undefined;

  // The switch writes the chain through insert/delete, so it shares the chain
  // lock; only the write it started reports progress beside the control.
  const subscriptionPreferencePending =
    (insertingPluginId !== null &&
      insertingPluginId === subscriptionPreferencePlugin?.id) ||
    (deletingEntryId !== null &&
      deletingEntryId === subscriptionPreferenceEntry?.id);

  // Both router controls apply immediately; the toast's Undo re-applies the
  // previous value through the same mutation, against the revision the
  // forward write returned.
  const toggleSubscriptionPreference = () => {
    if (routerWriteBlocked) return;
    if (subscriptionPreferenceEntry) {
      const removed = subscriptionPreferenceEntry;
      del.mutate(
        { id: removed.id, revision: removed.revision },
        {
          onSuccess: () =>
            undoToast({
              message: 'Subscription preference turned off',
              onUndo: () =>
                insert.mutate(
                  {
                    pid: principalId,
                    body: {
                      slot,
                      wasm_registry_id: removed.wasm_registry_id,
                      order: removed.order,
                      config: removed.config,
                    },
                  },
                  {
                    onSuccess: () =>
                      toast.success('Subscription preference restored'),
                  },
                ),
            }),
        },
      );
      return;
    }
    if (!subscriptionPreferencePlugin) return;
    insert.mutate(
      {
        pid: principalId,
        body: {
          slot,
          wasm_registry_id: subscriptionPreferencePlugin.id,
          order: 0,
        },
      },
      {
        onSuccess: (created) =>
          undoToast({
            message: 'Subscription preference turned on',
            onUndo: () =>
              del.mutate(
                { id: created.id, revision: created.revision },
                {
                  onSuccess: () =>
                    toast.success('Subscription preference turned off'),
                },
              ),
          }),
      },
    );
  };
  const setStrategy = (strategy: string) => {
    if (!terminalStrategy.data || terminalWriteBlocked) return;
    const previous = terminalStrategy.data.strategy;
    const [nextName, previousName] = [strategy, previous].map(
      (value) =>
        TERMINAL_STRATEGY_OPTIONS.find((o) => o.value === value)?.name ?? value,
    );
    updateTerminalStrategy.mutate(
      {
        id: principalId,
        strategy,
        revision: terminalStrategy.data.revision,
      },
      {
        onSuccess: (updated) =>
          undoToast({
            message: `Terminal strategy set to ${nextName}`,
            onUndo: () =>
              updateTerminalStrategy.mutate(
                {
                  id: principalId,
                  strategy: previous,
                  revision: updated.revision,
                },
                {
                  onSuccess: () =>
                    toast.success(
                      `Terminal strategy restored to ${previousName}`,
                    ),
                },
              ),
          }),
      },
    );
  };

  const handleTabClick = (tab: 'basic' | 'advanced') => {
    if (tab === 'basic' && isComplex) {
      setShowMobileNotice(true);
      clearMobileNoticeTimer();
      mobileNoticeTimerRef.current = setTimeout(() => {
        mobileNoticeTimerRef.current = null;
        setShowMobileNotice(false);
      }, 4000);
      return;
    }
    clearMobileNoticeTimer();
    setActiveTab(tab);
    setShowMobileNotice(false);
  };

  const listRef = React.useRef<HTMLUListElement>(null);
  useFlipReorder(listRef, entries);

  const [pickerOpen, setPickerOpen] = useState(false);

  const moveUp = (index: number) => {
    if (index === 0 || routerWriteBlocked) return;
    const reordered = [...entries];
    const temp = reordered[index - 1];
    reordered[index - 1] = reordered[index]!;
    reordered[index] = temp!;

    reorder.mutate({
      pid: principalId,
      entries: reordered.map((x, i) => ({
        id: x.id,
        order: (i + 1) * 100,
        expected_revision: x.revision,
      })),
    });
  };

  const moveDown = (index: number) => {
    if (index === entries.length - 1 || routerWriteBlocked) return;
    const reordered = [...entries];
    const temp = reordered[index + 1];
    reordered[index + 1] = reordered[index]!;
    reordered[index] = temp!;

    reorder.mutate({
      pid: principalId,
      entries: reordered.map((x, i) => ({
        id: x.id,
        order: (i + 1) * 100,
        expected_revision: x.revision,
      })),
    });
  };

  const addFilter = (pluginId: string) => {
    if (routerWriteBlocked) return;
    insert.mutate(
      {
        pid: principalId,
        body: {
          slot,
          wasm_registry_id: pluginId,
          order: (entries.length + 1) * 100,
        },
      },
      { onSuccess: () => setPickerOpen(false) },
    );
  };

  const removeFilter = (id: string, revision: number) => {
    if (routerWriteBlocked) return;
    del.mutate({ id, revision });
  };

  const strategy = terminalStrategy.data?.strategy ?? 'first-pick';

  return (
    <DetailSection
      span="full"
      id={PRINCIPAL_ROUTER_ANCHOR}
      className="scroll-mt-4"
      title="Router"
      titleAddon={
        <HelpIcon
          label="Router help"
          text="Pick which upstream serves each request. New users go to the first eligible upstream by default unless customized."
        />
      }
      action={
        <Link
          to="/plugins"
          search={{ plugin: undefined, action: undefined }}
          className={cx(
            buttonClassName('ghost', 'sm'),
            'text-accent-text hover:text-accent-text',
          )}
        >
          <span>Manage plugins</span>
          <ArrowUpRight className="size-3.5" aria-hidden="true" />
        </Link>
      }
    >
      <div className="flex flex-col border-b border-subtle relative">
        <BaseTabs.Root
          value={activeTab}
          onValueChange={(value) => {
            if (value === 'basic' || value === 'advanced') {
              handleTabClick(value);
            }
          }}
        >
          <BaseTabs.List className="flex items-center w-fit">
            <Hint
              label={
                isComplex
                  ? 'Basic requires a router chain containing only subscription-preference. Open Advanced to edit the full chain.'
                  : ''
              }
              stopClickPropagation={false}
            >
              <BaseTabs.Tab
                aria-disabled={isComplex}
                className={cx(
                  ROUTER_TAB_CLASS,
                  'pl-0',
                  isComplex && 'control-disabled',
                )}
                value="basic"
              >
                Basic
              </BaseTabs.Tab>
            </Hint>
            <BaseTabs.Tab className={ROUTER_TAB_CLASS} value="advanced">
              Advanced
            </BaseTabs.Tab>
          </BaseTabs.List>
        </BaseTabs.Root>
        {showMobileNotice && (
          <div
            role="status"
            className="absolute left-0 top-full mt-2 z-10 text-warn-text bg-bg-sub border border-subtle-strong rounded-md pl-3 py-1 pr-1 text-caption shadow-overlay flex items-start gap-2 max-w-xs"
          >
            <span className="py-1">
              Basic requires a router chain containing only
              subscription-preference. Open Advanced to edit the full chain.
            </span>
            <IconButton
              label="Dismiss"
              className="shrink-0"
              onClick={() => {
                clearMobileNoticeTimer();
                setShowMobileNotice(false);
              }}
            >
              <X className="w-3.5 h-3.5" aria-hidden="true" />
            </IconButton>
          </div>
        )}
      </div>
      <div>
        {activeTab === 'basic' && (
          <div role="tabpanel" className="space-y-5">
            {showSubscriptionPreference ? (
              <div className="flex items-center justify-between gap-4">
                <div>
                  <div className="flex items-center gap-1.5 text-label font-medium text-text">
                    <span>Prefer subscription upstreams</span>
                    <HelpIcon
                      label="Prefer subscription upstreams info"
                      text="Applies subscription-quota and cache-cost ranking for Anthropic, OpenAI, Gemini, and xAI upstreams, with API keys, Vertex credentials, and workload identities as fallback."
                    />
                  </div>
                  {scopedProviders !== undefined ? (
                    <div className="mt-2 text-body-sm text-text-muted">
                      Provider scope only changes which controls are shown.
                      Changing this setting affects this principal's router
                      chain across all providers.
                    </div>
                  ) : null}
                </div>
                <div className="flex items-center gap-2.5 shrink-0">
                  {subscriptionPreferencePending ? (
                    <span
                      role="status"
                      aria-live="polite"
                      className="inline-flex items-center gap-1.5 text-caption text-text-muted"
                    >
                      <Spinner className="w-3 h-3 text-text-muted" />
                      {hasSubscriptionPreference
                        ? 'Turning off...'
                        : 'Turning on...'}
                    </span>
                  ) : null}
                  <ToggleSwitch
                    variant="compact"
                    role="switch"
                    aria-label="Prefer subscription upstreams"
                    checked={hasSubscriptionPreference}
                    onChange={toggleSubscriptionPreference}
                    aria-busy={subscriptionPreferencePending || undefined}
                    disabled={isChainMetadataLoading || routerWriteBlocked}
                  />
                </div>
              </div>
            ) : null}

            <div>
              <div className="text-body font-medium text-text mb-2">
                When multiple upstreams qualify, pick
              </div>
              <TerminalStrategyRadioGroup
                name="strategy"
                value={strategy}
                disabled={terminalWriteBlocked}
                isPending={updateTerminalStrategy.isPending}
                pendingValue={pendingStrategy}
                onSelect={setStrategy}
              />
            </div>
          </div>
        )}

        {activeTab === 'advanced' && (
          <div role="tabpanel" className="space-y-4">
            {entries.length === 0 && (
              <p className="text-body-sm text-text-muted">
                No filters — requests go straight to the terminal step.
              </p>
            )}

            {isChainBusy && (
              <div
                role="status"
                className="flex items-center gap-2 text-caption text-text-faint"
              >
                <Spinner className="w-3 h-3" />
                {insert.isPending
                  ? 'Adding filter...'
                  : del.isPending
                    ? 'Removing filter...'
                    : 'Reordering steps...'}
              </div>
            )}

            <BasePopover.Root
              open={pickerOpen}
              onOpenChange={(open) => {
                if (!open && insert.isPending) return;
                setPickerOpen(open);
              }}
            >
              {/* Chain steps are flat rows on the ground, one 1px line between. */}
              <ul
                ref={listRef}
                className={cx(entries.length > 0 && 'border-t border-row')}
              >
                {entries.map((e, idx) => {
                  const reg = registry.data?.entries.find(
                    (r) => r.id === e.wasm_registry_id,
                  );
                  return (
                    // Narrow sections stack "Step N" over the name so the
                    // name and purpose get the width the step column held.
                    <li
                      key={e.id}
                      className="flex items-center gap-3 py-3 border-b border-row @max-md:grid @max-md:grid-cols-[minmax(0,1fr)_auto] @max-md:gap-x-2 @max-md:gap-y-0.5"
                      data-key={e.id}
                    >
                      <div className="text-caption tabular-nums text-text-faint w-12 shrink-0 @max-md:col-start-1 @max-md:row-start-1 @max-md:w-auto">
                        Step {idx + 1}
                      </div>
                      <div className="flex-1 min-w-0 @max-md:col-start-1 @max-md:row-start-2">
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            className="truncate rounded-sm text-body font-medium text-text underline decoration-border-strong underline-offset-2 transition-colors hover:decoration-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-md:-my-2.5 max-md:py-2.5"
                            onClick={() => setDetailPlugin(reg ?? null)}
                          >
                            {reg?.name ?? e.wasm_registry_id}
                          </button>
                        </div>
                        <div className="text-body text-text-muted truncate mt-0.5 @max-md:line-clamp-2 @max-md:whitespace-normal">
                          {reg?.metadata?.purpose ??
                            'User-uploaded filter (no description supplied).'}
                        </div>
                      </div>
                      <div className="flex items-center gap-1 shrink-0 @max-md:col-start-2 @max-md:row-span-2 @max-md:row-start-1">
                        <IconButton
                          label="Move filter up"
                          onClick={() => moveUp(idx)}
                          disabled={idx === 0 || routerWriteBlocked}
                        >
                          <ArrowUp />
                        </IconButton>
                        <IconButton
                          label="Move filter down"
                          onClick={() => moveDown(idx)}
                          disabled={
                            idx === entries.length - 1 || routerWriteBlocked
                          }
                        >
                          <ArrowDown />
                        </IconButton>
                        <IconButton
                          label="Remove filter"
                          onClick={() => removeFilter(e.id, e.revision)}
                          className="hover:text-danger-text"
                          disabled={routerWriteBlocked}
                        >
                          {deletingEntryId === e.id ? (
                            <Spinner className="text-danger-text" />
                          ) : (
                            <Trash2 />
                          )}
                        </IconButton>
                      </div>
                    </li>
                  );
                })}

                <BasePopover.Trigger
                  disabled={routerWriteBlocked}
                  nativeButton={false}
                  render={
                    <li
                      className={cx(
                        entries.length > 0 && 'mt-3',
                        'flex items-center justify-center p-3 border border-dashed border-subtle-strong rounded-sm transition-colors',
                        isChainBusy
                          ? 'control-disabled cursor-progress'
                          : principalWritePending
                            ? 'control-disabled'
                            : 'hover:bg-overlay-2 cursor-pointer',
                      )}
                      data-key="add-filter-placeholder"
                      onClick={(e) => e.stopPropagation()}
                    />
                  }
                >
                  {insert.isPending ? (
                    <div className="flex items-center gap-2">
                      <Spinner className="w-4 h-4" />
                      <span className="text-body font-medium">Adding...</span>
                    </div>
                  ) : (
                    <div
                      className={cx(
                        'flex items-center gap-2',
                        !routerWriteBlocked &&
                          'text-text-muted hover:text-text',
                      )}
                    >
                      <Plus className="w-4 h-4" />
                      <span className="text-body font-medium">Add filter</span>
                    </div>
                  )}
                </BasePopover.Trigger>
              </ul>

              <div className="flex flex-col gap-3 mt-5 border-t border-row pt-4">
                <div className="flex items-center gap-3">
                  <div className="w-12 text-caption text-text-faint shrink-0 flex items-center gap-1">
                    <ChevronDown className="w-3 h-3" aria-hidden="true" />
                    Final
                  </div>
                  <div className="flex-1 min-w-0">
                    <div className="text-body font-medium text-text truncate">
                      Terminal step
                    </div>
                  </div>
                </div>
                <div className="@md:pl-15">
                  <TerminalStrategyRadioGroup
                    name="term-strategy"
                    value={strategy}
                    disabled={routerWriteBlocked}
                    isPending={updateTerminalStrategy.isPending}
                    pendingValue={pendingStrategy}
                    onSelect={setStrategy}
                  />
                </div>
              </div>
              <BasePopover.Portal>
                <BasePopover.Positioner
                  align="start"
                  className="z-50"
                  sideOffset={4}
                >
                  <BasePopover.Popup
                    className="glass-strong w-64 rounded-md z-50 p-1"
                    onClick={(e) => e.stopPropagation()}
                  >
                    {registry.data?.entries
                      .filter((p) => pluginSupportsSlot(p, 'router'))
                      .map((p) => {
                        const inChain = entries.some(
                          (e) => e.wasm_registry_id === p.id,
                        );
                        const isInserting = insertingPluginId === p.id;
                        const disabled = inChain || routerWriteBlocked;

                        return (
                          <button
                            key={p.id}
                            className={cx(
                              'w-full text-left px-2 py-1.5 rounded-sm text-body flex flex-col gap-0.5',
                              'hover:bg-overlay-2 disabled:control-disabled',
                              isInserting && 'cursor-progress',
                            )}
                            disabled={disabled}
                            onClick={() => addFilter(p.id)}
                          >
                            <div className="flex items-center justify-between">
                              <span
                                className={cx(
                                  'font-medium',
                                  disabled ? 'text-text-faint' : 'text-text',
                                )}
                              >
                                {p.name}
                              </span>
                              {isInserting ? (
                                <Spinner className="w-3 h-3 text-text-faint" />
                              ) : inChain ? (
                                <span className="text-caption text-text-faint">
                                  Already in chain
                                </span>
                              ) : null}
                            </div>
                            <span className="text-caption text-text-faint truncate">
                              {p.metadata?.purpose ?? 'Custom filter'}
                            </span>
                          </button>
                        );
                      })}
                  </BasePopover.Popup>
                </BasePopover.Positioner>
              </BasePopover.Portal>
            </BasePopover.Root>
          </div>
        )}
      </div>

      <PluginDetailDrawer
        plugin={detailPlugin}
        open={detailPlugin !== null}
        onOpenChange={(open) => {
          if (!open) setDetailPlugin(null);
        }}
      />
    </DetailSection>
  );
}

function ShapeSlotEditor({ principalId }: { principalId: string }) {
  const canEdit = useOrdinaryPermission()('plugin_chains:update');
  const slot = 'shape';
  const chain = usePluginChain(principalId, slot);
  const registry = usePluginRegistry();
  const insert = useInsertChainEntry();
  const del = useDeleteChainEntry();
  const principalWritePending = usePrincipalWritePending(principalId) > 0;

  const entries = useMemo(
    () => [...(chain.data?.entries ?? [])].sort((a, b) => a.order - b.order),
    [chain.data],
  );

  const activeEntry = entries[0];
  const hasMultiple = entries.length > 1;

  const [mutatingId, setMutatingId] = useState<string | null>(null);
  const shapeWritePending =
    mutatingId !== null || insert.isPending || del.isPending;
  const shapeWriteBlocked =
    !canEdit || shapeWritePending || principalWritePending;

  const handleSelect = async (pluginId: string | null) => {
    if (shapeWriteBlocked) return;
    const currentPluginId = activeEntry?.wasm_registry_id ?? null;
    if (pluginId === currentPluginId) return;

    setMutatingId(pluginId ?? 'none');

    try {
      let currentEntries = entries;
      let retryCount = 0;

      while (retryCount < 2) {
        try {
          for (const entry of currentEntries) {
            await del.mutateAsync({ id: entry.id, revision: entry.revision });
          }

          if (pluginId) {
            await insert.mutateAsync({
              pid: principalId,
              body: { slot, wasm_registry_id: pluginId, order: 100 },
            });
          }

          const pluginName =
            registry.data?.entries.find((e) => e.id === pluginId)?.name ??
            pluginId;
          toast.success(
            pluginId ? `Shape set to ${pluginName}` : 'Shape disabled',
          );
          break;
        } catch (err) {
          const error = err as {
            status?: number;
            message?: string;
            error?: string;
          };
          const isConflict =
            error?.status === 409 ||
            error?.message?.includes('revision_conflict') ||
            error?.message?.includes('slot_singleton') ||
            error?.error === 'slot_singleton';
          if (isConflict && retryCount === 0) {
            retryCount++;
            const freshChain = await chain.refetch();
            currentEntries = [...(freshChain.data?.entries ?? [])].sort(
              (a, b) => a.order - b.order,
            );
            continue;
          }
          throw err;
        }
      }
    } catch (err) {
      const error = err as { message?: string };
      toast.error(
        `Failed to update shape: ${error.message || 'Unknown error'}`,
      );
    } finally {
      setMutatingId(null);
    }
  };

  const candidates = registry.data?.entries ?? [];

  return (
    <DetailSection
      span="full"
      title={
        <span className="inline-flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1.5">
            Shape
            <HelpIcon
              label="Shape slot info"
              text="Transforms requests and responses; inherits the router dialect when None is selected."
            />
          </span>
          {hasMultiple && (
            <Hint label="Database invariant violated: multiple shape entries detected. Selecting a new option will clear them.">
              <Badge tone="warn">Multiple entries detected</Badge>
            </Hint>
          )}
        </span>
      }
      action={undefined}
    >
      <div>
        <BaseRadioGroup
          className="space-y-2"
          aria-busy={shapeWritePending || undefined}
          name="shape-slot"
          onValueChange={(nextValue) => {
            void handleSelect(nextValue === 'none' ? null : nextValue);
          }}
          render={<ul />}
          value={activeEntry?.wasm_registry_id ?? 'none'}
        >
          <SlotRadioCard
            value="none"
            name="None"
            desc="Inherits the dialect returned by the router (typically provider-direct)."
            isActive={!activeEntry}
            isMutating={mutatingId === 'none'}
            disabled={shapeWriteBlocked}
          />
          {candidates
            .filter((p) => pluginSupportsSlot(p, 'shape'))
            .map((p) => (
              <SlotRadioCard
                key={p.id}
                value={p.id}
                name={p.name}
                desc={p.label || 'Custom shape plugin'}
                isActive={activeEntry?.wasm_registry_id === p.id}
                isMutating={mutatingId === p.id}
                disabled={shapeWriteBlocked}
              />
            ))}
        </BaseRadioGroup>
      </div>
    </DetailSection>
  );
}

// Below a 42rem section the key table reflows into one card per key, the same
// DOM restyled: checkbox, label and revoke on the first line, the key ID under
// the label, then last 4 · issued · last used (and "Revoked") as a caption.
// `!` beats the Table's `[&_td:first-child]` / `[&_td:last-child]` insets.
const API_KEY_PHONE_HIDE = '@max-2xl:hidden';
const API_KEY_PHONE_ROW =
  '@max-2xl:flex @max-2xl:h-auto @max-2xl:flex-wrap @max-2xl:items-center @max-2xl:gap-x-3 @max-2xl:gap-y-0.5 @max-2xl:py-2 @max-2xl:pl-4 @max-2xl:pr-1';
const API_KEY_PHONE_CELL = {
  select: '@max-2xl:order-1 @max-2xl:w-4 @max-2xl:p-0!',
  label:
    '@max-2xl:order-2 @max-2xl:min-w-0 @max-2xl:flex-1 @max-2xl:truncate @max-2xl:p-0! @max-2xl:font-medium',
  action: '@max-2xl:order-3 @max-2xl:-my-2 @max-2xl:p-0!',
  keyId:
    '@max-2xl:order-4 @max-2xl:basis-full @max-2xl:truncate @max-2xl:p-0! @max-2xl:pl-7!',
  last4: '@max-2xl:order-5 @max-2xl:p-0! @max-2xl:pl-7!',
  fact: '@max-2xl:order-5 @max-2xl:p-0! @max-2xl:text-caption @max-2xl:text-text-muted',
} as const;

const API_KEY_SKELETON_CELL_CLASSES = [
  'px-3 w-10',
  'px-3',
  `px-3 ${API_KEY_PHONE_HIDE}`,
  `px-3 ${API_KEY_PHONE_HIDE}`,
  `px-3 ${API_KEY_PHONE_HIDE}`,
  `px-3 ${API_KEY_PHONE_HIDE}`,
  `px-3 ${API_KEY_PHONE_HIDE}`,
  'px-2 w-10',
] as const;

const API_KEY_SKELETON_CLASSES = [
  'w-4',
  'w-24',
  'w-48',
  'w-12',
  'w-20',
  'w-20',
  'w-16',
  'w-4',
] as const;

const API_KEY_CHECKBOX_CLASS =
  'size-4 cursor-pointer align-middle accent-[var(--color-accent)] disabled:cursor-not-allowed focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1';
const API_KEY_CHECKBOX_HIT_CLASS =
  'inline-flex cursor-pointer @max-2xl:-m-3 @max-2xl:p-3';

/** How a key is named in bulk confirm copy: its last 4, else its ID. */
function apiKeyTail(key: { key_id: string; last_4: string }): string {
  return key.last_4 ? `···${key.last_4}` : key.key_id;
}

export function ApiKeysCard({ principal }: { principal: Principal }) {
  const can = useOrdinaryPermission();
  const canIssue = can('principal_keys:issue');
  const canRevoke = can('principal_keys:revoke');
  const status = useStatus();
  const proxyKeysDisabled = status.data?.proxy_keys_disabled === true;
  const keys = usePrincipalKeys(principal.id);
  const issue = useIssueKey();
  const revoke = useRevokeKey();
  // Same revoke endpoint, but failures skip the global per-request toast:
  // bulk revoke reports every failed key in one summary toast instead.
  const bulkRevoke = useRevokeKey({ inlineError: true });
  const queryClient = useQueryClient();
  const { copy } = useCopyButton();
  const [issueOpen, setIssueOpen] = useState(false);
  const [label, setLabel] = useState('');
  const [issued, setIssued] = useState<{
    plaintext_key: string;
    key_id: string;
  } | null>(null);
  const [pendingRevoke, setPendingRevoke] = useState<{
    key_id: string;
    label: string;
  } | null>(null);
  const [hoveredKeyId, setHoveredKeyId] = useState<string | null>(null);
  const [focusedKeyId, setFocusedKeyId] = useState<string | null>(null);
  const [selectedKeyIds, setSelectedKeyIds] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const [bulkConfirmOpen, setBulkConfirmOpen] = useState(false);
  // Snapshot of the keys the open bulk dialog names, so its copy stays intact
  // through the close transition after the selection is cleared.
  const [bulkTargets, setBulkTargets] = useState<
    { key_id: string; last_4: string }[]
  >([]);
  const [bulkPending, setBulkPending] = useState(false);
  // Issuance mints a plaintext key the server can never show again, so a
  // duplicate request from one synchronous burst of clicks would strand a live
  // secret nobody can read; revoke is the matching destructive one-shot. React
  // Query only publishes `isPending` on the next render, which lands too late
  // for that burst, so these refs latch each request until it settles. That is
  // specific to these one-time-secret writes, not a rule for every mutation.
  const issueInFlight = React.useRef(false);
  const revokeInFlight = React.useRef(false);
  const issuePending = issue.isPending;
  const revokePending = revoke.isPending || bulkPending;

  const activeKeys = (keys.data?.keys ?? []).filter(
    (k) => !k.revoked_at_unix_secs,
  );
  // Selection only ever covers keys that are still active; a key revoked
  // elsewhere drops out of the count without a stale entry lingering.
  const selectedKeys = activeKeys.filter((k) => selectedKeyIds.has(k.key_id));
  const allActiveSelected =
    activeKeys.length > 0 && selectedKeys.length === activeKeys.length;
  const someActiveSelected = selectedKeys.length > 0 && !allActiveSelected;

  const toggleKeySelected = (keyId: string) => {
    setSelectedKeyIds((prev) => {
      const next = new Set(prev);
      if (next.has(keyId)) next.delete(keyId);
      else next.add(keyId);
      return next;
    });
  };

  const toggleAllActive = () => {
    setSelectedKeyIds(
      allActiveSelected ? new Set() : new Set(activeKeys.map((k) => k.key_id)),
    );
  };

  const submitIssue = () => {
    if (proxyKeysDisabled || issueInFlight.current || issuePending) return;
    issueInFlight.current = true;
    issue.mutate(
      { id: principal.id, label },
      {
        onSuccess: (res) => setIssued(res),
        onSettled: () => {
          issueInFlight.current = false;
        },
      },
    );
  };

  const submitRevoke = () => {
    if (!pendingRevoke || revokeInFlight.current || revokePending) return;
    revokeInFlight.current = true;
    revoke.mutate(
      { id: principal.id, key_id: pendingRevoke.key_id },
      {
        // The dialog stays mounted until the server acknowledges. Only success
        // clears the target, so a failure keeps the key in context for a retry.
        onSuccess: () => {
          toast.success('Key revoked');
          setPendingRevoke(null);
        },
        onSettled: () => {
          revokeInFlight.current = false;
        },
      },
    );
  };

  const submitBulkRevoke = async () => {
    if (revokeInFlight.current || revokePending) return;
    const targets = bulkTargets;
    if (targets.length === 0) return;
    revokeInFlight.current = true;
    setBulkPending(true);
    try {
      const results = await Promise.allSettled(
        targets.map((k) =>
          bulkRevoke.mutateAsync({ id: principal.id, key_id: k.key_id }),
        ),
      );
      const failed = targets.filter(
        (_, idx) => results[idx]?.status === 'rejected',
      );
      const revokedCount = targets.length - failed.length;
      if (failed.length === 0) {
        toast.success(
          revokedCount === 1 ? 'Key revoked' : `${revokedCount} keys revoked`,
        );
      } else {
        toast.error(
          `Revoked ${revokedCount} of ${targets.length} keys. Failed: ${failed.map(apiKeyTail).join(', ')}`,
        );
      }
    } finally {
      revokeInFlight.current = false;
      setBulkPending(false);
      setSelectedKeyIds(new Set());
      setBulkConfirmOpen(false);
      void queryClient.invalidateQueries({
        queryKey: qk.principalKeys(principal.id),
      });
    }
  };

  const bulkCount = selectedKeys.length;
  const hasRevokedKeys = (keys.data?.keys ?? []).some((k) =>
    Boolean(k.revoked_at_unix_secs),
  );
  const showStatusColumn =
    hasRevokedKeys || (proxyKeysDisabled && activeKeys.length > 0);
  const skeletonCellClasses = showStatusColumn
    ? API_KEY_SKELETON_CELL_CLASSES
    : [
        ...API_KEY_SKELETON_CELL_CLASSES.slice(0, 6),
        API_KEY_SKELETON_CELL_CLASSES[7],
      ];
  const skeletonClasses = showStatusColumn
    ? API_KEY_SKELETON_CLASSES
    : [...API_KEY_SKELETON_CLASSES.slice(0, 6), API_KEY_SKELETON_CLASSES[7]];

  const issueKeyButton = (
    <Button
      size="sm"
      disabled={proxyKeysDisabled}
      iconLeft={<KeyRound className="w-3 h-3" />}
      onClick={() => {
        if (!proxyKeysDisabled) setIssueOpen(true);
      }}
    >
      Issue key
    </Button>
  );

  return (
    <DetailSection
      span="full"
      title="Proxy keys"
      titleAddon={
        proxyKeysDisabled ? (
          <span className="inline-flex flex-wrap items-center gap-1.5">
            <Badge tone="warn">
              <Ban className="size-3" aria-hidden="true" />
              Disabled by config
            </Badge>
            <HelpIcon
              tone="warn"
              label="Proxy keys disabled info"
              text="Server configuration sets proxy_keys.disabled = true. Existing proxy keys are blocked without being revoked, and new keys cannot be issued."
            />
          </span>
        ) : undefined
      }
      action={
        <div className="flex flex-wrap items-center gap-2">
          <Link
            to="/connect"
            search={proxyKeysDisabled ? {} : { auth: 'static' }}
            className={cx(
              buttonClassName('ghost', 'sm'),
              'text-accent-text hover:text-accent-text',
            )}
          >
            <span>Setup in Connect</span>
            <ArrowUpRight className="size-3.5" aria-hidden="true" />
          </Link>
          {canRevoke && bulkCount > 0 ? (
            <Button
              size="sm"
              variant="danger"
              disabled={revokePending}
              onClick={() => {
                setBulkTargets(selectedKeys);
                setBulkConfirmOpen(true);
              }}
            >
              Revoke selected ({bulkCount})
            </Button>
          ) : null}
          {canIssue ? (
            proxyKeysDisabled ? (
              <Hint label="Proxy keys are disabled by server configuration (proxy_keys.disabled = true).">
                <span className="inline-flex">{issueKeyButton}</span>
              </Hint>
            ) : (
              issueKeyButton
            )
          ) : null}
        </div>
      }
    >
      {proxyKeysDisabled ? (
        <Notice
          tone="warning"
          title="Proxy keys are disabled"
          className="mb-3"
          action={
            <Link
              to="/settings"
              search={{
                category: 'identity',
                field: 'proxy_keys.disabled',
                q: undefined,
              }}
              className={buttonClassName('secondary', 'sm')}
            >
              <span>Open setting</span>
              <ArrowUpRight className="size-3.5" aria-hidden="true" />
            </Link>
          }
        >
          Static proxy-key authentication and new key issuance are blocked by
          server configuration (
          <code className="font-mono text-data">
            proxy_keys.disabled = true
          </code>
          ). Existing keys are preserved without being revoked.
        </Notice>
      ) : null}
      {isPermissionDenied(keys.error) ? (
        <PermissionState headingLevel={3} />
      ) : (
        <div
          className={cx(
            'glass rounded-md overflow-x-auto',
            keys.isLoading && 'min-h-32',
          )}
          data-testid="api-keys-table-slot"
        >
          <Table className="@max-2xl:block @2xl:whitespace-nowrap">
            <TableHead className="@max-2xl:block">
              <tr className="@max-2xl:flex">
                <TableHeadCell className="w-10 @max-2xl:flex @max-2xl:h-10 @max-2xl:w-full @max-2xl:items-center @max-2xl:gap-3 @max-2xl:after:content-['Select_all']">
                  <label className={API_KEY_CHECKBOX_HIT_CLASS}>
                    <input
                      type="checkbox"
                      aria-label="Select all active keys"
                      className={API_KEY_CHECKBOX_CLASS}
                      checked={allActiveSelected}
                      ref={(el) => {
                        if (el) el.indeterminate = someActiveSelected;
                      }}
                      disabled={
                        !canRevoke || activeKeys.length === 0 || revokePending
                      }
                      onChange={toggleAllActive}
                    />
                  </label>
                </TableHeadCell>
                <TableHeadCell className={API_KEY_PHONE_HIDE}>
                  Label
                </TableHeadCell>
                <TableHeadCell className={API_KEY_PHONE_HIDE}>
                  Key ID
                </TableHeadCell>
                <TableHeadCell className={API_KEY_PHONE_HIDE}>
                  Last 4
                </TableHeadCell>
                <TableHeadCell
                  className={cx(API_KEY_PHONE_HIDE, '@2xl:text-right')}
                >
                  Issued
                </TableHeadCell>
                <TableHeadCell
                  className={cx(API_KEY_PHONE_HIDE, '@2xl:text-right')}
                >
                  Last used
                </TableHeadCell>
                {showStatusColumn ? (
                  <TableHeadCell className={API_KEY_PHONE_HIDE}>
                    Status
                  </TableHeadCell>
                ) : null}
                <TableHeadCell className={cx('w-10', API_KEY_PHONE_HIDE)}>
                  <span className="sr-only">Actions</span>
                </TableHeadCell>
              </tr>
            </TableHead>
            <tbody className="@max-2xl:block">
              {keys.isLoading ? (
                Array.from({ length: 3 }).map((_, i) => (
                  <SkeletonRow
                    key={i}
                    cols={showStatusColumn ? 8 : 7}
                    cellClassNames={skeletonCellClasses}
                    skeletonClassNames={skeletonClasses}
                  />
                ))
              ) : keys.data?.keys.length ? (
                keys.data.keys.map((k) => {
                  const revoked = Boolean(k.revoked_at_unix_secs);
                  const blockedByConfig = !revoked && proxyKeysDisabled;
                  const rowHovered = hoveredKeyId === k.key_id;
                  const rowFocused = focusedKeyId === k.key_id;
                  return (
                    <TableRow
                      key={k.key_id}
                      onMouseEnter={
                        blockedByConfig
                          ? () => setHoveredKeyId(k.key_id)
                          : undefined
                      }
                      onMouseLeave={
                        blockedByConfig
                          ? () =>
                              setHoveredKeyId((prev) =>
                                prev === k.key_id ? null : prev,
                              )
                          : undefined
                      }
                      onPointerEnter={
                        blockedByConfig
                          ? () => setHoveredKeyId(k.key_id)
                          : undefined
                      }
                      onPointerLeave={
                        blockedByConfig
                          ? () =>
                              setHoveredKeyId((prev) =>
                                prev === k.key_id ? null : prev,
                              )
                          : undefined
                      }
                      className={cx(
                        API_KEY_PHONE_ROW,
                        revoked && 'text-text-faint',
                        blockedByConfig &&
                          'bg-overlay-1 hover:bg-overlay-2 text-text-disabled',
                      )}
                    >
                      <TableCell
                        className={cx('w-10', API_KEY_PHONE_CELL.select)}
                      >
                        {!revoked ? (
                          // Phone cards: the label pads the 16px box out to a
                          // 40px target without moving it.
                          <label className={API_KEY_CHECKBOX_HIT_CLASS}>
                            <input
                              type="checkbox"
                              aria-label={`Select key ${k.label ? `${k.label} (${k.key_id})` : k.key_id}`}
                              className={API_KEY_CHECKBOX_CLASS}
                              checked={selectedKeyIds.has(k.key_id)}
                              disabled={revokePending}
                              onChange={() => toggleKeySelected(k.key_id)}
                            />
                          </label>
                        ) : null}
                      </TableCell>
                      <TableCell
                        className={cx(
                          API_KEY_PHONE_CELL.label,
                          blockedByConfig && 'text-text-disabled',
                        )}
                      >
                        {k.label ?? <EmptyValue label="No label" />}
                      </TableCell>
                      <TableCell
                        mono
                        className={cx(
                          API_KEY_PHONE_CELL.keyId,
                          blockedByConfig && 'text-text-disabled',
                        )}
                      >
                        {k.key_id}
                      </TableCell>
                      <TableCell
                        mono
                        className={cx(
                          blockedByConfig
                            ? 'text-text-disabled'
                            : 'text-text-muted',
                          API_KEY_PHONE_CELL.last4,
                        )}
                      >
                        {k.last_4 ? (
                          `···${k.last_4}`
                        ) : (
                          <EmptyValue label="Unknown" />
                        )}
                      </TableCell>
                      <TableCell
                        className={cx(
                          API_KEY_PHONE_CELL.fact,
                          '@2xl:text-right tabular-nums text-text-faint',
                          "@max-2xl:before:content-['Issued_']",
                        )}
                      >
                        <RelativeTime
                          compact
                          ts={new Date(k.issued_at_unix_secs * 1000)}
                        />
                      </TableCell>
                      <TableCell
                        className={cx(
                          API_KEY_PHONE_CELL.fact,
                          '@2xl:text-right tabular-nums',
                          blockedByConfig
                            ? 'text-text-faint'
                            : 'text-text-muted',
                          "@max-2xl:before:content-['Used_']",
                        )}
                      >
                        <RelativeTime
                          compact
                          ts={
                            k.last_used_at_unix_secs
                              ? new Date(k.last_used_at_unix_secs * 1000)
                              : null
                          }
                        />
                      </TableCell>
                      {showStatusColumn ? (
                        <TableCell
                          className={
                            revoked || blockedByConfig
                              ? API_KEY_PHONE_CELL.fact
                              : API_KEY_PHONE_HIDE
                          }
                        >
                          {revoked ? (
                            <StatusBadge tone="neutral" label="Revoked" />
                          ) : blockedByConfig ? (
                            <BasePopover.Root
                              open={rowHovered || rowFocused}
                              onOpenChange={(open, eventDetails) => {
                                if (!open) {
                                  if (eventDetails.reason === 'trigger-press') {
                                    setFocusedKeyId((prev) =>
                                      prev === k.key_id ? null : prev,
                                    );
                                    return;
                                  }
                                  setHoveredKeyId((prev) =>
                                    prev === k.key_id ? null : prev,
                                  );
                                  setFocusedKeyId((prev) =>
                                    prev === k.key_id ? null : prev,
                                  );
                                }
                              }}
                            >
                              <BasePopover.Trigger
                                render={
                                  <button
                                    type="button"
                                    onFocus={() => setFocusedKeyId(k.key_id)}
                                    onBlur={() =>
                                      setFocusedKeyId((prev) =>
                                        prev === k.key_id ? null : prev,
                                      )
                                    }
                                    onClick={() => setFocusedKeyId(k.key_id)}
                                    aria-label={`Proxy key ${k.label ? `${k.label} (${k.key_id})` : k.key_id} blocked status`}
                                    className="relative inline-flex min-h-5 items-center gap-1 rounded-sm border border-dashed border-warn/50 bg-warn/12 px-1.5 text-caption font-medium text-warn-text cursor-help after:absolute after:content-[''] max-md:after:-inset-2.5 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
                                  />
                                }
                              >
                                <Ban className="size-3" aria-hidden="true" />
                                <span>Blocked</span>
                              </BasePopover.Trigger>
                              <BasePopover.Portal>
                                <BasePopover.Positioner
                                  className="z-50 pointer-events-none"
                                  side="top"
                                  sideOffset={6}
                                >
                                  <BasePopover.Popup
                                    initialFocus={false}
                                    finalFocus={false}
                                    className="pointer-events-none max-w-xs rounded-sm border border-subtle-strong bg-bg-sub px-2.5 py-2 text-caption text-text shadow-overlay"
                                  >
                                    Blocked by server config (
                                    <code className="font-mono text-data">
                                      proxy_keys.disabled = true
                                    </code>
                                    ). Authentication with this key is blocked,
                                    but the key is not revoked and will work
                                    again if re-enabled.
                                  </BasePopover.Popup>
                                </BasePopover.Positioner>
                              </BasePopover.Portal>
                            </BasePopover.Root>
                          ) : (
                            <span className="sr-only">Active</span>
                          )}
                        </TableCell>
                      ) : null}
                      <TableCell
                        className={cx(
                          'py-1 text-right',
                          API_KEY_PHONE_CELL.action,
                        )}
                      >
                        {!revoked ? (
                          <IconButton
                            className="hover:text-danger-text"
                            label={`Revoke key ${k.label ? `${k.label} (${k.key_id})` : k.key_id}`}
                            disabled={!canRevoke || revokePending}
                            onClick={() =>
                              setPendingRevoke({
                                key_id: k.key_id,
                                label: k.label ?? k.key_id,
                              })
                            }
                          >
                            <Trash2
                              className="w-3.5 h-3.5"
                              aria-hidden="true"
                            />
                          </IconButton>
                        ) : null}
                      </TableCell>
                    </TableRow>
                  );
                })
              ) : (
                <tr className="@max-2xl:block">
                  <td
                    colSpan={showStatusColumn ? 8 : 7}
                    className="px-4 py-8 text-center @max-2xl:block"
                  >
                    <p className="text-body text-text-muted">
                      No proxy keys issued.
                    </p>
                  </td>
                </tr>
              )}
            </tbody>
          </Table>
        </div>
      )}

      {/*
        The issued plaintext cannot be recovered once this dialog closes, so it
        refuses every implicit dismissal (Escape, backdrop, X) until the
        operator acknowledges the key with Done.
      */}
      <Modal
        open={issueOpen && (canIssue || issued !== null)}
        onOpenChange={(o) => {
          setIssueOpen(o);
          if (!o) {
            setLabel('');
            setIssued(null);
          }
        }}
        preventDismiss={issuePending || issued !== null}
        title={issued ? 'Proxy key issued' : 'Issue proxy key'}
        footer={
          issued ? (
            <Button
              variant="primary"
              onClick={() => {
                setIssueOpen(false);
                setLabel('');
                setIssued(null);
              }}
            >
              Done
            </Button>
          ) : (
            <>
              <Button
                disabled={issuePending}
                onClick={() => setIssueOpen(false)}
              >
                Cancel
              </Button>
              <Button
                variant="primary"
                loading={issuePending}
                onClick={submitIssue}
              >
                {issuePending ? 'Issuing...' : 'Issue'}
              </Button>
            </>
          )
        }
      >
        {issued ? (
          <div className="space-y-3">
            <p className="text-body text-text-muted">
              Copy the key now. It will not be shown again, so this dialog stays
              open until you choose Done.
            </p>
            <div className="flex items-center gap-2">
              <code className="well flex-1 p-2 font-mono text-data text-text break-all">
                {issued.plaintext_key}
              </code>
              <Button
                size="sm"
                iconLeft={<Copy className="w-3 h-3" />}
                onClick={() => copy(issued.plaintext_key)}
              >
                Copy
              </Button>
            </div>
            <div className="well rounded-sm p-3 space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-caption font-medium text-text-muted">
                  Save to local mode-0600 file for Connect prompts
                </span>
                <Button
                  size="sm"
                  iconLeft={<Copy className="w-3 h-3" />}
                  onClick={() =>
                    copy(
                      `umask 077 && mkdir -p "$HOME/.config/cc-lb" && printf '%s' '${issued.plaintext_key}' > "$HOME/.config/cc-lb/proxy-key"`,
                      'Save command',
                    )
                  }
                >
                  Copy save cmd
                </Button>
              </div>
              <pre className="overflow-x-auto rounded-sm border border-subtle bg-input-bg px-2.5 py-2 font-mono text-data text-text-muted">
                <code>
                  {`umask 077 && mkdir -p "$HOME/.config/cc-lb" && printf '%s' '${issued.plaintext_key}' > "$HOME/.config/cc-lb/proxy-key"`}
                </code>
              </pre>
              <div className="flex justify-end">
                <Link
                  to="/connect"
                  search={{ auth: 'static' }}
                  onClick={() => {
                    setIssueOpen(false);
                    setLabel('');
                    setIssued(null);
                  }}
                  className={cx(
                    buttonClassName('ghost', 'sm'),
                    'text-accent-text hover:text-accent-text',
                  )}
                >
                  <span>Continue in Connect</span>
                  <ArrowUpRight className="size-3.5" aria-hidden="true" />
                </Link>
              </div>
            </div>
          </div>
        ) : (
          <Field label="Label">
            <input
              className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
              value={label}
              onChange={(e) => setLabel(e.target.value)}
              placeholder="laptop, ci, prod-app"
              disabled={issuePending}
            />
          </Field>
        )}
      </Modal>

      <ConfirmDialog
        open={canRevoke && pendingRevoke !== null}
        onOpenChange={(o) => {
          if (!o) setPendingRevoke(null);
        }}
        title="Revoke proxy key?"
        description={
          pendingRevoke ? (
            <>
              Key{' '}
              <span className="font-medium text-text">
                {pendingRevoke.label}
              </span>{' '}
              will stop authenticating new requests immediately.
            </>
          ) : null
        }
        confirmLabel="Revoke"
        destructive
        pending={revokePending}
        closeOnConfirm={false}
        onConfirm={submitRevoke}
      />

      <ConfirmDialog
        open={canRevoke && bulkConfirmOpen}
        onOpenChange={setBulkConfirmOpen}
        title={
          bulkTargets.length === 1
            ? 'Revoke 1 key?'
            : `Revoke ${bulkTargets.length} keys?`
        }
        description={
          <>
            Clients using{' '}
            <span className="font-medium text-text">
              {bulkTargets.map(apiKeyTail).join(', ')}
            </span>{' '}
            will get 401 immediately.
          </>
        }
        confirmLabel="Revoke"
        destructive
        pending={bulkPending}
        closeOnConfirm={false}
        onConfirm={() => {
          void submitBulkRevoke();
        }}
      />
    </DetailSection>
  );
}

function CreatePrincipalModal({
  open,
  onOpenChange,
  onCreated,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated?: (id: string) => void;
}) {
  const create = useCreatePrincipal();
  const createInFlight = React.useRef(false);
  const [name, setName] = useState('');
  const [kind, setKind] = useState<'machine' | 'human' | 'admin'>('human');
  const [defaultLimits, setDefaultLimits] = useState<PrincipalDefaultLimit[]>(
    [],
  );
  const [showLimits, setShowLimits] = useState(false);
  const creating = create.isPending;
  const reset = () => {
    setName('');
    setKind('human');
    setDefaultLimits([]);
    setShowLimits(false);
  };
  // A close request is only honoured when nothing is in flight; the draft is
  // discarded with the dialog so a cancelled form never resurfaces half-filled.
  const requestClose = () => {
    if (createInFlight.current || creating) return;
    onOpenChange(false);
    reset();
  };
  const submitCreate = () => {
    if (createInFlight.current || creating) return;
    createInFlight.current = true;
    create.mutate(
      { name, kind, default_limits: defaultLimits },
      {
        onSuccess: (created) => {
          toast.success('Principal created');
          onCreated?.(created.id);
          onOpenChange(false);
          reset();
        },
        onSettled: () => {
          createInFlight.current = false;
        },
      },
    );
  };
  return (
    <Modal
      open={open}
      preventDismiss={creating}
      onOpenChange={(o) => {
        if (!o) {
          requestClose();
          return;
        }
        onOpenChange(true);
      }}
      title="New principal"
      footer={
        <>
          <Button disabled={creating} onClick={requestClose}>
            Cancel
          </Button>
          <Button
            variant="primary"
            disabled={!name.trim()}
            loading={creating}
            onClick={submitCreate}
          >
            {creating ? 'Creating...' : 'Create'}
          </Button>
        </>
      }
    >
      <div className="space-y-5">
        <Field label="Name" required>
          <input
            className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="engineering-shared"
            disabled={creating}
          />
        </Field>
        <Field label="Kind" required>
          <Select
            className="w-full"
            disabled={creating}
            value={kind}
            onChange={(next) => setKind(next as typeof kind)}
            options={[
              { value: 'human', label: 'Human' },
              { value: 'machine', label: 'Machine' },
              { value: 'admin', label: 'Admin' },
            ]}
          />
        </Field>
        <div className="flex flex-col gap-2">
          <button
            type="button"
            aria-expanded={showLimits}
            onClick={() => setShowLimits((v) => !v)}
            className="inline-flex min-h-8 max-md:min-h-10 items-center justify-between rounded-sm border border-subtle px-3 py-2 text-left text-label text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
          >
            <span>
              Default limits (optional
              {defaultLimits.length > 0 ? ` · ${defaultLimits.length}` : ''})
            </span>
            <ChevronRight
              aria-hidden="true"
              strokeWidth={1.75}
              className={cx(
                'size-3 shrink-0 transition-transform duration-150',
                showLimits && 'rotate-90',
              )}
            />
          </button>
          {showLimits ? (
            <LimitsEditor
              value={defaultLimits}
              onChange={setDefaultLimits}
              disabled={creating}
            />
          ) : null}
        </div>
        <DefaultPluginChainsSummary
          editAction={
            <Link
              to="/plugins"
              search={{
                plugin: undefined,
                action: undefined,
                tab: 'defaults',
              }}
              aria-disabled={creating || undefined}
              onClick={(e) => {
                if (creating) {
                  e.preventDefault();
                  return;
                }
                requestClose();
              }}
              className={cx(SECTION_LINK_CLASS, creating && 'control-disabled')}
            >
              <span>Edit defaults</span>
              <ArrowUpRight className="size-3.5" aria-hidden="true" />
            </Link>
          }
        />
      </div>
    </Modal>
  );
}

function PrincipalFederationCard({ principal }: { principal: Principal }) {
  const canUnlink = useOrdinaryPermission()('federation_identities:delete');
  const status = useStatus();
  const proxyKeysDisabled = status.data?.proxy_keys_disabled === true;
  const rulesQuery = useFederationRules();
  const issuersQuery = useFederationIssuers();
  const identitiesQuery = useFederationIdentities(principal.id);
  const unlinkMutation = useUnlinkFederationIdentity();
  const [pendingUnlink, setPendingUnlink] =
    useState<FederationExternalIdentity | null>(null);

  const issuerById = useMemo(() => {
    const map = new Map<string, FederationIssuer>();
    for (const issuer of issuersQuery.data?.issuers ?? []) {
      map.set(issuer.id, issuer);
    }
    return map;
  }, [issuersQuery.data?.issuers]);

  const targetRules = useMemo(
    () =>
      (rulesQuery.data?.rules ?? []).filter(
        (rule) =>
          rule.mapping_mode === 'explicit_principal' &&
          rule.target_principal_id === principal.id,
      ),
    [rulesQuery.data?.rules, principal.id],
  );
  const identities = identitiesQuery.data?.identities ?? [];
  const federationQueries = [rulesQuery, identitiesQuery, issuersQuery];
  const allDenied = federationQueries.every((query) =>
    isPermissionDenied(query.error),
  );
  const partiallyDenied =
    !allDenied &&
    federationQueries.some((query) => isPermissionDenied(query.error));
  const hasError = federationQueries.some(
    (query) => query.isError && !isPermissionDenied(query.error),
  );
  const isInitialLoading =
    !hasError &&
    !allDenied &&
    !partiallyDenied &&
    ((identitiesQuery.isLoading && identitiesQuery.data === undefined) ||
      (rulesQuery.isLoading && rulesQuery.data === undefined));

  const confirmUnlink = () => {
    if (!pendingUnlink) return;
    const target = pendingUnlink;
    unlinkMutation.mutate(target.id, {
      onSuccess: () => {
        toast.success(`Unlinked ${target.subject}`);
        setPendingUnlink(null);
      },
      onError: () => {
        toast.error('Failed to unlink federated identity');
      },
    });
  };

  const disabledRuleCount = targetRules.filter((rule) => {
    const issuer = issuerById.get(rule.issuer_id);
    return !rule.enabled || (issuer !== undefined && !issuer.enabled);
  }).length;
  const shouldAutoExpandRules = disabledRuleCount > 0 || proxyKeysDisabled;
  const [rulesOpen, setRulesOpen] = useState(shouldAutoExpandRules);
  const prevPrincipalIdRef = useRef(principal.id);
  const prevAutoExpandRef = useRef(shouldAutoExpandRules);
  useEffect(() => {
    if (prevPrincipalIdRef.current !== principal.id) {
      prevPrincipalIdRef.current = principal.id;
      prevAutoExpandRef.current = shouldAutoExpandRules;
      setRulesOpen(shouldAutoExpandRules);
      return;
    }
    if (shouldAutoExpandRules && !prevAutoExpandRef.current) {
      setRulesOpen(true);
    }
    prevAutoExpandRef.current = shouldAutoExpandRules;
  }, [principal.id, shouldAutoExpandRules]);

  return (
    <DetailSection
      span="full"
      title="Federation"
      titleAddon={
        <span className="inline-flex flex-wrap items-center gap-1.5">
          <HelpIcon
            label="Federation info"
            text="OIDC mapping rules targeting this principal (explicit_principal) and linked external identities created via jit_human sign-ins."
          />
          {!isInitialLoading && !hasError && !allDenied && !partiallyDenied ? (
            <Badge tone="neutral">
              {targetRules.length} {targetRules.length === 1 ? 'rule' : 'rules'}{' '}
              · {identities.length}{' '}
              {identities.length === 1 ? 'identity' : 'identities'}
            </Badge>
          ) : null}
          {disabledRuleCount > 0 ? (
            <Badge tone="warn">
              {disabledRuleCount} disabled{' '}
              {disabledRuleCount === 1 ? 'rule' : 'rules'}
            </Badge>
          ) : null}
        </span>
      }
      action={
        <Link to="/federation" className={SECTION_LINK_CLASS}>
          <span>Manage in Federation</span>
          <ArrowUpRight className="size-3.5" aria-hidden="true" />
        </Link>
      }
    >
      {allDenied ? (
        <PermissionState headingLevel={3} />
      ) : isInitialLoading ? (
        <div className="space-y-2">
          <Skeleton className="h-9" />
          <Skeleton className="h-9" />
        </div>
      ) : !hasError &&
        !partiallyDenied &&
        targetRules.length === 0 &&
        identities.length === 0 ? null : (
        <div className="space-y-4">
          {hasError ? (
            <Notice
              tone="danger"
              title="Failed to load federation state"
              action={
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() =>
                    void Promise.all(
                      federationQueries
                        .filter((query) => !isPermissionDenied(query.error))
                        .map((query) => query.refetch()),
                    )
                  }
                >
                  Retry
                </Button>
              }
            >
              Could not load federation rules or linked external identities.
            </Notice>
          ) : null}
          {partiallyDenied ? <PermissionState headingLevel={3} /> : null}

          {targetRules.length > 0 ? (
            <details
              open={rulesOpen}
              onToggle={(e) => setRulesOpen(e.currentTarget.open)}
              className="group space-y-2"
              data-testid="principal-federation-rules"
            >
              <summary className="inline-flex cursor-pointer list-none items-center gap-1.5 text-label text-text-muted hover:text-text">
                <ChevronRight
                  className="size-3.5 transition-transform group-open:rotate-90"
                  aria-hidden="true"
                />
                <span>Targeting rules ({targetRules.length})</span>
              </summary>
              <div className="@container glass rounded-md overflow-x-auto">
                <Table className="@max-2xl:block">
                  <TableHead className="@max-2xl:hidden">
                    <TableRow>
                      <TableHeadCell>Rule</TableHeadCell>
                      <TableHeadCell>Issuer</TableHeadCell>
                      <TableHeadCell>Match claims</TableHeadCell>
                      <TableHeadCell className="text-right">TTL</TableHeadCell>
                    </TableRow>
                  </TableHead>
                  <tbody className="@max-2xl:block">
                    {targetRules.map((rule) => {
                      const issuer = issuerById.get(rule.issuer_id);
                      const issuerLabel = issuer?.name ?? rule.issuer_id;
                      return (
                        <TableRow
                          key={rule.id}
                          className="@max-2xl:flex @max-2xl:h-auto @max-2xl:flex-wrap @max-2xl:items-start @max-2xl:gap-x-3 @max-2xl:gap-y-1.5 @max-2xl:p-4"
                        >
                          <TableCell className="@max-2xl:p-0! @max-2xl:order-1 @max-2xl:min-w-0 @max-2xl:flex-1">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="font-medium text-text break-all">
                                {rule.name}
                              </span>
                              {!rule.enabled ? (
                                <StatusBadge tone="neutral" label="Disabled" />
                              ) : null}
                            </div>
                            <div className="mt-0.5 font-mono text-caption text-text-muted break-all">
                              {rule.id}
                            </div>
                          </TableCell>
                          <TableCell className="@max-2xl:p-0! @max-2xl:order-3 @max-2xl:basis-full @max-2xl:min-w-0">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="text-body-sm text-text break-all">
                                {issuerLabel}
                              </span>
                              {issuer && !issuer.enabled ? (
                                <Badge tone="warn">Issuer disabled</Badge>
                              ) : null}
                            </div>
                            {issuer?.issuer_url ? (
                              <div className="mt-0.5 font-mono text-caption text-text-muted break-all">
                                {issuer.issuer_url}
                              </div>
                            ) : null}
                          </TableCell>
                          <TableCell className="@max-2xl:p-0! font-mono text-data text-text-muted break-all [overflow-wrap:anywhere] @max-2xl:order-4 @max-2xl:basis-full @max-2xl:min-w-0">
                            {summarizeRuleClaims(rule)}
                          </TableCell>
                          <TableCell className="@max-2xl:p-0! text-right tabular-nums text-body-sm text-text-muted @max-2xl:order-2 @max-2xl:shrink-0 @max-2xl:text-caption">
                            <span className="hidden @max-2xl:inline">TTL </span>
                            {rule.token_ttl_secs}s
                          </TableCell>
                        </TableRow>
                      );
                    })}
                  </tbody>
                </Table>
              </div>
            </details>
          ) : null}

          {identities.length > 0 ? (
            <div className="space-y-2">
              <h4 className="text-caption font-medium text-text-muted">
                Linked external identities
              </h4>
              <div className="@container glass rounded-md overflow-x-auto">
                <Table className="@max-2xl:block">
                  <TableHead className="@max-2xl:hidden">
                    <TableRow>
                      <TableHeadCell>Subject</TableHeadCell>
                      <TableHeadCell>Authority</TableHeadCell>
                      <TableHeadCell>Last seen</TableHeadCell>
                      <TableHeadCell className="text-right">
                        Actions
                      </TableHeadCell>
                    </TableRow>
                  </TableHead>
                  <tbody className="@max-2xl:block">
                    {identities.map((identity) => (
                      <TableRow
                        key={identity.id}
                        className="@max-2xl:flex @max-2xl:h-auto @max-2xl:flex-wrap @max-2xl:items-center @max-2xl:gap-x-3 @max-2xl:gap-y-1.5 @max-2xl:p-4"
                      >
                        <TableCell className="@max-2xl:p-0! @max-2xl:order-1 @max-2xl:min-w-0 @max-2xl:flex-1">
                          <div className="font-mono text-data text-text break-all">
                            {identity.subject}
                          </div>
                          {identity.email_snapshot ? (
                            <div className="text-caption text-text-muted break-all">
                              {identity.email_snapshot}
                            </div>
                          ) : null}
                        </TableCell>
                        <TableCell className="@max-2xl:p-0! font-mono text-data text-text-muted @max-2xl:order-3 @max-2xl:basis-full @max-2xl:break-all">
                          {identity.authority}
                        </TableCell>
                        <TableCell className="@max-2xl:p-0! @max-2xl:order-4 @max-2xl:basis-full @max-2xl:text-caption @max-2xl:text-text-muted">
                          <span className="hidden @max-2xl:inline">
                            Last seen{' '}
                          </span>
                          <RelativeTime
                            ts={identity.last_seen_unix_secs * 1000}
                            compact
                          />
                        </TableCell>
                        <TableCell className="@max-2xl:p-0! text-right @max-2xl:order-2 @max-2xl:shrink-0">
                          <Button
                            size="sm"
                            variant="danger"
                            iconLeft={<Unlink />}
                            disabled={!canUnlink}
                            onClick={() => setPendingUnlink(identity)}
                          >
                            Unlink
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </tbody>
                </Table>
              </div>
            </div>
          ) : null}
        </div>
      )}

      <ConfirmDialog
        open={canUnlink && Boolean(pendingUnlink)}
        onOpenChange={(open) => {
          if (!open && !unlinkMutation.isPending) setPendingUnlink(null);
        }}
        title="Unlink external identity"
        description={
          pendingUnlink
            ? `Unlink (${pendingUnlink.authority}, ${pendingUnlink.subject}) from ${principal.name}?`
            : undefined
        }
        confirmLabel="Unlink"
        destructive
        pending={unlinkMutation.isPending}
        closeOnConfirm={false}
        onConfirm={confirmUnlink}
      />
    </DetailSection>
  );
}
