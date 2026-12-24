import { ClipboardList, Copy, Power, ScrollText, Trash2 } from 'lucide-react';
import {
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { toast } from 'sonner';
import {
  apiKeyAccessOf,
  isPermissionDenied,
  keyUsageProvenance,
  WIF_RECONFIGURATION_REQUIRED,
} from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import type { FaultNote } from '../../../lib/faultNote';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { auditLink, logsLink } from '../../../lib/links';
import { useOAuthReconnectNudges } from '../../../lib/oauthReconnect';
import { usePreviewVariant } from '../../../lib/previewVariants';
import { providerPlanLabel } from '../../../lib/providerPlan';
import {
  capabilitiesOf,
  providerOf,
  upstreamAuthMode,
  vertexBillingUrl,
} from '../../../lib/providers';
import {
  type UpdateUpstreamWarmupSettingsRequest,
  type Upstream,
  useDeleteUpstream,
  useStatus,
  useUpdateUpstreamWarmupSettings,
  useUpstreamCatalog,
  useUpstreamKeyUsage,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
  useUpstreams,
} from '../../../lib/queries';
import { type UpstreamState, upstreamState } from '../../../lib/upstreamState';
import { useUpstreamType } from '../../../lib/upstreamType';
import { useCopyButton } from '../../../lib/useCopyButton';
import { OverflowMenu, type OverflowMenuItem } from '../../kit/OverflowMenu';
import { undoToast } from '../../kit/undoToast';
import {
  DetailHeader,
  DetailHeaderSkeleton,
  DetailPane,
  DetailSection,
} from '../../ui/DetailPane';
import { DetailTabBar } from '../../ui/DetailTabs';
import { PermissionState } from '../../ui/PermissionState';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { cx, Drawer, Skeleton } from '../../ui/primitives';
import { useHeldScroll } from '../../ui/useHeldScroll';
import { ApiKeyAccessSection } from '../ApiKeyAccessSection';
import { ApiUsageCard } from '../ApiUsageCard';
import { UpstreamConnectDialog } from '../connect/UpstreamConnectDialog';
import { errorMessage } from '../connect/useOAuthConnectSession';
import { EndpointRow } from '../EndpointRow';
import { InlineNameEditor } from '../InlineNameEditor';
import { LimitResetAction } from '../LimitResetAction';
import { OpenAiReportingDrawer } from '../OpenAiReportingDrawer';
import { SetupRows } from '../SetupRow';
import { linkingOf, UpstreamLinksSection } from '../UpstreamLinksSection';
import {
  FinishUsageReportSetup,
  needsUsageReportScope,
  UsageReportLinkGuide,
  UsageReportSetupProgress,
} from '../UsageReportLink';
import { WifDetailSection } from '../WifDetailSection';
import { WarmupCardMinimal } from '../warmup/WarmupCardMinimal';
import { ConnectionDetails } from './ConnectionDetails';
import { OAuthConnection } from './OAuthConnection';
import { RequestsTab } from './RequestsTab';
import { SetupStrip } from './SetupStrip';
import { SubscriptionUsage } from './SubscriptionUsage';
import {
  isSetupView,
  type SetupView,
  type UpstreamView,
  upstreamsRoute,
  useUpstreamsRange,
} from './search';
import {
  type RiskyAction,
  UpstreamImpactDialog,
} from './UpstreamImpactDialogs';
import { faultNotes } from './UpstreamRow';
import { useRetryUsage } from './useRetryUsage';
import { VertexConnection } from './VertexConnection';

const TITLE_ID = 'upstream-detail-title';

type ConnectChange = 'replace' | 'to-wif' | 'from-wif';

const CONNECTION = '#upstream-connection';
const BILLING = '#upstream-billing';

/** Where each `view` of the address is on the page; usage is its top. */
const PLACE: Record<Exclude<UpstreamView, 'usage'>, string> = {
  requests: '#upstream-requests',
  setup: CONNECTION,
  warmup: '#upstream-warmup',
  links: '#upstream-links',
  endpoint: '#upstream-endpoint',
};

interface StatusLink {
  tone: FaultNote['tone'];
  words: string;
  /** The section that explains and fixes it. */
  target: typeof CONNECTION | typeof BILLING;
}

/** Said only when something is wrong or unknown; the limits speak below. */
function useStatusLinks(state: UpstreamState): StatusLink[] {
  const { billing } = useUpstreamStates();
  if (state.off) return [];
  const isThis = ({ id }: Upstream) => id === state.upstream.id;
  let told = false;
  const links: StatusLink[] = faultNotes(state).map(
    ({ code, stopped, tone, words }) => {
      // One stop is enough to say, on the first fault that proves it.
      const stop =
        !told && stopped
          ? `, ${stopped.charAt(0).toLowerCase()}${stopped.slice(1)}`
          : '';
      told ||= stopped !== null;
      return {
        tone,
        words: `${words}${stop}`,
        target: code === 'billing_stopped' ? BILLING : CONNECTION,
      };
    },
  );
  const unknown = billing.failed.some(isThis)
    ? 'Billing not checked'
    : billing.denied.some(isThis)
      ? 'Billing not shown'
      : null;
  if (unknown) links.push({ tone: 'neutral', words: unknown, target: BILLING });
  return links;
}

/** Facts that tell two upstreams of one kind apart. */
function useIdentity(upstream: Upstream, subscription: boolean) {
  const typeOf = useUpstreamType();
  const metadata = useUpstreamSubscriptionMetadata(
    subscription ? upstream.id : null,
  );
  const facts: (string | null | undefined)[] = [];
  if (subscription) {
    const org = metadata.data?.organization_metadata;
    facts.push(
      org?.account_email ||
        metadata.data?.account_email ||
        org?.account_display_name ||
        metadata.data?.account_name,
      org?.organization_name,
      metadata.data?.account_team_name,
    );
  } else {
    facts.push(
      upstream.wif_config?.identity_id,
      upstream.vertex?.project_id ??
        (upstream.vertex ? upstream.api_key_access?.project_id : null),
      upstream.wif_principal?.organization?.name,
      upstream.wif_principal?.workspace?.name,
    );
  }
  // The account's own answer names a plan the inventory does not know yet.
  const plan = subscription
    ? providerPlanLabel(providerOf(upstream.kind), metadata.data)
    : null;
  return {
    type: plan ?? typeOf(upstream),
    facts: [...new Set(facts.filter((fact): fact is string => !!fact))],
  };
}

/** Whether this upstream can move to workload identity. */
function useWifAvailability(upstream: Upstream) {
  const runtime = useUpstreamCatalog(true).data?.wif_runtime;
  const provider = providerOf(upstream.kind);
  const compatible = (runtime?.identities ?? []).some(
    ({ available, compatible_providers: providers }) =>
      available &&
      (providers.length === 0 ||
        (provider === 'gemini'
          ? providers.includes('vertex') || providers.includes('gemini')
          : providers.includes(provider as 'anthropic' | 'openai'))),
  );
  return {
    enabled: runtime?.enabled === true,
    compatible,
    // Without an answer about the runtime there is nothing to claim.
    blocked: !runtime
      ? undefined
      : !runtime.enabled
        ? 'Workload identity is turned off in the server configuration.'
        : !compatible
          ? 'No workload identity fits this provider. Add one in Settings, under Workload identities.'
          : undefined,
  };
}

export function DetailView({
  upstream,
  onBack,
  onConnect,
  onSelectUpstream,
  onCreateAndLinkWif,
  onCreateAndLinkApiKey,
  onDeleting,
}: {
  upstream: Upstream;
  onBack: () => void;
  /** Opens the shared connect dialog for this provider. */
  onConnect: () => void;
  onSelectUpstream?: (id: string) => void;
  onCreateAndLinkWif?: (source: Upstream) => void;
  onCreateAndLinkApiKey?: (source: Upstream) => void;
  /** Told while a delete runs, and with false when it failed. */
  onDeleting?: (deleting: boolean) => void;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('upstreams:update');
  const canDelete = can('upstreams:delete');
  const canReplace = can('upstream_credentials:update');
  const canRecheck = can('upstreams:probe_stored');
  const canUpdateReporting = can('openai_org_credential:update');
  const search = upstreamsRoute.useSearch();
  const navigate = upstreamsRoute.useNavigate();
  const { range, setRange } = useUpstreamsRange();

  const provider = providerOf(upstream.kind);
  const capabilities = capabilitiesOf(upstream.kind);
  const isWif = upstream.credential_mode === 'wif';
  const authMode = upstreamAuthMode(upstream.kind);
  const isSubscription = authMode === 'subscription';
  const isVertexCredential = authMode === 'google_credential' && !isWif;
  const mayEditTarget = canEdit && upstream.vertex?.express === false;

  const { byId, limitsError } = useUpstreamStates();
  const state = useMemo(
    () => byId.get(upstream.id) ?? upstreamState(upstream, [], []),
    [byId, upstream],
  );
  const inventory = useUpstreams();
  const upstreams = inventory.data?.upstreams;
  const { nudges } = useOAuthReconnectNudges(upstreams, inventory.error);
  const nudge = nudges.get(upstream.id) ?? null;
  const runtime = useStatus().data?.upstreams.find(
    (entry) => entry.id === upstream.id,
  );
  const applyError =
    upstream.status.last_apply_error ?? runtime?.last_apply_error ?? null;
  const oauth = useUpstreamOAuthStatus(isSubscription ? upstream.id : null);
  const statusLinks = useStatusLinks(state);
  const identity = useIdentity(upstream, isSubscription);
  const wif = useWifAvailability(upstream);

  const select = (selectedId: string) =>
    onSelectUpstream
      ? onSelectUpstream(selectedId)
      : void navigate({ search: (previous) => ({ ...previous, selectedId }) });

  // ─── Layout ────────────────────────────────────────────────────────────────
  const layout = usePreviewVariant('upstreamPage');
  const view = search.view ?? 'usage';
  const setView = (next: UpstreamView) =>
    void navigate({
      replace: true,
      resetScroll: false,
      search: (previous) => ({ ...previous, view: next }),
    });
  const [workspaceEditing, setWorkspaceEditing] = useState(false);
  const [endpointEditing, setEndpointEditing] = useState(false);
  const [budgetEditing, setBudgetEditing] = useState(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const { hold } = useHeldScroll(bodyRef);
  // An address that names a part lands on it. A tab starts with Connection,
  // and a drawer needs no scrolling.
  useLayoutEffect(() => {
    if (view === 'usage') return;
    if (layout === 'tabs' && view === 'setup') return;
    if (layout === 'summary' && isSetupView(view)) return;
    const place = bodyRef.current?.querySelector<HTMLElement>(PLACE[view]);
    if (place) hold(place);
  }, [view, layout, hold]);
  // A link to a place in the other tab opens that tab first.
  const inSetupTab = isSetupView(view);
  const [seek, setSeek] = useState<StatusLink['target'] | null>(null);
  useEffect(() => {
    if (!seek) return;
    if (layout === 'tabs' && (seek === CONNECTION) !== inSetupTab) return;
    const place = bodyRef.current?.querySelector<HTMLElement>(seek);
    if (!place) return;
    setSeek(null);
    hold(place);
    place.focus({ preventScroll: true });
  }, [seek, layout, inSetupTab, hold]);
  const goTo = (target: StatusLink['target']) => {
    setSeek(target);
    if (layout !== 'tabs') return;
    const toSetup = target === CONNECTION;
    if (toSetup !== inSetupTab) setView(toSetup ? 'setup' : 'usage');
  };
  const drawer = layout === 'summary' && isSetupView(view) ? view : null;
  // What the drawer shows while it slides out.
  const [lastDrawer, setLastDrawer] = useState<SetupView>('setup');
  if (drawer && drawer !== lastDrawer) setLastDrawer(drawer);
  // Closed for good, past any question about a draft: no editor stays open.
  useEffect(() => {
    if (layout !== 'summary' || drawer) return;
    setWorkspaceEditing(false);
    setEndpointEditing(false);
  }, [layout, drawer]);

  // ─── Dialogs ───────────────────────────────────────────────────────────────
  const [change, setChange] = useState<ConnectChange | null>(null);
  const [reportingOpen, setReportingOpen] = useState(false);
  const [usageGuideOpen, setUsageGuideOpen] = useState(false);
  const replace = () => setChange('replace');
  const mayChange =
    change === 'replace' && !isWif ? canReplace || mayEditTarget : canReplace;
  const toWif = change === 'to-wif' || (change === 'replace' && isWif);

  const handledReconnect = useRef(false);
  const { action } = search;
  useEffect(() => {
    if (action !== 'reconnect') {
      handledReconnect.current = false;
      return;
    }
    if (handledReconnect.current) return;
    handledReconnect.current = true;
    void navigate({
      replace: true,
      search: (previous) => ({ ...previous, action: undefined }),
    });
    if (isSubscription && canReplace) onConnect();
  }, [action, canReplace, isSubscription, navigate, onConnect]);

  // ─── API usage ─────────────────────────────────────────────────────────────
  const [metric, setMetric] = useState<'tokens' | 'cost'>('tokens');
  const usageQ = useUpstreamKeyUsage(
    isSubscription ? null : upstream.id,
    range,
    range === '7d' || range === '24h' ? 'hour' : 'minute',
    isWif ? upstream.spec_revision : undefined,
  );
  const access = apiKeyAccessOf(upstream);
  const retryUsage = useRetryUsage();
  const provenance =
    (access || isWif) && usageQ.data
      ? keyUsageProvenance(usageQ.data, access)
      : undefined;
  const scopeMissing = needsUsageReportScope(upstream, provenance);
  const wifBlocked =
    isWif && upstream.status.last_apply_error === WIF_RECONFIGURATION_REQUIRED;
  const wifRecovery = !isWif
    ? undefined
    : !upstream.enabled
      ? ('disabled' as const)
      : wifBlocked
        ? ('auth_blocked' as const)
        : ('eligible' as const);
  const vertexBillingHref = upstream.vertex
    ? vertexBillingUrl(upstream.vertex.project_id)
    : undefined;
  const takesWif =
    upstream.kind === 'anthropic_api_key' ||
    upstream.kind === 'openai_api_key' ||
    upstream.kind === 'gemini_api_key';
  const exchange = upstream.wif_config?.exchange;
  const openaiOrgId = upstream.openai_org_id ?? access?.openai_org_id ?? null;
  const openaiProjectId =
    upstream.openai_project_id ?? access?.project_id ?? null;

  // ─── On, off, delete ───────────────────────────────────────────────────────
  const toggle = useUpdateUpstreamWarmupSettings();
  const remove = useDeleteUpstream();
  const [risky, setRisky] = useState<RiskyAction | null>(null);
  const setEnabled = (enabled: boolean, done?: () => void) => {
    const body: UpdateUpstreamWarmupSettingsRequest = { enabled };
    // Warm-up follows the upstream: off pauses it, on starts it again.
    if (capabilities.warmup && upstream.warmup_enabled !== enabled) {
      body.warmup_enabled = enabled;
    }
    toggle.mutate(
      { id: upstream.id, body, spec_revision: upstream.spec_revision },
      {
        onSuccess: (updated) => {
          done?.();
          const warmup =
            body.warmup_enabled === undefined
              ? ''
              : `, and its warm-up is ${enabled ? 'on' : 'off'} too`;
          undoToast({
            message: `${upstream.name} is ${enabled ? 'on' : 'off'}${warmup}`,
            onUndo: () =>
              toggle.mutate({
                id: upstream.id,
                body: {
                  enabled: !enabled,
                  ...(body.warmup_enabled === undefined
                    ? {}
                    : { warmup_enabled: !enabled }),
                },
                spec_revision: updated.spec_revision,
              }),
          });
        },
      },
    );
  };
  const askTurnOff = () => {
    toggle.reset();
    setRisky('turn-off');
  };
  const { copy } = useCopyButton();
  const noEdit = canEdit ? undefined : 'Your role cannot change upstreams';
  const menu: OverflowMenuItem[] = [
    {
      id: 'copy',
      label: 'Copy upstream ID',
      icon: <Copy />,
      onSelect: () => void copy(upstream.id, 'Upstream ID'),
    },
    {
      id: 'logs',
      label: 'View requests in Logs',
      icon: <ScrollText />,
      to: logsLink({ upstream: upstream.id, range }),
    },
    {
      id: 'audit',
      label: 'View changes in Audit',
      icon: <ClipboardList />,
      to: auditLink({ kind: 'upstream', id: upstream.id }),
    },
    {
      id: 'power',
      label: upstream.enabled ? 'Turn off' : 'Turn on',
      icon: <Power />,
      disabledReason: noEdit,
      onSelect: () => (upstream.enabled ? askTurnOff() : setEnabled(true)),
    },
    {
      id: 'delete',
      label: 'Delete',
      icon: <Trash2 />,
      tone: 'danger',
      disabledReason: canDelete
        ? undefined
        : 'Your role cannot delete upstreams',
      onSelect: () => {
        remove.reset();
        setRisky('delete');
      },
    },
  ];

  // ─── Parts ─────────────────────────────────────────────────────────────────
  const usage = capabilities.subscriptionQuota ? (
    <SubscriptionUsage state={state} />
  ) : isPermissionDenied(usageQ.error) ? (
    <DetailSection
      id="upstream-billing"
      tabIndex={-1}
      className="scroll-mt-16 outline-none"
      title="API usage"
    >
      <PermissionState headingLevel={4} />
    </DetailSection>
  ) : (
    <ApiUsageCard
      provider={provider}
      data={usageQ.data}
      isLoading={usageQ.data === undefined && usageQ.isPending}
      range={range}
      onRangeChange={setRange}
      metric={metric}
      onMetricChange={setMetric}
      provenance={provenance}
      month={usageQ.data?.month}
      monthLoading={usageQ.data === undefined && usageQ.isPending}
      monthError={usageQ.error ? errorMessage(usageQ.error) : null}
      onRetry={retryUsage}
      vertexBillingHref={vertexBillingHref}
      isVertexWif={isWif && upstream.kind === 'vertex_credential'}
      vertexProjectId={upstream.vertex?.project_id ?? null}
      vertexServiceAccountEmail={
        exchange?.kind === 'google_sts'
          ? (exchange.service_account_email ?? null)
          : exchange?.kind === 'google_direct_metadata'
            ? (exchange.service_account ?? null)
            : null
      }
      wifBillingRecovery={wifRecovery}
      creditGrant={usageQ.data?.credit_grant ?? null}
      upstreamId={upstream.id}
      canEditBudget={canEdit}
      budgetEditorOpen={budgetEditing}
      onBudgetEditorOpenChange={setBudgetEditing}
      setupProgress={
        scopeMissing ? (
          <UsageReportSetupProgress upstream={upstream} />
        ) : undefined
      }
      setupAction={
        scopeMissing ? (
          <FinishUsageReportSetup
            upstream={upstream}
            open={usageGuideOpen}
            onOpen={() => setUsageGuideOpen(true)}
          />
        ) : undefined
      }
    />
  );

  const endpointRow = (
    <div id="upstream-endpoint" className="scroll-mt-16">
      <EndpointRow
        upstream={upstream}
        editing={endpointEditing}
        onEditingChange={setEndpointEditing}
      />
    </div>
  );
  const shared = {
    endpoint: layout === 'summary' ? null : endpointRow,
    details: <ConnectionDetails state={state} applyError={applyError} />,
  };
  const openReporting =
    upstream.kind === 'openai_api_key' && canUpdateReporting
      ? () => setReportingOpen(true)
      : undefined;
  const connection = isSubscription ? (
    <OAuthConnection
      upstream={upstream}
      nudge={nudge}
      onConnect={canReplace ? onConnect : undefined}
      {...shared}
    />
  ) : isWif ? (
    <WifDetailSection
      upstream={upstream}
      onEditWif={canReplace ? replace : undefined}
      canRecheck={canRecheck}
      canSwitchToStoredSecret={canReplace}
      applyErrorOverride={
        runtime?.last_apply_error === WIF_RECONFIGURATION_REQUIRED
          ? undefined
          : runtime?.last_apply_error
      }
      onSwitchToStoredSecret={() => setChange('from-wif')}
      onOpenOpenaiReporting={openReporting}
      {...shared}
    />
  ) : isVertexCredential ? (
    <VertexConnection
      upstream={upstream}
      applyError={applyError}
      mayReplace={canReplace}
      mayEditTarget={mayEditTarget}
      onReplace={replace}
      onSwitchToWif={() => setChange('to-wif')}
      wifBlocked={wif.blocked}
      {...shared}
    />
  ) : (
    <ApiKeyAccessSection
      upstream={upstream}
      workspaceEditing={workspaceEditing}
      onWorkspaceEditingChange={setWorkspaceEditing}
      onReplace={replace}
      onSwitchToWif={takesWif ? () => setChange('to-wif') : undefined}
      wifBlocked={wif.blocked}
      onOpenOpenaiReporting={openReporting}
      usageReportsStopped={provenance?.stopped === true}
      usageAttribution={provenance?.attribution}
      onEditEndpoint={() => {
        setEndpointEditing(true);
        if (layout === 'summary') setView('endpoint');
      }}
      {...shared}
    />
  );
  const links = (
    <UpstreamLinksSection
      upstream={upstream}
      allUpstreams={upstreams ?? []}
      canUpdate={canEdit}
      canCreate={can('upstreams:create')}
      wifRuntimeEnabled={wif.enabled}
      hasCompatibleWifIdentity={wif.compatible}
      onSelectUpstream={(selectedId) =>
        // The other upstream opens as a page, not behind this drawer.
        layout === 'summary'
          ? void navigate({
              search: (previous) => ({
                ...previous,
                selectedId,
                view: 'usage',
              }),
            })
          : select(selectedId)
      }
      onCreateAndLinkWif={(source) => onCreateAndLinkWif?.(source)}
      onCreateAndLinkApiKey={
        isSubscription ? (source) => onCreateAndLinkApiKey?.(source) : undefined
      }
    />
  );
  const warmup = capabilities.warmup ? (
    <WarmupCardMinimal
      upstream={upstream}
      credentialNoticeShown={nudge !== null}
    />
  ) : null;
  const setup = (
    <>
      {connection}
      <SetupRows>
        {warmup}
        {links}
      </SetupRows>
    </>
  );
  const watched = (
    <>
      {usage}
      <div id="upstream-requests" className="scroll-mt-16">
        <RequestsTab state={state} />
      </div>
    </>
  );
  const drawerContent: Record<SetupView, ReactNode> = {
    setup: connection,
    warmup,
    links,
    endpoint: endpointRow,
  };

  const headerActions = capabilities.limitReset ? (
    <LimitResetAction
      key={upstream.id}
      upstream={upstream}
      credentialsStored={oauth.data?.has_credentials}
      quotaWindows={limitsError ? [] : state.windows}
    />
  ) : undefined;

  // The summary strip tells the connection's faults itself.
  const headerLinks =
    layout === 'summary'
      ? statusLinks.filter(({ target }) => target === BILLING)
      : statusLinks;

  return (
    <>
      <DetailPane
        aria-labelledby={TITLE_ID}
        header={
          <DetailHeader
            backLabel="All upstreams"
            onBack={onBack}
            logo={<ProviderLogo provider={provider} size={20} />}
            title={<InlineNameEditor upstream={upstream} />}
            titleId={TITLE_ID}
            kind={identity.type}
            statusSentence={
              headerLinks.length > 0 ? (
                <span className="flex flex-wrap items-center gap-x-4 gap-y-1">
                  {headerLinks.map(({ tone, words, target }) => (
                    <button
                      key={words}
                      type="button"
                      className="touch-target inline-flex items-center gap-1.5 rounded-xs text-left hover:text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                      onClick={() => goTo(target)}
                    >
                      <span
                        aria-hidden="true"
                        className={cx('status-dot', tone)}
                      />
                      {words}
                    </button>
                  ))}
                </span>
              ) : undefined
            }
            meta={identity.facts}
            id={upstream.id}
            idLabel="Upstream ID"
            enabled={upstream.enabled}
            switchLabel={`Use ${upstream.name}`}
            onEnabledChange={(next) => (next ? setEnabled(true) : askTurnOff())}
            enabledDisabled={!canEdit || toggle.isPending}
            pendingLabel={
              toggle.isPending
                ? (toggle.variables?.body.enabled ?? !upstream.enabled)
                  ? 'Turning on...'
                  : 'Turning off...'
                : null
            }
            actions={headerActions}
            menu={
              <OverflowMenu
                label={`More actions for ${upstream.name}`}
                items={menu}
              />
            }
          />
        }
      >
        <div ref={bodyRef} className="flex min-w-0 flex-col gap-10">
          {layout === 'tabs' ? (
            <DetailTabBar<'usage' | 'setup'>
              ariaLabel={`Parts of ${upstream.name}`}
              items={[
                { id: 'usage', label: 'Usage', content: watched },
                { id: 'setup', label: 'Connection', content: setup },
              ]}
              value={inSetupTab ? 'setup' : 'usage'}
              onChange={setView}
            />
          ) : (
            <>
              {layout === 'summary' ? (
                <SetupStrip
                  upstream={upstream}
                  applyError={applyError}
                  faults={statusLinks.filter(
                    ({ target }) => target === CONNECTION,
                  )}
                  credentialNoticeShown={nudge !== null}
                  linking={linkingOf(upstream, upstreams ?? [], canEdit)}
                  onOpen={setView}
                />
              ) : null}
              {watched}
              {layout === 'sections' ? setup : null}
            </>
          )}
        </div>
      </DetailPane>
      {layout === 'summary' ? (
        <Drawer
          open={drawer !== null}
          onOpenChange={(open) => {
            if (!open) setView('usage');
          }}
          title={upstream.name}
          width="lg"
        >
          <div className="@container/detail px-4 py-4">
            {drawerContent[drawer ?? lastDrawer]}
          </div>
        </Drawer>
      ) : null}
      {isSubscription ? null : (
        <UpstreamConnectDialog
          target={
            change === null || !mayChange
              ? null
              : { mode: toWif ? 'wif-replace' : 'replace', upstream }
          }
          onClose={() => setChange(null)}
          onCreated={() => setChange(null)}
        />
      )}
      {reportingOpen && canUpdateReporting ? (
        <OpenAiReportingDrawer
          open
          onOpenChange={setReportingOpen}
          initialOrgId={openaiOrgId}
          initialProjectId={openaiProjectId}
          upstreamId={upstream.id}
          upstreamSpecRevision={upstream.spec_revision}
          canBindScope={canEdit}
          isWif={isWif}
        />
      ) : null}
      {isWif && upstream.kind === 'anthropic_api_key' ? (
        // Stays mounted after the link lands so the last step can finish.
        <UsageReportLinkGuide
          open={usageGuideOpen}
          onOpenChange={setUsageGuideOpen}
          upstream={upstream}
          provenance={provenance}
          canRecheck={canRecheck}
        />
      ) : null}
      <UpstreamImpactDialog
        state={state}
        action={risky}
        pending={toggle.isPending || remove.isPending}
        error={risky === 'delete' ? remove.error : toggle.error}
        onCancel={() => setRisky(null)}
        onTurnOff={() => setEnabled(false, () => setRisky(null))}
        onDelete={() => {
          onDeleting?.(true);
          // The list drops this upstream, and this view with it, before the
          // mutation settles; per-call callbacks would then never run.
          remove
            .mutateAsync({
              id: upstream.id,
              spec_revision: upstream.spec_revision,
            })
            .then(
              () => {
                toast.success(`${upstream.name} deleted`);
                onBack();
              },
              () => onDeleting?.(false),
            );
        }}
      />
    </>
  );
}

/** The detail's outline while the list, and with it the choice, loads. */
export function DetailViewSkeleton() {
  return (
    <DetailPane
      data-testid="upstream-detail-loading-shell"
      aria-busy="true"
      aria-label="Loading upstream details"
      header={<DetailHeaderSkeleton />}
    >
      <div className="flex flex-col">
        <Skeleton className="mb-3 h-6 w-24" />
        {Array.from({ length: 3 }, (_, index) => (
          <div
            key={index}
            className="flex h-12 items-center gap-6 border-b border-row"
          >
            <Skeleton className="h-4 w-28" />
            <Skeleton className="h-1.5 flex-1" />
            <Skeleton className="h-4 w-24" />
          </div>
        ))}
      </div>
    </DetailPane>
  );
}
