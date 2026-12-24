import { getRouteApi } from '@tanstack/react-router';
import { Plus } from 'lucide-react';
import { useContext, useEffect, useMemo, useState } from 'react';
import { isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { serverSentence } from '../../../lib/errors';
import { useShownRange } from '../../../lib/hooks/useShownRange';
import { useNumbers } from '../../../lib/numbers';
import { isIndeterminatePricing } from '../../../lib/pricingCompleteness';
import { type Principal, usePrincipals, useUsage } from '../../../lib/queries';
import { OpenSearchContext } from '../../layout/RouteStates';
import { PrincipalsListEmpty } from '../../onboarding/ListEmptyStates';
import {
  EntityList,
  type EntityListViewConfig,
  useEntityListView,
} from '../../ui/EntityList';
import { SplitFrame, useSplitLayout } from '../../ui/PageFrame';
import { PermissionState } from '../../ui/PermissionState';
import { Button, EmptyState, Notice, Skeleton } from '../../ui/primitives';
import { EmptyValue } from '../../ui/Table';
import { countOpenaiOauthCompatOverrides } from '../openai-oauth-compat/fields';
import { CreatePrincipalDialog } from './CreatePrincipalDialog';
import {
  isRestricted,
  KIND_LABEL,
  type KindFilter,
  type LegacyFilter,
  type PolicyFilter,
  type PrincipalSort,
  type PrincipalView,
  RANGE_LABEL,
  rangeStep,
  type StatusFilter,
} from './model';
import { PrincipalDetail, PrincipalDetailSkeleton } from './PrincipalDetail';
import {
  type PrincipalListFilters,
  PrincipalToolbar,
} from './PrincipalToolbar';
import { usageTotals } from './usageTotals';
import { useUsageRange } from './useUsageRange';

const route = getRouteApi('/principals');
const EMPTY: readonly Principal[] = [];
const principalId = (principal: Principal) => principal.id;

function compareNames(a: Principal, b: Principal): number {
  return a.name.localeCompare(b.name, undefined, {
    numeric: true,
    sensitivity: 'base',
  });
}

/** What sets this principal apart from an unrestricted one. */
function exceptions(principal: Principal): string[] {
  const facts: string[] = [];
  const limited = [
    principal.allowed_models.length > 0 ? 'models' : null,
    principal.allowed_upstreams.length > 0 ? 'upstreams' : null,
  ].filter((what) => what !== null);
  if (limited.length > 0) facts.push(`limited ${limited.join(', ')}`);
  if (principal.default_limits.length > 0) facts.push('capped');
  if (principal.cache_keepalive?.enabled) facts.push('keepalive');
  if (countOpenaiOauthCompatOverrides(principal.openai_oauth_compat) > 0) {
    facts.push('OpenAI overrides');
  }
  return facts;
}

export function PrincipalsPage() {
  const can = useOrdinaryPermission();
  const mayCreate = can('principals:create');
  const mayIssue = can('principal_keys:issue');
  const openSearch = useContext(OpenSearchContext);
  const numbers = useNumbers();
  const layout = useSplitLayout();
  const navigate = route.useNavigate();
  const search = route.useSearch();
  const { selectedId, action, dialog } = search;
  // The dialog lives on the keys tab, so a link to it needs no `view`.
  const view = dialog === 'issue-key' ? 'keys' : (search.view ?? 'cost');
  const legacy: LegacyFilter = search.filter;
  const status: StatusFilter =
    search.status === 'all' && (legacy === 'enabled' || legacy === 'disabled')
      ? legacy
      : search.status;
  const kind: KindFilter =
    search.kind === 'all' &&
    (legacy === 'human' || legacy === 'machine' || legacy === 'admin')
      ? legacy
      : search.kind;
  const policy: PolicyFilter = search.policy;
  const filters: PrincipalListFilters = {
    q: search.q,
    status,
    kind,
    policy,
    sort: search.sort,
  };

  const principals = usePrincipals();
  const all = principals.data?.principals ?? EMPTY;
  const { range } = useUsageRange();
  const usage = useUsage(
    range,
    rangeStep(range),
    'principal',
    undefined,
    'totals',
  );
  const shownRange = useShownRange(range, usage.isPlaceholderData);
  const totals = useMemo(
    () =>
      new Map(
        (usage.data?.series ?? []).map(({ key, buckets }) => [
          key,
          usageTotals(buckets),
        ]),
      ),
    [usage.data],
  );
  const usagePending = usage.data === undefined && usage.isPending;
  const [createOpen, setCreateOpen] = useState(false);

  const viewConfig = useMemo<
    EntityListViewConfig<Principal, 'all', PrincipalSort>
  >(
    () => ({
      searchText: (p) => [p.name, p.id, KIND_LABEL[p.kind], p.kind],
      defaultFilter: 'all',
      alwaysShowToolbar: all.length > 0,
      filters: {
        all: (p) =>
          (status === 'all' || p.enabled === (status === 'enabled')) &&
          (kind === 'all' || p.kind === kind) &&
          (policy !== 'restricted' || isRestricted(p)) &&
          (policy !== 'keepalive' || p.cache_keepalive?.enabled === true) &&
          (policy !== 'compat' ||
            countOpenaiOauthCompatOverrides(p.openai_oauth_compat) > 0),
      },
      sorts: {
        name: compareNames,
        cost: (a, b) =>
          (totals.get(b.id)?.cost ?? 0) - (totals.get(a.id)?.cost ?? 0) ||
          compareNames(a, b),
        active: (a, b) =>
          (totals.get(b.id)?.requests ?? 0) -
            (totals.get(a.id)?.requests ?? 0) || compareNames(a, b),
      },
    }),
    [status, kind, policy, totals, all.length],
  );
  const listed = useEntityListView(
    all,
    { q: search.q, filter: 'all', sort: search.sort },
    viewConfig,
  );
  const filtered = status !== 'all' || kind !== 'all' || policy !== 'all';
  const result = useMemo(
    () => ({ ...listed, narrowed: listed.narrowed || filtered }),
    [listed, filtered],
  );

  const selected = all.find((p) => p.id === selectedId) ?? null;
  // `resetScroll`: scroll restoration would return the list to its top.
  const select = (id: string | undefined, nextView: PrincipalView = view) =>
    void navigate({
      search: (previous) => ({
        ...previous,
        selectedId: id,
        view: id === undefined || nextView === 'cost' ? undefined : nextView,
      }),
      hash: '',
      resetScroll: false,
    });
  const changeView = (next: PrincipalView) =>
    void navigate({
      search: (previous) => ({
        ...previous,
        view: next === 'cost' ? undefined : next,
      }),
      hash: '',
      replace: true,
      resetScroll: false,
    });
  const changeFilters = (patch: Partial<PrincipalListFilters>) =>
    void navigate({
      search: (previous) => ({
        ...previous,
        ...filters,
        ...patch,
        filter: 'all' as const,
      }),
      replace: true,
      resetScroll: false,
    });

  const anyPrincipal = all.length > 0;
  useEffect(() => {
    if (!action) return;
    if (action === 'new') {
      if (mayCreate) setCreateOpen(true);
    } else {
      // The choice lists the principals, so it waits for them.
      if (principals.isLoading) return;
      if (mayIssue && anyPrincipal) openSearch?.('Issue key for ');
    }
    void navigate({
      search: (previous) => ({ ...previous, action: undefined }),
      replace: true,
    });
  }, [
    action,
    mayCreate,
    mayIssue,
    anyPrincipal,
    principals.isLoading,
    openSearch,
    navigate,
  ]);

  // Side by side, the detail is never blank: open the first listed row.
  const firstId = result.visible[0]?.id;
  const { sideBySide } = layout;
  // A link to a deleted principal must not open another one.
  const gone =
    selectedId !== undefined && !selected && principals.data !== undefined;
  useEffect(() => {
    if (principals.isLoading || selectedId || !firstId || !sideBySide) return;
    void navigate({
      search: (previous) => ({ ...previous, selectedId: firstId }),
      replace: true,
      resetScroll: false,
    });
  }, [principals.isLoading, selectedId, firstId, sideBySide, navigate]);

  const denied = isPermissionDenied(principals.error);
  const failed = principals.isError && !denied;
  const offCount = all.filter((p) => !p.enabled).length;
  const addButton =
    mayCreate && !denied && (all.length > 0 || principals.isLoading) ? (
      <Button
        id="btn-new-principal"
        variant="primary"
        iconLeft={<Plus aria-hidden="true" strokeWidth={1.75} />}
        aria-label="Add principal"
        onClick={() => setCreateOpen(true)}
      >
        Add
      </Button>
    ) : undefined;

  return (
    <SplitFrame layout={layout} detailOpen={selected !== null || gone}>
      <EntityList<Principal, 'all', PrincipalSort>
        title="Principals"
        noun="principals"
        action={addButton}
        loading={principals.isLoading}
        totalCount={all.length}
        result={result}
        toolbar={{
          view: { q: search.q, filter: 'all', sort: search.sort },
          filterOptions: [],
          sortOptions: [],
          onViewChange: () => {},
          onClear: () =>
            changeFilters({ q: '', status: 'all', kind: 'all', policy: 'all' }),
        }}
        toolbarSlot={
          <PrincipalToolbar
            filters={filters}
            offCount={offCount}
            range={shownRange}
            action={addButton}
            onChange={changeFilters}
          />
        }
        getId={principalId}
        renderRow={(p) => {
          const used = totals.get(p.id);
          const facts = [KIND_LABEL[p.kind], ...exceptions(p)].join(', ');
          const tags = p.enabled ? facts : `Off, ${facts.toLowerCase()}`;
          const period = RANGE_LABEL[shownRange];
          return {
            name: p.name,
            muted: !p.enabled,
            trailing: usagePending ? (
              <Skeleton as="span" className="inline-block h-3 w-12" />
            ) : usage.data === undefined ? (
              <EmptyValue label="Cost unavailable" />
            ) : !used?.requests ? (
              <EmptyValue label={`No requests in the ${period}`} />
            ) : isIndeterminatePricing(used.pricing.pricing_completeness) ? (
              <EmptyValue label="Price unknown" />
            ) : (
              <span>
                <span className="sr-only">Cost </span>
                {numbers.cost(used.cost)}
              </span>
            ),
            caption: (
              <span className="flex items-baseline justify-between gap-3">
                <span className="min-w-0">{tags}</span>
                {used?.requests ? (
                  <span
                    className="shrink-0 tabular-nums"
                    title={numbers.exact(used.requests)}
                  >
                    {numbers.compact(used.requests)}
                    <span className="sr-only">
                      {used.requests === 1 ? ' request' : ' requests'}
                    </span>
                  </span>
                ) : null}
              </span>
            ),
          };
        }}
        selectedId={selectedId}
        onSelect={select}
        empty={
          failed ? (
            <Notice
              tone="danger"
              title="Could not load principals"
              action={
                <Button onClick={() => void principals.refetch()}>Retry</Button>
              }
            >
              {serverSentence(principals.error)}
            </Notice>
          ) : (
            <PrincipalsListEmpty
              onCreate={mayCreate ? () => setCreateOpen(true) : undefined}
            />
          )
        }
        unavailable={denied ? <PermissionState /> : undefined}
        skeletonTestId="principal-list-skeleton"
      />
      {denied || (!selected && !gone && !sideBySide) ? null : (
        <div
          className="flex min-h-0 min-w-0 flex-1 flex-col"
          data-testid="principal-detail-pane"
        >
          {selected ? (
            <PrincipalDetail
              key={selected.id}
              principal={selected}
              view={view}
              onViewChange={changeView}
              issueKey={dialog === 'issue-key'}
              requests={
                usage.data === undefined
                  ? undefined
                  : (totals.get(selected.id)?.requests ?? 0)
              }
              requestsRange={shownRange}
              range={range}
              onBack={() => select(undefined)}
            />
          ) : gone ? (
            <div className="px-4 pt-4 md:px-6 md:pt-6 lg:px-7">
              <EmptyState
                headingLevel={2}
                title="This principal no longer exists"
                description="Deleted, or the link is wrong."
                action={
                  <Button onClick={() => select(undefined)}>
                    {sideBySide ? 'Open the first principal' : 'All principals'}
                  </Button>
                }
              />
            </div>
          ) : principals.isLoading || firstId ? (
            <PrincipalDetailSkeleton />
          ) : failed || all.length === 0 ? null : (
            <p className="px-7 pt-6 text-body text-text-muted">
              No principal matches the filter.
            </p>
          )}
        </div>
      )}
      <CreatePrincipalDialog
        open={createOpen && mayCreate && !denied}
        onClose={() => setCreateOpen(false)}
        onCreated={(id) => select(id, 'keys')}
      />
    </SplitFrame>
  );
}
