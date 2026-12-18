import { KeyRound, RefreshCw, ShieldCheck } from 'lucide-react';
import { toast } from 'sonner';
import type { Upstream, WifConfig, WifDeploymentIdentity } from '../../lib/api';
import { isMissingCredentialError } from '../../lib/providers';
import { useRecheckApiKey, useUpstreamCatalog } from '../../lib/queries';
import {
  DetailFact,
  DetailFacts,
  DetailRows,
  DetailSection,
} from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { Badge, Button, StatusBadge } from '../ui/primitives';
import { isAnthropicBaseUrl } from './connect/apiKeyCopy';
import { EndpointRow } from './EndpointRow';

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
}) {
  const catalogQ = useUpstreamCatalog(true);
  const identities: readonly WifDeploymentIdentity[] =
    catalogQ?.data?.wif_runtime.identities ?? [];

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
      title={
        <span className="inline-flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1.5">
            Workload identity (WIF)
            <HelpIcon
              tone="help"
              label="Two-stage Workload Identity Federation"
              text="The upstream binds a deployment-level Stage 1 identity (configured in cc-lb.toml / Helm) to this Stage 2 provider exchange. Stage 1 tokens are minted dynamically with this upstream's required audience."
            />
          </span>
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
        </span>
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
            <DetailFact
              label={
                // The hint lives in the label so it never wraps alone beside
                // a long scope badge in a narrow column.
                <span className="inline-flex items-center gap-1">
                  Granted scope
                  {!principal.scopes.includes('org:admin') &&
                  isAnthropicBaseUrl(upstream.base_url ?? '') ? (
                    <HelpIcon
                      tone="help"
                      label="Usage reporting requires org:admin"
                      text="Grant org:admin on the Anthropic federation rule, then run Re-check."
                    />
                  ) : null}
                </span>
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
