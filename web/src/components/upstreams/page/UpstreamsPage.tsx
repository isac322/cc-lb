import { type LinkProps, useRouter } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { ChevronLeft, Plus } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { reportFailure } from '../../../lib/errors';
import { usePageRange } from '../../../lib/hooks/usePageRange';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { PROVIDER_FAMILIES, providerOf } from '../../../lib/providers';
import {
  type Upstream,
  useCreateUpstreamLink,
  useUpstreams,
  useUsage,
} from '../../../lib/queries';
import type { UpstreamState } from '../../../lib/upstreamState';
import { upstreamTypeWords } from '../../../lib/upstreamType';
import { NO_USAGE, usageTotals } from '../../../lib/usageTotals';
import {
  BillingNotice,
  billingGap,
  scopeBilling,
} from '../../../overview/BillingNotice';
import { useShellTitle } from '../../layout/shellTitle';
import { UpstreamsListEmpty } from '../../onboarding/ListEmptyStates';
import { focusDetailTitle } from '../../ui/DetailPane';
import {
  applyEntityListView,
  EntityList,
  type EntityListViewConfig,
} from '../../ui/EntityList';
import { LoadFailure } from '../../ui/LoadFailure';
import { NoMatches } from '../../ui/NoMatches';
import { NoticeDetails } from '../../ui/NoticeDetails';
import {
  DocumentFrame,
  SplitFrame,
  type SplitLayout,
  useSplitLayout,
} from '../../ui/PageFrame';
import { PermissionState } from '../../ui/PermissionState';
import { Button, EmptyState, Notice, Skeleton } from '../../ui/primitives';
import { useDetailSwapFocus } from '../../ui/useDetailSwapFocus';
import {
  UpstreamConnectDialog,
  type UpstreamConnectTarget,
} from '../connect/UpstreamConnectDialog';
import { DetailView, DetailViewSkeleton } from './DetailView';
import { LimitsNotice } from './LimitsNotice';
import {
  facetCounts,
  groupLabels,
  matchesFacets,
  upstreamOrders,
  upstreamSearchText,
} from './listModel';
import {
  facetsOf,
  type UpstreamSearch,
  type UpstreamSort,
  upstreamsRoute,
} from './search';
import { upstreamRow } from './UpstreamRow';
import { hasSortColumn, UpstreamsTable } from './UpstreamsTable';
import { UpstreamToolbar } from './UpstreamToolbar';
import { useListCredits } from './useListCredits';
import { useQuotaLatest } from './useQuotaLatest';
import { useRetryUsage } from './useRetryUsage';

const NO_FACETS = {
  filter: 'all',
  status: 'all',
  auth: 'all',
  providerFilter: 'all',
} as const satisfies Partial<UpstreamSearch>;

const stateId = (state: UpstreamState) => state.upstream.id;

/** Another upstream on this page, with the filters and the view kept. */
const linkTo = (selectedId: string): LinkProps => ({
  to: '/upstreams',
  search: (previous) => ({ ...previous, selectedId, request: undefined }),
});

/**
 * One way back per place that opened another in its stead: closing returns to
 * the history entry it came from, however many tabs were visited since, so the
 * browser's Back never reopens what was just closed.
 */
function useWayBack(view: string) {
  const router = useRouter();
  const opened = useRef<{ index: number; view: string } | null>(null);
  const here = () => router.history.location.state.__TSR_index;
  return {
    mark: () => {
      opened.current = { index: here(), view };
    },
    /** False when there is no such entry, or its filters were changed since. */
    goBack: () => {
      const from = opened.current;
      opened.current = null;
      if (!from || from.view !== view || here() <= from.index) return false;
      router.history.go(from.index - here());
      return true;
    },
  };
}

