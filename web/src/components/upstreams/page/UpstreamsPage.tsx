import { Plus } from 'lucide-react';
import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { useNumbers } from '../../../lib/numbers';
import { usePreviewVariant } from '../../../lib/previewVariants';
import { providerOf } from '../../../lib/providers';
import {
  type Upstream,
  useCreateUpstreamLink,
  useUpstreams,
  useUsage,
} from '../../../lib/queries';
import type { UpstreamState } from '../../../lib/upstreamState';
import { upstreamTypeWords } from '../../../lib/upstreamType';
import {
  BillingNotice,
  billingGap,
  scopeBilling,
} from '../../../overview/BillingNotice';
import { UpstreamsListEmpty } from '../../onboarding/ListEmptyStates';
import { focusDetailTitle } from '../../ui/DetailPane';
import {
  applyEntityListView,
  EntityList,
  type EntityListViewConfig,
} from '../../ui/EntityList';
import {
  DocumentFrame,
  SplitFrame,
  type SplitLayout,
  useSplitLayout,
} from '../../ui/PageFrame';
import { PermissionState } from '../../ui/PermissionState';
import { Button, EmptyState, Notice, Skeleton } from '../../ui/primitives';
import {
  UpstreamConnectDialog,
  type UpstreamConnectTarget,
} from '../connect/UpstreamConnectDialog';
import { DetailView, DetailViewSkeleton } from './DetailView';
import {
  facetCounts,
  groupLabels,
  matchesFacets,
  UPSTREAM_COMPARE,
  upstreamSearchText,
} from './listModel';
import { NoticeDetails } from './NoticeDetails';
import {
  facetsOf,
  type UpstreamSearch,
  type UpstreamSort,
  upstreamsRoute,
} from './search';
import { upstreamRow } from './UpstreamRow';
import { UpstreamsTable } from './UpstreamsTable';
import { UpstreamToolbar } from './UpstreamToolbar';
import { usage7dByUpstream } from './usage7d';
import { useListCredits } from './useListCredits';
import { useRetryUsage } from './useRetryUsage';

const PURPOSE =
  'The provider accounts and API keys that requests are sent through.';

const NO_FACETS = {
  filter: 'all',
  status: 'all',
  auth: 'all',
  providerFilter: 'all',
} as const satisfies Partial<UpstreamSearch>;

const stateId = (state: UpstreamState) => state.upstream.id;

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
      onClose={() => setTarget(null)}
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
            toast.success(`Linked to ${source.name}`);
          } catch (error) {
            toast.error(
              error instanceof Error
                ? `Created ${created.name}, but linking failed: ${error.message}`
                : `Created ${created.name}, but linking failed.`,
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
    create: () => setTarget({ mode: 'create' }),
    reconnect: (upstream: Upstream) =>
      setTarget({ mode: 'reconnect', upstream }),
    createLinked,
  };
}

function LoadError({
  error,
  onRetry,
  stale = false,
}: {
  error: Error | null;
  onRetry: () => void;
  stale?: boolean;
}) {
  return (
    <Notice
      tone={stale ? 'warning' : 'danger'}
      title={stale ? 'Could not refresh upstreams' : 'Could not load upstreams'}
      action={<Button onClick={onRetry}>Retry</Button>}
    >
      <p>
        {stale
          ? 'This is the last list that loaded.'
          : 'Your configuration is unchanged.'}
      </p>
      <NoticeDetails code={error?.message} />
    </Notice>
  );
}

