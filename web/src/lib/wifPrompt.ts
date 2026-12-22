import type { WifExchangeConfig, WifTargetProvider } from './api';

const DEFAULT_OPENAI_AUDIENCE = 'https://api.openai.com/v1';
const DEFAULT_ANTHROPIC_AUDIENCE = 'https://api.anthropic.com';

export type WifPromptExchangeKind = WifExchangeConfig['kind'];

export interface WifPromptIdentityFacts {
  id: string;
  kind:
    | 'gcp_metadata'
    | 'k8s_token_request'
    | 'aws_sts'
    | 'azure_imds'
    | 'spiffe_socket'
    | 'file';
  issuerUrl?: string | null;
  subject?: string | null;
  gsaEmail?: string | null;
  fixedAudience?: string | null;
  reachability?: 'public' | 'private' | 'unknown';
}

export interface WifPromptOptions {
  provider: WifTargetProvider;
  exchangeKind: WifPromptExchangeKind;
  identity: WifPromptIdentityFacts;
  adminOrigin?: string;
  audienceOverride?: string;
  gcpProject?: string;
  quotaProjectId?: string;
  location?: string;
  wantUsage?: boolean;
  wantCredits?: boolean;
  splitMode?: boolean;
}

export interface WifCreditGrantInput {
  total_amount_usd: number;
  baseline_spent_usd?: number | null;
  tracking_start?: string | null;
  expires_at?: string | null;
  label?: string | null;
}

export interface ParsedWifHandoff {
  schema: 'cc-lb.wif.handoff.v1';
  provider: WifTargetProvider;
  target?: 'vertex_credential' | 'gemini_api_key';
  exchange_kind: WifPromptExchangeKind;
  identity_id: string;
  identity_provider_id?: string;
  service_account_id?: string;
  subject_token_type?: 'jwt' | 'id_token';
  federation_rule_id?: string;
  organization_id?: string;
  workspace_id?: string | null;
  openai_org_id?: string | null;
  project_id?: string | null;
  location?: string;
  workload_identity_provider?: string;
  service_account_email?: string | null;
  service_account?: string | null;
  quota_project_id?: string | null;
  audience_override?: string | null;
  scopes?: string[];
  subscription_credits_status?:
    | 'already_linked'
    | 'linked'
    | 'skipped_by_user'
    | null;
  credit_grant?: WifCreditGrantInput | null;
}

export type WifHandoffValidationResult =
  { ok: true; data: ParsedWifHandoff } | { ok: false; reason: string };

function fnv1a16(str: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < str.length; i += 1) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return ((h >>> 0) & 0xffff).toString(16).padStart(4, '0');
}

/** Enforce GCP Workload Identity Provider ID constraints: ^[a-z][a-z0-9-]{3,31}$ */
export function sanitizeGcpProviderId(identityId: string): string {
  const raw = identityId.trim() || 'default';
  let slug = raw
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, '-')
    .replace(/^-+|-+$/g, '');
  if (!slug || !/^[a-z]/.test(slug)) {
    slug = `id-${slug || 'wif'}`;
  }
  let candidate = slug.startsWith('cc-lb-') ? slug : `cc-lb-${slug}`;
  if (candidate.length > 32 || slug !== raw) {
    const hash = fnv1a16(raw);
    const maxPrefix = 32 - 5;
    const clipped = candidate.slice(0, maxPrefix).replace(/-+$/g, '');
    candidate = `${clipped}-${hash}`;
  }
  if (candidate.length < 4) {
    candidate = `${candidate}-wif`.slice(0, 32);
  }
  return candidate.replace(/-+$/g, '');
}

