import type {
  FederationIssuer,
  FederationMappingMode,
  FederationRule,
} from '../../lib/api';

export type SetupAudience = 'user' | 'admin';
export type UserAuthMode = 'cloudflare_access' | 'oidc' | 'workload_file';
export type AdminIdpPreset =
  | 'cloudflare_access'
  | 'google_workspace'
  | 'okta'
  | 'entra_id'
  | 'github_actions'
  | 'custom_oidc';

export interface UserOnboardingInput {
  proxyUrl: string;
  authMode: UserAuthMode;
  issuer?: FederationIssuer | null;
  rule?: FederationRule | null;
  cfAppUrl?: string;
  oidcClientId?: string;
  assertionFilePath?: string;
}

export interface AdminSetupInput {
  adminUrl: string;
  proxyUrl?: string;
  idpPreset: AdminIdpPreset;
  mappingMode: FederationMappingMode;
  customIssuerUrl?: string;
  customAudiences?: string;
  matchHint?: string;
}

export interface ManualSnippet {
  id: string;
  title: string;
  subtitle: string;
  code: string;
}

export interface IdpPresetDefaults {
  id: AdminIdpPreset;
  label: string;
  issuerUrlPlaceholder: string;
  jwksUriExample: string | null;
  audienceExample: string;
  suggestedAuthMode: UserAuthMode;
  notes: string;
}

export const IDP_PRESETS: Record<AdminIdpPreset, IdpPresetDefaults> = {
  cloudflare_access: {
    id: 'cloudflare_access',
    label: 'Cloudflare Access',
    issuerUrlPlaceholder: 'https://<team>.cloudflareaccess.com',
    jwksUriExample: 'https://<team>.cloudflareaccess.com/cdn-cgi/access/certs',
    audienceExample: '<cloudflare-access-aud-tag>',
    suggestedAuthMode: 'cloudflare_access',
    notes:
      'Set jwks_uri explicitly to /cdn-cgi/access/certs and copy the Application Audience (AUD) tag from Cloudflare Zero Trust.',
  },
  google_workspace: {
    id: 'google_workspace',
    label: 'Google Workspace',
    issuerUrlPlaceholder: 'https://accounts.google.com',
    jwksUriExample: null,
    audienceExample: '<oauth-desktop-client-id>.apps.googleusercontent.com',
    suggestedAuthMode: 'oidc',
    notes:
      'Create a Desktop/Native OAuth client in Google Cloud Console and pass that client ID in audiences.',
  },
  okta: {
    id: 'okta',
    label: 'Okta',
    issuerUrlPlaceholder: 'https://<tenant>.okta.com/oauth2/default',
    jwksUriExample: null,
    audienceExample: 'api://cc-lb',
    suggestedAuthMode: 'oidc',
    notes:
      'Create a Native OIDC app with Authorization Code + PKCE (http://127.0.0.1 redirect) and optionally Device Authorization.',
  },
  entra_id: {
    id: 'entra_id',
    label: 'Microsoft Entra ID',
    issuerUrlPlaceholder: 'https://login.microsoftonline.com/<tenant-id>/v2.0',
    jwksUriExample: null,
    audienceExample: '<application-client-id>',
    suggestedAuthMode: 'oidc',
    notes:
      'Enable public client flows (mobile/desktop redirect http://localhost) and request v2.0 ID tokens.',
  },
  github_actions: {
    id: 'github_actions',
    label: 'GitHub Actions (WIF)',
    issuerUrlPlaceholder: 'https://token.actions.githubusercontent.com',
    jwksUriExample: null,
    audienceExample: 'https://<your-cc-lb-host>',
    suggestedAuthMode: 'workload_file',
    notes:
      'Workload tokens work well with repository/environment claims (for example exact_claims.repository or sub_prefix) and explicit_principal or jit_human.',
  },
  custom_oidc: {
    id: 'custom_oidc',
    label: 'Custom OIDC',
    issuerUrlPlaceholder: 'https://idp.example.com',
    jwksUriExample: null,
    audienceExample: 'cc-lb-proxy',
    suggestedAuthMode: 'oidc',
    notes:
      'Any standard OIDC provider exposing /.well-known/openid-configuration over HTTPS (or inline JWKS for air-gapped deployments).',
  },
};

export function normalizeBaseUrl(raw: string, fallback: string): string {
  const trimmed = raw.trim();
  const base = trimmed || fallback;
  return base.replace(/\/+$/, '');
}

