import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { observe } from '@ui-sdk/core/observe';
import { useState } from 'react';
import { afterEach, describe, expect, onTestFinished, test } from 'vitest';
import type {
  UpstreamCatalog,
  UpstreamKind,
  WifDeploymentIdentity,
} from '../../lib/api';
import { createSdkTestAgent } from '../../lib/test-utils/ui-sdk';
import {
  buildWifConfig,
  compatibleIdentitiesFor,
  initialWifDraft,
  normalizeGoogleWipResource,
  parseAnthropicWifSnippet,
  WifConfigForm,
  type WifFormDraft,
} from './WifConfigForm';

afterEach(() => {
  cleanup();
});

const SAMPLE_IDENTITIES: WifDeploymentIdentity[] = [
  {
    id: 'gke-main',
    label: 'GKE Workload Identity SA',
    kind: 'gcp_metadata',
    target_summary: 'metadata default SA',
    available: true,
    restriction_reason: null,
    allowed_providers: [],
    compatible_providers: ['anthropic', 'openai', 'gemini', 'vertex'],
    supports_google_direct: true,
    fixed_audience: null,
    issuer_url: null,
    jwks_public_hint: null,
    upstream_count: 1,
  },
  {
    id: 'k8s-prod',
    label: 'Kubernetes TokenRequest',
    kind: 'k8s_token_request',
    target_summary: 'ns: llm-proxy · sa: cc-lb-prod',
    available: true,
    restriction_reason: null,
    allowed_providers: ['anthropic', 'openai'],
    compatible_providers: ['anthropic', 'openai'],
    supports_google_direct: false,
    fixed_audience: null,
    issuer_url: 'https://oidc.eks.us-east-1.amazonaws.com/id/DEMO',
    jwks_public_hint: true,
    upstream_count: 0,
  },
  {
    id: 'aws-ec2',
    label: 'AWS STS Role',
    kind: 'aws_sts',
    target_summary: 'AWS STS (us-east-1)',
    available: true,
    restriction_reason: null,
    allowed_providers: [],
    compatible_providers: ['gemini', 'vertex'],
    supports_google_direct: false,
    fixed_audience: null,
    issuer_url: null,
    jwks_public_hint: null,
    upstream_count: 0,
  },
  {
    id: 'azure-mi',
    label: 'Azure Managed Identity',
    kind: 'azure_imds',
    target_summary: 'Managed Identity client_id cid-1',
    available: true,
    restriction_reason: null,
    allowed_providers: [],
    compatible_providers: ['anthropic', 'openai', 'gemini', 'vertex'],
    supports_google_direct: false,
    fixed_audience: null,
    issuer_url: 'https://login.microsoftonline.com/tenant-1/v2.0',
    jwks_public_hint: true,
    upstream_count: 0,
  },
  {
    id: 'anth-file',
    label: 'Projected Anthropic JWT',
    kind: 'file',
    target_summary: 'Configured projected token file',
    available: true,
    restriction_reason: null,
    allowed_providers: ['anthropic'],
    compatible_providers: ['anthropic'],
    supports_google_direct: false,
    fixed_audience: 'https://api.anthropic.com',
    issuer_url: null,
    jwks_public_hint: null,
    upstream_count: 0,
  },
];

const SAMPLE_CATALOG: UpstreamCatalog = {
  wif_runtime: {
    enabled: true,
    file_roots_configured: true,
    k8s_token_request_enabled: true,
    cloud_metadata_enabled: true,
    spiffe_socket_enabled: false,
    preflight_supported: true,
    identities: SAMPLE_IDENTITIES,
  },
  kinds: [],
};

function Harness({ kind }: { kind: UpstreamKind }) {
  const [draft, setDraft] = useState<WifFormDraft>(() =>
    initialWifDraft(kind, null, null, SAMPLE_IDENTITIES),
  );
  return (
    <WifConfigForm
      kind={kind}
      draft={draft}
      onChange={setDraft}
      catalog={SAMPLE_CATALOG}
    />
  );
}

