import { getRouteApi } from '@tanstack/react-router';
import { Plus } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useNumbers } from '../../../lib/numbers';
import { type Principal, usePrincipals, useUsage } from '../../../lib/queries';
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
  if (principal.allowed_models.length > 0) facts.push('selected models');
  if (principal.allowed_upstreams.length > 0) facts.push('selected upstreams');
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
  const numbers = useNumbers();
  const layout = useSplitLayout();
  const navigate = route.useNavigate();
  const search = route.useSearch();
  const { selectedId, action, dialog, view } = search;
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
  const requests = useMemo(() => {
    const byId = new Map<string, number>();
    for (const series of usage.data?.series ?? []) {
      let count = 0;
      for (const bucket of series.buckets) count += bucket.request_count ?? 0;
      byId.set(series.key, count);
    }
    return byId;
  }, [usage.data]);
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
        active: (a, b) =>
          (requests.get(b.id) ?? 0) - (requests.get(a.id) ?? 0) ||
          compareNames(a, b),
      },
    }),
    [status, kind, policy, requests, all.length],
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
  // The router's scroll restoration would otherwise return the list to its top
  // on every selection.
  const select = (id: string | undefined, nextView: PrincipalView = view) =>
    void navigate({
      search: (previous) => ({
        ...previous,
        selectedId: id,
        view: id === undefined ? 'policy' : nextView,
      }),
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

  useEffect(() => {
    if (action !== 'new') return;
    if (mayCreate) setCreateOpen(true);
    void navigate({
      search: (previous) => ({ ...previous, action: undefined }),
      replace: true,
    });
  }, [action, mayCreate, navigate]);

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
            total={all.length}
            offCount={offCount}
            range={range}
            action={addButton}
            onChange={changeFilters}
          />
        }
        getId={principalId}
        renderRow={(p) => {
          const count = requests.get(p.id) ?? 0;
          const facts = [KIND_LABEL[p.kind], ...exceptions(p)].join(', ');
          return {
            name: p.name,
            muted: !p.enabled,
            trailing: usagePending ? (
              <Skeleton as="span" className="inline-block h-3 w-8" />
            ) : usage.data === undefined ? (
              <EmptyValue label="Requests unavailable" />
            ) : count > 0 ? (
              <span title={numbers.exact(count)}>
                {numbers.compact(count)}
                <span className="sr-only">
                  {' '}
                  requests in the {RANGE_LABEL[range]}
                </span>
              </span>
            ) : (
              <EmptyValue label={`No requests in the ${RANGE_LABEL[range]}`} />
            ),
            caption: p.enabled ? facts : `Off, ${facts.toLowerCase()}`,
          };
        }}
        selectedId={selectedId}
        onSelect={select}
        empty={
          failed ? (
            <Notice
              tone="danger"
              title="Principals could not be loaded"
              action={
                <Button onClick={() => void principals.refetch()}>Retry</Button>
              }
            >
              {principals.error instanceof Error
                ? principals.error.message
                : null}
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
              issueKey={dialog === 'issue-key'}
              requests={
                usage.data === undefined
                  ? undefined
                  : (requests.get(selected.id) ?? 0)
              }
              range={range}
              onBack={() => select(undefined)}
            />
          ) : gone ? (
            <div className="px-4 pt-4 md:px-6 md:pt-6 lg:px-7">
              <EmptyState
                headingLevel={2}
                title="This principal no longer exists"
                description="It was deleted, or the link is wrong. Nothing is selected."
                action={
                  <Button onClick={() => select(undefined)}>
                    {sideBySide ? 'Open the first principal' : 'All principals'}
                  </Button>
                }
              />
            </div>
          ) : principals.isLoading || firstId ? (
            <PrincipalDetailSkeleton />
          ) : failed ? null : (
            <p className="px-7 pt-6 text-body text-text-muted">
              {all.length > 0
                ? 'No principal matches the filter.'
                : 'A principal opens here once you add one.'}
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
