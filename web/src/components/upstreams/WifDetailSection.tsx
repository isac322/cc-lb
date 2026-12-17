import { KeyRound, RefreshCw, ShieldCheck } from 'lucide-react';
import { toast } from 'sonner';
import type { Upstream, WifConfig } from '../../lib/api';
import { isMissingCredentialError } from '../../lib/providers';
import { useRecheckApiKey } from '../../lib/queries';
import {
  DetailFact,
  DetailFacts,
  DetailRows,
  DetailSection,
} from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { Button, StatusBadge } from '../ui/primitives';
import { EndpointRow } from './EndpointRow';

function subjectSummary(wif: WifConfig): { source: string; target: string } {
  const src = wif.subject_source;
  switch (src.kind) {
    case 'file':
      return { source: 'Projected file', target: src.path };
    case 'k8s_token_request':
      return {
        source: 'Kubernetes TokenRequest',
        target: `${src.namespace}/${src.service_account} (${src.audience})`,
      };
    case 'gcp_metadata':
      return {
        source: 'GCP metadata server',
        target: `${src.service_account ?? 'default'}${src.audience ? ` · ${src.audience}` : ''}`,
      };
    case 'aws_sts':
      return {
        source: 'AWS STS GetCallerIdentity',
        target: `${src.audience}${src.region ? ` (${src.region})` : ''}`,
      };
    case 'azure_imds':
      return {
        source: 'Azure IMDS',
        target: src.resource,
      };
    case 'spiffe_socket':
      return {
        source: 'SPIFFE Workload API',
        target: src.audience.join(', '),
      };
  }
}

function exchangeSummary(wif: WifConfig): {
  protocol: string;
  identity: string;
} {
  const ex = wif.exchange;
  switch (ex.kind) {
    case 'anthropic_rfc7523':
      return {
        protocol: 'Anthropic RFC 7523 JWT-bearer',
        identity: `${ex.federation_rule_id} → ${ex.service_account_id}`,
      };
    case 'openai_rfc8693':
      return {
        protocol: 'OpenAI RFC 8693 token exchange',
        identity: `${ex.identity_provider_id} → ${ex.service_account_id}`,
      };
    case 'google_sts':
      return {
        protocol: 'Google Cloud STS',
        identity: ex.service_account_email
          ? `${ex.workload_identity_provider} → ${ex.service_account_email}`
          : ex.workload_identity_provider,
      };
    case 'google_direct_metadata':
      return {
        protocol: 'GCP metadata access token',
        identity: ex.service_account ?? 'default',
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
  const wif = upstream.wif_config;
  const rawApplyError =
    applyErrorOverride ?? upstream.status.last_apply_error ?? null;
  const missingCred = isMissingCredentialError(rawApplyError) || !wif;
  const applyError = isMissingCredentialError(rawApplyError)
    ? null
    : rawApplyError;
  const stage1 = wif ? subjectSummary(wif) : null;
  const stage2 = wif ? exchangeSummary(wif) : null;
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
              text="Short-lived Stage 1 assertions are exchanged at runtime for Stage 2 upstream tokens. No static upstream secrets are stored."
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
        <DetailFact label="Stage 1 source">
          {stage1 ? stage1.source : '—'}
        </DetailFact>
        <DetailFact label="Stage 1 target">
          {stage1 ? (
            <span className="font-mono text-data break-all">
              {stage1.target}
            </span>
          ) : (
            '—'
          )}
        </DetailFact>
        <DetailFact label="Stage 2 exchange">
          {stage2 ? stage2.protocol : '—'}
        </DetailFact>
        <DetailFact label="Federated identity">
          {stage2 ? (
            <span className="font-mono text-data break-all">
              {stage2.identity}
            </span>
          ) : (
            '—'
          )}
        </DetailFact>
        {wif?.exchange.kind === 'anthropic_rfc7523' ? (
          <>
            <DetailFact label="Organization ID">
              <span className="font-mono text-data break-all">
                {wif.exchange.organization_id}
              </span>
            </DetailFact>
            <DetailFact label="Workspace">
              <span className="font-mono text-data break-all">
                {wif.exchange.workspace_id ??
                  upstream.workspace_id ??
                  'Org default'}
              </span>
            </DetailFact>
            <DetailFact label="Expected audience">
              <span className="font-mono text-data break-all">
                {wif.exchange.expected_audience}
              </span>
            </DetailFact>
          </>
        ) : null}
        {wif?.exchange.kind === 'openai_rfc8693' ? (
          <>
            <DetailFact label="Token type">
              <span className="font-mono text-data">
                {wif.exchange.subject_token_type}
              </span>
            </DetailFact>
            <DetailFact label="Expected audience">
              <span className="font-mono text-data break-all">
                {wif.exchange.expected_audience}
              </span>
            </DetailFact>
          </>
        ) : null}
        {wif?.exchange.kind === 'google_sts' ||
        wif?.exchange.kind === 'google_direct_metadata' ? (
          <>
            <DetailFact label="Quota project">
              <span className="font-mono text-data break-all">
                {wif.exchange.quota_project_id ??
                  upstream.vertex?.quota_project_id ??
                  'Not set'}
              </span>
            </DetailFact>
            {wif.exchange.scopes.length > 0 ? (
              <DetailFact label="Scopes">
                <span className="font-mono text-data break-all">
                  {wif.exchange.scopes.join(', ')}
                </span>
              </DetailFact>
            ) : null}
          </>
        ) : null}
        {upstream.kind === 'vertex_credential' && upstream.vertex ? (
          <>
            <DetailFact label="Project ID">
              <span className="font-mono text-data break-all">
                {upstream.vertex.project_id ?? 'Express'}
              </span>
            </DetailFact>
            <DetailFact label="Location">
              <span className="font-mono text-data">
                {upstream.vertex.location ?? 'global'}
              </span>
            </DetailFact>
          </>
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
