import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { Textarea } from '@ui-sdk/react/textarea';
import { ChevronDown, ChevronRight } from 'lucide-react';
import { useMemo, useState } from 'react';
import type {
  OpenaiSubjectTokenType,
  UpstreamCatalog,
  UpstreamKind,
  WifConfig,
  WifDeploymentIdentity,
  WifExchangeConfig,
  WifSubjectSource,
  WifTargetProvider,
} from '../../lib/api';
import { HelpIcon } from '../ui/HelpIcon';
import {
  Button,
  Field,
  INPUT_CLASS,
  Notice,
  ToggleSwitch,
} from '../ui/primitives';
import { Select, type SelectOption } from '../ui/Select';
import { CustomEndpointDisclosure } from './connect/parts';

export type WifExchangeKind = WifExchangeConfig['kind'];

export interface WifFormDraft {
  identityId: string;
  legacySubjectSource?: WifSubjectSource | null;
  audienceOverride: string;
  exchangeKind: WifExchangeKind;
  anthropicFederationRuleId: string;
  anthropicOrganizationId: string;
  anthropicServiceAccountId: string;
  anthropicWorkspaceId: string;
  openaiIdentityProviderId: string;
  openaiServiceAccountId: string;
  openaiSubjectTokenType: OpenaiSubjectTokenType;
  openaiOrgId: string;
  openaiProjectId: string;
  googleWorkloadIdentityProvider: string;
  googleServiceAccountEmail: string;
  googleQuotaProjectId: string;
  googleScopes: string;
  googleDirectQuotaProjectId: string;
  googleDirectScopes: string;
  baseUrlOpen: boolean;
  baseUrl: string;
  skipPreflight: boolean;
}

const DEFAULT_ANTHROPIC_AUDIENCE = 'https://api.anthropic.com';
const DEFAULT_OPENAI_AUDIENCE = 'https://api.openai.com/v1';
const DEFAULT_CLOUD_PLATFORM_SCOPE =
  'https://www.googleapis.com/auth/cloud-platform';
const DEFAULT_GEMINI_SCOPE =
  'https://www.googleapis.com/auth/generative-language.retriever';

export function providerKeyForKind(kind: UpstreamKind): WifTargetProvider {
  switch (kind) {
    case 'anthropic_api_key':
      return 'anthropic';
    case 'openai_api_key':
      return 'openai';
    case 'gemini_api_key':
      return 'gemini';
    default:
      return 'vertex';
  }
}

export function compatibleIdentitiesFor(
  identities: readonly WifDeploymentIdentity[],
  kind: UpstreamKind,
  exchangeKind: WifExchangeKind,
): WifDeploymentIdentity[] {
  const target = providerKeyForKind(kind);
  return identities.filter((identity) => {
    if (identity.kind === 'aws_sts' && exchangeKind !== 'google_sts') {
      return false;
    }
    if (
      identity.compatible_providers.length > 0 &&
      !identity.compatible_providers.includes(target)
    ) {
      return false;
    }
    if (
      exchangeKind === 'google_direct_metadata' &&
      !identity.supports_google_direct
    ) {
      return false;
    }
    return true;
  });
}

export function defaultExchangeKindFor(
  kind: UpstreamKind,
  identities: readonly WifDeploymentIdentity[] = [],
): WifExchangeKind {
  if (kind === 'anthropic_api_key') return 'anthropic_rfc7523';
  if (kind === 'openai_api_key') return 'openai_rfc8693';
  const hasDirect = identities.some((item) => item.supports_google_direct);
  return hasDirect && identities.length === 1
    ? 'google_direct_metadata'
    : 'google_sts';
}

export function derivedAudienceFor(draft: WifFormDraft): string {
  switch (draft.exchangeKind) {
    case 'anthropic_rfc7523':
      return DEFAULT_ANTHROPIC_AUDIENCE;
    case 'openai_rfc8693':
      return DEFAULT_OPENAI_AUDIENCE;
    case 'google_sts':
      return draft.googleWorkloadIdentityProvider.trim()
        ? `https://iam.googleapis.com${draft.googleWorkloadIdentityProvider.trim().startsWith('//iam.googleapis.com') ? draft.googleWorkloadIdentityProvider.trim().slice('//iam.googleapis.com'.length) : draft.googleWorkloadIdentityProvider.trim()}`
        : 'https://iam.googleapis.com/projects/.../providers/...';
    case 'google_direct_metadata':
      return 'Not used (direct GCP access token)';
  }
}