/** The connect dialog and everything that opens it. */
function useConnectFlow(onCreated: (id: string) => void) {
  const can = useOrdinaryPermission();
  const mayCreate = can('upstreams:create');
  const mayReconnect = can('upstream_credentials:update');
  const { action, wifIdentity, wifProvider } = upstreamsRoute.useSearch();
  const navigate = upstreamsRoute.useNavigate();
  const createLink = useCreateUpstreamLink();
  const [target, setTarget] = useState<UpstreamConnectTarget | null>(null);
  const handled = useRef(false);
  useEffect(() => {
    if (action !== 'new') {
      handled.current = false;
      return;
    }
    if (handled.current) return;
    handled.current = true;
    if (mayCreate) {
      setTarget({
        mode: 'create',
        ...(wifIdentity ? { initialWifIdentityId: wifIdentity } : {}),
        ...(wifProvider ? { initialProvider: wifProvider } : {}),
      });
    }
    void navigate({
      replace: true,
      search: (previous) => ({
        ...previous,
        action: undefined,
        wifIdentity: undefined,
        wifProvider: undefined,
      }),
    });
  }, [action, mayCreate, navigate, wifIdentity, wifProvider]);

  const createLinked = (
    source: Upstream,
    initialCredentialMode: 'wif' | 'api_key',
  ) =>
    setTarget({
      mode: 'create',
      initialProvider: providerOf(source.kind),
      initialCredentialMode,
      linkFromUpstream: { id: source.id, name: source.name },
    });

  const dialog = (
    <UpstreamConnectDialog
      target={
        (target?.mode === 'reconnect' ? mayReconnect : mayCreate)
          ? target
          : null
      }
      onClose={(unfinished) => {
        setTarget(null);
        // It waits for its key in the list, so show it.
        if (unfinished) onCreated(unfinished.id);
      }}
      onCreated={async (created) => {
        const source =
          target?.mode === 'create' ? target.linkFromUpstream : undefined;
        if (source) {
          try {
            await createLink.mutateAsync({
              sourceId: source.id,
              body: {
                target_upstream_id: created.id,
                relation: 'subscription_credits',
              },
            });
            toast.success(`${created.name} linked to ${source.name}`);
          } catch (error) {
            reportFailure(
              `${created.name} was added, but not linked to ${source.name}`,
              error,
            );
          }
        }
        onCreated(created.id);
      }}
    />
  );
  return {
    mayCreate,
    dialog,
    open: target !== null,
    create: () => setTarget({ mode: 'create' }),
    reconnect: (upstream: Upstream) =>
      setTarget({ mode: 'reconnect', upstream }),
    createLinked,
  };
}

