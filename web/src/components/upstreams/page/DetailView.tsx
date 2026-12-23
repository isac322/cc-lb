import {
  ClipboardList,
  Copy,
  KeyRound,
  Power,
  ScrollText,
  Trash2,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  apiKeyAccessOf,
  isPermissionDenied,
  keyUsageProvenance,
  WIF_RECONFIGURATION_REQUIRED,
} from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { auditLink, logsLink } from '../../../lib/links';
import { useOAuthReconnectNudges } from '../../../lib/oauthReconnect';
import { providerPlanLabel } from '../../../lib/providerPlan';
import {
  capabilitiesOf,
  isMissingCredentialError,
  providerOf,
  upstreamAuthMode,
  upstreamTypeLabel,
  vertexBillingUrl,
} from '../../../lib/providers';
import {
  type UpdateUpstreamWarmupSettingsRequest,
  type Upstream,
  useDeleteUpstream,
  useRecheckApiKey,
  useStatus,
  useUpdateUpstreamWarmupSettings,
  useUpstreamCatalog,
  useUpstreamKeyUsage,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
  useUpstreams,
} from '../../../lib/queries';
import { type UpstreamState, upstreamState } from '../../../lib/upstreamState';
import { useCopyButton } from '../../../lib/useCopyButton';
import { OverflowMenu, type OverflowMenuItem } from '../../kit/OverflowMenu';
import {
  type StatusPart,
  StatusSentence,
  upstreamStatusParts,
} from '../../kit/StatusSentence';
import { undoToast } from '../../kit/undoToast';
import {
  DetailHeader,
  DetailHeaderSkeleton,
  DetailPane,
  DetailSection,
} from '../../ui/DetailPane';
import { type DetailTabItem, DetailTabs } from '../../ui/DetailTabs';
import { PermissionState } from '../../ui/PermissionState';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { Button, Skeleton } from '../../ui/primitives';
import { ApiKeyAccessSection } from '../ApiKeyAccessSection';
import { apiKeyNoticeOf, apiKeyUsable } from '../ApiKeyNotice';
import { ApiUsageCard } from '../ApiUsageCard';
import { UpstreamConnectDialog } from '../connect/UpstreamConnectDialog';
import { errorMessage } from '../connect/useOAuthConnectSession';
import { InlineNameEditor } from '../InlineNameEditor';
import { LimitResetAction } from '../LimitResetAction';
import { OpenAiReportingDrawer } from '../OpenAiReportingDrawer';
import { UpstreamLinksSection } from '../UpstreamLinksSection';
import {
  FinishUsageReportSetup,
  needsUsageReportScope,
  UsageReportLinkGuide,
  UsageReportSetupProgress,
} from '../UsageReportLink';
import { WifDetailSection } from '../WifDetailSection';
import { WarmupCardMinimal } from '../warmup/WarmupCardMinimal';
import { AccountSection, OAuthConnection } from './OAuthConnection';
import { RequestsTab } from './RequestsTab';
import { SubscriptionUsage } from './SubscriptionUsage';
import { type UpstreamView, upstreamsRoute, useUpstreamsRange } from './search';
import { TechnicalDetails } from './TechnicalDetails';
import { TopPrincipals } from './TopPrincipals';
import {
  type RiskyAction,
  UpstreamImpactDialog,
} from './UpstreamImpactDialogs';
import { useUpstreamNotices } from './UpstreamNotices';
import { useRetryUsage } from './useRetryUsage';
import { VertexConnection } from './VertexConnection';

const TITLE_ID = 'upstream-detail-title';

type ConnectChange = 'replace' | 'to-wif' | 'from-wif';