export function initialWifDraft(
  kind: UpstreamKind,
  existing?: WifConfig | null,
  existingBaseUrl?: string | null,
  identities: readonly WifDeploymentIdentity[] = [],
  existingVertexQuotaProjectId: string | null = null,
): WifFormDraft {
  const ex = existing?.exchange;
  const exchangeKind = ex ? ex.kind : defaultExchangeKindFor(kind, identities);
  const compatible = compatibleIdentitiesFor(identities, kind, exchangeKind);
  const existingCustomAudience =
    ex?.kind === 'anthropic_rfc7523'
      ? ex.expected_audience &&
        ex.expected_audience !== DEFAULT_ANTHROPIC_AUDIENCE
        ? ex.expected_audience
        : ''
      : ex?.kind === 'openai_rfc8693'
        ? ex.expected_audience &&
          ex.expected_audience !== DEFAULT_OPENAI_AUDIENCE
          ? ex.expected_audience
          : ''
        : ex?.kind === 'google_sts'
          ? (ex.expected_audience ?? '')
          : '';
  return {
    identityId:
      existing?.identity_id ??
      (existing?.subject_source ? '' : (compatible[0]?.id ?? '')),
    legacySubjectSource: existing?.identity_id
      ? null
      : (existing?.subject_source ?? null),
    audienceOverride: existing?.audience_override ?? existingCustomAudience,
    exchangeKind,
    anthropicFederationRuleId:
      ex?.kind === 'anthropic_rfc7523' ? ex.federation_rule_id : '',
    anthropicOrganizationId:
      ex?.kind === 'anthropic_rfc7523' ? ex.organization_id : '',
    anthropicServiceAccountId:
      ex?.kind === 'anthropic_rfc7523' ? ex.service_account_id : '',
    anthropicWorkspaceId:
      ex?.kind === 'anthropic_rfc7523' ? (ex.workspace_id ?? '') : '',
    openaiIdentityProviderId:
      ex?.kind === 'openai_rfc8693' ? ex.identity_provider_id : '',
    openaiServiceAccountId:
      ex?.kind === 'openai_rfc8693' ? ex.service_account_id : '',
    openaiSubjectTokenType:
      ex?.kind === 'openai_rfc8693' ? ex.subject_token_type : 'jwt',
    openaiOrgId: '',
    openaiProjectId: '',
    googleWorkloadIdentityProvider:
      ex?.kind === 'google_sts' ? ex.workload_identity_provider : '',
    googleServiceAccountEmail:
      ex?.kind === 'google_sts' ? (ex.service_account_email ?? '') : '',
    googleQuotaProjectId:
      ex?.kind === 'google_sts'
        ? (ex.quota_project_id ?? existingVertexQuotaProjectId ?? '')
        : (existingVertexQuotaProjectId ?? ''),
    googleScopes:
      ex?.kind === 'google_sts'
        ? ex.scopes.join(', ')
        : kind === 'gemini_api_key'
          ? DEFAULT_GEMINI_SCOPE
          : DEFAULT_CLOUD_PLATFORM_SCOPE,
    googleDirectQuotaProjectId:
      ex?.kind === 'google_direct_metadata'
        ? (ex.quota_project_id ?? existingVertexQuotaProjectId ?? '')
        : (existingVertexQuotaProjectId ?? ''),
    googleDirectScopes:
      ex?.kind === 'google_direct_metadata'
        ? ex.scopes.join(', ')
        : kind === 'gemini_api_key'
          ? DEFAULT_GEMINI_SCOPE
          : DEFAULT_CLOUD_PLATFORM_SCOPE,
    baseUrlOpen: Boolean(existingBaseUrl),
    baseUrl: existingBaseUrl ?? '',
    skipPreflight: false,
  };
}

