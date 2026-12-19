import { describe, expect, test } from 'vitest';
import {
  buildWifAgentPrompt,
  sanitizeGcpProviderId,
  validateWifHandoffPaste,
} from './wifPrompt';

describe('sanitizeGcpProviderId', () => {
  test('enforces GCP lowercase 4..32 char regex', () => {
    const id = sanitizeGcpProviderId(
      'My_Very_Long_Upstream_Identity_Name_12345',
    );
    expect(id).toMatch(/^[a-z][a-z0-9-]{3,31}$/);
    expect(id.length).toBeLessThanOrEqual(32);
  });
});

describe('buildWifAgentPrompt', () => {
  test('includes live-verified Anthropic UI guidance including Admin role promotion', () => {
    const prompt = buildWifAgentPrompt({
      provider: 'anthropic',
      exchangeKind: 'anthropic_rfc7523',
      identity: {
        id: 'gke-prod',
        kind: 'gcp_metadata',
        issuerUrl: 'https://accounts.google.com',
        subject: '115578305323101920801',
        gsaEmail: 'cc-lb-wif@example.iam.gserviceaccount.com',
      },
      wantUsage: true,
    });
    expect(prompt).toContain('Registered issuer');
    expect(prompt).toContain('Organization role = Admin');
    expect(prompt).toContain('/spending/billing');
    expect(prompt).toContain('workspace:developer');
  });

  test('includes live-verified OpenAI UI guidance', () => {
    const prompt = buildWifAgentPrompt({
      provider: 'openai',
      exchangeKind: 'openai_rfc8693',
      identity: {
        id: 'gke-prod',
        kind: 'gcp_metadata',
        issuerUrl: 'https://accounts.google.com',
        subject: '115578305323101920801',
      },
    });
    expect(prompt).toContain('bottom-left');
    expect(prompt).toContain('Usage API Scope -> `Read`');
    expect(prompt).toContain('Member type: Service accounts');
    expect(prompt).toContain('billing/credit-grants');
  });

  test('includes non-interactive gcloud guard and Agent Platform User note for Vertex', () => {
    const prompt = buildWifAgentPrompt({
      provider: 'vertex',
      exchangeKind: 'google_direct_metadata',
      identity: {
        id: 'gke-prod',
        kind: 'gcp_metadata',
        issuerUrl: 'https://accounts.google.com',
        subject: '115578305323101920801',
        gsaEmail: 'cc-lb-wif@example.iam.gserviceaccount.com',
      },
    });
    expect(prompt).toContain('CLOUDSDK_CORE_DISABLE_PROMPTS=1');
    expect(prompt).toContain('Agent Platform User');
    expect(prompt).toContain('me.developers.google.com/benefits');
    expect(prompt).not.toContain('mktemp -m');
  });

  test('handles private k8s JWKS and gemini cross-project quota_project_id safely', () => {
    const prompt = buildWifAgentPrompt({
      provider: 'gemini',
      exchangeKind: 'google_sts',
      identity: {
        id: 'k8s-priv',
        kind: 'k8s_token_request',
        issuerUrl: 'https://kubernetes.default.svc.cluster.local',
        subject: 'system:serviceaccount:llm:cc-lb',
        reachability: 'private',
      },
      gcpProject: 'pool-proj',
      quotaProjectId: 'quota-proj',
    });
    expect(prompt).toContain('TMP_JWKS="$(mktemp)"');
    expect(prompt).toContain('QUOTA_PROJECT_ID="quota-proj"');
    expect(prompt).toContain('roles/serviceusage.serviceUsageConsumer');
    expect(prompt).not.toContain('"project_id"');
  });
});