export function isLoopbackHttpUrl(rawUrl: string): boolean {
  try {
    const parsed = new URL(rawUrl);
    return (
      parsed.protocol === 'http:' &&
      (parsed.hostname === '127.0.0.1' ||
        parsed.hostname === 'localhost' ||
        parsed.hostname === '::1' ||
        parsed.hostname === '[::1]')
    );
  } catch {
    return false;
  }
}

export function inferAuthModeForIssuer(
  issuer?: FederationIssuer | null,
): UserAuthMode {
  if (!issuer) return 'cloudflare_access';
  const url = issuer.issuer_url.toLowerCase();
  if (url.includes('cloudflareaccess.com')) return 'cloudflare_access';
  if (
    url.includes('token.actions.githubusercontent.com') ||
    url.includes('kubernetes') ||
    url.includes('accounts.gcp') ||
    url.includes('sts.amazonaws.com')
  ) {
    return 'workload_file';
  }
  return 'oidc';
}

export function buildAuthCliConfigToml(input: UserOnboardingInput): string {
  const proxyUrl = normalizeBaseUrl(
    input.proxyUrl,
    'https://<your-cc-lb-host>',
  );
  const allowInsecure = isLoopbackHttpUrl(proxyUrl);
  const lines: string[] = [
    'default_profile = "default"',
    '',
    '[profiles.default]',
    `proxy_url = "${proxyUrl}"`,
  ];

  if (allowInsecure) {
    lines.push('allow_insecure_http = true');
  }
  if (input.rule?.id) {
    lines.push(`federation_rule_id = "${input.rule.id}"`);
  }

  if (input.authMode === 'cloudflare_access') {
    const appUrl = normalizeBaseUrl(
      input.cfAppUrl ?? '',
      'https://<your-cf-access-app-host>',
    );
    lines.push(
      `assertion_command = ["cloudflared", "access", "token", "-app=${appUrl}"]`,
    );
  } else if (input.authMode === 'workload_file') {
    const filePath =
      input.assertionFilePath?.trim() || '/var/run/secrets/oidc/token';
    lines.push(`assertion_file = "${filePath}"`);
  } else {
    const issuerUrl =
      input.issuer?.issuer_url?.trim() || 'https://<your-oidc-issuer>';
    const firstAud = input.issuer?.audiences?.[0]?.trim();
    const clientId =
      input.oidcClientId?.trim() || firstAud || '<your-oidc-client-id>';
    lines.push(
      '',
      '[profiles.default.oidc]',
      `issuer_url = "${issuerUrl}"`,
      `client_id = "${clientId}"`,
    );
    if (firstAud && firstAud !== clientId) {
      lines.push(`audience = "${firstAud}"`);
    }
  }

  return `${lines.join('\n')}\n`;
}

export function buildInstallCommands(version?: string): {
  unix: string;
  windows: string;
  cargo: string;
} {
  const versionFlag = version ? ` -s -- --version ${version}` : '';
  const psVersionFlag = version ? ` -Version ${version}` : '';
  return {
    unix: [
      'tmp_installer="$(mktemp)"',
      "curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 \\",
      '  https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh \\',
      '  -o "$tmp_installer"',
      `sh "$tmp_installer"${versionFlag}`,
      'rm -f "$tmp_installer"',
      'cc-lb-auth --version',
    ].join('\n'),
    windows: [
      '$tmpInstaller = Join-Path $env:TEMP "cc-lb-install-auth.ps1"',
      'Invoke-WebRequest -Uri "https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.ps1" -OutFile $tmpInstaller',
      `& $tmpInstaller${psVersionFlag}`,
      'Remove-Item $tmpInstaller -Force',
      'cc-lb-auth --version',
    ].join('\n'),
    cargo:
      'cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked',
  };
}

