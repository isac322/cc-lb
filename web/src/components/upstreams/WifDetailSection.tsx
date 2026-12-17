import { ShieldCheck } from 'lucide-react';
import type { Upstream, WifConfig } from '../../lib/api';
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
  endpointEditing,
  onEndpointEditingChange,
  onEditWif,
}: {
  upstream: Upstream;
  canEdit: boolean;
  endpointEditing: boolean;
  onEndpointEditingChange: (editing: boolean) => void;
  onEditWif: () => void;
}) {
  const wif = upstream.wif_config;
  const applyError = upstream.status.last_apply_error;
  const stage1 = wif ? subjectSummary(wif) : null;
  const stage2 = wif ? exchangeSummary(wif) : null;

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
              tone={applyError ? 'danger' : wif ? 'ok' : 'warn'}
              label={
                applyError ? 'Apply failed' : wif ? 'Configured' : 'Missing'
              }
            />
          </span>
        </span>
      }
      action={
        canEdit ? (
          <Button size="sm" iconLeft={<ShieldCheck />} onClick={onEditWif}>
            Edit WIF
          </Button>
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
        <DetailFact label="Last error">{applyError ?? '—'}</DetailFact>
      </DetailFacts>
      <DetailRows className="mt-3">
        <EndpointRow
          upstream={upstream}
          kind={
            upstream.kind === 'vertex_credential' ? 'credential' : 'api_key'
          }
          editing={endpointEditing}
          onEditingChange={onEndpointEditingChange}
        />
      </DetailRows>
    </DetailSection>
  );
}
