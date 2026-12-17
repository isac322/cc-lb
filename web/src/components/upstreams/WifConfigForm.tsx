import { useMemo } from 'react';
import type {
  OpenaiSubjectTokenType,
  UpstreamCatalog,
  UpstreamKind,
  WifConfig,
  WifExchangeConfig,
  WifSubjectSource,
} from '../../lib/api';
import { Field, INPUT_CLASS, Notice, ToggleSwitch } from '../ui/primitives';
import { Select, type SelectOption } from '../ui/Select';
import { CustomEndpointDisclosure } from './connect/parts';

export type WifSubjectSourceKind = WifSubjectSource['kind'];
export type WifExchangeKind = WifExchangeConfig['kind'];

export interface WifFormDraft {
  subjectKind: WifSubjectSourceKind;
  filePath: string;
  k8sNamespace: string;
  k8sServiceAccount: string;
  k8sAudience: string;
  k8sExpirationSeconds: string;
  gcpServiceAccount: string;
  gcpAudience: string;
  exchangeKind: WifExchangeKind;
  anthropicFederationRuleId: string;
  anthropicOrganizationId: string;
  anthropicServiceAccountId: string;
  anthropicWorkspaceId: string;
  anthropicExpectedAudience: string;
  openaiIdentityProviderId: string;
  openaiServiceAccountId: string;
  openaiSubjectTokenType: OpenaiSubjectTokenType;
  openaiExpectedAudience: string;
  googleWorkloadIdentityProvider: string;
  googleServiceAccountEmail: string;
  googleQuotaProjectId: string;
  googleScopes: string;
  googleDirectServiceAccount: string;
  googleDirectQuotaProjectId: string;
  googleDirectScopes: string;
  baseUrlOpen: boolean;
  baseUrl: string;
  skipPreflight: boolean;
}

const DEFAULT_ANTHROPIC_AUDIENCE = 'https://api.anthropic.com';
const DEFAULT_OPENAI_AUDIENCE = 'https://auth.openai.com';
const DEFAULT_CLOUD_PLATFORM_SCOPE =
  'https://www.googleapis.com/auth/cloud-platform';

export function defaultExchangeKindFor(kind: UpstreamKind): WifExchangeKind {
  if (kind === 'anthropic_api_key') return 'anthropic_rfc7523';
  if (kind === 'openai_api_key') return 'openai_rfc8693';
  return 'google_sts';
}