export function buildUserOnboardingPrompt(input: UserOnboardingInput): string {
  const proxyUrl = normalizeBaseUrl(
    input.proxyUrl,
    'https://<your-cc-lb-host>',
  );
  const configToml = buildAuthCliConfigToml(input).trimEnd();
  const issuerSummary = input.issuer
    ? `${input.issuer.name} (${input.issuer.issuer_url})`
    : 'configured cc-lb federation issuer';
  const ruleSummary = input.rule
    ? `${input.rule.name} (${input.rule.id}, mode: ${input.rule.mapping_mode}, ttl: ${input.rule.token_ttl_secs}s)`
    : 'matching server rule (auto-selected on exchange if omitted)';

  const loginStep =
    input.authMode === 'oidc'
      ? [
          '4. Run `cc-lb-auth login` once (or `cc-lb-auth login --device-code` on headless hosts) so the user completes interactive OIDC sign-in.',
          '5. Verify token exchange with `cc-lb-auth token --format json` and `cc-lb-auth status`. Do not print any raw JWTs or refresh tokens.',
        ]
      : input.authMode === 'cloudflare_access'
        ? [
            '4. Verify Cloudflare Access login (`cloudflared access login` only if needed) and test `cc-lb-auth token --format json` and `cc-lb-auth status`. Do not print any raw JWTs.',
          ]
        : [
            '4. Confirm the OIDC assertion token file exists at the configured path, then verify with `cc-lb-auth token --format json` and `cc-lb-auth status`. Do not print any raw JWTs.',
          ];

  const mergeStep = 4 + loginStep.length;
  const verifyStep = mergeStep + 1;

  return [
    'Configure my local workstation and coding agent(s) to authenticate against cc-lb using federated short-lived tokens (`cc-lb-auth`), without static API keys.',
    '',
    'Target cc-lb federation context:',
    `- Proxy base URL: \`${proxyUrl}\``,
    `- Auth mode: \`${input.authMode}\``,
    `- Issuer: ${issuerSummary}`,
    `- Mapping rule: ${ruleSummary}`,
    '',
    'Steps:',
    '1. Verify `proxy_url` above is the cc-lb proxy listener URL (not the admin-only URL/port if they are separate).',
    '2. Install `cc-lb-auth` if not already on PATH by downloading `https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh` (or `install-auth.ps1` on Windows) to a temporary file, verifying `--version`, and cleaning up the temporary installer.',
    '3. Create `~/.config/cc-lb-auth/config.toml` (with `umask 077` / `chmod 600` on Unix) containing the profile below (preserving any other existing profiles if present):',
    '```toml',
    configToml,
    '```',
    ...loginStep,
    `${mergeStep}. Merge client configuration cleanly without deleting unrelated settings:`,
    `   - If Claude Code is configured or requested, update \`~/.claude/settings.json\` so \`apiKeyHelper\` runs \`"cc-lb-auth token"\` and \`env.ANTHROPIC_BASE_URL\` is \`"${proxyUrl}"\`.`,
    `   - If oh-my-pi is configured or requested, configure the provider in \`~/.omp/agent/models.yml\` with \`baseUrl: "${proxyUrl}"\`, \`apiKey: "!cc-lb-auth token"\`, and \`authHeader: true\`.`,
    `${verifyStep}. Verify with a dry request or \`cc-lb-auth status\` and report the files changed.`,
  ].join('\n');
}