describe('validateWifHandoffPaste', () => {
  test('accepts real OpenAI handoff JSON with credit_grant', () => {
    const res = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'openai',
        exchange_kind: 'openai_rfc8693',
        identity_id: 'gke-prod',
        identity_provider_id: 'idp_f667758732ffaafeb4504cd9',
        service_account_id: 'user-6c0cc171020da0bee11ade53',
        subject_token_type: 'jwt',
        project_id: 'proj_G9kFh1kLKOZqL8fia8U65BSJ',
        subscription_credits_status: 'already_linked',
        credit_grant: {
          total_amount_usd: 81,
          baseline_spent_usd: 0,
          tracking_start: '2026-12-18',
          expires_at: '2026-12-31',
          label: 'ChatGPT subscription benefit',
        },
      }),
      'openai_rfc8693',
      'gke-prod',
    );
    expect(res.ok).toBe(true);
  });

  test('does not false-positive on flask-* project names and extracts json fence after bash fence', () => {
    const text = [
      'Summary:',
      '```bash',
      'echo "ok"',
      '```',
      '```json',
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'vertex',
        target: 'vertex_credential',
        exchange_kind: 'google_sts',
        identity_id: 'gke-prod',
        project_id: 'flask-llm-inference-01',
        location: 'global',
        workload_identity_provider:
          'https://iam.googleapis.com/projects/123456/locations/global/workloadIdentityPools/cc-lb-wif/providers/cc-lb-gke-prod',
        quota_project_id: null,
        scopes: ['https://www.googleapis.com/auth/cloud-platform'],
      }),
      '```',
    ].join('\n');
    const res = validateWifHandoffPaste(
      text,
      'google_sts',
      'gke-prod',
      'vertex_credential',
    );
    expect(res.ok).toBe(true);
    if (res.ok) {
      expect(
        res.data.workload_identity_provider?.startsWith(
          '//iam.googleapis.com/',
        ),
      ).toBe(true);
    }
  });

  test('blocks secrets, base_url, and vertex/gemini target mismatch', () => {
    const secret = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'openai',
        exchange_kind: 'openai_rfc8693',
        identity_id: 'gke-prod',
        identity_provider_id: 'idp_demo01',
        service_account_id: 'user-demo01',
        subject_token_type: 'jwt',
        admin_key: 'sk-admin-TESTSECRET0000000000',
      }),
      'openai_rfc8693',
      'gke-prod',
    );
    expect(secret.ok).toBe(false);

    const baseUrl = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'openai',
        exchange_kind: 'openai_rfc8693',
        identity_id: 'gke-prod',
        identity_provider_id: 'idp_demo01',
        service_account_id: 'user-demo01',
        subject_token_type: 'jwt',
        base_url: 'https://evil.example',
      }),
      'openai_rfc8693',
      'gke-prod',
    );
    expect(baseUrl.ok).toBe(false);

    const targetMismatch = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'gemini',
        target: 'gemini_api_key',
        exchange_kind: 'google_sts',
        identity_id: 'gke-prod',
        workload_identity_provider:
          '//iam.googleapis.com/projects/123456/locations/global/workloadIdentityPools/cc-lb-wif/providers/cc-lb-gke-prod',
        quota_project_id: 'proj-a',
      }),
      'google_sts',
      'gke-prod',
      'vertex_credential',
    );
    expect(targetMismatch.ok).toBe(false);
  });

  test('matches Rust workspace_id contract (accepts wrkspc_01DEV, rejects hyphen)', () => {
    const ok = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'anthropic',
        exchange_kind: 'anthropic_rfc7523',
        identity_id: 'gke-prod',
        federation_rule_id: 'fdrl_01JXYZDEMO99',
        organization_id: 'd816d349-7981-4b71-b6be-f28de13682ea',
        service_account_id: 'svac_01JXYZSA001',
        workspace_id: 'wrkspc_01DEV',
      }),
      'anthropic_rfc7523',
      'gke-prod',
    );
    expect(ok.ok).toBe(true);

    const bad = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'anthropic',
        exchange_kind: 'anthropic_rfc7523',
        identity_id: 'gke-prod',
        federation_rule_id: 'fdrl_01JXYZDEMO99',
        organization_id: 'd816d349-7981-4b71-b6be-f28de13682ea',
        service_account_id: 'svac_01JXYZSA001',
        workspace_id: 'wrkspc_bad-hyphen',
      }),
      'anthropic_rfc7523',
      'gke-prod',
    );
    expect(bad.ok).toBe(false);
  });
});