function bashDoubleQuoteEscape(str: string): string {
  return str
    .replace(/\\/g, '\\\\')
    .replace(/"/g, '\\"')
    .replace(/\$/g, '\\$')
    .replace(/`/g, '\\`');
}

function sharedSafetyBlock(adminOrigin: string, splitMode: boolean): string {
  const unresolvedWarning = splitMode
    ? `\n> **Split admin-server mode (\`probe_ok: false\`)**: Stage 1 claims below may contain unresolved placeholders (\`<...>\`). Ask me for the live runtime \`iss\` / \`sub\` / GSA email BEFORE running CLI commands or creating any provider trust rule.\n`
    : '';
  const rule5 = splitMode
    ? `5. **Split admin-server handoff rule**: Live preflight cannot execute on this split admin-server node; cc-lb automatically skips live preflight in split mode when you save, then test a real proxy request end-to-end.`
    : `5. **Verify-on-submit contract (no \`skip_preflight\`)**: Never tell me to enable \`skip_preflight\`. Your handoff completes when my submit in cc-lb passes live Stage 1 -> Stage 2 -> Stage 3 probes automatically.`;

  return `## Hard Safety & Verification Rules (MUST obey; stop immediately on violation)
1. **Zero secret leakage**: NEVER echo, print, log, or paste into \`cc-lb.wif.handoff.v1\` any password, OTP/MFA code, cookie, API key (\`sk-...\`, \`sk-admin-...\`, \`sk-proj-...\`, \`sk-ant-...\`), Stage 1 JWT (\`eyJ...\`), Stage 2 bearer token, or cc-lb admin token.
2. **Zero cc-lb admin token**: NEVER ask for or call cc-lb Admin API directly with \`$CC_LB_ADMIN_TOKEN\` or Cloudflare cookies. Return ONLY the non-secret \`cc-lb.wif.handoff.v1\` JSON block below so I paste it into \`${adminOrigin}/upstreams\`.
3. **Fail closed on ambiguity**: If >1 Organization, Workspace, Billing Account, or GCP Project is accessible and I did not specify which one, STOP and ask me to confirm the exact ID before creating anything.
4. **No unapproved billing/plan mutations**: Never upgrade paid plans, enable auto-recharge, or add/modify payment methods.
${rule5}${unresolvedWarning}`;
}

function privateJwksExportSection(
  identity: WifPromptIdentityFacts,
  issuerUrl: string,
  stepNum: number,
  targetConsoleHint: string,
): string {
  if (identity.reachability !== 'private') return '';
  if (identity.kind === 'k8s_token_request') {
    return `\n### Step ${stepNum} · Export Verified Kubernetes JWKS locally (public keys only)
Run locally and verify context + issuer match BEFORE trusting the output (if >1 kubeconfig context exists, STOP and confirm with me):
\`\`\`bash
set -euo pipefail
kubectl config current-context
K8S_ISSUER="$(kubectl get --raw /.well-known/openid-configuration | python3 -c 'import sys,json; print(json.load(sys.stdin)["issuer"])')"
[ "$K8S_ISSUER" = "${bashDoubleQuoteEscape(issuerUrl)}" ] || { echo "Issuer mismatch: $K8S_ISSUER" >&2; exit 1; }
TMP_JWKS="$(mktemp)"
trap 'rm -f "\${TMP_JWKS:-}"' EXIT
kubectl get --raw /openid/v1/jwks > "$TMP_JWKS"
cat "$TMP_JWKS"   # Public JWK keys only
\`\`\`
Keep this public JWKS JSON ready for ${targetConsoleHint}.\n`;
  }
  if (identity.kind === 'spiffe_socket') {
    return `\n### Step ${stepNum} · Export SPIFFE JWT-SVID Public Bundle (public keys only)
\`\`\`bash
set -euo pipefail
TMP_JWKS="$(mktemp)"
trap 'rm -f "\${TMP_JWKS:-}"' EXIT
spire-server bundle show -format spiffe > "$TMP_JWKS"
cat "$TMP_JWKS"
\`\`\`
Keep this public JWKS bundle ready for ${targetConsoleHint}.\n`;
  }
  return '';
}

function anthropicCardGuide(
  identity: WifPromptIdentityFacts,
  issuerUrl: string,
  sub: string,
  gsaEmail: string,
  gcpProject: string,
  audience: string,
): string {
  if (identity.kind === 'gcp_metadata') {
    return `   - Card: **Google Cloud**
   - GCP service account email: \`${gsaEmail || '<GSA_EMAIL>'}\`
   - Service account unique ID (\`sub\`): \`${sub}\`
   - Project ID: \`${gcpProject}\`${audience ? `\n   - Expected audience (inside Advanced matching options): \`${audience}\`` : ''}`;
  }
  if (
    identity.kind === 'k8s_token_request' &&
    identity.reachability === 'private'
  ) {
    return `   - Card: **Custom OIDC** *(do NOT pick the standard Kubernetes card for private discovery clusters)*
   - Issuer URL: \`${issuerUrl}\`
   - JWKS source: **Inline keys** -> paste the public JWKS JSON exported in Step 1
   - Subject (\`sub\`): \`${sub}\`
   - Audience: \`${audience}\``;
  }
  if (identity.kind === 'k8s_token_request') {
    return `   - Card: **Kubernetes**
   - Issuer URL: \`${issuerUrl}\`
   - Subject (\`sub\`): \`${sub}\`
   - Audience: \`${audience}\``;
  }
  if (identity.kind === 'azure_imds') {
    const isV2 = issuerUrl.includes('/v2.0');
    return `   - Card: **Microsoft Entra**
   - Directory (tenant) ID: extract from issuer URL
   - Token issuer: **${isV2 ? 'v2.0 (login.microsoftonline.com)' : 'v1 (sts.windows.net)'}** *(Entra App Registration \`api://<APP_ID>\` for v1.0, App ID GUID for v2.0)*
   - Issuer URL: \`${issuerUrl}\`
   - Subject / Object ID: \`${sub}\`
   - Audience: \`${audience}\``;
  }
  if (identity.reachability === 'public') {
    return `   - Card: **Custom OIDC**
   - Issuer URL: \`${issuerUrl}\`
   - JWKS source: **OIDC Discovery** (public issuer — do NOT paste inline keys)
   - Subject (\`sub\`): \`${sub}\`
   - Audience: \`${audience}\``;
  }
  return `   - Card: **Custom OIDC**
   - Issuer URL: \`${issuerUrl}\`
   - JWKS source: **Inline keys** -> ${identity.kind === 'file' ? 'ask me for the IdP public JWKS JSON file (`JWKS_PATH`)' : `paste the public JWKS bundle exported in Step 1`}
   - Subject (\`sub\`): \`${sub}\`
   - Audience: \`${audience}\``;
}

export function buildWifAgentPrompt(opts: WifPromptOptions): string {
  const { identity, provider, exchangeKind } = opts;
  const splitMode = Boolean(opts.splitMode);
  const adminOrigin =
    (opts.adminOrigin ?? '').trim() || 'https://cc-lb.example.com';
  const wantUsage = opts.wantUsage ?? true;
  const wantCredits = opts.wantCredits ?? true;
  const issuerUrl = splitMode
    ? identity.kind === 'aws_sts'
      ? ''
      : '<DISCOVER_FROM_STAGE1_RUNTIME_ISSUER>'
    : (identity.issuerUrl ?? '').trim() || '<RUNTIME_ISSUER_URL>';
  const sub = splitMode
    ? identity.kind === 'aws_sts'
      ? ''
      : '<RUNTIME_SUB_CLAIM>'
    : (identity.subject ?? '').trim() || '<RUNTIME_SUB_CLAIM>';
  const gsaEmail =
    splitMode && identity.gsaEmail
      ? '<GSA_EMAIL_FROM_RUNTIME>'
      : (identity.gsaEmail ?? '').trim();
  const gcpProject = (opts.gcpProject ?? '').trim() || '<PROJECT_ID>';
  const location = (opts.location ?? '').trim() || 'global';
  const audienceOverride = (opts.audienceOverride ?? '').trim();
  const reachability = identity.reachability ?? 'public';

  if (provider === 'openai') {
    const audience =
      audienceOverride ||
      identity.fixedAudience ||
      (identity.kind === 'azure_imds'
        ? 'api://<AZURE_APP_ID>'
        : 'https://api.openai.com/v1');
    const compatGuard =
      identity.kind === 'aws_sts'
        ? `> **Incompatible Stage 1 identity**: OpenAI RFC 8693 WIF requires an OIDC JWT / ID token, NOT AWS SigV4 (\`aws_sts\`).\n\n`
        : '';
    let step = 1;
    const privSection = privateJwksExportSection(
      identity,
      issuerUrl,
      step,
      `Step ${step + 1} (**Advanced -> Use uploaded JWKS for token verification**; leave Discovery URL empty)`,
    );
    if (privSection) step += 1;
    const stepProvider = step++;
    const stepMapping = step++;

    const usageBlock = wantUsage
      ? `\n### Usage & Cost Visibility (Org-Level Read-Only Admin Key Option)
- WIF Service Accounts (\`user-...\` / \`sa_...\`) are project-scoped inference identities and **cannot** call Org Usage or Costs APIs.
- **If you hold Org Owner permissions** and want official reported usage/cost in cc-lb:
  1. Open \`https://platform.openai.com/settings/organization/admin-keys\` (from Project view: click **Organization settings** -> **Admin keys**).
  2. Create a **Restricted** Admin key with **Usage API Scope -> \`Read\`** ONLY and set every other scope (\`Fine-tuning Checkpoints\`, \`Audit Logs Scope\`, \`Organization Administration\`) to **None** (never use \`All\`).
  3. **NEVER paste \`sk-admin-...\` into \`cc-lb.wif.handoff.v1\` JSON or chat logs!** Tell me to paste that read-only key into **Get reported usage** on the OpenAI upstream card (or **Settings -> OpenAI organization reporting**).
- Record both the non-secret Organization ID (\`org-...\`) in \`openai_org_id\` and Project ID (\`proj_...\`) in \`project_id\` below.\n`
      : '';

    const creditsBlock = wantCredits
      ? `\n### Optional Credit Check & Two-Phase Binding Gate (Only if using ChatGPT Pro / Business API credits)
> For **pay-as-you-go** orgs without subscription credits, skip this section and set \`"credit_grant": null\`, \`"subscription_credits_status": "skipped_by_user"\`.
1. **Phase 1 (Read-only recon)**: Check \`https://chatgpt.com/settings/billing\` (Monthly subscription benefit -> API credits) and \`https://platform.openai.com/settings/organization/billing/overview\` (plus \`/settings/organization/billing/credit-grants\` for exact total/expiry/balance).
2. **HARD STOP GATE**: Org linking is one-time/sticky per billing cycle. If unlinked, STOP and report Org Name + Org ID (\`org-...\`)—click **Link & claim** ONLY after I reply \`CONFIRM BIND <ORG_ID>\`.
3. Populate top-level non-secret \`"subscription_credits_status"\` and \`"credit_grant"\` below.\n`
      : '';

    const contract: Record<string, unknown> = {
      schema: 'cc-lb.wif.handoff.v1',
      provider: 'openai',
      exchange_kind: 'openai_rfc8693',
      identity_id: identity.id,
      identity_provider_id: 'idp_...',
      service_account_id: 'user-... or sa_...',
      subject_token_type: 'jwt',
      openai_org_id: 'org-... or null',
      project_id: 'proj_... or null',
    };
    if (
      audienceOverride ||
      (identity.fixedAudience &&
        identity.fixedAudience !== DEFAULT_OPENAI_AUDIENCE) ||
      identity.kind === 'azure_imds'
    ) {
      contract.audience_override = audience;
    }
    if (wantCredits) {
      contract.subscription_credits_status =
        'already_linked | linked | skipped_by_user';
      contract.credit_grant = null;
    }

    return `${compatGuard}Onboard **OpenAI Workload Identity Federation (RFC 8693)** for my cc-lb deployment via browser automation.

${sharedSafetyBlock(adminOrigin, splitMode)}

## Deployment Workload Identity Facts (from cc-lb)
- cc-lb \`identity_id\`: \`${identity.id}\` (\`${identity.kind}\`)
- Issuer URL (\`iss\`): \`${issuerUrl}\`
- Subject (\`sub\`): \`${sub}\`
- Audience (\`aud\`): \`${audience}\`
- Issuer reachability: \`${reachability}\`
${privSection}
### Step ${stepProvider} · Create or Reuse OpenAI Workload Identity Provider (Browser)
1. Open \`https://platform.openai.com/settings/organization/security/workload-identity-provider\` (ask me to sign in / pass MFA if prompted).
2. Confirm the active **Organization** in the **bottom-left** sidebar switcher (the top-left shows Project). If >1 org exists and I did not name one, STOP and ask me.
3. Reuse an existing provider if \`Issuer URL = ${issuerUrl}\` and \`Audience = ${audience}\` match. Otherwise click **Create identity provider** (keep **Provider type** = \`OIDC\`):
   - Name: \`${sanitizeGcpProviderId(identity.id)}\`
   - OIDC Issuer URL: \`${issuerUrl}\`
   - Audience: \`${audience}\`${reachability === 'private' ? `\n   - Open **Advanced** -> check **Use uploaded JWKS for token verification**, leave Discovery URL empty, and ${identity.kind === 'file' ? 'ask me for the IdP public JWKS JSON (`JWKS_PATH`)' : 'paste Step 1 JWKS'}.` : ''}
4. Copy the Provider ID (\`idp_...\` or \`wip_...\`).

### Step ${stepMapping} · Create Mapping & Project Service Account
1. Inside the provider, click **Create mapping** and pick the target **Project** (STOP and ask if >1 project exists). Record the Project ID (\`proj_...\`).
2. Claim match: Key \`sub\` *(NEVER \`email\`)*, Value \`${sub}\`.
3. Create or select a dedicated Service Account (e.g. \`cc-lb-wif-${identity.id}\`; keep **Create a new service account in this project** checked and choose **Permissions**: \`All\` or \`Restricted\`).
4. **Discard auto-generated secret key**: If Console shows a one-time \`sk-proj-...\` modal, close/revoke it immediately and **NEVER print, store, or return it**.
5. Read the non-secret **Service Account ID** (\`user-...\` or \`sa_...\`) from **Project settings -> Members** (filter **Member type: Service accounts**, click the row -> read **User ID** in the right-hand panel).
${usageBlock}${creditsBlock}
## Output Contract (Zero-Token Handoff to cc-lb)
Reply with a concise summary and end with this exact non-secret JSON block so I can paste it into \`${adminOrigin}/upstreams\`:

\`\`\`json
${JSON.stringify(contract, null, 2)}
\`\`\``;
  }

  if (provider === 'anthropic') {
    const audience =
      audienceOverride ||
      identity.fixedAudience ||
      (identity.kind === 'azure_imds'
        ? 'api://<AZURE_APP_ID>'
        : 'https://api.anthropic.com');
    const compatGuard =
      identity.kind === 'aws_sts'
        ? `> **Note for AWS**: cc-lb \`aws_sts\` uses SigV4 \`GetCallerIdentity\`, not OIDC JWT. Anthropic RFC 7523 requires an OIDC JWT Stage 1 identity.\n\n`
        : '';
    let step = 1;
    const privSection = privateJwksExportSection(
      identity,
      issuerUrl,
      step,
      `Step ${step + 1} (**Custom OIDC -> Inline keys**)`,
    );
    if (privSection) step += 1;
    const stepRule = step++;
    const stepSa = step++;

    const scopeGuidance = wantUsage
      ? `- **Usage reporting opted IN (\`org:admin\` requested)**:
     > **SECURITY NOTICE**: Anthropic offers NO narrower read-only usage scope (\`org:admin\` grants full organization & key management). Federation rules granting \`org:admin\` MUST be created in **Claude Console UI**.
     - Before saving a rule with \`org:admin\` on a production/shared Service Account, confirm once with me (\`CONFIRM ORG:ADMIN\`), or switch to \`workspace:inference\` if I prefer least privilege.
     - **CRITICAL POST-WIZARD STEP**: Wizard Step 3 creates new Service Accounts with **Organization role = Developer** by default. Open \`https://platform.claude.com/keys/service-accounts/<svac_id>\` and set **Organization role = Admin** (otherwise \`org:admin\` tokens cannot call Admin APIs!).`
      : `- **Least-privilege default (\`org:admin\` OFF)**: Inside Wizard Step 2 -> **Advanced rule options** -> **OAuth scopes**, note the default chip is \`workspace:developer\` — switch to \`workspace:inference\` if inference-only is desired. Do NOT grant \`org:admin\`.`;

    const creditsBlock = wantCredits
      ? `\n### Optional Credit Check & Two-Phase Binding Gate (Only if using Claude Max / Ultra API credits)
> For **standard pay-as-you-go** orgs (or Claude Pro, which includes $0 API credits), skip this section and set \`"credit_grant": null\`, \`"subscription_credits_status": "skipped_by_user"\`.
1. **Phase 1 (Read-only recon)**: Check \`claude.ai\` Billing and \`https://platform.claude.com/spending/billing\` (redirects from \`/settings/billing\`) -> **Promotional credits** table.
2. **HARD STOP GATE**: Present active Org Name + Org UUID and grant status without clicking Link/Claim—proceed ONLY if I reply \`CONFIRM BIND <ORG_UUID>\`.
3. Set top-level \`"subscription_credits_status"\` and optional \`"credit_grant"\` below.\n`
      : '';

    const contract: Record<string, unknown> = {
      schema: 'cc-lb.wif.handoff.v1',
      provider: 'anthropic',
      exchange_kind: 'anthropic_rfc7523',
      identity_id: identity.id,
      federation_rule_id: 'fdrl_...',
      organization_id: '<ORG_UUID>',
      service_account_id: 'svac_...',
      workspace_id: 'wrkspc_... or null',
    };
    if (
      audienceOverride ||
      (identity.fixedAudience &&
        identity.fixedAudience !== DEFAULT_ANTHROPIC_AUDIENCE) ||
      identity.kind === 'azure_imds'
    ) {
      contract.audience_override = audience;
    }
    if (wantCredits) {
      contract.subscription_credits_status =
        'already_linked | linked | skipped_by_user';
      contract.credit_grant = null;
    }

    return `${compatGuard}Onboard **Anthropic Workload Identity Federation (RFC 7523)** for my cc-lb deployment via Claude Console browser automation. *(Static \`sk-ant-admin...\` keys are rejected by Anthropic WIF APIs; \`org:admin\` federation rules must be created in Console UI.)*

${sharedSafetyBlock(adminOrigin, splitMode)}

## Deployment Workload Identity Facts (from cc-lb)
- cc-lb \`identity_id\`: \`${identity.id}\` (\`${identity.kind}\`)
- Issuer URL (\`iss\`): \`${issuerUrl}\`
- Subject (\`sub\`): \`${sub}\`
${gsaEmail ? `- GCP Service Account email: \`${gsaEmail}\`\n` : ''}- Target Audience (\`aud\`): \`${audience}\`
- Telemetry mode: **${wantUsage ? 'Reported usage (org:admin included — auto-detected by cc-lb from Stage 2 OAuth scope)' : 'Least-privilege Estimated usage'}**
${privSection}
### Step ${stepRule} · Connect Workload in Claude Console (Browser — Wizard Steps 1 & 2)
*(Note: UI labels may render in the user's browser locale; match buttons and fields by semantic role if localized.)*
1. Open \`https://platform.claude.com/keys/workload-identity\` (ask me to sign in / pass MFA if prompted).
2. Confirm the active **Organization** at \`/settings/organization\` (no global Workspace switcher exists here; list Workspaces at \`/settings/workspaces\`). If >1 org or workspace exists and I did not specify, STOP and ask me.
3. Under **Rules** (\`?tab=rules\`), open each rule drawer (\`?tab=rules&rule=fdrl_...\`) to inspect \`sub\` / \`email\` (hidden in table). Reuse if exact match; otherwise click **Connect workload**:
   - **Wizard Step 1 (Issuer)**: If the issuer already exists, stay on **Registered issuer** — the card under **New provider** is disabled with a \`Registered\` badge! Otherwise choose **New provider**:
${anthropicCardGuide(identity, issuerUrl, sub, gsaEmail, gcpProject, audience)}
   - **Wizard Step 2 (Federation rule)**:
     - Enter **Rule name** (lowercase/numbers/hyphens, e.g. \`${sanitizeGcpProviderId(identity.id)}\`).
     - Enter the issuer/subject/project fields above.
     - To override audience, expand **Advanced matching options** -> **Expected audience (optional)** (leave blank for default \`https://api.anthropic.com\`).
     - Select target **Workspace(s)** and expand **Advanced rule options** -> **OAuth scopes** (default chip is \`workspace:developer\`; remove it if replacing with \`workspace:inference\` or \`org:admin\`).

### Step ${stepSa} · Target Service Account (Wizard Step 3), Scope Role & Test Screen (Step 4)
1. On **Wizard Step 3 (Target)**, choose an **Existing** or **New** Service Account (e.g. \`cc-lb-wif-${identity.id}\`). Under **New**, keep **Workspaces to join** set to match the federation rule (adds the SA to non-default workspaces automatically; otherwise runtime fails with \`401\`).
2. **Scope policy**:
   ${scopeGuidance}
3. Click **Apply and continue**, then extract ONLY the 4 non-secret identifiers on **Claude Console's Step 4 (Test)** screen (\`federation_rule_id\`, \`organization_id\`, \`service_account_id\`, \`workspace_id\`)—NEVER run a live token exchange that prints \`sk-ant-oat01-...\`.
${creditsBlock}
## Output Contract (Zero-Token Handoff to cc-lb)
Reply with a concise summary and end with this exact non-secret JSON block so I can paste it into \`${adminOrigin}/upstreams\`:

\`\`\`json
${JSON.stringify(contract, null, 2)}
\`\`\``;
  }

  // Google (Vertex / Gemini)
  const isGemini = provider === 'gemini';
  const isDirect = exchangeKind === 'google_direct_metadata';
  const targetApi = isGemini
    ? 'generativelanguage.googleapis.com'
    : 'aiplatform.googleapis.com';
  const effectiveQuotaProject = isGemini
    ? (opts.quotaProjectId ?? '').trim() || gcpProject
    : (opts.quotaProjectId ?? '').trim() || null;
  const providerId = sanitizeGcpProviderId(identity.id);
  const projectBash = bashDoubleQuoteEscape(gcpProject);
  const awsAccountId = '<AWS_12_DIGIT_ACCOUNT_ID>';
  const awsRoleName = '<AWS_ROLE_NAME>';
  const effectiveGoogleAudience =
    audienceOverride ||
    (identity.kind === 'azure_imds'
      ? identity.fixedAudience || 'api://<AZURE_APP_ID>'
      : '');

  const directGuard =
    isDirect && identity.kind !== 'gcp_metadata'
      ? `> **Incompatible Stage 1 identity**: \`google_direct_metadata\` requires a \`gcp_metadata\` identity.\n\n`
      : '';

  const guardValues = ['$PROJECT_ID'];
  if (effectiveQuotaProject) {
    guardValues.push(bashDoubleQuoteEscape(effectiveQuotaProject));
  }
  if (isDirect) {
    guardValues.push(bashDoubleQuoteEscape(gsaEmail || '<RUNTIME_GSA_EMAIL>'));
  } else if (identity.kind === 'aws_sts') {
    guardValues.push(
      bashDoubleQuoteEscape(awsAccountId),
      bashDoubleQuoteEscape(awsRoleName),
    );
  } else {
    guardValues.push(
      bashDoubleQuoteEscape(issuerUrl),
      bashDoubleQuoteEscape(sub),
    );
  }
  if (!isDirect && reachability === 'private' && identity.kind === 'file') {
    guardValues.push('"$JWKS_PATH"');
  }
  if (effectiveGoogleAudience) {
    guardValues.push(bashDoubleQuoteEscape(effectiveGoogleAudience));
  }
  const hasPlaceholder =
    splitMode ||
    gcpProject.includes('<') ||
    (effectiveQuotaProject?.includes('<') ?? false) ||
    guardValues.some((v) => v.includes('<'));
  const placeholderGuard = hasPlaceholder
    ? `\ncase "${guardValues.join(':')}" in\n  *"<"* ) echo "ERROR: Unresolved <...> placeholder. Replace placeholders before running." >&2; exit 1 ;;\nesac\n`
    : '';

  const billingCheck = `BILLING_ENABLED="$(gcloud billing projects describe "$PROJECT_ID" --format='value(billingEnabled)' 2>/dev/null || echo 'UNKNOWN')"
if [ "$BILLING_ENABLED" = "False" ]; then
  echo "ERROR: Cloud Billing is disabled on $PROJECT_ID" >&2
  exit 1
fi
[ "$BILLING_ENABLED" = "UNKNOWN" ] && echo "WARN: Unable to read billingEnabled; continuing." >&2`;

  const quotaConsumerBlock = effectiveQuotaProject
    ? `\nQUOTA_PROJECT_ID="${bashDoubleQuoteEscape(effectiveQuotaProject)}"${isGemini ? `\ngcloud services enable ${targetApi} --project="$QUOTA_PROJECT_ID" --quiet` : ''}\ngcloud projects add-iam-policy-binding "$QUOTA_PROJECT_ID" \\\n  --member="$MEMBER" \\\n  --role="roles/serviceusage.serviceUsageConsumer" \\\n  --condition=None`
    : '';

  const monitoringBlock = wantUsage
    ? `\n# Pre-grant read-only token-metric viewer (no prompt/response access):\ngcloud projects add-iam-policy-binding "$PROJECT_ID" \\\n  --member="$MEMBER" \\\n  --role="roles/monitoring.viewer" \\\n  --condition=None`
    : '';

  const primaryBindingBlock = isGemini
    ? ''
    : `gcloud projects add-iam-policy-binding "$PROJECT_ID" \\\n  --member="$MEMBER" \\\n  --role="roles/aiplatform.user" \\\n  --condition=None`;

  const poolBlock = `POOL_STATE="$(gcloud iam workload-identity-pools describe "$POOL_ID" --project="$PROJECT_ID" --location="global" --format='value(state)' 2>/dev/null || echo 'MISSING')"
if [ "$POOL_STATE" = "MISSING" ]; then
  gcloud iam workload-identity-pools create "$POOL_ID" --project="$PROJECT_ID" --location="global" --display-name="cc-lb WIF" --quiet
elif [ "$POOL_STATE" = "DELETED" ]; then
  gcloud iam workload-identity-pools undelete "$POOL_ID" --project="$PROJECT_ID" --location="global" --quiet
fi`;

  let jwksCmd = '';
  let jwksPathVar = '';
  if (!isDirect && reachability === 'private') {
    if (identity.kind === 'k8s_token_request') {
      jwksPathVar = '"$TMP_JWKS"';
      jwksCmd = `\nkubectl config current-context\nK8S_ISSUER="$(kubectl get --raw /.well-known/openid-configuration | python3 -c 'import sys,json; print(json.load(sys.stdin)["issuer"])')"\n[ "$K8S_ISSUER" = "${bashDoubleQuoteEscape(issuerUrl)}" ] || { echo "Issuer mismatch: $K8S_ISSUER" >&2; exit 1; }\nTMP_JWKS="$(mktemp)"\ntrap 'rm -f "\${TMP_JWKS:-}"' EXIT\nkubectl get --raw /openid/v1/jwks > "$TMP_JWKS"\n`;
    } else if (identity.kind === 'spiffe_socket') {
      jwksPathVar = '"$TMP_JWKS"';
      jwksCmd = `\nTMP_JWKS="$(mktemp)"\ntrap 'rm -f "\${TMP_JWKS:-}"' EXIT\nspire-server bundle show -format spiffe > "$TMP_JWKS"\n`;
    } else if (identity.kind === 'file') {
      jwksPathVar = '"$JWKS_PATH"';
      jwksCmd = `\n# Ask operator for the IdP public JWKS JSON bundle path before running:\nJWKS_PATH="<PATH_TO_IDP_JWKS_JSON>"\ntest -s "$JWKS_PATH" || { echo "ERROR: Provide a readable JWKS JSON file in JWKS_PATH." >&2; exit 1; }\n`;
    }
  }

  const updateFlags: string[] = [];
  if (reachability === 'private' && jwksPathVar)
    updateFlags.push(`--jwk-json-path=${jwksPathVar}`);
  if (effectiveGoogleAudience) {
    updateFlags.push(
      `--allowed-audiences="${bashDoubleQuoteEscape(effectiveGoogleAudience)}"`,
    );
  }
  const updateBranch =
    updateFlags.length > 0
      ? `\nelse\n  gcloud iam workload-identity-pools providers update-oidc "$PROVIDER_ID" \\\n    --project="$PROJECT_ID" --location="global" --workload-identity-pool="$POOL_ID" \\\n    ${updateFlags.join(' \\\n    ')} --quiet`
      : '';

  const providerCmd =
    identity.kind === 'aws_sts'
      ? `if ! gcloud iam workload-identity-pools providers describe "$PROVIDER_ID" --project="$PROJECT_ID" --location="global" --workload-identity-pool="$POOL_ID" >/dev/null 2>&1; then
  gcloud iam workload-identity-pools providers create-aws "$PROVIDER_ID" \\
    --project="$PROJECT_ID" --location="global" --workload-identity-pool="$POOL_ID" \\
    --account-id="${bashDoubleQuoteEscape(awsAccountId)}" --quiet
fi
# attribute.aws_role strips "/<session>" — never append /session here:
MEMBER="principalSet://iam.googleapis.com/projects/\${PROJECT_NUMBER}/locations/global/workloadIdentityPools/\${POOL_ID}/attribute.aws_role/arn:aws:sts::${bashDoubleQuoteEscape(awsAccountId)}:assumed-role/${bashDoubleQuoteEscape(awsRoleName)}"`
      : `if ! gcloud iam workload-identity-pools providers describe "$PROVIDER_ID" --project="$PROJECT_ID" --location="global" --workload-identity-pool="$POOL_ID" >/dev/null 2>&1; then
  gcloud iam workload-identity-pools providers create-oidc "$PROVIDER_ID" \\
    --project="$PROJECT_ID" --location="global" --workload-identity-pool="$POOL_ID" \\
    --issuer-uri="${bashDoubleQuoteEscape(issuerUrl)}" \\
    --attribute-mapping="google.subject=assertion.sub"${reachability === 'private' && jwksPathVar ? ` \\\n    --jwk-json-path=${jwksPathVar}` : ''}${effectiveGoogleAudience ? ` \\\n    --allowed-audiences="${bashDoubleQuoteEscape(effectiveGoogleAudience)}"` : ''} --quiet${updateBranch}
fi
MEMBER="principal://iam.googleapis.com/projects/\${PROJECT_NUMBER}/locations/global/workloadIdentityPools/\${POOL_ID}/subject/${bashDoubleQuoteEscape(sub)}"`;

  const setupCommands = isDirect
    ? `### Step 2 · Direct GCP Metadata IAM Grant (\`gcloud\` CLI)
\`\`\`bash
set -euo pipefail
PROJECT_ID="${projectBash}"${placeholderGuard}
gcloud services enable ${targetApi} --project="$PROJECT_ID" --quiet
${billingCheck}
MEMBER="serviceAccount:${bashDoubleQuoteEscape(gsaEmail || '<RUNTIME_GSA_EMAIL>')}"
${primaryBindingBlock}${quotaConsumerBlock}${monitoringBlock}
\`\`\``
    : `### Step 2 · Federated Workload Identity Pool (\`gcloud\` CLI · Idempotent)
\`\`\`bash
set -euo pipefail
PROJECT_ID="${projectBash}"
POOL_ID="cc-lb-wif"
PROVIDER_ID="${providerId}"${placeholderGuard}
PROJECT_NUMBER="$(gcloud projects describe "$PROJECT_ID" --format='value(projectNumber)')"
gcloud services enable iam.googleapis.com sts.googleapis.com iamcredentials.googleapis.com ${targetApi} --project="$PROJECT_ID" --quiet
${billingCheck}
${poolBlock}
${jwksCmd}
${providerCmd}
${primaryBindingBlock}${quotaConsumerBlock}${monitoringBlock}
echo "//iam.googleapis.com/projects/\${PROJECT_NUMBER}/locations/global/workloadIdentityPools/\${POOL_ID}/providers/\${PROVIDER_ID}"
\`\`\``;

  const creditsBlock = wantCredits
    ? `\n### Optional Google AI Pro / Ultra / Trial Credit Verification (Only if applicable; Browser-only)
> For **standard pay-as-you-go** GCP projects without promotional credits, skip this section and set \`"credit_grant": null\`, \`"subscription_credits_status": "skipped_by_user"\`.
- Inspect \`https://console.cloud.google.com/billing\` (Billing account -> **Credits** -> \`/billing/<ACCOUNT_ID>/credits/all\`) and \`https://me.developers.google.com/benefits\` (redirected from \`developers.google.com/program/my-benefits\`; verify \`authuser=\`).
- *(Note: in GCP IAM Console, \`roles/aiplatform.user\` may display as **Agent Platform User** instead of Vertex AI User.)* STOP before editing any billing account / payment method.\n`
    : '';

  const contract: Record<string, unknown> = {
    schema: 'cc-lb.wif.handoff.v1',
    provider: isGemini ? 'gemini' : 'vertex',
    target: isGemini ? 'gemini_api_key' : 'vertex_credential',
    exchange_kind: exchangeKind,
    identity_id: identity.id,
  };
  if (!isGemini) {
    contract.project_id = gcpProject;
    contract.location = location;
  }
  if (!isDirect) {
    contract.workload_identity_provider = `//iam.googleapis.com/projects/<PROJECT_NUMBER>/locations/global/workloadIdentityPools/cc-lb-wif/providers/${providerId}`;
  }
  contract.quota_project_id = effectiveQuotaProject;
  if (!isDirect && effectiveGoogleAudience) {
    contract.audience_override = effectiveGoogleAudience;
  }
  contract.scopes = [
    isGemini
      ? 'https://www.googleapis.com/auth/generative-language.retriever'
      : 'https://www.googleapis.com/auth/cloud-platform',
  ];
  if (wantCredits) {
    contract.subscription_credits_status =
      'already_linked | linked | skipped_by_user';
    contract.credit_grant = null;
  }

  return `${directGuard}Onboard **Google ${isGemini ? 'Gemini API (WIF)' : 'Cloud Vertex AI'} (${isDirect ? 'Direct Metadata IAM' : 'Federated STS'})** for my cc-lb deployment using \`gcloud\` CLI.

${sharedSafetyBlock(adminOrigin, splitMode)}

## Deployment Workload Identity Facts (from cc-lb)
- cc-lb \`identity_id\`: \`${identity.id}\` (\`${identity.kind}\`)
${identity.kind === 'aws_sts' ? '- Stage 1 mode: SigV4 `sts:GetCallerIdentity` envelope' : `- Issuer URL (\`iss\`): \`${issuerUrl}\`\n- Subject (\`sub\`): \`${sub}\``}
${gsaEmail ? `- Attached Runtime GSA: \`${gsaEmail}\`\n` : ''}${!isGemini ? `- Target Vertex Project / Location: \`${gcpProject}\` / \`${location}\`` : '- Upstream target: `gemini_api_key` (NO `project_id`/`location` in JSON)'}

### Step 1 · Verify Active \`gcloud\` Account & Project (Fail Closed)
\`\`\`bash
set -euo pipefail
export CLOUDSDK_CORE_DISABLE_PROMPTS=1   # Prevent hanging on interactive reauth/confirmation prompts
gcloud auth list --filter=status:ACTIVE --format="value(account)"
gcloud projects list --format="table(projectId,name,projectNumber)"
# If gcloud exits with "Reauthentication required", STOP and ask me to run \`gcloud auth login\` locally.
\`\`\`
If >1 project exists and \`${gcpProject}\` is ambiguous, STOP and ask me before changing IAM.

${setupCommands}
${creditsBlock}
## Output Contract (Zero-Token Handoff to cc-lb)
Return ONLY non-secret identifiers in this exact JSON block for pasting into \`${adminOrigin}/upstreams\`:

\`\`\`json
${JSON.stringify(contract, null, 2)}
\`\`\``;
}

const SECRET_PATTERNS: readonly RegExp[] = [
  /(?:^|[^A-Za-z0-9_-])sk-ant-[A-Za-z0-9_-]{8,}/,
  /(?:^|[^A-Za-z0-9_-])sk-proj-[A-Za-z0-9_-]{8,}/,
  /(?:^|[^A-Za-z0-9_-])sk-admin-[A-Za-z0-9_-]{8,}/,
  /(?:^|[^A-Za-z0-9_-])sk-(?:live-|test-)?[A-Za-z0-9_-]{20,}/,
  /(?:^|[^A-Za-z0-9_-])ya29\.[A-Za-z0-9_.-]+/,
  /(?:^|[^A-Za-z0-9_-])AIza[0-9A-Za-z_-]{16,}/,
  /(?:^|[^A-Za-z0-9_-])(?:ghp|gho|ghu|ghs)_[0-9A-Za-z]{16,}/,
  /(?:^|[^A-Za-z0-9_-])github_pat_[0-9A-Za-z_]{16,}/,
  /(?:^|[^A-Za-z0-9_-])(?:AKIA|ASIA)[0-9A-Z]{16}(?:[^A-Za-z0-9_-]|$)/,
  /(?:^|[^A-Za-z0-9_-])xai-[0-9A-Za-z_-]{12,}/,
  /(?:^|[^A-Za-z0-9_-])LLM[_|][0-9A-Za-z_|-]{12,}/,
  /-----BEGIN [A-Z ]*PRIVATE KEY-----/,
  /(?:^|[^A-Za-z0-9_-])eyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}/,
];