function parseScopes(raw: string): string[] {
  return raw
    .split(/[\s,]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

function optionalTrim(raw: string): string | undefined {
  const trimmed = raw.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

export function normalizeGoogleWipResource(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.startsWith('https://iam.googleapis.com/')) {
    return `//iam.googleapis.com/${trimmed.slice('https://iam.googleapis.com/'.length)}`;
  }
  return raw;
}

export interface ParsedAnthropicWifSnippet {
  federationRuleId?: string;
  organizationId?: string;
  serviceAccountId?: string;
  workspaceId?: string;
}

/**
 * Extract Anthropic WIF identifiers from the Step 4 (Test) curl/Python/JSON
 * snippet so operators can paste once instead of copying 4 fields one by one.
 */
export function parseAnthropicWifSnippet(
  raw: string,
): ParsedAnthropicWifSnippet {
  const ruleMatch = /\bfdrl_[A-Za-z0-9]+\b/.exec(raw);
  const serviceAccountMatch = /\bsvac_[A-Za-z0-9]+\b/.exec(raw);
  const workspaceMatch = /\bwrkspc_[A-Za-z0-9]+\b/.exec(raw);
  const orgJsonMatch =
    /["']?organization_id["']?\s*[:=]\s*["']?([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}|org_[A-Za-z0-9]+)["']?/i.exec(
      raw,
    ) ??
    /\bANTHROPIC_ORGANIZATION_ID\s*=\s*["']?([^\s"']+)["']?/.exec(raw) ??
    /\b([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\b/i.exec(
      raw,
    );

  return {
    ...(ruleMatch ? { federationRuleId: ruleMatch[0] } : {}),
    ...(orgJsonMatch ? { organizationId: orgJsonMatch[1] } : {}),
    ...(serviceAccountMatch
      ? { serviceAccountId: serviceAccountMatch[0] }
      : {}),
    ...(workspaceMatch ? { workspaceId: workspaceMatch[0] } : {}),
  };
}

export function buildWifConfig(
  draft: WifFormDraft,
  catalog?: UpstreamCatalog | null,
): { ok: true; config: WifConfig } | { ok: false; error: string } {
  const identities = catalog?.wif_runtime.identities ?? [];
  const chosenIdentityId = draft.identityId.trim();
  const usingLegacySubjectSource =
    !chosenIdentityId && Boolean(draft.legacySubjectSource);

  if (!usingLegacySubjectSource && identities.length > 0 && !chosenIdentityId) {
    return {
      ok: false,
      error: 'Select a deployment workload identity for this upstream.',
    };
  }
  if (!usingLegacySubjectSource && !chosenIdentityId) {
    return {
      ok: false,
      error:
        'Configure a deployment workload identity under [[upstream_wif.identities]] first.',
    };
  }

  const chosenIdentity = identities.find(
    (item) => item.id === chosenIdentityId,
  );
  if (
    chosenIdentity?.kind === 'azure_imds' &&
    draft.exchangeKind !== 'google_direct_metadata' &&
    !optionalTrim(draft.audienceOverride)
  ) {
    return {
      ok: false,
      error:
        'Azure IMDS requires an Entra Application ID URI (api://<APP_ID>) in Expected audience.',
    };
  }
  if (
    draft.exchangeKind === 'google_direct_metadata' &&
    chosenIdentity &&
    !chosenIdentity.supports_google_direct
  ) {
    return {
      ok: false,
      error:
        'Direct GCP metadata access tokens require a gcp_metadata deployment identity.',
    };
  }

  const override = optionalTrim(draft.audienceOverride);
  let exchange: WifExchangeConfig;
  switch (draft.exchangeKind) {
    case 'anthropic_rfc7523': {
      const federation_rule_id = draft.anthropicFederationRuleId.trim();
      const organization_id = draft.anthropicOrganizationId.trim();
      const service_account_id = draft.anthropicServiceAccountId.trim();
      if (!federation_rule_id || !organization_id || !service_account_id) {
        return {
          ok: false,
          error:
            'Anthropic WIF requires federation rule ID, organization ID, and service account ID.',
        };
      }
      exchange = {
        kind: 'anthropic_rfc7523',
        federation_rule_id,
        organization_id,
        service_account_id,
        ...(optionalTrim(draft.anthropicWorkspaceId)
          ? { workspace_id: optionalTrim(draft.anthropicWorkspaceId) }
          : {}),
        expected_audience: override ?? DEFAULT_ANTHROPIC_AUDIENCE,
      };
      break;
    }
    case 'openai_rfc8693': {
      const identity_provider_id = draft.openaiIdentityProviderId.trim();
      const service_account_id = draft.openaiServiceAccountId.trim();
      if (!identity_provider_id || !service_account_id) {
        return {
          ok: false,
          error:
            'OpenAI WIF requires identity provider ID and service account ID.',
        };
      }
      exchange = {
        kind: 'openai_rfc8693',
        identity_provider_id,
        service_account_id,
        subject_token_type: draft.openaiSubjectTokenType,
        expected_audience: override ?? DEFAULT_OPENAI_AUDIENCE,
      };
      break;
    }
    case 'google_sts': {
      const workload_identity_provider =
        draft.googleWorkloadIdentityProvider.trim();
      if (!workload_identity_provider) {
        return {
          ok: false,
          error:
            'Google STS requires a Workload Identity Provider resource name.',
        };
      }
      exchange = {
        kind: 'google_sts',
        workload_identity_provider,
        ...(override ? { expected_audience: override } : {}),
        ...(optionalTrim(draft.googleServiceAccountEmail)
          ? {
              service_account_email: optionalTrim(
                draft.googleServiceAccountEmail,
              ),
            }
          : {}),
        ...(optionalTrim(draft.googleQuotaProjectId)
          ? { quota_project_id: optionalTrim(draft.googleQuotaProjectId) }
          : {}),
        scopes: parseScopes(draft.googleScopes),
      };
      break;
    }
    case 'google_direct_metadata': {
      exchange = {
        kind: 'google_direct_metadata',
        ...(optionalTrim(draft.googleDirectQuotaProjectId)
          ? {
              quota_project_id: optionalTrim(draft.googleDirectQuotaProjectId),
            }
          : {}),
        scopes: parseScopes(draft.googleDirectScopes),
      };
      break;
    }
  }

  return {
    ok: true,
    config:
      usingLegacySubjectSource && draft.legacySubjectSource
        ? {
            version: 1,
            subject_source: draft.legacySubjectSource,
            exchange,
          }
        : {
            version: 1,
            identity_id: chosenIdentityId,
            ...(override ? { audience_override: override } : {}),
            exchange,
          },
  };
}

const OPENAI_TOKEN_TYPE_OPTIONS: SelectOption[] = [
  { value: 'jwt', label: 'OIDC JWT (default)' },
  {
    value: 'id_token',
    label: 'OIDC ID token',
  },
];

export const IDENTITY_KIND_SHORT: Record<
  WifDeploymentIdentity['kind'],
  string
> = {
  file: 'Projected file',
  k8s_token_request: 'K8s TokenRequest',
  gcp_metadata: 'GCP Metadata',
  aws_sts: 'AWS STS SigV4',
  azure_imds: 'Azure IMDS',
  spiffe_socket: 'SPIFFE UDS',
};

export function WifConfigForm({
  kind,
  draft,
  onChange,
  catalog,
  busy = false,
  hideIdentitySelector = false,
  hideGoogleExchangeSelector = false,
  showAnthropicQuickFill = true,
  enforcePreflight = false,
  showEndpointDisclosure = true,
  endpointHint = 'Requests go here instead of the provider default endpoint (HTTPS required unless explicitly allowlisted).',
}: {
  kind: UpstreamKind;
  draft: WifFormDraft;
  onChange: (next: WifFormDraft) => void;
  catalog?: UpstreamCatalog | null;
  busy?: boolean;
  hideIdentitySelector?: boolean;
  hideGoogleExchangeSelector?: boolean;
  showAnthropicQuickFill?: boolean;
  enforcePreflight?: boolean;
  showEndpointDisclosure?: boolean;
  endpointHint?: string;
}) {
  const runtime = catalog?.wif_runtime;
  const allIdentities = runtime?.identities ?? [];
  const isGoogle = kind === 'vertex_credential' || kind === 'gemini_api_key';
  const [advancedOpen, setAdvancedOpen] = useState(
    Boolean(draft.baseUrlOpen || (!enforcePreflight && draft.skipPreflight)),
  );
  const [snippetStatus, setSnippetStatus] = useState<string | null>(null);
  const [snippetError, setSnippetError] = useState<string | null>(null);
  const [snippetDraft, setSnippetDraft] = useState('');

  const applyAnthropicSnippet = (raw: string): number => {
    const parsed = parseAnthropicWifSnippet(raw);
    const count =
      (parsed.federationRuleId ? 1 : 0) +
      (parsed.organizationId ? 1 : 0) +
      (parsed.serviceAccountId ? 1 : 0) +
      (parsed.workspaceId ? 1 : 0);
    if (count === 0) return 0;
    onChange({
      ...draft,
      ...(parsed.federationRuleId
        ? { anthropicFederationRuleId: parsed.federationRuleId }
        : {}),
      ...(parsed.organizationId
        ? { anthropicOrganizationId: parsed.organizationId }
        : {}),
      ...(parsed.serviceAccountId
        ? { anthropicServiceAccountId: parsed.serviceAccountId }
        : {}),
      ...(parsed.workspaceId
        ? { anthropicWorkspaceId: parsed.workspaceId }
        : {}),
    });
    setSnippetError(null);
    setSnippetStatus(`Auto-filled ${count} field${count === 1 ? '' : 's'}`);
    return count;
  };

  const compatibleIdentities = useMemo(
    () => compatibleIdentitiesFor(allIdentities, kind, draft.exchangeKind),
    [allIdentities, kind, draft.exchangeKind],
  );

  const anyGoogleDirectSupported = useMemo(
    () =>
      compatibleIdentitiesFor(allIdentities, kind, 'google_direct_metadata')
        .length > 0,
    [allIdentities, kind],
  );

  const googleExchangeOptions = useMemo<SelectOption[]>(() => {
    const opts: SelectOption[] = [
      { value: 'google_sts', label: 'Google Cloud STS (federated)' },
    ];
    if (
      anyGoogleDirectSupported ||
      draft.exchangeKind === 'google_direct_metadata'
    ) {
      opts.push({
        value: 'google_direct_metadata',
        label: 'GCP Metadata direct access token',
      });
    }
    return opts;
  }, [anyGoogleDirectSupported, draft.exchangeKind]);

  const configuredIdentityMissing =
    Boolean(draft.identityId.trim()) &&
    !compatibleIdentities.some((item) => item.id === draft.identityId) &&
    !draft.legacySubjectSource;

  const selectedIdentity = useMemo(() => {
    if (draft.legacySubjectSource && !draft.identityId.trim()) return null;
    if (draft.identityId.trim()) {
      return (
        compatibleIdentities.find((item) => item.id === draft.identityId) ??
        null
      );
    }
    return null;
  }, [compatibleIdentities, draft.identityId, draft.legacySubjectSource]);

  const identityOptions = useMemo<SelectOption[]>(
    () =>
      compatibleIdentities.map((item) => ({
        value: item.id,
        label: `${item.id} · ${IDENTITY_KIND_SHORT[item.kind]}`,
      })),
    [compatibleIdentities],
  );

  const set = <K extends keyof WifFormDraft>(
    key: K,
    value: WifFormDraft[K],
  ) => {
    onChange({ ...draft, [key]: value });
  };

  const autoAudience = derivedAudienceFor(draft);
  const effectiveAudience =
    optionalTrim(draft.audienceOverride) ?? autoAudience;
  const isAzureImds = selectedIdentity?.kind === 'azure_imds';
  const showPromotedAudience =
    draft.exchangeKind !== 'google_direct_metadata' &&
    (isAzureImds ||
      Boolean(selectedIdentity?.fixed_audience) ||
      draft.baseUrlOpen ||
      Boolean(optionalTrim(draft.audienceOverride)));
  const fixedAudienceMismatch =
    Boolean(selectedIdentity?.fixed_audience) &&
    draft.exchangeKind !== 'google_direct_metadata' &&
    effectiveAudience !== selectedIdentity?.fixed_audience;

  const audienceField =
    draft.exchangeKind !== 'google_direct_metadata' ? (
      <div className="flex flex-col gap-2">
        <Field
          label={
            isAzureImds
              ? 'Expected audience (Entra Application ID URI)'
              : selectedIdentity?.fixed_audience
                ? 'Expected audience (fixed-aud identity)'
                : draft.baseUrlOpen
                  ? 'Expected audience (custom endpoint)'
                  : 'Expected audience override (optional)'
          }
          hint={
            isAzureImds
              ? 'Required for Microsoft Entra ID (e.g. api://<APP_ID>); must match Entra App Registration URI and provider Allowed audience.'
              : draft.exchangeKind === 'google_sts'
                ? `Leave blank to match Workload Identity Provider (${autoAudience}). Set only if GCP provider configures Allowed audiences.`
                : `Leave blank to use ${autoAudience}.`
          }
        >
          <Input
            aria-label="Audience override"
            className={INPUT_CLASS}
            value={draft.audienceOverride}
            placeholder={
              isAzureImds ? 'api://<AZURE_APP_ID>' : `Auto (${autoAudience})`
            }
            spellCheck={false}
            disabled={busy}
            onChange={(e) => set('audienceOverride', e.target.value)}
          />
        </Field>
        {fixedAudienceMismatch && selectedIdentity?.fixed_audience ? (
          <Notice
            tone="warning"
            action={
              <Button
                size="sm"
                variant="secondary"
                disabled={busy}
                onClick={() =>
                  set('audienceOverride', selectedIdentity.fixed_audience ?? '')
                }
              >
                Use fixed aud
              </Button>
            }
          >
            <span className="font-mono">{selectedIdentity.id}</span> emits
            tokens with fixed <span className="font-mono">aud</span>{' '}
            <span className="font-mono">{selectedIdentity.fixed_audience}</span>
            , which differs from{' '}
            <span className="font-mono">{effectiveAudience}</span>. Configure
            the provider or set override to match.
          </Notice>
        ) : null}
      </div>
    ) : null;

  return (
    <div className="flex flex-col gap-3">
      {runtime && !runtime.enabled ? (
        <Notice tone="warning">
          Server <span className="font-mono">[upstream_wif]</span> is disabled
          in deployment config. Enable workload identities in Helm /{' '}
          <span className="font-mono">cc-lb.toml</span>
          {enforcePreflight
            ? ' before verifying this upstream.'
            : ' or open Advanced options → Skip live token preflight to save a draft.'}
        </Notice>
      ) : null}

      {draft.legacySubjectSource && !draft.identityId.trim() ? (
        <Notice tone="info">
          This upstream currently uses a legacy inline{' '}
          <span className="font-mono">subject_source</span> (
          <span className="font-mono">{draft.legacySubjectSource.kind}</span>).
          Saving keeps that source unless you bind a deployment workload
          identity from{' '}
          <span className="font-mono">[[upstream_wif.identities]]</span>.
        </Notice>
      ) : null}

      {runtime?.enabled &&
      !draft.legacySubjectSource &&
      compatibleIdentities.length === 0 ? (
        <Notice tone="warning">
          No configured deployment workload identity matches this provider or
          exchange mode. Review{' '}
          <Link
            to="/settings"
            search={{ category: undefined, field: undefined, q: undefined }}
            hash="workload-identities"
            className="text-accent-text underline underline-offset-2"
          >
            Settings → Workload identities
          </Link>
          .
        </Notice>
      ) : null}

      {configuredIdentityMissing && compatibleIdentities.length > 0 ? (
        <Notice tone="warning">
          Configured workload identity{' '}
          <span className="font-mono">{draft.identityId}</span> is unavailable
          or incompatible with{' '}
          <span className="font-mono">{draft.exchangeKind}</span>. Choose an
          available identity before saving.
        </Notice>
      ) : null}

      {!hideIdentitySelector &&
      !draft.legacySubjectSource &&
      !configuredIdentityMissing &&
      compatibleIdentities.length === 1 &&
      selectedIdentity ? (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-sm border border-subtle bg-bg-sub px-3 py-2">
          <div className="flex min-w-0 items-center gap-1.5 text-caption text-text-muted">
            <span>Workload identity</span>
            <HelpIcon
              label="Server workload identity"
              text="Workload identities are declared at deployment time in cc-lb.toml / Helm ([[upstream_wif.identities]]) and shown under Settings. Short-lived Stage 1 tokens are minted on demand for each upstream's required audience."
            />
          </div>
          <div className="flex min-w-0 items-center gap-2 text-body-sm">
            <span className="font-mono font-medium text-text">
              {selectedIdentity.id}
            </span>
            <span className="text-text-muted">
              {selectedIdentity.label} ({selectedIdentity.target_summary})
            </span>
          </div>
        </div>
      ) : !hideIdentitySelector && compatibleIdentities.length > 0 ? (
        <Field
          label="Workload identity"
          labelHelp={
            <HelpIcon
              label="Deployment workload identities"
              text="Choose which server workload identity declared at deployment time signs or mints assertions for this upstream."
            />
          }
          hint={
            selectedIdentity
              ? `${IDENTITY_KIND_SHORT[selectedIdentity.kind]} · ${selectedIdentity.target_summary}${
                  selectedIdentity.fixed_audience
                    ? ` · fixed aud ${selectedIdentity.fixed_audience}`
                    : ''
                }${
                  selectedIdentity.restriction_reason
                    ? ` · ${selectedIdentity.restriction_reason}`
                    : ''
                }`
              : undefined
          }
        >
          <Select
            aria-label="Workload identity"
            value={
              configuredIdentityMissing
                ? draft.identityId
                : (selectedIdentity?.id ?? '')
            }
            options={
              configuredIdentityMissing
                ? [
                    {
                      value: draft.identityId,
                      label: `${draft.identityId} (unavailable)`,
                    },
                    ...identityOptions,
                  ]
                : draft.legacySubjectSource
                  ? [
                      {
                        value: '',
                        label: `Keep legacy inline (${draft.legacySubjectSource.kind})`,
                      },
                      ...identityOptions,
                    ]
                  : identityOptions
            }
            disabled={busy}
            className="w-full"
            onChange={(next) => set('identityId', next)}
          />
        </Field>
      ) : null}

      {isGoogle && !hideGoogleExchangeSelector ? (
        <Field label="Google exchange">
          <Select
            aria-label="Google exchange"
            value={draft.exchangeKind}
            options={googleExchangeOptions}
            disabled={busy}
            className="w-full"
            onChange={(next) => {
              const exchangeKind = next as WifExchangeKind;
              const nextCompatible = compatibleIdentitiesFor(
                allIdentities,
                kind,
                exchangeKind,
              );
              onChange({
                ...draft,
                exchangeKind,
                identityId:
                  nextCompatible.find((item) => item.id === draft.identityId)
                    ?.id ??
                  nextCompatible[0]?.id ??
                  draft.identityId,
              });
            }}
          />
        </Field>
      ) : null}

      {draft.exchangeKind === 'anthropic_rfc7523' ? (
        <div className="flex flex-col gap-3">
          {showAnthropicQuickFill ? (
            <div className="well flex flex-col gap-1.5 p-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label
                  htmlFor="anthropic-wif-quick-paste"
                  className="text-caption font-medium text-text"
                >
                  Quick fill from Claude Console Step 4 curl snippet
                </label>
                {snippetStatus ? (
                  <span
                    data-testid="anthropic-snippet-status"
                    className="text-caption font-medium text-traffic-success-text"
                  >
                    {snippetStatus}
                  </span>
                ) : null}
              </div>
              <Textarea
                id="anthropic-wif-quick-paste"
                aria-label="Paste Claude Console Step 4 snippet"
                data-agent-secret
                rows={2}
                className={`${INPUT_CLASS} h-auto py-1.5 font-mono text-data`}
                value={snippetDraft}
                placeholder="Paste the curl command or JSON from Claude Console Step 4 (Test)…"
                spellCheck={false}
                disabled={busy}
                onChange={(e) => {
                  const raw = e.target.value;
                  setSnippetDraft(raw);
                  const applied = applyAnthropicSnippet(raw);
                  if (applied > 0) {
                    setSnippetDraft('');
                  } else {
                    setSnippetStatus(null);
                    setSnippetError(
                      raw.trim()
                        ? 'No Anthropic IDs found (expected fdrl_…, org UUID, svac_…).'
                        : null,
                    );
                  }
                }}
              />
              {snippetError ? (
                <p role="alert" className="text-caption text-danger-text">
                  {snippetError}
                </p>
              ) : null}
            </div>
          ) : null}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <Field label="Federation rule ID">
              <Input
                aria-label="Federation rule ID"
                data-agent-secret
                className={INPUT_CLASS}
                value={draft.anthropicFederationRuleId}
                placeholder="fdrl_..."
                spellCheck={false}
                disabled={busy}
                onPaste={(e) => {
                  const pasted = e.clipboardData.getData('text');
                  if (applyAnthropicSnippet(pasted) > 1) {
                    e.preventDefault();
                  }
                }}
                onChange={(e) => {
                  const val = e.target.value;
                  if (
                    val.includes('svac_') ||
                    val.includes('organization_id')
                  ) {
                    if (applyAnthropicSnippet(val) > 0) return;
                  }
                  set('anthropicFederationRuleId', val);
                }}
              />
            </Field>
            <Field label="Organization ID">
              <Input
                aria-label="Organization ID"
                className={INPUT_CLASS}
                value={draft.anthropicOrganizationId}
                placeholder="org UUID"
                spellCheck={false}
                disabled={busy}
                onChange={(e) => set('anthropicOrganizationId', e.target.value)}
              />
            </Field>
            <Field label="Service account ID">
              <Input
                aria-label="Service account ID"
                className={INPUT_CLASS}
                value={draft.anthropicServiceAccountId}
                placeholder="svac_..."
                spellCheck={false}
                disabled={busy}
                onChange={(e) =>
                  set('anthropicServiceAccountId', e.target.value)
                }
              />
            </Field>
            <Field label="Workspace ID (optional)">
              <Input
                aria-label="Workspace ID"
                className={INPUT_CLASS}
                value={draft.anthropicWorkspaceId}
                placeholder="wrkspc_..."
                spellCheck={false}
                disabled={busy}
                onChange={(e) => set('anthropicWorkspaceId', e.target.value)}
              />
            </Field>
          </div>
        </div>
      ) : draft.exchangeKind === 'openai_rfc8693' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Identity provider ID">
            <Input
              aria-label="Identity provider ID"
              className={INPUT_CLASS}
              value={draft.openaiIdentityProviderId}
              placeholder="idp_..."
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('openaiIdentityProviderId', e.target.value)}
            />
          </Field>
          <Field label="Service account ID">
            <Input
              aria-label="Service account ID"
              className={INPUT_CLASS}
              value={draft.openaiServiceAccountId}
              placeholder="user-... or sa_..."
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('openaiServiceAccountId', e.target.value)}
            />
          </Field>
          <Field
            label="Organization ID (optional)"
            hint="Non-secret org-... ID for matching your per-org OpenAI admin key."
          >
            <Input
              aria-label="OpenAI Organization ID"
              className={INPUT_CLASS}
              value={draft.openaiOrgId}
              placeholder="org-..."
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('openaiOrgId', e.target.value)}
            />
          </Field>
          <Field
            label="Project ID (optional)"
            hint="Scopes OpenAI usage and cost reporting to one project."
          >
            <Input
              aria-label="OpenAI Project ID"
              className={INPUT_CLASS}
              value={draft.openaiProjectId}
              placeholder="proj_..."
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('openaiProjectId', e.target.value)}
            />
          </Field>
        </div>
      ) : draft.exchangeKind === 'google_sts' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div className="sm:col-span-2">
            <Field
              label="Workload Identity Provider"
              hint="//iam.googleapis.com/projects/... (https:// converts automatically)"
            >
              <Input
                aria-label="Workload Identity Provider"
                className={`${INPUT_CLASS} font-mono text-data`}
                value={draft.googleWorkloadIdentityProvider}
                placeholder="//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/pool/providers/prov"
                spellCheck={false}
                disabled={busy}
                onChange={(e) =>
                  set(
                    'googleWorkloadIdentityProvider',
                    normalizeGoogleWipResource(e.target.value),
                  )
                }
              />
            </Field>
          </div>
          <Field label="Service account email (optional)">
            <Input
              aria-label="Service account email"
              className={INPUT_CLASS}
              value={draft.googleServiceAccountEmail}
              placeholder="vertex@project.iam.gserviceaccount.com"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('googleServiceAccountEmail', e.target.value)}
            />
          </Field>
          <Field
            label="Quota project ID (optional)"
            hint={
              kind === 'gemini_api_key'
                ? 'Required for Gemini Direct OAuth requests (x-goog-user-project).'
                : undefined
            }
          >
            <Input
              aria-label="Quota project ID"
              className={INPUT_CLASS}
              value={draft.googleQuotaProjectId}
              placeholder="my-gcp-project"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('googleQuotaProjectId', e.target.value)}
            />
          </Field>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div className="sm:col-span-2">
            <Field
              label="Quota project ID (optional)"
              hint={
                kind === 'gemini_api_key'
                  ? 'Required for Gemini Direct OAuth requests (x-goog-user-project).'
                  : undefined
              }
            >
              <Input
                aria-label="Quota project ID"
                className={INPUT_CLASS}
                value={draft.googleDirectQuotaProjectId}
                placeholder="my-gcp-project"
                spellCheck={false}
                disabled={busy}
                onChange={(e) =>
                  set('googleDirectQuotaProjectId', e.target.value)
                }
              />
            </Field>
          </div>
        </div>
      )}

      {showPromotedAudience ? audienceField : null}

      <div className="border-t border-subtle pt-2">
        <SdkButton
          type="button"
          className="inline-flex min-h-7 max-md:min-h-10 items-center gap-1.5 text-caption font-medium text-text-muted transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
          aria-expanded={advancedOpen}
          onClick={() => setAdvancedOpen((prev) => !prev)}
        >
          {advancedOpen ? (
            <ChevronDown className="size-3.5" aria-hidden="true" />
          ) : (
            <ChevronRight className="size-3.5" aria-hidden="true" />
          )}
          Advanced options
          <span className="font-mono text-text-faint">
            {!showPromotedAudience &&
            draft.exchangeKind !== 'google_direct_metadata'
              ? `· aud: ${optionalTrim(draft.audienceOverride) ?? 'Auto'}`
              : ''}
          </span>
        </SdkButton>

        {advancedOpen ? (
          <div className="mt-3 flex flex-col gap-3">
            {draft.exchangeKind === 'openai_rfc8693' ? (
              <Field label="Subject token type">
                <Select
                  aria-label="Subject token type"
                  value={draft.openaiSubjectTokenType}
                  options={OPENAI_TOKEN_TYPE_OPTIONS}
                  disabled={busy}
                  className="w-full"
                  onChange={(next) =>
                    set(
                      'openaiSubjectTokenType',
                      next as OpenaiSubjectTokenType,
                    )
                  }
                />
              </Field>
            ) : null}

            {draft.exchangeKind === 'google_sts' ||
            draft.exchangeKind === 'google_direct_metadata' ? (
              <Field label="OAuth scopes">
                <input
                  aria-label="OAuth scopes"
                  className={`${INPUT_CLASS} font-mono text-data`}
                  value={
                    draft.exchangeKind === 'google_sts'
                      ? draft.googleScopes
                      : draft.googleDirectScopes
                  }
                  placeholder={DEFAULT_CLOUD_PLATFORM_SCOPE}
                  spellCheck={false}
                  disabled={busy}
                  onChange={(e) =>
                    set(
                      draft.exchangeKind === 'google_sts'
                        ? 'googleScopes'
                        : 'googleDirectScopes',
                      e.target.value,
                    )
                  }
                />
              </Field>
            ) : null}

            {!showPromotedAudience ? audienceField : null}

            {showEndpointDisclosure ? (
              <CustomEndpointDisclosure
                open={draft.baseUrlOpen}
                value={draft.baseUrl}
                busy={busy}
                hint={endpointHint}
                onOpen={() => onChange({ ...draft, baseUrlOpen: true })}
                onChange={(value) => set('baseUrl', value)}
                onUseDefault={() =>
                  onChange({ ...draft, baseUrlOpen: false, baseUrl: '' })
                }
              />
            ) : null}

            {!enforcePreflight ? (
              <ToggleSwitch
                label="Skip live token preflight"
                description={
                  runtime?.preflight_supported === false
                    ? 'Split admin server cannot execute live Stage 1/2 preflight.'
                    : 'Save configuration without running a live token exchange probe first.'
                }
                checked={
                  runtime?.preflight_supported === false || draft.skipPreflight
                }
                disabled={busy || runtime?.preflight_supported === false}
                onChange={(e) => set('skipPreflight', e.target.checked)}
              />
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  );
}