/** Said only when something is wrong or unknown; the limits speak below. */
function useStatusParts(state: UpstreamState): StatusPart[] {
  const { billing } = useUpstreamStates();
  if (state.off) return upstreamStatusParts(state);
  const isThis = ({ id }: Upstream) => id === state.upstream.id;
  const billingUnknown: StatusPart[] = billing.failed.some(isThis)
    ? [{ text: 'Billing status could not be checked.', tone: 'warn' }]
    : billing.denied.some(isThis)
      ? [{ text: 'Billing status is not shown.' }]
      : [];
  if (state.faults.length === 0) return billingUnknown;
  // The notice explains a fault; this line only says what it does to traffic.
  const fault =
    state.faults.find(({ serving }) => serving === false) ??
    state.faults.find(({ serving }) => serving === null) ??
    state.faults[0];
  return [
    {
      text: `${fault?.effect ?? 'It is not known whether requests still get through'}.`,
      tone: fault?.severity,
    },
    ...(fault?.serving === false ? [] : billingUnknown),
  ];
}

/** Facts that tell two upstreams of one kind apart. */
function useIdentity(upstream: Upstream, subscription: boolean) {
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
    const exchange = upstream.wif_config?.exchange;
    facts.push(
      upstream.wif_config?.identity_id,
      upstream.vertex?.project_id,
      upstream.vertex && !upstream.vertex.express
        ? upstream.vertex.location
        : null,
      upstream.wif_principal?.workspace?.name ??
        (exchange?.kind === 'anthropic_rfc7523' ? exchange.workspace_id : null),
      upstream.credential_mode === 'wif'
        ? (upstream.openai_project_id ?? upstream.api_key_access?.project_id)
        : null,
    );
  }
  const plan = subscription
    ? (providerPlanLabel(
        providerOf(upstream.kind),
        metadata.data ?? upstream.subscription_plan,
      ) ?? 'Subscription')
    : upstream.kind === 'vertex_api_key' && upstream.credential_mode !== 'wif'
      ? upstream.vertex?.express
        ? 'Vertex Express: generate and count only'
        : 'Vertex API key'
      : upstreamTypeLabel(upstream.kind, upstream.credential_mode);
  return {
    plan,
    facts: [...new Set(facts.filter((fact): fact is string => !!fact))],
  };
}

