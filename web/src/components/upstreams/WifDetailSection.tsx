import { KeyRound, RefreshCw, ShieldCheck } from 'lucide-react';
import { useState } from 'react';
import { toast } from 'sonner';
import type { Upstream, WifConfig, WifDeploymentIdentity } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { isMissingCredentialError } from '../../lib/providers';
import {
  useRecheckApiKey,
  useUpdateUpstream,
  useUpstreamCatalog,
} from '../../lib/queries';
import {
  DetailFact,
  DetailFacts,
  DetailRow,
  DetailRows,
  DetailSection,
} from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { Badge, Button, INPUT_SM_CLASS, StatusBadge } from '../ui/primitives';
import { EndpointRow } from './EndpointRow';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from './staleRevision';
import { VertexPriorityRetryRow } from './VertexPriorityRetry';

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
  protocol: string;
  target: string;
  audience: string;
} {
  const ex = wif.exchange;
  const override = wif.audience_override;
  switch (ex.kind) {
    case 'anthropic_rfc7523':
      return {
        protocol: 'Anthropic RFC 7523 JWT-bearer',
        target: `${ex.federation_rule_id} → ${ex.service_account_id}`,
        audience: override
          ? `Override · ${override}`
          : `Auto · ${ex.expected_audience ?? 'https://api.anthropic.com'}`,
      };
    case 'openai_rfc8693':
      return {
        protocol: 'OpenAI RFC 8693 token exchange',
        target: `${ex.identity_provider_id} → ${ex.service_account_id}`,
        audience: override
          ? `Override · ${override}`
          : `Auto · ${ex.expected_audience ?? 'https://api.openai.com/v1'}`,
      };
    case 'google_sts':
      return {
        protocol: 'Google Cloud STS',
        target: ex.service_account_email
          ? `${ex.workload_identity_provider} → ${ex.service_account_email}`
          : ex.workload_identity_provider,
        audience: override
          ? `Override · ${override}`
          : ex.expected_audience
            ? `Custom · ${ex.expected_audience}`
            : 'Auto · Workload Identity Provider',
      };
    case 'google_direct_metadata':
      return {
        protocol: 'GCP metadata access token',
        target: ex.quota_project_id
          ? `quota ${ex.quota_project_id}`
          : (ex.service_account ?? 'default metadata SA'),
        audience: 'Direct access token (no JWT exchange)',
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
}) {
  const catalogQ = useUpstreamCatalog(true);
  const identities: readonly WifDeploymentIdentity[] =
    catalogQ?.data?.wif_runtime.identities ?? [];

  const can = useOrdinaryPermission();
  const canEditScope = can('upstreams:update');
  const updateUpstream = useUpdateUpstream({ inlineError: true });
  const [scopeEditing, setScopeEditing] = useState(false);
  const [orgDraft, setOrgDraft] = useState('');
  const [projDraft, setProjDraft] = useState('');
  const [scopeError, setScopeError] = useState<string | null>(null);

  const wif = upstream.wif_config;
  const rawApplyError =
    applyErrorOverride ?? upstream.status.last_apply_error ?? null;
  const missingCred = isMissingCredentialError(rawApplyError) || !wif;
  const applyError = isMissingCredentialError(rawApplyError)
    ? null
    : rawApplyError;
  const matchedIdentity = wif?.identity_id
    ? (identities.find((item) => item.id === wif.identity_id) ?? null)
    : null;
  const legacyStage1 = wif ? legacySubjectSummary(wif) : null;
  const stage2 = wif ? exchangeSummary(wif) : null;
  const principal = upstream.wif_principal;
  const recheck = useRecheckApiKey();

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
    try {
      const res = await recheck.mutateAsync(upstream.id);
      if (res.verdict === 'ok') {
        toast.success(`WIF verification succeeded for ${upstream.name}`);
      } else {
        toast.error(res.detail ?? `WIF verification reported ${res.verdict}`);
      }
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : 'WIF verification failed',
      );
    }
  };

  const quotaProject =
    wif?.exchange.kind === 'google_sts' ||
    wif?.exchange.kind === 'google_direct_metadata'
      ? (wif.exchange.quota_project_id ??
        upstream.vertex?.quota_project_id ??
        null)
      : (upstream.vertex?.quota_project_id ?? null);

  return (
    <DetailSection
      span="full"
      title="Workload identity (WIF)"
      titleAddon={
        <>
          <HelpIcon
            tone="help"
            label="Two-stage Workload Identity Federation"
            text="The upstream binds a deployment-level Stage 1 identity (configured in cc-lb.toml / Helm) to this Stage 2 provider exchange. Stage 1 tokens are minted dynamically with this upstream's required audience."
          />
          <span role="status">
            <StatusBadge
              tone={missingCred ? 'warn' : applyError ? 'danger' : 'ok'}
              label={
                missingCred
                  ? 'Missing'
                  : applyError
                    ? 'Apply failed'
                    : 'Configured'
              }
            />
          </span>
        </>
      }
      action={
        canEdit ||
        canRecheck ||
        (canSwitchToStoredSecret && onSwitchToStoredSecret) ? (
          <div className="flex flex-wrap items-center gap-2">
            {canRecheck && !missingCred ? (
              <Button
                size="sm"
                iconLeft={<RefreshCw />}
                loading={recheck.isPending}
                onClick={handleRecheck}
              >
                Re-check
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
                  ? 'Switch to credential'
                  : 'Switch to API key'}
              </Button>
            ) : null}
          </div>
        ) : undefined
      }
    >
      <DetailFacts>
        <DetailFact label="Workload identity">
          {wif?.identity_id ? (
            <span className="font-mono text-data">
              {wif.identity_id}
              {matchedIdentity ? (
                <span className="font-sans text-text-muted">
                  {' '}
                  · {matchedIdentity.label} ({matchedIdentity.target_summary})
                </span>
              ) : (
                <span className="font-sans text-warn-text">
                  {' '}
                  (not declared in current server config)
                </span>
              )}
            </span>
          ) : legacyStage1 ? (
            <span className="font-mono text-data">{legacyStage1.detail}</span>
          ) : (
            '—'
          )}
        </DetailFact>
        <DetailFact label="Stage 2 exchange">
          {stage2 ? stage2.protocol : '—'}
        </DetailFact>
        <DetailFact label="Federated target">
          {stage2 ? (
            <span className="font-mono text-data break-all">
              {stage2.target}
            </span>
          ) : (
            '—'
          )}
        </DetailFact>
        {principal ? (
          <>
            <DetailFact label="Granted scope">
              <span className="flex flex-wrap items-center gap-1">
                {principal.scopes.length
                  ? principal.scopes.map((scope) => (
                      <Badge key={scope} tone="mono">
                        {scope}
                      </Badge>
                    ))
                  : 'None'}
                {onLinkUsageReports ? (
                  // Same flow as the usage card's chip: one path to link reports.
                  <button
                    type="button"
                    onClick={onLinkUsageReports}
                    className="text-caption text-accent-text underline underline-offset-2 hover:text-text focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent max-md:min-h-10"
                  >
                    Add org:admin for usage reports
                  </button>
                ) : null}
              </span>
            </DetailFact>
            {principal.service_account ? (
              <DetailFact label="Service account">
                <span className="break-words">
                  {principal.service_account.name}
                  {principal.service_account.organization_role
                    ? ` · ${principal.service_account.organization_role}`
                    : null}
                </span>
              </DetailFact>
            ) : null}
            {principal.organization ? (
              <DetailFact label="Organization">
                <span className="break-words">
                  {principal.organization.name}
                </span>
              </DetailFact>
            ) : null}
            {principal.workspace ? (
              <DetailFact label="Workspace">
                <span className="break-words">{principal.workspace.name}</span>{' '}
                <span className="font-mono text-data break-all">
                  {principal.workspace.id}
                </span>
              </DetailFact>
            ) : null}
          </>
        ) : null}
        {!principal?.workspace && configuredAnthropicWorkspace ? (
          <DetailFact label="Workspace">
            <span className="font-mono text-data break-all">
              {configuredAnthropicWorkspace}
            </span>
          </DetailFact>
        ) : null}
        <DetailFact label="Token audience">
          {stage2 ? (
            <span className="font-mono text-data break-all">
              {stage2.audience}
            </span>
          ) : (
            '—'
          )}
        </DetailFact>
        {upstream.kind === 'vertex_credential' && upstream.vertex ? (
          <>
            <DetailFact label="GCP project">
              <span className="font-mono text-data">
                {upstream.vertex.project_id ?? '—'}
              </span>
            </DetailFact>
            <DetailFact label="Vertex location">
              <span className="font-mono text-data">
                {upstream.vertex.location ?? '—'}
              </span>
            </DetailFact>
            <DetailFact label="Quota project">
              {quotaProject ? (
                <span className="font-mono text-data">{quotaProject}</span>
              ) : (
                '—'
              )}
            </DetailFact>
          </>
        ) : quotaProject ? (
          <DetailFact label="Quota project">
            <span className="font-mono text-data">{quotaProject}</span>
          </DetailFact>
        ) : null}
        <DetailFact label="Last error">{applyError ?? '—'}</DetailFact>
      </DetailFacts>
      <DetailRows className="mt-3">
        {upstream.kind === 'openai_api_key' ? (
          scopeEditing && canEditScope ? (
            <DetailRow label="OpenAI reporting scope">
              <div className="flex w-full flex-col gap-2">
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <input
                    aria-label="OpenAI organization ID"
                    className={INPUT_SM_CLASS}
                    placeholder="org-..."
                    spellCheck={false}
                    value={orgDraft}
                    disabled={updateUpstream.isPending}
                    onChange={(e) => setOrgDraft(e.target.value)}
                  />
                  <input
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
                canEditScope ? (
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
                ) : undefined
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
        {upstream.kind === 'vertex_credential' ? (
          <VertexPriorityRetryRow upstream={upstream} />
        ) : null}
      </DetailRows>
    </DetailSection>
  );
}
