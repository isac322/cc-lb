import { Input } from '@ui-sdk/react/input';
import { Check, Copy, KeyRound, RefreshCw, ShieldCheck } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  type Upstream,
  WIF_RECONFIGURATION_REQUIRED,
  type WifConfig,
  type WifDeploymentIdentity,
  wifRecheckFailureMessage,
} from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { isMissingCredentialError } from '../../lib/providers';
import {
  useUpdateUpstream,
  useUpstreamCatalog,
  useWifRecheck,
} from '../../lib/queries';
import { useCopyButton } from '../../lib/useCopyButton';
import {
  DetailFact,
  DetailFacts,
  DetailRow,
  DetailRows,
  DetailSection,
} from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { Badge, Button, INPUT_SM_CLASS, StatusBadge } from '../ui/primitives';
import { shortWorkspaceId } from './connect/apiKeyCopy';
import { EndpointRow } from './EndpointRow';
import { FallbackLocationsFact } from './FallbackLocations';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from './staleRevision';
import { WIF_AUTH_BLOCKED_LABEL } from './upstreamHealth';

function CopyIdButton({ value, label }: { value: string; label: string }) {
  const { copied, copy } = useCopyButton();
  return (
    <Button
      size="sm"
      variant="ghost"
      aria-label={`Copy ${label}`}
      iconLeft={
        copied ? <Check className="text-traffic-success-text" /> : <Copy />
      }
      onClick={() => void copy(value)}
    >
      {copied ? 'Copied' : 'Copy'}
    </Button>
  );
}

function legacySubjectSummary(wif: WifConfig): {
  id: string;
  detail: string;
} | null {
  const src = wif.subject_source;
  if (!src) return null;
  switch (src.kind) {
    case 'file':
      return { id: 'legacy-file', detail: `Projected file · ${src.path}` };
    case 'k8s_token_request':
      return {
        id: 'legacy-k8s',
        detail: `K8s TokenRequest · ${src.namespace}/${src.service_account}`,
      };
    case 'gcp_metadata':
      return {
        id: 'legacy-gcp',
        detail: `GCP Metadata · ${src.service_account ?? 'default'}`,
      };
    case 'aws_sts':
      return { id: 'legacy-aws', detail: `AWS STS · ${src.region ?? 'auto'}` };
    case 'azure_imds':
      return { id: 'legacy-azure', detail: `Azure IMDS · ${src.resource}` };
    case 'spiffe_socket':
      return {
        id: 'legacy-spiffe',
        detail: `SPIFFE UDS · ${src.spiffe_id ?? 'default SVID'}`,
      };
  }
}

function exchangeSummary(wif: WifConfig): {
  method: string;
  audience: string;
  ids: Array<{ label: string; value: string }>;
} {
  const ex = wif.exchange;
  const override = wif.audience_override;
  switch (ex.kind) {
    case 'anthropic_rfc7523': {
      const ids: Array<{ label: string; value: string }> = [
        { label: 'Federation rule ID', value: ex.federation_rule_id },
        { label: 'Organization ID', value: ex.organization_id },
        { label: 'Service account ID', value: ex.service_account_id },
      ];
      return {
        method: 'Anthropic JWT-bearer',
        audience:
          override ?? ex.expected_audience ?? 'https://api.anthropic.com',
        ids,
      };
    }
    case 'openai_rfc8693':
      return {
        method: 'OpenAI token exchange',
        audience:
          override ?? ex.expected_audience ?? 'https://api.openai.com/v1',
        ids: [
          { label: 'Identity provider ID', value: ex.identity_provider_id },
          { label: 'Service account ID', value: ex.service_account_id },
        ],
      };
    case 'google_sts': {
      const ids: Array<{ label: string; value: string }> = [
        {
          label: 'Workload Identity Provider',
          value: ex.workload_identity_provider,
        },
      ];
      if (ex.service_account_email) {
        ids.push({
          label: 'Service account email',
          value: ex.service_account_email,
        });
      }
      return {
        method: 'Google Cloud STS',
        audience:
          override ??
          ex.expected_audience ??
          'Auto (Workload Identity Provider)',
        ids,
      };
    }
    case 'google_direct_metadata':
      return {
        method: 'GCP metadata access token',
        audience: 'Not used (direct access token)',
        ids: ex.service_account
          ? [{ label: 'Service account', value: ex.service_account }]
          : [],
      };
  }
}