const FORBIDDEN_KEY_PATTERN =
  /^(?:.*(?:admin|api)_?key.*|.*secret.*|.*token.*)$/i;

const ALLOWED_KEYS: Record<WifPromptExchangeKind, ReadonlySet<string>> = {
  openai_rfc8693: new Set([
    'schema',
    'provider',
    'exchange_kind',
    'identity_id',
    'identity_provider_id',
    'service_account_id',
    'subject_token_type',
    'openai_org_id',
    'project_id',
    'audience_override',
    'subscription_credits_status',
    'credit_grant',
  ]),
  google_direct_metadata: new Set([
    'schema',
    'provider',
    'target',
    'exchange_kind',
    'identity_id',
    'project_id',
    'location',
    'service_account',
    'quota_project_id',
    'scopes',
    'subscription_credits_status',
    'credit_grant',
  ]),
  google_sts: new Set([
    'schema',
    'provider',
    'target',
    'exchange_kind',
    'identity_id',
    'project_id',
    'location',
    'workload_identity_provider',
    'service_account_email',
    'quota_project_id',
    'audience_override',
    'scopes',
    'subscription_credits_status',
    'credit_grant',
  ]),
  anthropic_rfc7523: new Set([
    'schema',
    'provider',
    'exchange_kind',
    'identity_id',
    'federation_rule_id',
    'organization_id',
    'service_account_id',
    'workspace_id',
    'audience_override',
    'subscription_credits_status',
    'credit_grant',
  ]),
};