describe('Google split-mode placeholder guard', () => {
  test('omits unrelated AWS placeholders for k8s and gcp_metadata identities', () => {
    const k8sPrompt = buildWifAgentPrompt({
      provider: 'vertex',
      exchangeKind: 'google_sts',
      splitMode: true,
      identity: {
        id: 'k8s-prod',
        kind: 'k8s_token_request',
        issuerUrl: 'https://k8s.example.com',
        subject: 'system:serviceaccount:cc-lb:proxy',
      },
    });
    expect(k8sPrompt).toContain('Unresolved <...> placeholder');
    expect(k8sPrompt).not.toContain('<AWS_12_DIGIT_ACCOUNT_ID>');
    expect(k8sPrompt).not.toContain('<AWS_ROLE_NAME>');

    const gcpDirectPrompt = buildWifAgentPrompt({
      provider: 'vertex',
      exchangeKind: 'google_direct_metadata',
      splitMode: true,
      identity: {
        id: 'gke-direct',
        kind: 'gcp_metadata',
        issuerUrl: 'https://accounts.google.com',
        subject: '123456',
        gsaEmail: 'cc-lb@example.iam.gserviceaccount.com',
      },
    });
    expect(gcpDirectPrompt).toContain('Unresolved <...> placeholder');
    expect(gcpDirectPrompt).not.toContain('<AWS_12_DIGIT_ACCOUNT_ID>');
    expect(gcpDirectPrompt).not.toContain('<AWS_ROLE_NAME>');

    const awsPrompt = buildWifAgentPrompt({
      provider: 'vertex',
      exchangeKind: 'google_sts',
      splitMode: true,
      identity: {
        id: 'aws-sts',
        kind: 'aws_sts',
      },
    });
    expect(awsPrompt).toContain('<AWS_12_DIGIT_ACCOUNT_ID>');
    expect(awsPrompt).toContain('<AWS_ROLE_NAME>');
  });
});

describe('29-gap audit regressions (credit_grant, openai_org_id, dates, azure, cc-lb prefix)', () => {
  test('validates calendar round-trip dates and accepts 5-key credit_grant', () => {
    const ok = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'openai',
        exchange_kind: 'openai_rfc8693',
        identity_id: 'gke-prod',
        identity_provider_id: 'idp_demo01',
        service_account_id: 'user-demo01',
        subject_token_type: 'jwt',
        openai_org_id: 'org-Personal1234',
        credit_grant: {
          total_amount_usd: 200,
          baseline_spent_usd: 15,
          tracking_start: '2026-12-01',
          expires_at: '2027-01-31',
          label: 'Pro 200 credit',
        },
      }),
      'openai_rfc8693',
      'gke-prod',
    );
    expect(ok.ok).toBe(true);
    if (ok.ok) {
      expect(ok.data.openai_org_id).toBe('org-Personal1234');
      expect(ok.data.credit_grant?.total_amount_usd).toBe(200);
      expect(ok.data.credit_grant?.expires_at).toBe('2027-01-31');
    }

    const badDate = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'openai',
        exchange_kind: 'openai_rfc8693',
        identity_id: 'gke-prod',
        identity_provider_id: 'idp_demo01',
        service_account_id: 'user-demo01',
        subject_token_type: 'jwt',
        credit_grant: {
          total_amount_usd: 200,
          tracking_start: '2026-02-30',
        },
      }),
      'openai_rfc8693',
      'gke-prod',
    );
    expect(badDate.ok).toBe(false);

    const badOrg = validateWifHandoffPaste(
      JSON.stringify({
        schema: 'cc-lb.wif.handoff.v1',
        provider: 'openai',
        exchange_kind: 'openai_rfc8693',
        identity_id: 'gke-prod',
        identity_provider_id: 'idp_demo01',
        service_account_id: 'user-demo01',
        subject_token_type: 'jwt',
        openai_org_id: 'not-an-org',
      }),
      'openai_rfc8693',
      'gke-prod',
    );
    expect(badOrg.ok).toBe(false);
  });

  test('avoids double cc-lb- prefix and uses JWKS_PATH for private file identities', () => {
    const prompt = buildWifAgentPrompt({
      provider: 'anthropic',
      exchangeKind: 'anthropic_rfc7523',
      identity: {
        id: 'cc-lb-prod',
        kind: 'file',
        issuerUrl: 'https://issuer.internal',
        reachability: 'private',
      },
    });
    expect(prompt).not.toContain('cc-lb-cc-lb-');
    expect(prompt).toContain('JWKS_PATH');
    expect(prompt).not.toContain('$TMP_JWKS');

    const azurePrompt = buildWifAgentPrompt({
      provider: 'anthropic',
      exchangeKind: 'anthropic_rfc7523',
      identity: {
        id: 'azure-imds',
        kind: 'azure_imds',
        issuerUrl: 'https://sts.windows.net/tenant-1/',
        reachability: 'public',
      },
    });
    expect(azurePrompt).toContain('api://<AZURE_APP_ID>');
  });
});