export function WifDetailSection({
  upstream,
  canEdit,
  canRecheck = false,
  canSwitchToStoredSecret = false,
  applyErrorOverride,
  endpointEditing,
  onEndpointEditingChange,
  onEditWif,
  onSwitchToStoredSecret,
  onLinkUsageReports,
  onOpenOpenaiReporting,
}: {
  upstream: Upstream;
  canEdit: boolean;
  canRecheck?: boolean;
  canSwitchToStoredSecret?: boolean;
  applyErrorOverride?: string | null;
  endpointEditing: boolean;
  onEndpointEditingChange: (editing: boolean) => void;
  onEditWif: () => void;
  onSwitchToStoredSecret?: () => void;
  /** Anthropic WIF without `org:admin`: opens the report-link guide. */
  onLinkUsageReports?: () => void;
  /** Opens the unified OpenAI reporting drawer (RPT-3 A). */
  onOpenOpenaiReporting?: () => void;
}) {
  const catalogQ = useUpstreamCatalog(true);
  const identities: readonly WifDeploymentIdentity[] =
    catalogQ?.data?.wif_runtime?.identities ?? [];

  const can = useOrdinaryPermission();
  const canEditScope = can('upstreams:update');
  const updateUpstream = useUpdateUpstream({ inlineError: true });
  const [scopeEditing, setScopeEditing] = useState(false);
  const [orgDraft, setOrgDraft] = useState('');
  const [projDraft, setProjDraft] = useState('');
  const [scopeError, setScopeError] = useState<string | null>(null);

  const wif = upstream.wif_config;
  const rawApplyError =
    upstream.status.last_apply_error ?? applyErrorOverride ?? null;
  const missingCred = isMissingCredentialError(rawApplyError) || !wif;
  const applyError = isMissingCredentialError(rawApplyError)
    ? null
    : rawApplyError;
  const matchedIdentity = wif?.identity_id
    ? (identities.find((item) => item.id === wif.identity_id) ?? null)
    : null;
  const legacyStage1 = wif ? legacySubjectSummary(wif) : null;
  const exchange = wif ? exchangeSummary(wif) : null;
  const principal = upstream.wif_principal;
  const recheck = useWifRecheck();
  const checkController = useRef<AbortController | null>(null);
  const [checkMessage, setCheckMessage] = useState<{
    tone: 'ok' | 'error';
    text: string;
  } | null>(null);
  useEffect(() => () => checkController.current?.abort(), []);
  const authBlocked = applyError === WIF_RECONFIGURATION_REQUIRED;
  const showRecheck = canRecheck && !missingCred;

  const isVerified =
    Boolean(principal) || upstream.api_key_access?.verified === true;

  const effectiveOpenaiOrg =
    upstream.openai_org_id ?? upstream.api_key_access?.openai_org_id ?? null;
  const effectiveOpenaiProject =
    upstream.openai_project_id ?? upstream.api_key_access?.project_id ?? null;
  const configuredAnthropicWorkspace =
    wif?.exchange.kind === 'anthropic_rfc7523'
      ? (wif.exchange.workspace_id ?? null)
      : null;

  const openScopeEditor = () => {
    setOrgDraft(effectiveOpenaiOrg ?? '');
    setProjDraft(effectiveOpenaiProject ?? '');
    setScopeError(null);
    setScopeEditing(true);
  };

  const saveScope = async () => {
    const nextOrg = orgDraft.trim();
    const nextProj = projDraft.trim();
    const body = {
      ...(nextOrg
        ? { openai_org_id: nextOrg }
        : effectiveOpenaiOrg
          ? { clear_openai_org_id: true }
          : {}),
      ...(nextProj
        ? { project_id: nextProj }
        : effectiveOpenaiProject
          ? { clear_project_id: true }
          : {}),
    };
    setScopeError(null);
    try {
      await updateUpstream.mutateAsync({
        id: upstream.id,
        spec_revision: upstream.spec_revision,
        body,
      });
      toast.success('OpenAI reporting scope saved');
      setScopeEditing(false);
    } catch (err) {
      setScopeError(
        isStaleRevision(err)
          ? STALE_EDITOR_MESSAGE
          : err instanceof Error
            ? err.message
            : 'Could not save OpenAI reporting scope.',
      );
    }
  };

  const handleRecheck = async () => {
    if (checkController.current) return;
    const controller = new AbortController();
    checkController.current = controller;
    const { signal } = controller;
    setCheckMessage(null);
    try {
      const result = await recheck.mutateAsync({ id: upstream.id, signal });
      if (signal.aborted) return;
      setCheckMessage(
        result === 'ok'
          ? {
              tone: 'ok',
              text: 'WIF exchange verified. This check does not confirm billing recovery.',
            }
          : { tone: 'error', text: wifRecheckFailureMessage(result) },
      );
    } catch (err) {
      if (signal.aborted) return;
      setCheckMessage({
        tone: 'error',
        text: isStaleRevision(err)
          ? wifRecheckFailureMessage('superseded')
          : err instanceof Error
            ? err.message
            : 'WIF verification failed.',
      });
    } finally {
      checkController.current = null;
    }
  };

  const quotaProject =
    wif?.exchange.kind === 'google_sts' ||
    wif?.exchange.kind === 'google_direct_metadata'
      ? (wif.exchange.quota_project_id ??
        upstream.vertex?.quota_project_id ??
        null)
      : (upstream.vertex?.quota_project_id ?? null);

  const workspaceIdValue =
    principal?.workspace?.id ?? configuredAnthropicWorkspace;

  return (
    <DetailSection
      span="full"
      title="Workload identity (WIF)"
      titleAddon={
        <>
          <HelpIcon
            tone="help"
            label="Two-stage Workload Identity Federation"
            text="Binds a deployment-level workload identity (configured in cc-lb.toml or Helm) to this provider exchange. Short-lived tokens are minted dynamically with the audience this upstream needs."
          />
          {missingCred || applyError ? (
            <span role="status">
              <StatusBadge
                tone={missingCred ? 'warn' : 'danger'}
                label={
                  missingCred
                    ? 'Missing'
                    : authBlocked
                      ? WIF_AUTH_BLOCKED_LABEL
                      : 'Apply failed'
                }
              />
            </span>
          ) : null}
        </>
      }
      action={
        canEdit ||
        showRecheck ||
        (canSwitchToStoredSecret && onSwitchToStoredSecret) ? (
          <div className="flex flex-wrap items-center gap-2">
            {showRecheck ? (
              <Button
                size="sm"
                variant="ghost"
                iconLeft={<RefreshCw />}
                loading={recheck.isPending}
                onClick={() => void handleRecheck()}
              >
                {recheck.isPending ? 'Checking…' : 'Re-check'}
              </Button>
            ) : null}
            {canEdit ? (
              <Button size="sm" iconLeft={<ShieldCheck />} onClick={onEditWif}>
                Edit WIF
              </Button>
            ) : null}
            {canSwitchToStoredSecret && onSwitchToStoredSecret ? (
              <Button
                size="sm"
                variant="ghost"
                iconLeft={<KeyRound />}
                onClick={onSwitchToStoredSecret}
              >
                {upstream.kind === 'vertex_credential'
                  ? 'Switch to Google credential'
                  : 'Switch to API key'}
              </Button>
            ) : null}
          </div>
        ) : undefined
      }
    >
      {authBlocked ? (
        <p className="mb-3 text-body-sm text-text-muted">
          The provider rejected the token exchange configuration. Review the
          federation settings, then re-check before routing can resume.
        </p>
      ) : applyError ? (
        <p className="mb-3 text-body-sm break-words text-danger-text">
          {applyError}
        </p>
      ) : null}
      {!upstream.enabled ? (
        <p className="mb-3 text-body-sm text-text-muted">
          This upstream is disabled and does not receive traffic.
        </p>
      ) : null}
      {checkMessage ? (
        <p
          role={checkMessage.tone === 'error' ? 'alert' : 'status'}
          className={
            checkMessage.tone === 'error'
              ? 'mb-3 text-body-sm break-words text-danger-text'
              : 'mb-3 text-body-sm text-text-muted'
          }
        >
          {checkMessage.text}
        </p>
      ) : null}

      <DetailFacts className="grid-cols-1 @sm:grid-cols-2">
        <DetailFact label="Identity">
          {wif?.identity_id ? (
            <span className="break-words">
              <span className="font-mono text-data">{wif.identity_id}</span>
              {matchedIdentity ? (
                <span className="text-text-muted">
                  {' '}
                  · {matchedIdentity.label}
                </span>
              ) : (
                <span className="text-warn-text"> (missing from server)</span>
              )}
            </span>
          ) : legacyStage1 ? (
            <span>{legacyStage1.detail}</span>
          ) : (
            '—'
          )}
        </DetailFact>
        <DetailFact label="Exchange">
          {exchange ? exchange.method : '—'}
        </DetailFact>
        {principal?.organization ? (
          <DetailFact label="Organization">
            <span className="break-words">{principal.organization.name}</span>
          </DetailFact>
        ) : null}
        {principal?.service_account ? (
          <DetailFact label="Service account">
            <span className="break-words">
              {principal.service_account.name}
              {principal.service_account.organization_role
                ? ` · ${principal.service_account.organization_role}`
                : null}
            </span>
          </DetailFact>
        ) : null}
        {upstream.kind === 'vertex_credential' && upstream.vertex ? (
          <>
            <DetailFact label="GCP project">
              <span className="font-mono text-data">
                {upstream.vertex.project_id ?? '—'}
              </span>
            </DetailFact>
            <DetailFact label="Location">
              <span className="font-mono text-data">
                {upstream.vertex.location ?? '—'}
              </span>
            </DetailFact>
            <FallbackLocationsFact vertex={upstream.vertex} />
          </>
        ) : null}
        {applyError && !authBlocked ? (
          <DetailFact label="Last error">
            <span className="text-danger-text break-words">{applyError}</span>
          </DetailFact>
        ) : null}
      </DetailFacts>

      {!isVerified && !missingCred ? (
        <p className="mt-2 text-caption text-text-faint">
          Not yet verified — run Re-check to verify credentials
          {upstream.kind === 'anthropic_api_key'
            ? ' and inspect granted scopes'
            : ''}
          .
        </p>
      ) : null}

      <DetailRows className="mt-3">
        {principal ? (
          <DetailRow
            label="Granted scope"
            action={
              onLinkUsageReports ? (
                <Button size="sm" variant="ghost" onClick={onLinkUsageReports}>
                  Finish report setup
                </Button>
              ) : undefined
            }
          >
            <span className="flex flex-wrap items-center gap-1">
              {principal.scopes.length
                ? principal.scopes.map((scope) => (
                    <Badge key={scope} tone="mono">
                      {scope}
                    </Badge>
                  ))
                : 'None'}
            </span>
          </DetailRow>
        ) : null}

        {workspaceIdValue ? (
          <DetailRow
            label="Workspace"
            action={
              <CopyIdButton value={workspaceIdValue} label="Workspace ID" />
            }
          >
            <span className="inline-flex flex-wrap items-center gap-1.5">
              {principal?.workspace?.name ? (
                <span>{principal.workspace.name}</span>
              ) : null}
              <span
                className="font-mono text-data text-text-muted"
                title={workspaceIdValue}
              >
                {shortWorkspaceId(workspaceIdValue)}
              </span>
            </span>
          </DetailRow>
        ) : null}

        {exchange?.ids.map((item) => (
          <DetailRow
            key={item.label}
            label={item.label}
            action={<CopyIdButton value={item.value} label={item.label} />}
          >
            <span className="font-mono text-data break-all">{item.value}</span>
          </DetailRow>
        ))}

        {quotaProject &&
        (upstream.kind !== 'vertex_credential' ||
          quotaProject !== upstream.vertex?.project_id) ? (
          <DetailRow
            label="Quota project"
            action={<CopyIdButton value={quotaProject} label="Quota project" />}
          >
            <span className="font-mono text-data break-all">
              {quotaProject}
            </span>
          </DetailRow>
        ) : null}

        {exchange ? (
          <DetailRow label="Token audience">
            <span className="font-mono text-data break-all">
              {exchange.audience}
            </span>
          </DetailRow>
        ) : null}

        {upstream.kind === 'openai_api_key' ? (
          scopeEditing && canEditScope ? (
            <DetailRow label="OpenAI reporting scope">
              <div className="flex w-full flex-col gap-2">
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <Input
                    aria-label="OpenAI organization ID"
                    className={INPUT_SM_CLASS}
                    placeholder="org-..."
                    spellCheck={false}
                    value={orgDraft}
                    disabled={updateUpstream.isPending}
                    onChange={(e) => setOrgDraft(e.target.value)}
                  />
                  <Input
                    aria-label="OpenAI project ID"
                    className={INPUT_SM_CLASS}
                    placeholder="proj_..."
                    spellCheck={false}
                    value={projDraft}
                    disabled={updateUpstream.isPending}
                    onChange={(e) => setProjDraft(e.target.value)}
                  />
                </div>
                {scopeError ? (
                  <p role="alert" className="text-caption text-danger-text">
                    {scopeError}
                  </p>
                ) : null}
                <div className="flex items-center gap-2">
                  <Button
                    size="sm"
                    variant="primary"
                    loading={updateUpstream.isPending}
                    data-testid="wif-openai-scope-save"
                    onClick={() => void saveScope()}
                  >
                    Save
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={updateUpstream.isPending}
                    onClick={() => setScopeEditing(false)}
                  >
                    Cancel
                  </Button>
                </div>
              </div>
            </DetailRow>
          ) : (
            <DetailRow
              label="OpenAI reporting scope"
              action={
                <div className="flex items-center gap-1.5">
                  {onOpenOpenaiReporting ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={onOpenOpenaiReporting}
                    >
                      Admin key
                    </Button>
                  ) : null}
                  {canEditScope ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      data-testid="wif-openai-scope-edit"
                      onClick={openScopeEditor}
                    >
                      {effectiveOpenaiOrg || effectiveOpenaiProject
                        ? 'Edit'
                        : 'Set'}
                    </Button>
                  ) : null}
                </div>
              }
            >
              {effectiveOpenaiOrg || effectiveOpenaiProject ? (
                <span className="font-mono text-data break-all">
                  {[effectiveOpenaiOrg, effectiveOpenaiProject]
                    .filter(Boolean)
                    .join(' · ')}
                </span>
              ) : (
                <span className="text-text-faint">Not set</span>
              )}
            </DetailRow>
          )
        ) : null}
        <EndpointRow
          upstream={upstream}
          kind="credential"
          editing={endpointEditing}
          onEditingChange={onEndpointEditingChange}
        />
      </DetailRows>
    </DetailSection>
  );
}