describe('WifConfigForm (2-stage deployment identity model)', () => {
  test('filters identities by provider and Stage 2 exchange mode', () => {
    expect(
      compatibleIdentitiesFor(
        SAMPLE_IDENTITIES,
        'anthropic_api_key',
        'anthropic_rfc7523',
      ).map((i) => i.id),
    ).toEqual(['gke-main', 'k8s-prod', 'azure-mi', 'anth-file']);

    expect(
      compatibleIdentitiesFor(
        SAMPLE_IDENTITIES,
        'vertex_credential',
        'google_sts',
      ).map((i) => i.id),
    ).toEqual(['gke-main', 'aws-ec2', 'azure-mi']);

    expect(
      compatibleIdentitiesFor(
        SAMPLE_IDENTITIES,
        'vertex_credential',
        'google_direct_metadata',
      ).map((i) => i.id),
    ).toEqual(['gke-main']);
  });

  test('SDK exchange selection replaces an incompatible workload identity', async () => {
    const agent = createSdkTestAgent();
    const sources: string[] = [];
    const stop = observe((change) => {
      if (change.component === 'select' && change.key === 'value') {
        sources.push(change.source);
      }
    });
    onTestFinished(() => stop());
    render(<Harness kind="vertex_credential" />);

    const identity = 'Workload identity';
    const [identitySelect] = await agent.query({
      kind: 'select',
      text: identity,
    });
    expect(identitySelect.label).toBe(identity);
    await agent.act([
      { ref: identitySelect.ref, action: 'setValue', args: ['azure-mi'] },
    ]);
    expect(
      screen.getByRole('textbox', { name: 'Audience override' }),
    ).toHaveProperty('placeholder', 'api://<AZURE_APP_ID>');

    const exchange = 'Google exchange';
    await agent.act([
      { ref: exchange, action: 'setValue', args: ['google_direct_metadata'] },
    ]);
    expect(screen.queryByRole('combobox', { name: identity })).toBeNull();
    expect(screen.getByText('gke-main')).toBeTruthy();
    expect(screen.queryByLabelText('Workload Identity Provider')).toBeNull();

    await agent.act([
      { ref: exchange, action: 'setValue', args: ['google_sts'] },
    ]);
    expect(await agent.query({ kind: 'select', text: identity })).toEqual([
      expect.objectContaining({ value: 'gke-main' }),
    ]);
    expect(screen.getByLabelText('Workload Identity Provider')).toBeTruthy();
    expect(sources.filter((source) => source === 'agent')).toHaveLength(3);

    fireEvent.click(screen.getByRole('button', { name: /Advanced options/i }));
    const skip = 'Skip live token preflight';
    const control = screen.getByRole<HTMLInputElement>('checkbox', {
      name: new RegExp(skip),
    });
    const toggle = agent
      .snapshot()
      .find(
        ({ component, label, offPage }) =>
          component === 'switch' && label?.includes(skip) && !offPage,
      );
    if (!toggle) throw new Error('Expected the SDK preflight toggle');
    expect(control.checked).toBe(false);
    await agent.act([{ ref: toggle.ref, action: 'setChecked', args: [true] }]);
    expect(control.checked).toBe(true);
    await agent.act([{ ref: toggle.ref, action: 'setChecked', args: [false] }]);
    expect(control.checked).toBe(false);
  });

  test('builds identity_id WifConfig with auto-derived audience for Anthropic and OpenAI', () => {
    const draft = initialWifDraft(
      'anthropic_api_key',
      null,
      null,
      SAMPLE_IDENTITIES,
    );
    draft.identityId = 'k8s-prod';
    draft.anthropicFederationRuleId = 'fdrl_123';
    draft.anthropicOrganizationId = 'org_456';
    draft.anthropicServiceAccountId = 'svac_789';

    const built = buildWifConfig(draft, SAMPLE_CATALOG);
    expect(built.ok).toBe(true);
    if (built.ok) {
      expect(built.config.identity_id).toBe('k8s-prod');
      expect(built.config.audience_override).toBeUndefined();
      expect(built.config.subject_source).toBeUndefined();
      expect(built.config.exchange).toEqual({
        kind: 'anthropic_rfc7523',
        federation_rule_id: 'fdrl_123',
        organization_id: 'org_456',
        service_account_id: 'svac_789',
        expected_audience: 'https://api.anthropic.com',
      });
    }

    render(<Harness kind="openai_api_key" />);
    const providerInput = screen.getByLabelText(
      'Identity provider ID',
    ) as HTMLInputElement;
    expect(providerInput).toBeTruthy();
    expect(providerInput.placeholder).toBe('idp_...');
    const saInput = screen.getByLabelText(
      'Service account ID',
    ) as HTMLInputElement;
    expect(saInput).toBeTruthy();
    expect(saInput.placeholder).toBe('user-... or sa_...');
    fireEvent.click(screen.getByRole('button', { name: /Advanced options/i }));
    expect(screen.getByLabelText('Subject token type')).toBeTruthy();
  });

  test('promotes Entra Expected audience for azure_imds and propagates into google_sts', () => {
    const draft = initialWifDraft(
      'vertex_credential',
      null,
      null,
      SAMPLE_IDENTITIES,
    );
    draft.identityId = 'azure-mi';
    draft.exchangeKind = 'google_sts';
    draft.googleWorkloadIdentityProvider =
      '//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/p/providers/entra';

    expect(buildWifConfig(draft, SAMPLE_CATALOG).ok).toBe(false);

    draft.audienceOverride = 'api://00000000-0000-0000-0000-000000000001';
    const built = buildWifConfig(draft, SAMPLE_CATALOG);
    expect(built.ok).toBe(true);
    if (built.ok && built.config.exchange.kind === 'google_sts') {
      expect(built.config.audience_override).toBe(
        'api://00000000-0000-0000-0000-000000000001',
      );
      expect(built.config.exchange.expected_audience).toBe(
        'api://00000000-0000-0000-0000-000000000001',
      );
    }

    const { rerender } = render(
      <WifConfigForm
        kind="vertex_credential"
        draft={draft}
        onChange={() => {}}
        catalog={SAMPLE_CATALOG}
      />,
    );
    expect(screen.getByLabelText('Audience override')).toBeTruthy();
    rerender(<Harness kind="anthropic_api_key" />);
  });

  test('rejects google_direct_metadata with non-gcp identity and preserves single-identity label', () => {
    const draft = initialWifDraft(
      'gemini_api_key',
      null,
      null,
      SAMPLE_IDENTITIES,
    );
    draft.exchangeKind = 'google_direct_metadata';
    draft.identityId = 'aws-ec2';
    expect(buildWifConfig(draft, SAMPLE_CATALOG).ok).toBe(false);

    draft.identityId = 'gke-main';
    expect(buildWifConfig(draft, SAMPLE_CATALOG).ok).toBe(true);

    render(<Harness kind="anthropic_api_key" />);
    expect(screen.getByLabelText('Workload identity')).toBeTruthy();
  });

  test('parses Anthropic Step 4 curl/JSON snippets and normalizes Google WIP URLs', () => {
    const parsed = parseAnthropicWifSnippet(`
      curl -X POST https://api.anthropic.com/v1/oauth/token \\
        -d '{"grant_type":"urn:ietf:params:oauth:grant-type:jwt-bearer","federation_rule_id":"fdrl_01ABC","organization_id":"123e4567-e89b-12d3-a456-426614174000","service_account_id":"svac_01XYZ","workspace_id":"wrkspc_01WS"}'
    `);
    expect(parsed).toEqual({
      federationRuleId: 'fdrl_01ABC',
      organizationId: '123e4567-e89b-12d3-a456-426614174000',
      serviceAccountId: 'svac_01XYZ',
      workspaceId: 'wrkspc_01WS',
    });

    expect(
      normalizeGoogleWipResource(
        'https://iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/p/providers/k8s',
      ),
    ).toBe(
      '//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/p/providers/k8s',
    );
  });

  test('inherits existing Vertex quota_project_id without falling back to project_id and surfaces missing identity or split-mode skip', () => {
    const seededDraft = initialWifDraft(
      'vertex_credential',
      null,
      null,
      SAMPLE_IDENTITIES,
      'billing-quota-proj',
    );
    expect(seededDraft.googleQuotaProjectId).toBe('billing-quota-proj');
    expect(seededDraft.googleDirectQuotaProjectId).toBe('billing-quota-proj');

    const emptyQuotaDraft = initialWifDraft(
      'vertex_credential',
      null,
      null,
      SAMPLE_IDENTITIES,
      null,
    );
    expect(emptyQuotaDraft.googleQuotaProjectId).toBe('');
    expect(emptyQuotaDraft.googleDirectQuotaProjectId).toBe('');

    const missingIdentityDraft = {
      ...seededDraft,
      identityId: 'removed-identity',
    };
    render(
      <WifConfigForm
        kind="vertex_credential"
        draft={missingIdentityDraft}
        onChange={() => {}}
        catalog={{
          ...SAMPLE_CATALOG,
          wif_runtime: {
            ...SAMPLE_CATALOG.wif_runtime,
            preflight_supported: false,
          },
        }}
      />,
    );
    expect(screen.getByRole('status').textContent).toContain(
      'removed-identity',
    );
    fireEvent.click(screen.getByRole('button', { name: /Advanced options/i }));
    const skipToggle = screen.getByRole('checkbox', {
      name: /Skip live token preflight/i,
    }) as HTMLInputElement;
    expect(skipToggle.checked).toBe(true);
    expect(skipToggle.disabled).toBe(true);
    expect(createSdkTestAgent().snapshot()).toContainEqual(
      expect.objectContaining({
        component: 'switch',
        label: expect.stringContaining('Skip live token preflight'),
        checked: true,
        disabled: true,
        actions: [],
      }),
    );
  });
});