function extractJsonCandidate(trimmed: string): string {
  const jsonFences = [...trimmed.matchAll(/```json\s*([\s\S]*?)```/gi)];
  if (jsonFences.length > 0) {
    return jsonFences[jsonFences.length - 1][1].trim();
  }
  const anyFences = [...trimmed.matchAll(/```[^\n]*\n([\s\S]*?)```/g)];
  for (let i = anyFences.length - 1; i >= 0; i -= 1) {
    const body = anyFences[i][1].trim();
    if (body.startsWith('{')) return body;
  }
  return trimmed;
}

function isNonEmptyNoWhitespace(v: unknown): v is string {
  return typeof v === 'string' && v.length > 0 && !/\s/.test(v);
}

function isValidIsoDate(raw: unknown): boolean {
  const s = String(raw);
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s);
  if (!match) return false;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const d = new Date(Date.UTC(year, month - 1, day));
  return (
    d.getUTCFullYear() === year &&
    d.getUTCMonth() === month - 1 &&
    d.getUTCDate() === day
  );
}

function validateCreditGrant(grant: unknown): string | null {
  if (grant === undefined || grant === null) return null;
  if (typeof grant !== 'object' || Array.isArray(grant)) {
    return 'credit_grant must be null or a JSON object.';
  }
  const record = grant as Record<string, unknown>;
  const allowed = new Set([
    'total_amount_usd',
    'baseline_spent_usd',
    'tracking_start',
    'expires_at',
    'label',
  ]);
  for (const k of Object.keys(record)) {
    if (!allowed.has(k)) return `Unknown credit_grant field: ${k}`;
  }
  if (
    typeof record.total_amount_usd !== 'number' ||
    !Number.isFinite(record.total_amount_usd) ||
    record.total_amount_usd <= 0
  ) {
    return 'credit_grant.total_amount_usd must be a positive finite number.';
  }
  if (
    record.baseline_spent_usd !== undefined &&
    record.baseline_spent_usd !== null
  ) {
    if (
      typeof record.baseline_spent_usd !== 'number' ||
      !Number.isFinite(record.baseline_spent_usd) ||
      record.baseline_spent_usd < 0
    ) {
      return 'credit_grant.baseline_spent_usd must be a non-negative finite number.';
    }
  }
  if (
    record.tracking_start !== undefined &&
    record.tracking_start !== null &&
    !isValidIsoDate(record.tracking_start)
  ) {
    return 'credit_grant.tracking_start must be a valid YYYY-MM-DD calendar date.';
  }
  if (
    record.expires_at !== undefined &&
    record.expires_at !== null &&
    !isValidIsoDate(record.expires_at)
  ) {
    return 'credit_grant.expires_at must be null or a valid YYYY-MM-DD calendar date.';
  }
  return null;
}