export function initialWifDraft(
  kind: UpstreamKind,
  existing?: WifConfig | null,
  existingBaseUrl?: string | null,
): WifFormDraft {
  const src = existing?.subject_source;
  const ex = existing?.exchange;
  const exchangeKind = ex ? ex.kind : defaultExchangeKindFor(kind);
  return {
    subjectKind:
      src &&
      (src.kind === 'file' ||
        src.kind === 'k8s_token_request' ||
        src.kind === 'gcp_metadata')
        ? src.kind
        : 'file',
    filePath: src?.kind === 'file' ? src.path : '',
    k8sNamespace: src?.kind === 'k8s_token_request' ? src.namespace : 'default',
    k8sServiceAccount:
      src?.kind === 'k8s_token_request' ? src.service_account : '',
    k8sAudience:
      src?.kind === 'k8s_token_request'
        ? src.audience
        : exchangeKind === 'anthropic_rfc7523'
          ? DEFAULT_ANTHROPIC_AUDIENCE
          : exchangeKind === 'openai_rfc8693'
            ? DEFAULT_OPENAI_AUDIENCE
            : '',
    k8sExpirationSeconds:
      src?.kind === 'k8s_token_request' && src.expiration_seconds != null
        ? String(src.expiration_seconds)
        : '',
    gcpServiceAccount:
      src?.kind === 'gcp_metadata' ? (src.service_account ?? '') : '',
    gcpAudience: src?.kind === 'gcp_metadata' ? (src.audience ?? '') : '',
    exchangeKind,
    anthropicFederationRuleId:
      ex?.kind === 'anthropic_rfc7523' ? ex.federation_rule_id : '',
    anthropicOrganizationId:
      ex?.kind === 'anthropic_rfc7523' ? ex.organization_id : '',
    anthropicServiceAccountId:
      ex?.kind === 'anthropic_rfc7523' ? ex.service_account_id : '',
    anthropicWorkspaceId:
      ex?.kind === 'anthropic_rfc7523' ? (ex.workspace_id ?? '') : '',
    anthropicExpectedAudience:
      ex?.kind === 'anthropic_rfc7523'
        ? ex.expected_audience
        : DEFAULT_ANTHROPIC_AUDIENCE,
    openaiIdentityProviderId:
      ex?.kind === 'openai_rfc8693' ? ex.identity_provider_id : '',
    openaiServiceAccountId:
      ex?.kind === 'openai_rfc8693' ? ex.service_account_id : '',
    openaiSubjectTokenType:
      ex?.kind === 'openai_rfc8693' ? ex.subject_token_type : 'jwt',
    openaiExpectedAudience:
      ex?.kind === 'openai_rfc8693'
        ? ex.expected_audience
        : DEFAULT_OPENAI_AUDIENCE,
    googleWorkloadIdentityProvider:
      ex?.kind === 'google_sts' ? ex.workload_identity_provider : '',
    googleServiceAccountEmail:
      ex?.kind === 'google_sts' ? (ex.service_account_email ?? '') : '',
    googleQuotaProjectId:
      ex?.kind === 'google_sts' ? (ex.quota_project_id ?? '') : '',
    googleScopes:
      ex?.kind === 'google_sts'
        ? ex.scopes.join(', ')
        : DEFAULT_CLOUD_PLATFORM_SCOPE,
    googleDirectServiceAccount:
      ex?.kind === 'google_direct_metadata' ? (ex.service_account ?? '') : '',
    googleDirectQuotaProjectId:
      ex?.kind === 'google_direct_metadata' ? (ex.quota_project_id ?? '') : '',
    googleDirectScopes:
      ex?.kind === 'google_direct_metadata'
        ? ex.scopes.join(', ')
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

export function buildWifConfig(
  draft: WifFormDraft,
): { ok: true; config: WifConfig } | { ok: false; error: string } {
  let subjectSource: WifSubjectSource;
  switch (draft.subjectKind) {
    case 'file': {
      const path = draft.filePath.trim();
      if (!path) {
        return { ok: false, error: 'Enter the projected token file path.' };
      }
      if (!path.startsWith('/')) {
        return { ok: false, error: 'Token file path must be absolute.' };
      }
      subjectSource = { kind: 'file', path };
      break;
    }
    case 'k8s_token_request': {
      const namespace = draft.k8sNamespace.trim();
      const service_account = draft.k8sServiceAccount.trim();
      const audience = draft.k8sAudience.trim();
      if (!namespace || !service_account || !audience) {
        return {
          ok: false,
          error:
            'Kubernetes TokenRequest requires namespace, service account, and audience.',
        };
      }
      let expiration_seconds: number | undefined;
      if (draft.k8sExpirationSeconds.trim()) {
        const parsed = Number(draft.k8sExpirationSeconds.trim());
        if (!Number.isInteger(parsed) || parsed < 600) {
          return {
            ok: false,
            error: 'Expiration seconds must be an integer >= 600.',
          };
        }
        expiration_seconds = parsed;
      }
      subjectSource = {
        kind: 'k8s_token_request',
        namespace,
        service_account,
        audience,
        ...(expiration_seconds !== undefined ? { expiration_seconds } : {}),
      };
      break;
    }
    case 'gcp_metadata': {
      const audience = draft.gcpAudience.trim();
      if (draft.exchangeKind !== 'google_direct_metadata' && !audience) {
        return {
          ok: false,
          error: 'GCP metadata identity token requires a target OIDC audience.',
        };
      }
      subjectSource = {
        kind: 'gcp_metadata',
        ...(optionalTrim(draft.gcpServiceAccount)
          ? { service_account: optionalTrim(draft.gcpServiceAccount) }
          : {}),
        audience,
      };
      break;
    }
    default:
      return {
        ok: false,
        error: `Unsupported subject source kind: ${draft.subjectKind}`,
      };
  }

  let exchange: WifExchangeConfig;
  switch (draft.exchangeKind) {
    case 'anthropic_rfc7523': {
      const federation_rule_id = draft.anthropicFederationRuleId.trim();
      const organization_id = draft.anthropicOrganizationId.trim();
      const service_account_id = draft.anthropicServiceAccountId.trim();
      const expected_audience = draft.anthropicExpectedAudience.trim();
      if (
        !federation_rule_id ||
        !organization_id ||
        !service_account_id ||
        !expected_audience
      ) {
        return {
          ok: false,
          error:
            'Anthropic WIF requires federation rule ID, organization ID, service account ID, and expected audience.',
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
        expected_audience,
      };
      break;
    }
    case 'openai_rfc8693': {
      const identity_provider_id = draft.openaiIdentityProviderId.trim();
      const service_account_id = draft.openaiServiceAccountId.trim();
      const expected_audience = draft.openaiExpectedAudience.trim();
      if (!identity_provider_id || !service_account_id || !expected_audience) {
        return {
          ok: false,
          error:
            'OpenAI WIF requires identity provider ID, service account ID, and expected audience.',
        };
      }
      exchange = {
        kind: 'openai_rfc8693',
        identity_provider_id,
        service_account_id,
        subject_token_type: draft.openaiSubjectTokenType,
        expected_audience,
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
      if (draft.subjectKind !== 'gcp_metadata') {
        return {
          ok: false,
          error:
            'Direct GCP metadata exchange requires GCP Metadata as Stage 1 source.',
        };
      }
      exchange = {
        kind: 'google_direct_metadata',
        ...(optionalTrim(draft.googleDirectServiceAccount)
          ? { service_account: optionalTrim(draft.googleDirectServiceAccount) }
          : {}),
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
    config: {
      version: 1,
      subject_source: subjectSource,
      exchange,
    },
  };
}

const SOURCE_OPTIONS: SelectOption[] = [
  { value: 'file', label: 'Projected token file', hint: 'Filesystem root' },
  {
    value: 'k8s_token_request',
    label: 'Kubernetes TokenRequest',
    hint: 'In-cluster API',
  },
  {
    value: 'gcp_metadata',
    label: 'GCP metadata server',
    hint: 'GKE / GCE',
  },
];

const OPENAI_TOKEN_TYPE_OPTIONS: SelectOption[] = [
  { value: 'jwt', label: 'JWT (urn:ietf:params:oauth:token-type:jwt)' },
  {
    value: 'id_token',
    label: 'ID token (urn:ietf:params:oauth:token-type:id_token)',
  },
];

const GOOGLE_EXCHANGE_OPTIONS: SelectOption[] = [
  { value: 'google_sts', label: 'Google Cloud STS (federated)' },
  {
    value: 'google_direct_metadata',
    label: 'GCP Metadata direct access token',
  },
];

export function WifConfigForm({
  kind,
  draft,
  onChange,
  catalog,
  busy = false,
  showEndpointDisclosure = true,
  endpointHint = 'Requests go here instead of the provider default endpoint (HTTPS required unless explicitly allowlisted).',
}: {
  kind: UpstreamKind;
  draft: WifFormDraft;
  onChange: (next: WifFormDraft) => void;
  catalog?: UpstreamCatalog | null;
  busy?: boolean;
  showEndpointDisclosure?: boolean;
  endpointHint?: string;
}) {
  const runtime = catalog?.wif_runtime;
  const isGoogle = kind === 'vertex_credential';

  const sourceCapabilityNote = useMemo(() => {
    if (!runtime) return null;
    if (!runtime.enabled) {
      return 'Server [upstream_wif] is disabled in deployment config; enable skip preflight or configure deployment WIF settings.';
    }
    if (draft.subjectKind === 'file' && !runtime.file_roots_configured) {
      return 'No [upstream_wif.allowed_file_roots] are configured on this server.';
    }
    if (
      draft.subjectKind === 'k8s_token_request' &&
      !runtime.k8s_token_request_enabled
    ) {
      return 'Kubernetes TokenRequest is disabled on this server.';
    }
    if (
      draft.subjectKind === 'gcp_metadata' &&
      !runtime.cloud_metadata_enabled
    ) {
      return 'Cloud metadata access is disabled on this server.';
    }
    return null;
  }, [runtime, draft.subjectKind]);

  const set = <K extends keyof WifFormDraft>(
    key: K,
    value: WifFormDraft[K],
  ) => {
    onChange({ ...draft, [key]: value });
  };

  return (
    <div className="flex flex-col gap-3">
      {sourceCapabilityNote ? (
        <Notice tone="warning">{sourceCapabilityNote}</Notice>
      ) : null}

      <Field
        label="Stage 1 subject source"
        hint="Where cc-lb reads or mints the workload assertion."
      >
        <Select
          aria-label="Stage 1 subject source"
          value={draft.subjectKind}
          options={SOURCE_OPTIONS}
          disabled={busy}
          className="w-full"
          onChange={(next) => {
            const subjectKind = next as WifSubjectSourceKind;
            onChange({
              ...draft,
              subjectKind,
              ...(subjectKind === 'gcp_metadata' &&
              draft.exchangeKind === 'anthropic_rfc7523' &&
              !draft.gcpAudience
                ? { gcpAudience: DEFAULT_ANTHROPIC_AUDIENCE }
                : subjectKind === 'gcp_metadata' &&
                    draft.exchangeKind === 'openai_rfc8693' &&
                    !draft.gcpAudience
                  ? { gcpAudience: DEFAULT_OPENAI_AUDIENCE }
                  : {}),
            });
          }}
        />
      </Field>

      {draft.subjectKind === 'file' ? (
        <Field
          label="Token file path"
          hint="Absolute path inside an allowed host token root."
        >
          <input
            aria-label="Token file path"
            className={INPUT_CLASS}
            value={draft.filePath}
            placeholder="/var/run/secrets/workload-identity/token"
            spellCheck={false}
            disabled={busy}
            onChange={(e) => set('filePath', e.target.value)}
          />
        </Field>
      ) : draft.subjectKind === 'k8s_token_request' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Namespace">
            <input
              aria-label="Namespace"
              className={INPUT_CLASS}
              value={draft.k8sNamespace}
              placeholder="default"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('k8sNamespace', e.target.value)}
            />
          </Field>
          <Field label="Service account">
            <input
              aria-label="Service account"
              className={INPUT_CLASS}
              value={draft.k8sServiceAccount}
              placeholder="cc-lb-proxy"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('k8sServiceAccount', e.target.value)}
            />
          </Field>
          <Field label="TokenRequest audience">
            <input
              aria-label="TokenRequest audience"
              className={INPUT_CLASS}
              value={draft.k8sAudience}
              placeholder={DEFAULT_ANTHROPIC_AUDIENCE}
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('k8sAudience', e.target.value)}
            />
          </Field>
          <Field label="Expiration seconds (optional)" hint=">= 600s if set">
            <input
              aria-label="Expiration seconds"
              className={INPUT_CLASS}
              value={draft.k8sExpirationSeconds}
              placeholder="3600"
              inputMode="numeric"
              disabled={busy}
              onChange={(e) => set('k8sExpirationSeconds', e.target.value)}
            />
          </Field>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Metadata service account" hint="Optional (default)">
            <input
              aria-label="Metadata service account"
              className={INPUT_CLASS}
              value={draft.gcpServiceAccount}
              placeholder="default"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('gcpServiceAccount', e.target.value)}
            />
          </Field>
          {draft.exchangeKind !== 'google_direct_metadata' ? (
            <Field label="Metadata OIDC audience">
              <input
                aria-label="Metadata OIDC audience"
                className={INPUT_CLASS}
                value={draft.gcpAudience}
                placeholder={DEFAULT_ANTHROPIC_AUDIENCE}
                spellCheck={false}
                disabled={busy}
                onChange={(e) => set('gcpAudience', e.target.value)}
              />
            </Field>
          ) : null}
        </div>
      )}

      {isGoogle ? (
        <Field label="Stage 2 Google exchange">
          <Select
            aria-label="Stage 2 Google exchange"
            value={draft.exchangeKind}
            options={GOOGLE_EXCHANGE_OPTIONS}
            disabled={busy}
            className="w-full"
            onChange={(next) => {
              const exchangeKind = next as WifExchangeKind;
              onChange({
                ...draft,
                exchangeKind,
                ...(exchangeKind === 'google_direct_metadata'
                  ? { subjectKind: 'gcp_metadata' }
                  : {}),
              });
            }}
          />
        </Field>
      ) : null}

      {draft.exchangeKind === 'anthropic_rfc7523' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Federation rule ID">
            <input
              aria-label="Federation rule ID"
              className={INPUT_CLASS}
              value={draft.anthropicFederationRuleId}
              placeholder="fdrl_..."
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('anthropicFederationRuleId', e.target.value)}
            />
          </Field>
          <Field label="Organization ID">
            <input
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
            <input
              aria-label="Service account ID"
              className={INPUT_CLASS}
              value={draft.anthropicServiceAccountId}
              placeholder="svac_..."
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('anthropicServiceAccountId', e.target.value)}
            />
          </Field>
          <Field label="Workspace ID (optional)">
            <input
              aria-label="Workspace ID"
              className={INPUT_CLASS}
              value={draft.anthropicWorkspaceId}
              placeholder="wrkspc_..."
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('anthropicWorkspaceId', e.target.value)}
            />
          </Field>
          <Field
            label="Expected audience"
            hint="Verified against the Stage 1 JWT aud claim before exchange."
          >
            <input
              aria-label="Expected audience"
              className={INPUT_CLASS}
              value={draft.anthropicExpectedAudience}
              placeholder={DEFAULT_ANTHROPIC_AUDIENCE}
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('anthropicExpectedAudience', e.target.value)}
            />
          </Field>
        </div>
      ) : draft.exchangeKind === 'openai_rfc8693' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Identity provider ID">
            <input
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
            <input
              aria-label="Service account ID"
              className={INPUT_CLASS}
              value={draft.openaiServiceAccountId}
              placeholder="sa_..."
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('openaiServiceAccountId', e.target.value)}
            />
          </Field>
          <Field label="Subject token type">
            <Select
              aria-label="Subject token type"
              value={draft.openaiSubjectTokenType}
              options={OPENAI_TOKEN_TYPE_OPTIONS}
              disabled={busy}
              className="w-full"
              onChange={(next) =>
                set('openaiSubjectTokenType', next as OpenaiSubjectTokenType)
              }
            />
          </Field>
          <Field label="Expected audience">
            <input
              aria-label="Expected audience"
              className={INPUT_CLASS}
              value={draft.openaiExpectedAudience}
              placeholder={DEFAULT_OPENAI_AUDIENCE}
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('openaiExpectedAudience', e.target.value)}
            />
          </Field>
        </div>
      ) : draft.exchangeKind === 'google_sts' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field
            label="Workload Identity Provider"
            hint="//iam.googleapis.com/projects/.../providers/..."
          >
            <input
              aria-label="Workload Identity Provider"
              className={INPUT_CLASS}
              value={draft.googleWorkloadIdentityProvider}
              placeholder="//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/pool/providers/prov"
              spellCheck={false}
              disabled={busy}
              onChange={(e) =>
                set('googleWorkloadIdentityProvider', e.target.value)
              }
            />
          </Field>
          <Field label="Service account email (optional)">
            <input
              aria-label="Service account email"
              className={INPUT_CLASS}
              value={draft.googleServiceAccountEmail}
              placeholder="vertex@project.iam.gserviceaccount.com"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('googleServiceAccountEmail', e.target.value)}
            />
          </Field>
          <Field label="Quota project ID (optional)">
            <input
              aria-label="Quota project ID"
              className={INPUT_CLASS}
              value={draft.googleQuotaProjectId}
              placeholder="my-gcp-project"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('googleQuotaProjectId', e.target.value)}
            />
          </Field>
          <Field label="OAuth scopes">
            <input
              aria-label="OAuth scopes"
              className={INPUT_CLASS}
              value={draft.googleScopes}
              placeholder={DEFAULT_CLOUD_PLATFORM_SCOPE}
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('googleScopes', e.target.value)}
            />
          </Field>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Metadata service account" hint="Optional">
            <input
              aria-label="Direct metadata service account"
              className={INPUT_CLASS}
              value={draft.googleDirectServiceAccount}
              placeholder="default"
              spellCheck={false}
              disabled={busy}
              onChange={(e) =>
                set('googleDirectServiceAccount', e.target.value)
              }
            />
          </Field>
          <Field label="Quota project ID (optional)">
            <input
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
          <Field label="OAuth scopes">
            <input
              aria-label="OAuth scopes"
              className={INPUT_CLASS}
              value={draft.googleDirectScopes}
              placeholder={DEFAULT_CLOUD_PLATFORM_SCOPE}
              spellCheck={false}
              disabled={busy}
              onChange={(e) => set('googleDirectScopes', e.target.value)}
            />
          </Field>
        </div>
      )}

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

      <ToggleSwitch
        label="Skip live token preflight"
        description={
          runtime?.preflight_supported === false
            ? 'Split admin server cannot execute live Stage 1/2 preflight.'
            : 'Save configuration without running a live token exchange probe first.'
        }
        checked={draft.skipPreflight}
        disabled={busy}
        onChange={(e) => set('skipPreflight', e.target.checked)}
      />
    </div>
  );
}