export function UpstreamsPage() {
  const can = useOrdinaryPermission();
  const mayReadAccount = can('upstreams:read') && can('upstreams:read_account');
  const search = upstreamsRoute.useSearch();
  const navigate = upstreamsRoute.useNavigate();
  const { cost } = useNumbers();
  const measured = useSplitLayout();
  const tableOnly = usePreviewVariant('upstreams') === 'table';
  const comparing = tableOnly || search.compare === true;

  const inventory = useUpstreams();
  const { byId, limitsPending, billing, settling } = useUpstreamStates();
  const states = useMemo(() => [...byId.values()], [byId]);
  const creditsOf = useListCredits();
  const usageQ = useUsage('7d', 'hour', 'upstream', undefined, 'totals');
  const usage = useMemo(
    () => (usageQ.data ? usage7dByUpstream(usageQ.data.series) : undefined),
    [usageQ.data],
  );

  const query = search.q ?? '';
  const sort: UpstreamSort = search.sort ?? 'attention';
  const facets = useMemo(() => facetsOf(search), [search]);
  const narrowed =
    facets.status !== 'all' ||
    facets.auth !== 'all' ||
    facets.provider !== 'all';
  const counts = useMemo(() => facetCounts(states), [states]);
  const result = useMemo(() => {
    const config: EntityListViewConfig<UpstreamState, 'all', UpstreamSort> = {
      searchText: (state) => upstreamSearchText(state, mayReadAccount),
      alwaysShowToolbar: true,
      defaultFilter: 'all',
      filters: { all: () => true },
      sorts: UPSTREAM_COMPARE,
    };
    const view = applyEntityListView(
      states.filter((state) => matchesFacets(state, facets)),
      { q: query, filter: 'all', sort },
      config,
    );
    return { ...view, narrowed: view.narrowed || narrowed };
  }, [states, facets, query, sort, narrowed, mayReadAccount]);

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
  const change = (next: Partial<UpstreamSearch>) => patch(next, true);
  const select = (selectedId: string | undefined) => patch({ selectedId });
  const connect = useConnectFlow(select);

  const { selectedId } = search;
  const selected = selectedId ? byId.get(selectedId) : undefined;
  // A link to an upstream that is gone says so; it never opens another one.
  // The one being deleted here is no such link.
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const missing =
    selectedId !== undefined &&
    !selected &&
    selectedId !== deletingId &&
    inventory.data !== undefined;
  const leave = (id: string) =>
    void navigate({
      resetScroll: false,
      search: (previous) =>
        previous.selectedId === id
          ? { ...previous, selectedId: undefined }
          : previous,
    });
  // Beside the list the detail is never blank. Groups follow readings, so
  // wait for them; an earlier pick would then sort away from the top.
  const autoSelect = !comparing && measured.sideBySide;
  const firstId = result.visible[0]?.upstream.id;
  useEffect(() => {
    if (!autoSelect || inventory.isLoading || limitsPending) return;
    if (!selected && !missing && firstId) patch({ selectedId: firstId }, true);
  }, [
    autoSelect,
    inventory.isLoading,
    limitsPending,
    selected,
    missing,
    firstId,
    patch,
  ]);

  // Back from a detail that replaced the table: return to its row.
  const openedFromTable = useRef<string | null>(null);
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
  const unavailable = denied ? (
    <PermissionState />
  ) : failed && inventory.data === undefined ? (
    <LoadError error={inventory.error} onRetry={retry} />
  ) : undefined;
  const staleNotice =
    failed && !unavailable ? (
      <LoadError stale error={inventory.error} onRetry={retry} />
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
  const toolbar = (action: ReactNode, wide = false) => (
    <UpstreamToolbar
      query={query}
      facets={facets}
      sort={sort}
      counts={settled ? counts : { ...counts, action: 0 }}
      action={action}
      wide={wide}
      onChange={change}
    />
  );
  const total = [
    `${states.length} ${states.length === 1 ? 'upstream' : 'upstreams'}`,
    ...(settled && counts.action > 0
      ? [`${counts.action} ${counts.action === 1 ? 'needs' : 'need'} action`]
      : []),
    ...(counts.off > 0 ? [`${counts.off} off`] : []),
  ].join(', ');
  const empty = (
    <UpstreamsListEmpty
      onCreate={connect.mayCreate ? connect.create : undefined}
    />
  );
  const clear = () => change({ q: '', ...NO_FACETS });

  if (showTable) {
    const loading = inventory.isLoading;
    const ready = !unavailable && !loading;
    return (
      <>
        <DocumentFrame
          title="Upstreams"
          subtitle={PURPOSE}
          data-testid="upstreams-compare"
          actions={
            ready && states.length > 0 && !tableOnly ? (
              <Button onClick={() => patch({ compare: false })}>
                Back to list
              </Button>
            ) : undefined
          }
        >
          {unavailable}
          {staleNotice}
          {ready ? <BillingNotice billing={billingChecks} /> : null}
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
              <div className="flex flex-col gap-3">
                {toolbar(addButton, true)}
                <p className="text-body-sm text-text-faint tabular-nums">
                  {total}
                </p>
              </div>
              {result.visible.length === 0 ? (
                <div className="flex flex-col items-start gap-3">
                  <p className="text-body text-text-muted">
                    {query
                      ? `No upstreams match “${query}”`
                      : 'No upstreams match this filter'}
                  </p>
                  <Button onClick={clear}>Clear filters</Button>
                </div>
              ) : (
                <UpstreamsTable
                  states={result.visible}
                  pending={limitsPending}
                  usage={usage}
                  returnTo={openedFromTable.current}
                  onOpen={(id) => {
                    openedFromTable.current = id;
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

  // One column while there is nothing to open beside the list.
  const alone = !!unavailable || (!inventory.isLoading && states.length === 0);
  const layout: SplitLayout =
    comparing || alone
      ? { frameRef: measured.frameRef, sideBySide: false }
      : measured;
  const purpose = (
    <div className="flex flex-col gap-3">
      {staleNotice}
      {/* The pane is too narrow for an action beside the text. */}
      <div className="empty:hidden *:flex-col! *:items-start!">
        {billingChecks.failed.length > 0 ? (
          <Notice tone="warning" title={billingGap(billingChecks)}>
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
      <div className="flex flex-col gap-1 text-body-sm">
        <p className="text-text-muted">{PURPOSE}</p>
        <p className="flex flex-wrap justify-between gap-x-4 text-text-faint tabular-nums">
          {total}
          <button
            type="button"
            className="touch-target rounded-xs font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
            onClick={() => patch({ compare: true, selectedId: undefined })}
          >
            Compare limits
          </button>
        </p>
      </div>
      {toolbar(addButton)}
    </div>
  );
  return (
    <SplitFrame layout={layout} detailOpen={!!selected || missing}>
      {comparing ? null : (
        <EntityList<UpstreamState, 'all', UpstreamSort>
          title="Upstreams"
          noun="upstreams"
          action={null}
          groupLabel={groupLabels(result.visible, sort)}
          loading={inventory.isLoading}
          totalCount={states.length}
          result={result}
          toolbar={{
            view: { q: query, filter: 'all', sort },
            filterOptions: [],
            sortOptions: [],
            onViewChange: change,
            onClear: clear,
          }}
          toolbarSlot={states.length > 0 ? purpose : null}
          getId={stateId}
          renderRow={(state) => {
            const used = usage?.get(state.upstream.id);
            return upstreamRow(state, {
              type: upstreamTypeWords(state.upstream, mayReadAccount),
              credits: creditsOf(state),
              limitsPending,
              spend: usage && cost(used?.cost_usd_micros ?? 0),
            });
          }}
          selectedId={selected?.upstream.id}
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
              onBack={() => leave(selected.upstream.id)}
              onDeleting={(deleting) =>
                setDeletingId(deleting ? selected.upstream.id : null)
              }
              onSelectUpstream={select}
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
                description="It was deleted, or the link is wrong. Nothing is selected."
                action={
                  <Button onClick={() => leave(selectedId)}>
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
              <EmptyState
                headingLevel={2}
                title="No upstream selected"
                description="Pick an upstream from the list to see its limits, requests and setup."
              />
            </div>
          ) : null}
        </div>
      )}
      {connect.dialog}
    </SplitFrame>
  );
}