export function buildAdminSetupPrompt(input: AdminSetupInput): string {
  const adminUrl = normalizeBaseUrl(
    input.adminUrl,
    'https://<your-cc-lb-admin>',
  );
  const proxyUrl = normalizeBaseUrl(
    input.proxyUrl || input.adminUrl,
    'https://<your-cc-lb-host>',
  );
  const preset = IDP_PRESETS[input.idpPreset];
  const issuerUrl =
    input.customIssuerUrl?.trim() || preset.issuerUrlPlaceholder;
  const audiences = (input.customAudiences?.trim() || preset.audienceExample)
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean);

  const issuerPayload = {
    name: `${preset.id}-default`,
    issuer_url: issuerUrl,
    ...(preset.jwksUriExample
      ? {
          jwks_uri:
            input.customIssuerUrl?.trim() &&
            input.idpPreset === 'cloudflare_access'
              ? `${issuerUrl.replace(/\/+$/, '')}/cdn-cgi/access/certs`
              : preset.jwksUriExample,
        }
      : {}),
    audiences,
    enabled: true,
  };

  const matchClaimsHint =
    input.matchHint?.trim() ||
    (input.idpPreset === 'github_actions'
      ? '{ "exact_claims": { "repository": "<owner>/<repo>" } }'
      : '{ "email_domain": "<your-company.com>" }');

  const mappingPayload =
    input.mappingMode === 'jit_human'
      ? `{
  "issuer_id": "<issuer-id-from-step-2>",
  "name": "default-human-jit",
  "match_claims": ${matchClaimsHint},
  "mapping_mode": "jit_human",
  "jit_template": {
    "name_prefix": "fed-",
    "allowed_models": [],
    "allowed_upstreams": [],
    "default_limits": []
  },
  "token_ttl_secs": 900,
  "enabled": true
}`
      : `{
  "issuer_id": "<issuer-id-from-step-2>",
  "name": "default-explicit",
  "match_claims": ${matchClaimsHint},
  "mapping_mode": "explicit_principal",
  "target_principal_id": "<existing-principal-uuid>",
  "token_ttl_secs": 900,
  "enabled": true
}`;

  return [
    'Configure proxy federation on cc-lb via the Admin REST API, then verify and prepare client onboarding.',
    '',
    'Operator inputs (ask me if any placeholder value is missing before making writes):',
    `- Admin API base URL: \`${adminUrl}\``,
    `- Proxy base URL (for client handoff): \`${proxyUrl}\``,
    '- Admin authentication: use `$CC_LB_ADMIN_TOKEN` (never echo secrets to stdout)',
    `- IdP preset: ${preset.label} — ${preset.notes}`,
    '',
    'Steps:',
    `1. Confirm connectivity and existing federation state with \`GET ${adminUrl}/admin/v1/federation/issuers\`, \`/rules\`, and \`/signing-keys\` (an active Ed25519 signing key is created on demand or via \`/rotate\`).`,
    `2. Create or update the OIDC issuer via \`POST ${adminUrl}/admin/v1/federation/issuers\` with:`,
    '```json',
    JSON.stringify(issuerPayload, null, 2),
    '```',
    `3. Create the claim-to-principal mapping rule via \`POST ${adminUrl}/admin/v1/federation/rules\` with:`,
    '```json',
    mappingPayload,
    '```',
    `4. Verify \`GET ${adminUrl}/admin/v1/federation/issuers\` and \`/rules\` show \`enabled: true\`, then test an actual token exchange against \`POST ${proxyUrl}/v1/oauth/token\` (or provide the resulting \`User onboarding\` prompt/config to the user).`,
  ].join('\n');
}

export function buildUserManualSnippets(
  input: UserOnboardingInput,
): ManualSnippet[] {
  const proxyUrl = normalizeBaseUrl(
    input.proxyUrl,
    'https://<your-cc-lb-host>',
  );
  const install = buildInstallCommands();
  const configToml = buildAuthCliConfigToml(input).trimEnd();
  const verifyCommands =
    input.authMode === 'oidc'
      ? [
          'cc-lb-auth login          # opens browser PKCE (use --device-code if headless)',
          'cc-lb-auth token          # prints short-lived proxy JWT',
          'cc-lb-auth status         # checks expiry without printing secrets',
        ].join('\n')
      : [
          'cc-lb-auth token          # exchanges external assertion for short-lived proxy JWT',
          'cc-lb-auth status         # checks expiry without printing secrets',
        ].join('\n');

  const claudeCodeJson = JSON.stringify(
    {
      apiKeyHelper: 'cc-lb-auth token',
      env: {
        ANTHROPIC_BASE_URL: proxyUrl,
      },
    },
    null,
    2,
  );

  const ompYaml = [
    'providers:',
    '  cc-lb:',
    `    baseUrl: "${proxyUrl}"`,
    '    apiKey: "!cc-lb-auth token"',
    '    authHeader: true',
  ].join('\n');

  const curlSnippet = [
    `curl -sS "${proxyUrl}/v1/messages" \\`,
    '  -H "Authorization: Bearer $(cc-lb-auth token)" \\',
    '  -H "anthropic-version: 2023-06-01" \\',
    '  -H "content-type: application/json" \\',
    '  -d \'{"model":"claude-sonnet-4-5-20250929","max_tokens":16,"messages":[{"role":"user","content":"ping"}]}\'',
  ].join('\n');

  return [
    {
      id: 'install',
      title: '1. Install cc-lb-auth (macOS / Linux)',
      subtitle:
        'Downloads the SHA-256-verifying installer before running it. Use install-auth.ps1 on Windows.',
      code: install.unix,
    },
    {
      id: 'install-win',
      title: '1b. Install cc-lb-auth (Windows PowerShell)',
      subtitle: 'Installs cc-lb-auth.exe with SHA-256 verification.',
      code: install.windows,
    },
    {
      id: 'config',
      title: '2. Write ~/.config/cc-lb-auth/config.toml (chmod 600)',
      subtitle:
        'cc-lb-auth refuses group/world-writable config files and symlinks.',
      code: [
        'mkdir -p ~/.config/cc-lb-auth',
        'umask 077',
        "cat > ~/.config/cc-lb-auth/config.toml <<'EOF'",
        configToml,
        'EOF',
        'chmod 600 ~/.config/cc-lb-auth/config.toml',
        '',
        verifyCommands,
      ].join('\n'),
    },
    {
      id: 'claude-code',
      title: '3a. Claude Code (~/.claude/settings.json)',
      subtitle:
        'Refreshes the short-lived bearer token automatically via apiKeyHelper.',
      code: claudeCodeJson,
    },
    {
      id: 'omp',
      title: '3b. oh-my-pi (~/.omp/agent/models.yml)',
      subtitle: 'Uses !command execution and auto-retries on 401 expiry.',
      code: ompYaml,
    },
    {
      id: 'curl',
      title: '3c. Smoke check (curl / OpenCode)',
      subtitle:
        'Sends a single Messages API call using a short-lived federated JWT.',
      code: curlSnippet,
    },
  ];
}

