import { ClipboardList, Copy, Power, ScrollText, Trash2 } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  apiKeyAccessOf,
  isPermissionDenied,
  keyUsageProvenance,
  WIF_RECONFIGURATION_REQUIRED,
} from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { failureText, reportFailure } from '../../../lib/errors';
import type { FaultNote } from '../../../lib/faultNote';
import { usePageRange } from '../../../lib/hooks/usePageRange';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { auditLink, logsLink } from '../../../lib/links';
import { useOAuthReconnectNudges } from '../../../lib/oauthReconnect';
import { providerPlanLabel } from '../../../lib/providerPlan';
import {
  capabilitiesOf,
  providerOf,
  upstreamAuthMode,
  vertexBillingUrl,
} from '../../../lib/providers';
import {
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
import {
  type FaultCode,
  type UpstreamFault,
  type UpstreamState,
  upstreamState,
} from '../../../lib/upstreamState';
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
import { cx, Skeleton } from '../../ui/primitives';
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
import { UpstreamLinksSection } from '../UpstreamLinksSection';
import {
  FinishUsageReportSetup,
  needsUsageReportScope,
  UsageReportLinkGuide,
  UsageReportSetupProgress,
} from '../UsageReportLink';
import { useUndoUpstream } from '../undoUpstream';
import { WifDetailSection } from '../WifDetailSection';
import { WarmupCardMinimal } from '../warmup/WarmupCardMinimal';
import { ConnectionDetails } from './ConnectionDetails';
import { OAuthConnection } from './OAuthConnection';
import { RequestsTab } from './RequestsTab';
import { SubscriptionUsage } from './SubscriptionUsage';
import { upstreamsRoute } from './search';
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
const LIMITS = '#upstream-limits';

/** Fixed in the dialog that saves another credential. */
const REPLACES: Partial<Record<FaultCode, true>> = {
  credential_missing: true,
  wif_reconfiguration: true,
  key_rejected: true,
};

/** A subscription's sign-in faults whose own action only opens the upstream. */
const RECONNECTS: Partial<Record<FaultCode, true>> = {
  refresh_token_expired: true,
  renewal_rejected: true,
  refresh_failing: true,
};

interface StatusLink {
  tone: FaultNote['tone'];
  /** Left out when the words stand for something that is not a fault. */
  fault?: UpstreamFault;
  words: string;
  /** The section that explains and fixes it. */
  target: typeof CONNECTION | typeof BILLING | typeof LIMITS;
}

/** Said only when something is wrong or unknown; the limits speak below. */
function useStatusLinks(state: UpstreamState): StatusLink[] {
  const { billing } = useUpstreamStates();
  if (state.off) return [];
  const isThis = ({ id }: Upstream) => id === state.upstream.id;
  let told = false;
  const links: StatusLink[] = faultNotes(state).map(
    ({ fault, stopped, tone, words }) => {
      // One stop is enough to say, on the first fault that proves it.
      const stop =
        !told && stopped
          ? `, ${stopped.charAt(0).toLowerCase()}${stopped.slice(1)}`
          : '';
      told ||= stopped !== null;
      return {
        fault,
        tone,
        words: `${words}${stop}`,
        target:
          fault.code === 'billing_stopped'
            ? BILLING
            : fault.code === 'plan_inactive'
              ? LIMITS
              : CONNECTION,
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
  onDeleted = onBack,
  onCreateAndLinkWif,
  onCreateAndLinkApiKey,
  onDeleting,
}: {
  upstream: Upstream;
  onBack: () => void;
  /** Opens the shared connect dialog for this provider. */
  onConnect: () => void;
  /** After a delete; the list decides what opens next and takes focus. */
  onDeleted?: () => void;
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
  const { range, setRange } = usePageRange();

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

  // ─── Layout ────────────────────────────────────────────────────────────────
  const { view, metric } = search;
  const tab = view === 'setup' ? 'setup' : 'usage';
  const setTab = (next: 'usage' | 'setup') =>
    void navigate({
      resetScroll: false,
      search: (previous) => ({ ...previous, view: next }),
    });
  const [workspaceEditing, setWorkspaceEditing] = useState(false);
  const [endpointEditing, setEndpointEditing] = useState(false);
  const [budgetEditing, setBudgetEditing] = useState(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const hold = useHeldScroll(bodyRef);
  // `?view=requests` lands on the requests, further down the Usage tab.
  useLayoutEffect(() => {
    if (view !== 'requests') return;
    const place =
      bodyRef.current?.querySelector<HTMLElement>('#upstream-requests');
    if (place) hold(place);
  }, [view, hold]);
  // A link to a place in the other tab opens that tab first.
  const [seek, setSeek] = useState<StatusLink['target'] | null>(null);
  useEffect(() => {
    if (!seek) return;
    if ((seek === CONNECTION) !== (tab === 'setup')) return;
    const place = bodyRef.current?.querySelector<HTMLElement>(seek);
    if (!place) return;
    setSeek(null);
    hold(place);
    place.focus({ preventScroll: true });
  }, [seek, tab, hold]);
  const goTo = (target: StatusLink['target']) => {
    setSeek(target);
    const next = target === CONNECTION ? 'setup' : 'usage';
    if (next !== tab) setTab(next);
  };

  // ─── Dialogs ───────────────────────────────────────────────────────────────
  const [change, setChange] = useState<ConnectChange | null>(null);
  const [reportingOpen, setReportingOpen] = useState(false);
  const [usageGuideOpen, setUsageGuideOpen] = useState(false);
  const replace = () => setChange('replace');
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
      search: (previous) => ({
        ...previous,
        action: undefined,
        view: 'setup',
      }),
    });
    if (!canReplace) return;
    if (isSubscription) onConnect();
    else if (state.faults.some(({ code }) => REPLACES[code])) {
      setChange('replace');
    }
  }, [action, canReplace, isSubscription, navigate, onConnect, state.faults]);

  /** The fault's own fix, or null where this role or page has none. */
  const repairOf = ({ action: fix, ask, code }: UpstreamFault) => {
    if (!fix || ask) return null;
    if (isSubscription && canReplace) {
      if (fix.kind !== 'open') return { label: fix.label, run: onConnect };
      if (RECONNECTS[code]) return { label: 'Reconnect', run: onConnect };
    }
    if (REPLACES[code]) return { label: fix.label, run: replace };
    if (code === 'billing_stopped') {
      return { label: fix.label, run: () => goTo(BILLING) };
    }
    return code === 'key_unchecked' || code === 'key_check_failed'
      ? { label: fix.label, run: () => goTo(CONNECTION) }
      : null;
  };

  // ─── API usage ─────────────────────────────────────────────────────────────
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
  const undoUpstream = useUndoUpstream();
  const remove = useDeleteUpstream();
  const [risky, setRisky] = useState<RiskyAction | null>(null);
  const saveEnabled = (
    enabled: boolean,
    warmup: boolean,
    spec_revision: number,
  ) =>
    toggle.mutateAsync({
      id: upstream.id,
      body: { enabled, ...(warmup ? { warmup_enabled: enabled } : {}) },
      spec_revision,
    });
  const notSwitched = (enabled: boolean) =>
    `${upstream.name} was not turned ${enabled ? 'on' : 'off'}`;
  const setEnabled = async (enabled: boolean) => {
    // Warm-up follows the upstream: off pauses it, on starts it again. Muse
    // warm-up is opt-in, so only its own switch turns it on.
    const warmup =
      capabilities.warmup &&
      upstream.warmup_enabled !== enabled &&
      !(enabled && upstream.kind === 'muse_oauth');
    try {
      const updated = await saveEnabled(
        enabled,
        warmup,
        upstream.spec_revision,
      );
      setRisky(null);
      undoToast({
        key: `upstream:${upstream.id}:enabled`,
        message: `${upstream.name} is ${enabled ? 'on' : 'off'}${
          warmup ? `, and its warm-up is ${enabled ? 'on' : 'off'} too` : ''
        }`,
        onUndo: () => {
          undoUpstream(
            updated,
            (now) =>
              now.enabled === enabled &&
              (!warmup || now.warmup_enabled === enabled),
            (specRevision) => saveEnabled(!enabled, warmup, specRevision),
          ).catch((error: unknown) =>
            reportFailure(notSwitched(!enabled), error),
          );
        },
      });
    } catch (error) {
      // Turning off is asked in a dialog, which shows its own failure.
      if (enabled) reportFailure(notSwitched(true), error);
    }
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
      label: 'Open in Logs',
      icon: <ScrollText />,
      to: logsLink({ upstream: upstream.id }),
    },
    {
      id: 'audit',
      label: 'Open in Audit',
      icon: <ClipboardList />,
      to: auditLink({ kind: 'upstream', id: upstream.id }),
    },
    {
      id: 'power',
      label: upstream.enabled ? 'Turn off' : 'Turn on',
      icon: <Power />,
      disabledReason: noEdit,
      onSelect: () => (upstream.enabled ? askTurnOff() : void setEnabled(true)),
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
      onMetricChange={(next) =>
        void navigate({
          replace: true,
          resetScroll: false,
          search: (previous) => ({ ...previous, metric: next }),
        })
      }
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
      upstream={upstream}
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

  const shared = {
    endpoint: (
      <EndpointRow
        upstream={upstream}
        editing={endpointEditing}
        onEditingChange={setEndpointEditing}
      />
    ),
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
      onEditEndpoint={() => setEndpointEditing(true)}
      {...shared}
    />
  );
  const setup = (
    <>
      {connection}
      <SetupRows>
        {capabilities.warmup ? (
          <WarmupCardMinimal
            upstream={upstream}
            credentialNoticeShown={nudge !== null}
          />
        ) : null}
        <UpstreamLinksSection
          upstream={upstream}
          allUpstreams={upstreams ?? []}
          canUpdate={canEdit}
          canCreate={can('upstreams:create')}
          wifRuntimeEnabled={wif.enabled}
          hasCompatibleWifIdentity={wif.compatible}
          onCreateAndLinkWif={(source) => onCreateAndLinkWif?.(source)}
          onCreateAndLinkApiKey={
            isSubscription
              ? (source) => onCreateAndLinkApiKey?.(source)
              : undefined
          }
        />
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
  const headerActions = capabilities.limitReset ? (
    <LimitResetAction
      key={upstream.id}
      upstream={upstream}
      credentialsStored={oauth.data?.has_credentials}
      quotaWindows={limitsError ? [] : state.windows}
    />
  ) : undefined;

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
              statusLinks.length > 0 ? (
                <span className="flex flex-wrap items-center gap-x-4 gap-y-1">
                  {statusLinks.map(({ tone, words, target, fault }) => {
                    const repair = fault ? repairOf(fault) : null;
                    return (
                      <span
                        key={words}
                        className="inline-flex flex-wrap items-center gap-x-3 gap-y-1"
                      >
                        <button
                          type="button"
                          className="touch-target inline-flex min-h-6 items-center gap-1.5 rounded-xs text-left hover:text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                          onClick={() => goTo(target)}
                        >
                          <span
                            aria-hidden="true"
                            className={cx('status-dot', tone)}
                          />
                          {words}
                        </button>
                        {repair ? (
                          <button
                            type="button"
                            className="touch-target min-h-6 rounded-xs font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                            onClick={repair.run}
                          >
                            {repair.label}
                          </button>
                        ) : null}
                      </span>
                    );
                  })}
                </span>
              ) : undefined
            }
            meta={identity.facts}
            id={upstream.id}
            idLabel="Upstream ID"
            enabled={upstream.enabled}
            switchLabel={`Use ${upstream.name}`}
            onEnabledChange={(next) =>
              next ? void setEnabled(true) : askTurnOff()
            }
            enabledDisabled={!canEdit}
            enabledLoading={toggle.isPending}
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
        <div ref={bodyRef} className="min-w-0">
          <DetailTabBar<'usage' | 'setup'>
            ariaLabel={`Parts of ${upstream.name}`}
            items={[
              { id: 'usage', label: 'Usage', content: watched },
              { id: 'setup', label: 'Connection', content: setup },
            ]}
            value={tab}
            onChange={setTab}
          />
        </div>
      </DetailPane>
      {isSubscription ? null : (
        <UpstreamConnectDialog
          target={
            change === null || !canReplace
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
        creditGrant={usageQ.data?.credit_grant ?? null}
        action={risky}
        pending={toggle.isPending || remove.isPending}
        error={
          risky === 'delete'
            ? remove.error &&
              failureText(`${upstream.name} was not deleted`, remove.error)
            : toggle.error && failureText(notSwitched(false), toggle.error)
        }
        onCancel={() => setRisky(null)}
        onTurnOff={() => void setEnabled(false)}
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
                onDeleted();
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
        <div className="mb-6 box-content flex h-11 items-center gap-8 border-b border-subtle px-3.5 pb-2.5 lg:h-8">
          <Skeleton className="h-4 w-10" />
          <Skeleton className="h-4 w-20" />
        </div>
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