export function UpstreamsPage() {
  const can = useOrdinaryPermission();
  const mayReadAccount = can('upstreams:read') && can('upstreams:read_account');
  const search = upstreamsRoute.useSearch();
  const navigate = upstreamsRoute.useNavigate();
  const measured = useSplitLayout();
  const comparing = search.compare === true;
  // No upstream need be open for the next page to show a linked range.
  usePageRange();

  const inventory = useUpstreams();
  const { byId, limitsPending, billing, settling } = useUpstreamStates();
  const states = useMemo(() => [...byId.values()], [byId]);
  const limitsFailed = useQuotaLatest().failed;
  const creditsOf = useListCredits();
  const usageQ = useUsage('7d', 'hour', 'upstream', undefined, 'totals');
  const usage = useMemo(
    () =>
      usageQ.data
        ? new Map(
            usageQ.data.series.map(({ key, buckets }) => [
              key,
              usageTotals(buckets),
            ]),
          )
        : undefined,
    [usageQ.data],
  );

  const query = search.q ?? '';
  const sort: UpstreamSort = search.sort ?? 'attention';
  const facets = useMemo(() => facetsOf(search), [search]);
  const narrowed =
    facets.status !== 'all' ||
    facets.auth !== 'all' ||
    facets.provider !== 'all';
  const providers = useMemo(
    () =>
      PROVIDER_FAMILIES.filter((id) =>
        states.some((state) => state.provider === id),
      ),
    [states],
  );
  const found = useMemo(() => {
    const config: EntityListViewConfig<UpstreamState, 'all', UpstreamSort> = {
      searchText: (state) => upstreamSearchText(state, mayReadAccount),
      alwaysShowToolbar: true,
      defaultFilter: 'all',
      filters: { all: () => true },
      sorts: upstreamOrders(usage),
    };
    return applyEntityListView(
      states,
      { q: query, filter: 'all', sort },
      config,
    );
  }, [states, query, sort, usage, mayReadAccount]);
  const counts = useMemo(
    () => facetCounts(found.visible, facets),
    [found, facets],
  );
  const result = useMemo(
    () => ({
      ...found,
      visible: found.visible.filter((state) => matchesFacets(state, facets)),
      narrowed: found.narrowed || narrowed,
    }),
    [found, facets, narrowed],
  );

  // `resetScroll: false`: scroll restoration would snap the list back to its
  // top on every selection.
  const patch = useCallback(
    (next: Partial<UpstreamSearch>, replace = false) =>
      void navigate({
        replace,
        resetScroll: false,
        search: (previous) => ({ ...previous, ...next }),
      }),
    [navigate],
  );
  const change = useCallback(
    (next: Partial<UpstreamSearch>) => patch(next, true),
    [patch],
  );
  const { selectedId } = search;
  const selected = selectedId ? byId.get(selectedId) : undefined;
  useShellTitle(null, selected?.upstream.name);
  const openId = selected?.upstream.id;
  const view = JSON.stringify([query, sort, facets, search.column]);
  const detailWay = useWayBack(view);
  const compareWay = useWayBack(view);
  const select = (id: string) => {
    if (id === selectedId) return;
    if (!selectedId) detailWay.mark();
    patch({ selectedId: id, request: undefined });
  };
  // One just added is never hidden by the filters it does not match.
  const [createdId, setCreatedId] = useState<string | null>(null);
  useEffect(() => {
    if (createdId === null || !byId.has(createdId)) return;
    setCreatedId(null);
    if (!result.visible.some(({ upstream }) => upstream.id === createdId)) {
      change({ q: '', ...NO_FACETS });
    }
  }, [createdId, byId, result, change]);
  const [landingId, setLandingId] = useState<string | null>(null);
  const connect = useConnectFlow((id) => {
    setCreatedId(id);
    setLandingId(id);
    select(id);
  });
  // Its opener is gone where the detail takes the list's place, so focus goes
  // to the new upstream once the dialog has let go of it.
  useEffect(() => {
    if (landingId === null || connect.open || openId !== landingId) return;
    const timer = setTimeout(() => {
      setLandingId(null);
      focusDetailTitle(landingId);
    }, 0);
    return () => clearTimeout(timer);
  }, [landingId, connect.open, openId]);
  // A link to an upstream that is gone says so; it never opens another one.
  // The one being deleted here is no such link.
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const missing =
    selectedId !== undefined &&
    !selected &&
    selectedId !== deletingId &&
    inventory.data !== undefined;
  const leave = () => {
    if (detailWay.goBack()) return;
    patch({ selectedId: undefined, request: undefined }, true);
  };
  // Beside the list the detail is never blank. Groups follow readings, so
  // wait for them; an earlier pick would then sort away from the top.
  // While one is being deleted, its place is taken by `afterDelete`.
  const autoSelect =
    !comparing &&
    measured.sideBySide &&
    (deletingId === null || deletingId !== selectedId);
  const firstId = result.visible[0]?.upstream.id;
  useEffect(() => {
    if (!autoSelect || inventory.isLoading || limitsPending) return;
    if (!selected && !missing && firstId) {
      patch({ selectedId: firstId, request: undefined }, true);
    }
  }, [
    autoSelect,
    inventory.isLoading,
    limitsPending,
    selected,
    missing,
    firstId,
    patch,
  ]);

  // Switching between list and table removes the pressed button: focus goes to
  // the one that leads back.
  const backRef = useRef<HTMLButtonElement>(null);
  const compareRef = useRef<HTMLButtonElement>(null);
  const wasComparing = useRef(comparing);
  useEffect(() => {
    if (wasComparing.current === comparing) return;
    wasComparing.current = comparing;
    const active = document.activeElement;
    if (active && active !== document.body) return;
    (comparing ? backRef : compareRef).current?.focus({ preventScroll: true });
  }, [comparing]);
  // After it: the button that leads back comes before the detail's title.
  useDetailSwapFocus(openId);

  // Back from a detail that replaced the table: return to its row.
  const openedFromTable = useRef<string | null>(null);
  // The one below takes the place of a deleted one, and the focus with it.
  const afterDelete = (id: string) => {
    const ids = result.visible.map(stateId);
    const at = ids.indexOf(id);
    const next = ids[at + 1] ?? ids[at - 1];
    openedFromTable.current = next ?? null;
    if (layout.sideBySide && next) {
      patch({ selectedId: next, request: undefined }, true);
      focusDetailTitle(next);
    } else leave();
  };
  const retryUsage = useRetryUsage();
  const billingChecks = {
    ...scopeBilling(billing, undefined, byId),
    retry: retryUsage,
  };
  // As on Overview: a count that grows as answers arrive would be wrong twice.
  const settled = !settling && billingChecks.pending.length === 0;
  const showTable = comparing && !selected && !missing;

  const denied = isPermissionDenied(inventory.error);
  const failed = inventory.isError && !denied;
  const retry = () => void inventory.refetch();
  const unavailable = denied ? <PermissionState /> : undefined;
  const notLoaded = failed && inventory.data === undefined;
  const staleNotice =
    failed && !notLoaded ? (
      <LoadFailure
        stale
        what="upstreams"
        error={inventory.error}
        retrying={inventory.isFetching}
        onRetry={retry}
      />
    ) : null;

  const addButton =
    connect.mayCreate && !unavailable ? (
      <Button
        variant="primary"
        iconLeft={<Plus />}
        className="shrink-0"
        onClick={connect.create}
      >
        Add upstream
      </Button>
    ) : null;
  const toolbar = (wide: boolean) => (
    <UpstreamToolbar
      query={query}
      facets={facets}
      sort={sort}
      byColumn={wide && hasSortColumn(result.visible, search.column)}
      providers={providers}
      counts={settled ? counts : { ...counts, action: undefined }}
      action={wide ? undefined : addButton}
      wide={wide}
      onChange={change}
    />
  );
  const empty = notLoaded ? (
    <LoadFailure
      what="upstreams"
      error={inventory.error}
      retrying={inventory.isFetching}
      onRetry={retry}
    />
  ) : (
    <UpstreamsListEmpty
      onCreate={connect.mayCreate ? connect.create : undefined}
    />
  );
  const clear = () => change({ q: '', ...NO_FACETS });
  // One column while there is nothing to open beside the list.
  const alone =
    !!unavailable ||
    (!inventory.isLoading && !notLoaded && states.length === 0);
  const layout: SplitLayout =
    comparing || alone
      ? { frameRef: measured.frameRef, sideBySide: false }
      : measured;

  if (showTable) {
    const loading = inventory.isLoading;
    const ready = !unavailable && !loading;
    return (
      <>
        <DocumentFrame title="Upstreams" data-testid="upstreams-compare">
          {unavailable}
          {staleNotice}
          {ready && !notLoaded ? (
            <BillingNotice billing={billingChecks} />
          ) : null}
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
              <SdkButton
                ref={backRef}
                type="button"
                className="press -ml-1 flex min-h-11 w-fit items-center gap-1 rounded-sm px-1 text-body text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-8"
                onClick={() => {
                  if (!compareWay.goBack()) patch({ compare: false }, true);
                }}
              >
                <ChevronLeft className="size-4" strokeWidth={1.75} /> All
                upstreams
              </SdkButton>
              {ready && !notLoaded ? (
                <p className="text-body-sm text-text-faint tabular-nums">
                  {`${states.length} ${states.length === 1 ? 'upstream' : 'upstreams'}`}
                </p>
              ) : null}
              <div className="ml-auto">{addButton}</div>
            </div>
            {ready && states.length > 0 ? toolbar(true) : null}
          </div>
          {loading ? (
            <div aria-hidden="true" className="flex flex-col gap-3">
              {Array.from({ length: 6 }, (_, index) => (
                <Skeleton key={index} className="h-12 w-full" />
              ))}
            </div>
          ) : null}
          {ready && states.length === 0 ? empty : null}
          {ready && states.length > 0 ? (
            <div className="flex flex-col gap-8">
              <LimitsNotice
                stale={states.some(({ limits }) => limits.length > 0)}
              />
              {result.visible.length === 0 ? (
                <NoMatches
                  noun="upstreams"
                  query={query}
                  filtered={narrowed}
                  onClear={clear}
                />
              ) : (
                <UpstreamsTable
                  states={result.visible}
                  pending={limitsPending && !limitsFailed}
                  usage={usage}
                  returnTo={openedFromTable.current}
                  column={search.column}
                  onSort={(column) => change({ column })}
                  linkTo={linkTo}
                  onOpen={(id, from = id) => {
                    openedFromTable.current = from;
                    focusDetailTitle(id);
                    select(id);
                  }}
                />
              )}
            </div>
          ) : null}
        </DocumentFrame>
        {connect.dialog}
      </>
    );
  }

  const purpose = (
    <div className="flex flex-col gap-3">
      {staleNotice}
      {/* The pane is too narrow for an action beside the text. */}
      <div className="empty:hidden *:flex-col! *:items-start!">
        {billingChecks.failed.length > 0 ? (
          <Notice title={billingGap(billingChecks)}>
            <div className="flex items-start gap-3">
              <div className="min-w-0 flex-1">
                <NoticeDetails>
                  {`${billingChecks.failed.map(({ name }) => name).join(', ')} may have stopped serving.`}
                </NoticeDetails>
              </div>
              <Button size="sm" className="shrink-0" onClick={retryUsage}>
                Retry
              </Button>
            </div>
          </Notice>
        ) : (
          <BillingNotice billing={billingChecks} />
        )}
      </div>
      <button
        ref={compareRef}
        type="button"
        className="press touch-target min-h-6 w-fit rounded-xs text-body-sm font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        onClick={() => {
          compareWay.mark();
          patch({ compare: true, selectedId: undefined, request: undefined });
        }}
      >
        Compare limits
      </button>
      {inventory.isLoading ? (
        // Where it stands beside the search once the list is there.
        <div className="flex justify-end">{addButton}</div>
      ) : (
        toolbar(false)
      )}
    </div>
  );
  return (
    <SplitFrame layout={layout} detailOpen={!!selected || missing}>
      {comparing ? null : (
        <EntityList<UpstreamState, 'all', UpstreamSort>
          title="Upstreams"
          noun="upstreams"
          action={null}
          toolbarWhileLoading
          groupLabel={groupLabels(result.visible, sort)}
          loading={inventory.isLoading}
          totalCount={states.length}
          result={result}
          toolbar={{
            view: { q: query, filter: 'all', sort },
            filtered: narrowed,
            filterOptions: [],
            sortOptions: [],
            onViewChange: change,
            onClear: clear,
          }}
          toolbarSlot={
            inventory.isLoading || states.length > 0
              ? purpose
              : notLoaded
                ? addButton
                : null
          }
          getId={stateId}
          renderRow={(state) => {
            return upstreamRow(state, {
              type: upstreamTypeWords(state.upstream, mayReadAccount),
              credits: creditsOf(state),
              limitsPending: limitsPending && !limitsFailed,
              limitsFailed,
              used: usage && (usage.get(state.upstream.id) ?? NO_USAGE),
            });
          }}
          selectedId={selected?.upstream.id}
          rowLink={(state) => linkTo(state.upstream.id)}
          onSelect={select}
          empty={empty}
          unavailable={unavailable}
          skeletonTestId="upstream-list-loading-row"
        />
      )}
      {unavailable || (!layout.sideBySide && !selected && !missing) ? null : (
        <div
          key={selected?.upstream.id ?? 'none'}
          className="flex min-h-0 min-w-0 flex-1 flex-col"
          data-testid="upstream-detail-pane"
        >
          {selected ? (
            <DetailView
              upstream={selected.upstream}
              onBack={leave}
              onDeleted={() => afterDelete(selected.upstream.id)}
              onDeleting={(deleting) =>
                setDeletingId(deleting ? selected.upstream.id : null)
              }
              onConnect={() => connect.reconnect(selected.upstream)}
              onCreateAndLinkWif={(source) =>
                connect.createLinked(source, 'wif')
              }
              onCreateAndLinkApiKey={(source) =>
                connect.createLinked(source, 'api_key')
              }
            />
          ) : missing ? (
            <div className="px-4 pt-6 md:px-6 lg:px-7">
              <EmptyState
                headingLevel={2}
                title="This upstream no longer exists"
                description="Deleted, or the link is wrong."
                action={
                  <Button onClick={leave}>
                    {layout.sideBySide
                      ? 'Open the first upstream'
                      : 'All upstreams'}
                  </Button>
                }
              />
            </div>
          ) : inventory.isLoading || firstId ? (
            <DetailViewSkeleton />
          ) : states.length > 0 ? (
            <div className="px-7 pt-6">
              <EmptyState headingLevel={2} title="No upstream selected" />
            </div>
          ) : null}
        </div>
      )}
      {connect.dialog}
    </SplitFrame>
  );
}