/** Whether this upstream can move to workload identity, else why not. */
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
    disabledHint: !runtime
      ? undefined
      : !runtime.enabled
        ? 'turned off in the server settings'
        : !compatible
          ? 'no identity on this server fits this provider; add one in Settings, Provider credentials'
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
  const statusParts = useStatusParts(state);
  const identity = useIdentity(upstream, isSubscription);
  const wif = useWifAvailability(upstream);

  const select = (selectedId: string) =>
    onSelectUpstream
      ? onSelectUpstream(selectedId)
      : void navigate({ search: (previous) => ({ ...previous, selectedId }) });

  // ─── Views ─────────────────────────────────────────────────────────────────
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
  // "Get reported usage" leads to the row in Setup that explains it.
  const [seekUsageMode, setSeekUsageMode] = useState(false);
  useEffect(() => {
    if (!seekUsageMode || view !== 'setup') return;
    setSeekUsageMode(false);
    const row = document.querySelector<HTMLElement>(
      '[data-testid="api-key-usage-mode"]',
    );
    row?.scrollIntoView({ block: 'center' });
    row?.focus({ preventScroll: true });
  }, [seekUsageMode, view]);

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
  const mayUseWif =
    upstream.kind === 'anthropic_api_key' ||
    upstream.kind === 'openai_api_key' ||
    upstream.kind === 'gemini_api_key';
  const exchange = upstream.wif_config?.exchange;
  const openaiOrgId = upstream.openai_org_id ?? access?.openai_org_id ?? null;
  const openaiProjectId =
    upstream.openai_project_id ?? access?.project_id ?? null;
  const recheck = useRecheckApiKey();
  const recheckKey = canRecheck ? () => recheck.mutate(upstream.id) : undefined;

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
    ...(isSubscription
      ? [
          {
            id: 'reconnect',
            label:
              nudge?.actionLabel ??
              (oauth.data?.has_credentials === false ? 'Connect' : 'Reconnect'),
            icon: <KeyRound />,
            disabledReason: canReplace
              ? undefined
              : 'Your role cannot change upstream credentials',
            onSelect: onConnect,
          },
        ]
      : []),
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

  const creditSources = (upstream.links ?? []).filter(
    (link) => link.direction === 'incoming',
  );
  const [creditSource] = creditSources;

  const credentialMissing = isMissingCredentialError(applyError);
  const keyNotice =
    isSubscription || isWif || isVertexCredential
      ? null
      : apiKeyNoticeOf(access);
  const notices = useUpstreamNotices({
    upstream,
    ask: state.faults.find((fault) => fault.ask)?.ask ?? null,
    nudge,
    applyError,
    credentialMissing,
    keyNotice,
    keyError: access?.last_error ?? null,
    billingStop: usageQ.data?.month?.billing_stop ?? null,
    billingResumesAt: usageQ.data?.month?.end_unix_secs,
    vertexBillingHref,
    wifRecovery,
    reportsStopped: provenance?.stopped ? provenance : undefined,
    onConnect: canReplace ? onConnect : undefined,
    onReplace: canReplace ? replace : undefined,
    onRecheck: recheckKey,
    rechecking: recheck.isPending,
    recheckError: recheck.error ? errorMessage(recheck.error) : null,
  });

  // ─── Tabs ──────────────────────────────────────────────────────────────────
  const usage = capabilities.subscriptionQuota ? (
    <SubscriptionUsage state={state} />
  ) : (
    <>
      {isPermissionDenied(usageQ.error) ? (
        <DetailSection title="API usage">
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
          usageModeShown={
            !isWif &&
            !isVertexCredential &&
            upstream.kind !== 'gemini_api_key' &&
            upstream.kind !== 'vertex_api_key' &&
            provider !== 'xai' &&
            apiKeyUsable(access)
          }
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
          openaiOrgId={openaiOrgId}
          openaiProjectId={openaiProjectId}
          openaiDrawerOpen={reportingOpen}
          onOpenaiDrawerOpenChange={setReportingOpen}
          onReplaceKey={canReplace ? replace : undefined}
          onSwitchToWif={
            !isWif && canReplace && !wif.disabledHint && mayUseWif
              ? () => setChange('to-wif')
              : undefined
          }
          onEditEndpoint={
            canReplace
              ? () => {
                  setEndpointEditing(true);
                  setView('setup');
                }
              : undefined
          }
          onShowUsageMode={() => {
            setSeekUsageMode(true);
            setView('setup');
          }}
          onRecheckKey={recheckKey}
          creditGrant={usageQ.data?.credit_grant ?? null}
          upstreamId={upstream.id}
          upstreamSpecRevision={upstream.spec_revision}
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
      )}
    </>
  );

  const endpoint = {
    endpointEditing,
    onEndpointEditingChange: setEndpointEditing,
  };
  const openReporting =
    upstream.kind === 'openai_api_key' && canUpdateReporting
      ? () => setReportingOpen(true)
      : undefined;
  const setup = (
    <>
      {isSubscription ? (
        <OAuthConnection upstream={upstream} nudge={nudge} {...endpoint} />
      ) : isWif ? (
        <WifDetailSection
          upstream={upstream}
          canRecheck={canRecheck}
          canSwitchToStoredSecret={canReplace}
          applyErrorOverride={
            runtime?.last_apply_error === WIF_RECONFIGURATION_REQUIRED
              ? undefined
              : runtime?.last_apply_error
          }
          onSwitchToStoredSecret={() => setChange('from-wif')}
          onLinkUsageReports={
            scopeMissing ? () => setUsageGuideOpen(true) : undefined
          }
          onOpenOpenaiReporting={openReporting}
          {...endpoint}
        />
      ) : isVertexCredential ? (
        <VertexConnection
          upstream={upstream}
          applyError={applyError}
          mayReplace={canReplace}
          mayEditTarget={mayEditTarget}
          wifSwitchDisabledHint={wif.disabledHint}
          onReplace={replace}
          onSwitchToWif={() => setChange('to-wif')}
          {...endpoint}
        />
      ) : (
        <ApiKeyAccessSection
          upstream={upstream}
          workspaceEditing={workspaceEditing}
          onWorkspaceEditingChange={setWorkspaceEditing}
          onReplace={replace}
          onSwitchToWif={mayUseWif ? () => setChange('to-wif') : undefined}
          wifSwitchDisabledHint={wif.disabledHint}
          onOpenOpenaiReporting={openReporting}
          usageReportsStopped={provenance?.stopped === true}
          usageAttribution={provenance?.attribution}
          {...endpoint}
        />
      )}
      <UpstreamLinksSection
        upstream={upstream}
        allUpstreams={upstreams ?? []}
        canUpdate={canEdit}
        canCreate={can('upstreams:create')}
        wifRuntimeEnabled={wif.enabled}
        hasCompatibleWifIdentity={wif.compatible}
        onSelectUpstream={select}
        onCreateAndLinkWif={(source) => onCreateAndLinkWif?.(source)}
        onCreateAndLinkApiKey={
          isSubscription
            ? (source) => onCreateAndLinkApiKey?.(source)
            : undefined
        }
      />
      {capabilities.warmup ? (
        <WarmupCardMinimal
          upstream={upstream}
          credentialNoticeShown={nudge !== null}
        />
      ) : null}
      {isSubscription ? (
        <AccountSection upstream={upstream} onConnect={onConnect} />
      ) : null}
      <TechnicalDetails state={state} applyError={applyError} />
    </>
  );

  // The notice under the header carries the fix while the credential is broken.
  const noticeHasFix =
    nudge !== null ||
    credentialMissing ||
    keyNotice === 'rejected' ||
    applyError === WIF_RECONFIGURATION_REQUIRED;
  const credentialLabel = isSubscription
    ? 'Reconnect'
    : isWif
      ? 'Edit workload identity'
      : isVertexCredential
        ? 'Replace credential'
        : 'Replace key';
  const headerActions =
    !noticeHasFix || capabilities.limitReset ? (
      <>
        {capabilities.limitReset ? (
          <LimitResetAction
            key={upstream.id}
            upstream={upstream}
            credentialsStored={oauth.data?.has_credentials}
            quotaWindows={limitsError ? [] : state.windows}
          />
        ) : null}
        {noticeHasFix ? null : (
          <Button
            iconLeft={<KeyRound />}
            disabled={!canReplace}
            title={
              canReplace
                ? undefined
                : 'Your role cannot change upstream credentials'
            }
            onClick={isSubscription ? onConnect : replace}
          >
            {credentialLabel}
          </Button>
        )}
      </>
    ) : undefined;

  const tabs: DetailTabItem<UpstreamView>[] = [
    {
      id: 'usage',
      label: capabilities.subscriptionQuota ? 'Limits' : 'Usage',
      content: usage,
    },
    { id: 'setup', label: 'Settings', content: setup },
    {
      id: 'requests',
      label: 'Requests',
      content: (
        <>
          <RequestsTab state={state} />
          <TopPrincipals state={state} />
        </>
      ),
    },
  ];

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
            kind={identity.plan}
            statusSentence={
              statusParts.length > 0 ? (
                <StatusSentence parts={statusParts} />
              ) : undefined
            }
            meta={[
              ...identity.facts,
              creditSource ? (
                <button
                  key="credits"
                  type="button"
                  data-testid="header-credits-from-link"
                  className="rounded-xs text-left text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-lg:min-h-11"
                  onClick={() => select(creditSource.peer_id)}
                >
                  Credits from {creditSource.peer_name}
                  {creditSources.length > 1
                    ? ` and ${creditSources.length - 1} more`
                    : ''}
                </button>
              ) : null,
            ]}
            id={upstream.id}
            idLabel="Upstream ID"
            enabled={upstream.enabled}
            switchLabel={`${upstream.name} serves requests`}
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
        notices={notices}
      >
        <DetailTabs<UpstreamView>
          ariaLabel={`Parts of ${upstream.name}`}
          items={tabs}
          value={view}
          onChange={setView}
        />
      </DetailPane>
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
      <div className="flex gap-6 border-b border-subtle pb-3">
        <Skeleton className="h-5 w-14" />
        <Skeleton className="h-5 w-18" />
        <Skeleton className="h-5 w-12" />
      </div>
      <div className="-mt-4 flex flex-col">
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