const EXCHANGE_DISPLAY_LABEL: Record<string, string> = {
  anthropic_rfc7523: 'Anthropic JWT-bearer',
  openai_rfc8693: 'OpenAI token exchange',
  google_sts: 'Google Cloud STS (federated)',
  google_direct_metadata: 'GCP metadata access token',
};

const PROVIDER_DISPLAY_LABEL: Record<string, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  vertex: 'Vertex AI (Cloud)',
  gemini: 'Gemini Direct API',
};

function friendlyExchange(kind: unknown): string {
  return EXCHANGE_DISPLAY_LABEL[String(kind)] ?? String(kind);
}

function friendlyProvider(kind: unknown): string {
  return PROVIDER_DISPLAY_LABEL[String(kind)] ?? String(kind);
}

export function validateWifHandoffPaste(
  rawText: string,
  expectedExchangeKind: WifPromptExchangeKind,
  expectedIdentityId: string,
  expectedTarget?: 'vertex_credential' | 'gemini_api_key',
): WifHandoffValidationResult {
  const trimmed = rawText.trim();
  if (!trimmed)
    return { ok: false, reason: 'Paste a cc-lb.wif.handoff.v1 JSON snippet.' };

  for (const pat of SECRET_PATTERNS) {
    if (pat.test(trimmed)) {
      return {
        ok: false,
        reason:
          'Blocked: secret or raw token detected (sk-*, sk-admin-*, ya29.*, eyJ* JWT). Paste non-secret WIF IDs only.',
      };
    }
  }

  let parsedUnknown: unknown;
  try {
    parsedUnknown = JSON.parse(extractJsonCandidate(trimmed));
  } catch {
    return {
      ok: false,
      reason: 'Invalid JSON (expected cc-lb.wif.handoff.v1 object).',
    };
  }

  if (
    !parsedUnknown ||
    typeof parsedUnknown !== 'object' ||
    Array.isArray(parsedUnknown)
  ) {
    return { ok: false, reason: 'JSON root must be an object.' };
  }
  const parsed = parsedUnknown as Record<string, unknown>;
  if ('base_url' in parsed) {
    return {
      ok: false,
      reason: 'Blocked: base_url is not allowed inside cc-lb.wif.handoff.v1.',
    };
  }
  for (const k of Object.keys(parsed)) {
    if (k !== 'subject_token_type' && FORBIDDEN_KEY_PATTERN.test(k)) {
      return {
        ok: false,
        reason: `Blocked: secret-like key "${k}" is not allowed in handoff JSON.`,
      };
    }
  }

  if (parsed.schema !== 'cc-lb.wif.handoff.v1') {
    return {
      ok: false,
      reason: `Unsupported schema: ${String(parsed.schema ?? 'missing')}`,
    };
  }
  if (parsed.exchange_kind !== expectedExchangeKind) {
    return {
      ok: false,
      reason: `This payload uses ${friendlyExchange(parsed.exchange_kind)}, but ${friendlyExchange(expectedExchangeKind)} is selected.`,
    };
  }
  if (parsed.identity_id !== expectedIdentityId) {
    return {
      ok: false,
      reason: `Identity mismatch: expected ${expectedIdentityId}, got ${String(parsed.identity_id)}.`,
    };
  }

  const allowed = ALLOWED_KEYS[expectedExchangeKind];
  for (const k of Object.keys(parsed)) {
    if (!allowed.has(k)) {
      return { ok: false, reason: `Unknown field rejected: ${k}` };
    }
  }

  if (
    parsed.audience_override !== undefined &&
    parsed.audience_override !== null
  ) {
    if (!isNonEmptyNoWhitespace(parsed.audience_override)) {
      return {
        ok: false,
        reason: 'audience_override must be a non-empty string without spaces.',
      };
    }
  }

  if (
    parsed.subscription_credits_status !== undefined &&
    parsed.subscription_credits_status !== null
  ) {
    const valid = new Set(['already_linked', 'linked', 'skipped_by_user']);
    if (
      typeof parsed.subscription_credits_status !== 'string' ||
      !valid.has(parsed.subscription_credits_status)
    ) {
      return {
        ok: false,
        reason:
          'subscription_credits_status must be already_linked, linked, or skipped_by_user.',
      };
    }
  }

  const grantErr = validateCreditGrant(parsed.credit_grant);
  if (grantErr) return { ok: false, reason: grantErr };

  if (expectedExchangeKind === 'openai_rfc8693') {
    if (parsed.provider !== 'openai') {
      return {
        ok: false,
        reason: `This payload is for ${friendlyProvider(parsed.provider)}, but OpenAI is selected.`,
      };
    }
    if (
      !/^(idp|wip)_[A-Za-z0-9_-]{4,}$/.test(
        String(parsed.identity_provider_id ?? ''),
      )
    ) {
      return {
        ok: false,
        reason: 'identity_provider_id must start with idp_ or wip_.',
      };
    }
    if (
      !/^(user-[A-Za-z0-9_-]{4,}|user_[A-Za-z0-9_-]{4,}|sa_[A-Za-z0-9_-]{4,})$/.test(
        String(parsed.service_account_id ?? ''),
      )
    ) {
      return {
        ok: false,
        reason: 'service_account_id must start with user-, user_, or sa_.',
      };
    }
    if (
      parsed.subject_token_type !== 'jwt' &&
      parsed.subject_token_type !== 'id_token'
    ) {
      return {
        ok: false,
        reason: 'subject_token_type must be "jwt" or "id_token".',
      };
    }
    if (
      parsed.openai_org_id !== undefined &&
      parsed.openai_org_id !== null &&
      !/^org-[A-Za-z0-9_-]{4,128}$/.test(String(parsed.openai_org_id))
    ) {
      return {
        ok: false,
        reason:
          'openai_org_id must be null or match ^org-[A-Za-z0-9_-]{4,128}$.',
      };
    }
    if (
      parsed.project_id !== undefined &&
      parsed.project_id !== null &&
      !/^proj_[A-Za-z0-9_-]{4,}$/.test(String(parsed.project_id))
    ) {
      return {
        ok: false,
        reason: 'project_id must be null or start with proj_.',
      };
    }
  } else if (expectedExchangeKind === 'anthropic_rfc7523') {
    if (parsed.provider !== 'anthropic') {
      return {
        ok: false,
        reason: `This payload is for ${friendlyProvider(parsed.provider)}, but Anthropic is selected.`,
      };
    }
    if (
      !/^fdrl_[A-Za-z0-9_-]{6,}$/.test(String(parsed.federation_rule_id ?? ''))
    ) {
      return { ok: false, reason: 'federation_rule_id must start with fdrl_.' };
    }
    if (
      !/^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}|org_[A-Za-z0-9_-]{1,})$/.test(
        String(parsed.organization_id ?? ''),
      )
    ) {
      return {
        ok: false,
        reason: 'organization_id must be a UUID or org_... token.',
      };
    }
    if (
      !/^svac_[A-Za-z0-9_-]{6,}$/.test(String(parsed.service_account_id ?? ''))
    ) {
      return { ok: false, reason: 'service_account_id must start with svac_.' };
    }
    if (
      parsed.workspace_id !== undefined &&
      parsed.workspace_id !== null &&
      !/^wrkspc_[A-Za-z0-9]{1,120}$/.test(String(parsed.workspace_id))
    ) {
      return {
        ok: false,
        reason:
          'workspace_id must be null or match ^wrkspc_[A-Za-z0-9]{1,120}$.',
      };
    }
  } else {
    const isGemini =
      parsed.target === 'gemini_api_key' || parsed.provider === 'gemini';
    if (expectedTarget === 'gemini_api_key' && !isGemini) {
      return {
        ok: false,
        reason: 'Expected a Gemini handoff payload (target: gemini_api_key).',
      };
    }
    if (expectedTarget === 'vertex_credential' && isGemini) {
      return {
        ok: false,
        reason:
          'This payload is for Gemini Direct API, but Vertex AI (Cloud) is selected.',
      };
    }
    if (parsed.provider !== 'vertex' && parsed.provider !== 'gemini') {
      return {
        ok: false,
        reason: `This payload is for ${friendlyProvider(parsed.provider)}, but Vertex AI / Gemini is selected.`,
      };
    }
    if (isGemini) {
      if ('project_id' in parsed || 'location' in parsed) {
        return {
          ok: false,
          reason:
            'gemini_api_key payloads cannot include project_id or location.',
        };
      }
      if (
        parsed.quota_project_id !== undefined &&
        parsed.quota_project_id !== null &&
        !isNonEmptyNoWhitespace(parsed.quota_project_id)
      ) {
        return {
          ok: false,
          reason: 'quota_project_id must not contain whitespace.',
        };
      }
    } else {
      if (!isNonEmptyNoWhitespace(parsed.project_id)) {
        return {
          ok: false,
          reason: 'Vertex payloads require a non-empty project_id.',
        };
      }
      if (!isNonEmptyNoWhitespace(parsed.location)) {
        return {
          ok: false,
          reason: 'Vertex payloads require a non-empty location.',
        };
      }
      if (
        parsed.quota_project_id !== undefined &&
        parsed.quota_project_id !== null &&
        !isNonEmptyNoWhitespace(parsed.quota_project_id)
      ) {
        return {
          ok: false,
          reason: 'quota_project_id must be null or contain no whitespace.',
        };
      }
    }

    if (parsed.scopes !== undefined) {
      if (!Array.isArray(parsed.scopes) || parsed.scopes.length === 0) {
        return { ok: false, reason: 'scopes must be a non-empty array.' };
      }
      const seen = new Set<string>();
      for (const s of parsed.scopes) {
        if (!isNonEmptyNoWhitespace(s)) {
          return {
            ok: false,
            reason: 'Each scope must be a non-empty string without whitespace.',
          };
        }
        if (seen.has(s)) return { ok: false, reason: `Duplicate scope: ${s}` };
        seen.add(s);
      }
    }

    if (expectedExchangeKind === 'google_sts') {
      const wipNorm = String(parsed.workload_identity_provider ?? '').replace(
        /^https:\/\/iam\.googleapis\.com\//,
        '//iam.googleapis.com/',
      );
      if (
        !/^\/\/iam\.googleapis\.com\/projects\/\d+\/locations\/global\/workloadIdentityPools\/[a-z0-9-]{4,32}\/providers\/[a-z0-9-]{4,32}$/.test(
          wipNorm,
        )
      ) {
        return {
          ok: false,
          reason:
            'workload_identity_provider must match //iam.googleapis.com/projects/<NUM>/locations/global/workloadIdentityPools/<POOL>/providers/<PROVIDER>.',
        };
      }
      parsed.workload_identity_provider = wipNorm;
      if (
        parsed.service_account_email !== undefined &&
        parsed.service_account_email !== null &&
        !/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(String(parsed.service_account_email))
      ) {
        return { ok: false, reason: 'Invalid service_account_email.' };
      }
    }
  }

  return { ok: true, data: parsed as unknown as ParsedWifHandoff };
}