export function buildAdminManualSnippets(
  input: AdminSetupInput,
): ManualSnippet[] {
  const adminUrl = normalizeBaseUrl(
    input.adminUrl,
    'https://<your-cc-lb-admin>',
  );
  const proxyUrl = normalizeBaseUrl(
    input.proxyUrl || input.adminUrl,
    'https://<your-cc-lb-host>',
  );
  const preset = IDP_PRESETS[input.idpPreset];
  const issuerUrl =
    input.customIssuerUrl?.trim() || preset.issuerUrlPlaceholder;
  const audiences = (input.customAudiences?.trim() || preset.audienceExample)
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean);

  const issuerCurl = [
    `curl -fsS -X POST "${adminUrl}/admin/v1/federation/issuers" \\`,
    '  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \\',
    '  -H "content-type: application/json" \\',
    "  -d '",
    JSON.stringify(
      {
        name: `${preset.id}-default`,
        issuer_url: issuerUrl,
        ...(preset.jwksUriExample
          ? {
              jwks_uri:
                input.customIssuerUrl?.trim() &&
                input.idpPreset === 'cloudflare_access'
                  ? `${issuerUrl.replace(/\/+$/, '')}/cdn-cgi/access/certs`
                  : preset.jwksUriExample,
            }
          : {}),
        audiences,
        enabled: true,
      },
      null,
      2,
    ),
    "'",
  ].join('\n');

  const tomlSeed = [
    '[federation]',
    'enabled = true',
    '',
    '[[federation.issuers]]',
    `name = "${preset.id}-default"`,
    `issuer_url = "${issuerUrl}"`,
    ...(preset.jwksUriExample ? [`jwks_uri = "${preset.jwksUriExample}"`] : []),
    `audiences = ${JSON.stringify(audiences)}`,
    'enabled = true',
    '',
    '[[federation.rules]]',
    `issuer_id = "${preset.id}-default"`,
    `name = "${input.mappingMode === 'jit_human' ? 'default-human-jit' : 'default-explicit'}"`,
    `mapping_mode = "${input.mappingMode}"`,
    'token_ttl_secs = 900',
    'enabled = true',
    '',
    '[federation.rules.match_claims]',
    ...(input.idpPreset === 'github_actions'
      ? ['exact_claims = { repository = "<owner>/<repo>" }']
      : ['email_domain = "<your-company.com>"']),
  ].join('\n');

  const verifyCurl = [
    `curl -fsS -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" "${adminUrl}/admin/v1/federation/signing-keys"`,
    '',
    '# Exchange an external OIDC/CF JWT for a short-lived proxy token:',
    `curl -fsS -X POST "${proxyUrl}/v1/oauth/token" \\`,
    '  -H "content-type: application/json" \\',
    '  -d \'{"grant_type":"urn:ietf:params:oauth:grant-type:jwt-bearer","assertion":"<external-oidc-jwt>"}\'',
  ].join('\n');

  return [
    {
      id: 'admin-api',
      title: '1. Register issuer via Admin API (curl)',
      subtitle: `${preset.label}: ${preset.notes}`,
      code: issuerCurl,
    },
    {
      id: 'toml-seed',
      title: '2. Or declarative cc-lb.toml bootstrap',
      subtitle:
        'Optional idempotent startup seeding (admin UI/API changes keep precedence without re-enabling disabled records).',
      code: tomlSeed,
    },
    {
      id: 'verify-exchange',
      title: '3. Verify signing key and RFC 7523 exchange',
      subtitle: 'Confirms an active Ed25519 key and proxy token issuance.',
      code: verifyCurl,
    },
  ];
}
