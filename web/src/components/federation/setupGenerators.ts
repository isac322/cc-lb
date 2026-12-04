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
      'Set jwks_uri to /cdn-cgi/access/certs and copy the Application Audience (AUD) tag. Standard Cloudflare Access JWTs omit email_verified, so match on sub_exact/sub_prefix or explicitly set allow_unverified_email when email identity is enforced by Access.',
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
    audienceExample: '<okta-native-client-id>',
    suggestedAuthMode: 'oidc',
    notes:
      'Create a Native OIDC app with Authorization Code + PKCE (http://127.0.0.1 redirect) and optionally Device Authorization. cc-lb-auth exchanges ID tokens by default, whose aud claim matches the native client ID.',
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

/**
 * Encodes a string as a valid TOML basic string, escaping quotes, control
 * characters, and backslashes (important for Windows file paths).
 */
export function tomlQuote(value: string): string {
  return JSON.stringify(value);
}

/**
 * Safely quotes a value for POSIX shells as a single-quoted argument.
 */
export function shellSingleQuote(value: string): string {
  return `'${value.replace(/'/g, `'\\''`)}'`;
}

/**
 * Safely quotes a value for PowerShell single-quoted literals.
 */
export function psSingleQuote(value: string): string {
  return `'${value.replace(/'/g, "''")}'`;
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

export function resolveEffectiveJwksUri(
  preset: IdpPresetDefaults,
  customIssuerUrl?: string,
): string | null {
  if (!preset.jwksUriExample) return null;
  const override = customIssuerUrl?.trim();
  if (override && preset.id === 'cloudflare_access') {
    return `${override.replace(/\/+$/, '')}/cdn-cgi/access/certs`;
  }
  return preset.jwksUriExample;
}

function defaultMatchClaimsObject(
  idpPreset: AdminIdpPreset,
  matchHint?: string,
): Record<string, unknown> {
  const raw = matchHint?.trim();
  if (raw) {
    try {
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        return parsed as Record<string, unknown>;
      }
    } catch {
      // Fall back to safe preset defaults while operator edits JSON.
    }
  }
  if (idpPreset === 'github_actions') {
    return { exact_claims: { repository: '<owner>/<repo>' } };
  }
  if (idpPreset === 'cloudflare_access') {
    return {
      email_domain: '<your-company.com>',
      allow_unverified_email: true,
    };
  }
  return { email_domain: '<your-company.com>' };
}

function buildTomlMatchClaimsLines(claims: Record<string, unknown>): string[] {
  const lines = ['[federation.rules.match_claims]'];
  const subExact = claims.sub_exact;
  const subPrefix = claims.sub_prefix;
  const email = claims.email;
  const emailDomain = claims.email_domain;
  const groupsAny = claims.groups_any;
  const allowUnverified = claims.allow_unverified_email;
  const exactClaims = claims.exact_claims;

  if (typeof subExact === 'string' && subExact) {
    lines.push(`sub_exact = ${tomlQuote(subExact)}`);
  }
  if (typeof subPrefix === 'string' && subPrefix) {
    lines.push(`sub_prefix = ${tomlQuote(subPrefix)}`);
  }
  if (typeof email === 'string' && email) {
    lines.push(`email = ${tomlQuote(email)}`);
  }
  if (typeof emailDomain === 'string' && emailDomain) {
    lines.push(`email_domain = ${tomlQuote(emailDomain)}`);
  }
  if (Array.isArray(groupsAny) && groupsAny.length > 0) {
    lines.push(
      `groups_any = [${groupsAny.map((g) => tomlQuote(String(g))).join(', ')}]`,
    );
  }
  if (typeof allowUnverified === 'boolean') {
    lines.push(`allow_unverified_email = ${allowUnverified}`);
  }
  if (
    exactClaims &&
    typeof exactClaims === 'object' &&
    !Array.isArray(exactClaims)
  ) {
    const entries = Object.entries(exactClaims as Record<string, unknown>)
      .map(([k, v]) => `${tomlQuote(k)} = ${tomlQuote(String(v))}`)
      .join(', ');
    if (entries) {
      lines.push(`exact_claims = { ${entries} }`);
    }
  }
  return lines;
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
    `proxy_url = ${tomlQuote(proxyUrl)}`,
  ];

  if (allowInsecure) {
    lines.push('allow_insecure_http = true');
  }
  if (input.rule?.id) {
    lines.push(`federation_rule_id = ${tomlQuote(input.rule.id)}`);
  }

  if (input.authMode === 'cloudflare_access') {
    const appUrl = normalizeBaseUrl(
      input.cfAppUrl ?? '',
      'https://<your-cf-access-app-host>',
    );
    lines.push(
      `assertion_command = ["cloudflared", "access", "token", ${tomlQuote(`-app=${appUrl}`)}]`,
    );
  } else if (input.authMode === 'workload_file') {
    const filePath =
      input.assertionFilePath?.trim() || '/var/run/secrets/oidc/token';
    lines.push(`assertion_file = ${tomlQuote(filePath)}`);
  } else {
    const issuerUrl =
      input.issuer?.issuer_url?.trim() || 'https://<your-oidc-issuer>';
    const firstAud = input.issuer?.audiences?.[0]?.trim();
    const clientId =
      input.oidcClientId?.trim() || firstAud || '<your-oidc-client-id>';
    lines.push(
      '',
      '[profiles.default.oidc]',
      `issuer_url = ${tomlQuote(issuerUrl)}`,
      `client_id = ${tomlQuote(clientId)}`,
    );
    if (firstAud && firstAud !== clientId) {
      lines.push(`audience = ${tomlQuote(firstAud)}`);
    }
  }

  return `${lines.join('\n')}\n`;
}

export function buildInstallCommands(version?: string): {
  unix: string;
  windows: string;
  cargo: string;
} {
  const safeVersion = version?.trim()
    ? ` ${shellSingleQuote(version.trim())}`
    : '';
  const psVersion = version?.trim()
    ? ` -Version ${psSingleQuote(version.trim())}`
    : '';
  return {
    unix: [
      '# Requires a cc-lb-v* release containing cc-lb-auth-v*-SHA256SUMS.txt',
      '# (cc-lb-v2.2.1 and earlier predate federation binaries; use Cargo source build if needed).',
      'tmp_installer="$(mktemp)"',
      "curl -fsSL --proto '=https' --proto-redir '=https' --tlsv1.2 \\",
      '  https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh \\',
      '  -o "$tmp_installer"',
      safeVersion
        ? `sh "$tmp_installer" --version${safeVersion}`
        : 'sh "$tmp_installer"',
      'rm -f "$tmp_installer"',
      'export PATH="$HOME/.local/bin:$PATH"',
      '"$HOME/.local/bin/cc-lb-auth" --version',
    ].join('\n'),
    windows: [
      '# Requires a cc-lb-v* release containing cc-lb-auth-v*-SHA256SUMS.txt',
      '# Installs into $env:LOCALAPPDATA\\cc-lb-auth\\bin.',
      '$tmpInstaller = Join-Path $env:TEMP "cc-lb-install-auth.ps1"',
      'Invoke-WebRequest -Uri "https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.ps1" -OutFile $tmpInstaller',
      `& $tmpInstaller${psVersion}`,
      'Remove-Item $tmpInstaller -Force',
      '$binDir = Join-Path $env:LOCALAPPDATA "cc-lb-auth\\bin"',
      '$env:PATH = "$binDir;$env:PATH"',
      '& (Join-Path $binDir "cc-lb-auth.exe") --version',
    ].join('\n'),
    cargo: [
      '# Source build fallback (uses the repository HEAD or a pinned git tag/rev):',
      'cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked',
      'cc-lb-auth --version',
    ].join('\n'),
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

  const loginSteps =
    input.authMode === 'oidc'
      ? [
          '4. Run `cc-lb-auth login` once (or `cc-lb-auth login --device-code` on headless hosts) so the user completes interactive OIDC sign-in.',
          '5. Verify token exchange without printing any secret: run `cc-lb-auth token >/dev/null && cc-lb-auth status` (or `$null = cc-lb-auth token; cc-lb-auth status` in PowerShell). Never pass `--format json` or capture/print the raw token in stdout.',
        ]
      : input.authMode === 'cloudflare_access'
        ? [
            '4. Verify Cloudflare Access session (`cloudflared access login` only if needed) and check token exchange without printing secrets: run `cc-lb-auth token >/dev/null && cc-lb-auth status`. Never pass `--format json` or echo raw tokens.',
          ]
        : [
            '4. Confirm the OIDC assertion file is a non-symlink regular file at the configured path, then check token exchange without printing secrets: run `cc-lb-auth token >/dev/null && cc-lb-auth status`. Never pass `--format json` or echo raw tokens.',
          ];

  const mergeStep = 4 + loginSteps.length;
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
    '2. Ensure `cc-lb-auth` is installed and on `PATH`:',
    '   - Download `https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh` (macOS/Linux, installs to `~/.local/bin`) or `install-auth.ps1` (Windows, installs to `$env:LOCALAPPDATA\\cc-lb-auth\\bin`) to a temporary file, run it, verify `--version`, and delete the temporary installer.',
    '   - If no published `cc-lb-v*` release attaches `cc-lb-auth-v*-SHA256SUMS.txt` yet, build from source instead (`cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked`) and confirm `cc-lb-auth --version`.',
    '3. Configure `cc-lb-auth` without clobbering existing profiles or following symlinks:',
    '   - Unix path: `~/.config/cc-lb-auth/config.toml` (`umask 077` / `chmod 600`; refuse if it is a symlink). Windows PowerShell path: `$env:USERPROFILE\\.config\\cc-lb-auth\\config.toml` (and set user `CC_LB_AUTH_CONFIG` or pass `--config` when `HOME` is unset).',
    '   - If the config file does not exist, create it with the profile below. If it already exists, preserve existing `[profiles.*]` sections and add or update only the target profile.',
    '```toml',
    configToml,
    '```',
    ...loginSteps,
    `${mergeStep}. Merge client configuration cleanly without deleting unrelated settings:`,
    `   - For Claude Code, update \`~/.claude/settings.json\` so \`apiKeyHelper\` runs \`"cc-lb-auth token"\` (or full binary path / \`--config\` if needed) and \`env.ANTHROPIC_BASE_URL\` is \`${JSON.stringify(proxyUrl)}\`.`,
    '   - For oh-my-pi (19.4.0+), update `~/.omp/agent/models.yml` to declare `api: "anthropic-messages"` and a `models` list (or override an existing built-in provider) with `apiKey: "!cc-lb-auth token"` and `authHeader: true`.',
    `${verifyStep}. Verify end-to-end readiness with \`cc-lb-auth status\` and report which files were changed.`,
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
  const effectiveJwksUri = resolveEffectiveJwksUri(preset, issuerUrl);
  const parsedAudiences = (input.customAudiences ?? '')
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean);
  const audiences =
    parsedAudiences.length > 0 ? parsedAudiences : [preset.audienceExample];

  const issuerPayload = {
    name: `${preset.id}-default`,
    issuer_url: issuerUrl,
    ...(effectiveJwksUri ? { jwks_uri: effectiveJwksUri } : {}),
    audiences,
    enabled: true,
  };

  const matchClaims = defaultMatchClaimsObject(
    input.idpPreset,
    input.matchHint,
  );
  const mappingPayload =
    input.mappingMode === 'jit_human'
      ? {
          issuer_id: '<issuer-id-from-step-2>',
          name: 'default-human-jit',
          match_claims: matchClaims,
          mapping_mode: 'jit_human',
          jit_template: {
            name_prefix: 'fed-',
            allowed_models: [],
            allowed_upstreams: [],
            default_limits: [],
          },
          token_ttl_secs: 900,
          enabled: true,
        }
      : {
          issuer_id: '<issuer-id-from-step-2>',
          name: 'default-explicit',
          match_claims: matchClaims,
          mapping_mode: 'explicit_principal',
          target_principal_id: '<existing-principal-uuid>',
          token_ttl_secs: 900,
          enabled: true,
        };

  return [
    'Configure proxy federation on cc-lb via the Admin REST API, then verify and prepare client onboarding.',
    '',
    'Operator inputs (ask me if any placeholder value is missing before making writes):',
    `- Admin API base URL: \`${adminUrl}\``,
    `- Proxy base URL (for exchange verification and client handoff): \`${proxyUrl}\``,
    '- Admin authentication: use `$CC_LB_ADMIN_TOKEN` (never echo secrets to stdout)',
    `- IdP preset: ${preset.label} — ${preset.notes}`,
    '',
    'Steps:',
    `1. Inspect current state with \`GET ${adminUrl}/admin/v1/federation/issuers\`, \`/rules\`, and \`/signing-keys\` (on a fresh deployment, the first active Ed25519 signing key is minted on demand during the first token exchange or via explicit \`POST /admin/v1/federation/signing-keys/rotate\`).`,
    `2. Create the OIDC issuer with \`POST ${adminUrl}/admin/v1/federation/issuers\`, or—if an issuer with the target \`issuer_url\` or \`name\` already exists—update it with \`PATCH ${adminUrl}/admin/v1/federation/issuers/{id}\` passing \`If-Match: W/"<revision>"\` (or \`expected_revision\`):`,
    '```json',
    JSON.stringify(issuerPayload, null, 2),
    '```',
    `3. Create the mapping rule via \`POST ${adminUrl}/admin/v1/federation/rules\` (or update an existing rule with \`PATCH ${adminUrl}/admin/v1/federation/rules/{id}\` and revision):`,
    '```json',
    JSON.stringify(mappingPayload, null, 2),
    '```',
    `4. Confirm \`GET ${adminUrl}/admin/v1/federation/issuers\` and \`/rules\` show \`enabled: true\`, ensure an active signing key exists (rotate explicitly via \`POST ${adminUrl}/admin/v1/federation/signing-keys/rotate\` or perform a real \`POST ${proxyUrl}/v1/oauth/token\` exchange without printing raw tokens), and hand off the \`User onboarding\` configuration.`,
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
  const profileOnlyToml = configToml.replace(
    /^default_profile = "default"\n\n/,
    '',
  );
  const verifyCommands =
    input.authMode === 'oidc'
      ? [
          '"${CC_LB_AUTH_BIN:-cc-lb-auth}" login    # opens browser PKCE (--device-code if headless)',
          '"${CC_LB_AUTH_BIN:-cc-lb-auth}" token >/dev/null',
          '"${CC_LB_AUTH_BIN:-cc-lb-auth}" status',
        ].join('\n')
      : [
          '"${CC_LB_AUTH_BIN:-cc-lb-auth}" token >/dev/null',
          '"${CC_LB_AUTH_BIN:-cc-lb-auth}" status',
        ].join('\n');

  const verifyPsCommands =
    input.authMode === 'oidc'
      ? [
          '& $bin login --config $cfgPath',
          '& $bin token --config $cfgPath | Out-Null',
          'if ($LASTEXITCODE -ne 0) { throw "cc-lb-auth token failed" }',
          '& $bin status --config $cfgPath',
        ].join('\n')
      : [
          '& $bin token --config $cfgPath | Out-Null',
          'if ($LASTEXITCODE -ne 0) { throw "cc-lb-auth token failed" }',
          '& $bin status --config $cfgPath',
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
    '    api: "anthropic-messages"',
    `    baseUrl: ${tomlQuote(proxyUrl)}`,
    '    apiKey: "!cc-lb-auth token"',
    '    authHeader: true',
    '    models:',
    '      - id: "claude-sonnet-4-5-20250929"',
    '        name: "Claude Sonnet 4.5 (via cc-lb)"',
    '        reasoning: true',
    '        input: ["text", "image"]',
    '        contextWindow: 200000',
    '        maxTokens: 16384',
    '',
    '# Or override the built-in anthropic provider instead of defining models:',
    '# providers:',
    '#   anthropic:',
    `#     baseUrl: ${tomlQuote(proxyUrl)}`,
    '#     apiKey: "!cc-lb-auth token"',
    '#     authHeader: true',
  ].join('\n');

  const pingPayload =
    '{"model":"claude-sonnet-4-5-20250929","max_tokens":16,"messages":[{"role":"user","content":"ping"}]}';
  const curlSnippet = [
    `curl -fsS ${shellSingleQuote(`${proxyUrl}/v1/messages`)} \\`,
    '  -H "Authorization: Bearer $(cc-lb-auth token)" \\',
    '  -H "anthropic-version: 2023-06-01" \\',
    '  -H "content-type: application/json" \\',
    `  -d ${shellSingleQuote(pingPayload)}`,
  ].join('\n');

  return [
    {
      id: 'install',
      title: '1a. Install cc-lb-auth (macOS / Linux)',
      subtitle:
        'Downloads the SHA-256-verifying installer before running it and verifies $HOME/.local/bin.',
      code: install.unix,
    },
    {
      id: 'install-win',
      title: '1b. Install cc-lb-auth (Windows PowerShell)',
      subtitle:
        'Installs cc-lb-auth.exe into $env:LOCALAPPDATA\\cc-lb-auth\\bin with SHA-256 verification.',
      code: install.windows,
    },
    {
      id: 'install-cargo',
      title: '1c. Build from source (fallback before next server release)',
      subtitle:
        'Use when no published cc-lb-v* release yet attaches cc-lb-auth archives.',
      code: install.cargo,
    },
    {
      id: 'config',
      title: '2a. Configure ~/.config/cc-lb-auth/config.toml (Unix)',
      subtitle:
        'Only writes a new regular file (refuses symlinks and preserves existing config.toml files).',
      code: [
        'cfg="$HOME/.config/cc-lb-auth/config.toml"',
        'if [ -L "$cfg" ]; then',
        '  echo "Refusing symlink at $cfg" >&2; exit 1',
        'elif [ -e "$cfg" ]; then',
        '  echo "Existing $cfg preserved — merge the [profiles.*] block manually."',
        'else',
        '  mkdir -p "$HOME/.config/cc-lb-auth" && chmod 700 "$HOME/.config/cc-lb-auth"',
        '  (umask 077 && cat > "$cfg" <<\'EOF\'',
        configToml,
        'EOF',
        '  )',
        '  chmod 600 "$cfg"',
        'fi',
        '',
        '# If merging into an existing file, append only:',
        `# ${profileOnlyToml.split('\n').join('\n# ')}`,
        '',
        verifyCommands,
      ].join('\n'),
    },
    {
      id: 'config-win',
      title: '2b. Configure cc-lb-auth (Windows PowerShell)',
      subtitle:
        'Writes a new config only when absent, sets user CC_LB_AUTH_CONFIG, and avoids printing tokens.',
      code: [
        '$cfgDir = Join-Path $env:USERPROFILE ".config\\cc-lb-auth"',
        '$cfgPath = Join-Path $cfgDir "config.toml"',
        '$bin = Join-Path $env:LOCALAPPDATA "cc-lb-auth\\bin\\cc-lb-auth.exe"',
        "$newCfg = @'",
        configToml,
        "'@",
        'if ((Test-Path -LiteralPath $cfgPath) -and ((Get-Item -LiteralPath $cfgPath).Attributes -band [IO.FileAttributes]::ReparsePoint)) {',
        '  throw "Refusing reparse point / symlink at $cfgPath"',
        '}',
        'if (Test-Path -LiteralPath $cfgPath) {',
        '  Write-Host "Existing $cfgPath preserved — merge the [profiles.*] block manually."',
        '} else {',
        '  New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null',
        '  [IO.File]::WriteAllText($cfgPath, $newCfg, [Text.UTF8Encoding]::new($false))',
        '}',
        '[Environment]::SetEnvironmentVariable("CC_LB_AUTH_CONFIG", $cfgPath, "User")',
        '$env:CC_LB_AUTH_CONFIG = $cfgPath',
        '',
        verifyPsCommands,
      ].join('\n'),
    },
    {
      id: 'claude-code',
      title: '3a. Claude Code (~/.claude/settings.json)',
      subtitle:
        'Refreshes the short-lived bearer token automatically via apiKeyHelper (ensure cc-lb-auth is on PATH or use its full path).',
      code: claudeCodeJson,
    },
    {
      id: 'omp',
      title: '3b. oh-my-pi (~/.omp/agent/models.yml)',
      subtitle:
        'Declares api + models for fresh oh-my-pi 19.4.0+ installs (or overrides the built-in anthropic provider).',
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
  const effectiveJwksUri = resolveEffectiveJwksUri(preset, issuerUrl);
  const parsedAudiences = (input.customAudiences ?? '')
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean);
  const audiences =
    parsedAudiences.length > 0 ? parsedAudiences : [preset.audienceExample];
  const matchClaims = defaultMatchClaimsObject(
    input.idpPreset,
    input.matchHint,
  );

  const issuerPayload = {
    name: `${preset.id}-default`,
    issuer_url: issuerUrl,
    ...(effectiveJwksUri ? { jwks_uri: effectiveJwksUri } : {}),
    audiences,
    enabled: true,
  };

  const rulePayloadForShell =
    input.mappingMode === 'jit_human'
      ? {
          issuer_id: '$ISSUER_ID',
          name: 'default-human-jit',
          match_claims: matchClaims,
          mapping_mode: 'jit_human',
          jit_template: {
            name_prefix: 'fed-',
            allowed_models: [],
            allowed_upstreams: [],
            default_limits: [],
          },
          token_ttl_secs: 900,
          enabled: true,
        }
      : {
          issuer_id: '$ISSUER_ID',
          name: 'default-explicit',
          match_claims: matchClaims,
          mapping_mode: 'explicit_principal',
          target_principal_id: '<existing-principal-uuid>',
          token_ttl_secs: 900,
          enabled: true,
        };

  const issuerEndpoint = `${adminUrl}/admin/v1/federation/issuers`;
  const rulesEndpoint = `${adminUrl}/admin/v1/federation/rules`;

  const issuerCurl = [
    '# Create a new issuer (or use PATCH /admin/v1/federation/issuers/<id> + If-Match W/"<rev>" to update):',
    `ISSUER_ID="$(curl -fsS -X POST ${shellSingleQuote(issuerEndpoint)} \\`,
    '  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \\',
    '  -H "content-type: application/json" \\',
    `  -d ${shellSingleQuote(JSON.stringify(issuerPayload, null, 2))} \\`,
    '  | jq -r .id)"',
    '',
    '# Create the mapping rule bound to $ISSUER_ID:',
    `rule_body="$(jq -nc --arg issuer_id "$ISSUER_ID" --argjson tpl ${shellSingleQuote(JSON.stringify(rulePayloadForShell))} '$tpl + {issuer_id: $issuer_id}')"`,
    `curl -fsS -X POST ${shellSingleQuote(rulesEndpoint)} \\`,
    '  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \\',
    '  -H "content-type: application/json" \\',
    '  -d "$rule_body"',
  ].join('\n');

  const tomlRuleSpecific =
    input.mappingMode === 'jit_human'
      ? [
          '[federation.rules.jit_template]',
          'name_prefix = "fed-"',
          'allowed_models = []',
          'allowed_upstreams = []',
        ]
      : ['target_principal_name = "<existing-principal-name>"'];

  const tomlSeed = [
    '[federation]',
    'enabled = true',
    '',
    '[[federation.issuers]]',
    `name = ${tomlQuote(`${preset.id}-default`)}`,
    `issuer_url = ${tomlQuote(issuerUrl)}`,
    ...(effectiveJwksUri ? [`jwks_uri = ${tomlQuote(effectiveJwksUri)}`] : []),
    `audiences = [${audiences.map((a) => tomlQuote(a)).join(', ')}]`,
    'enabled = true',
    '',
    '[[federation.rules]]',
    `issuer_id = ${tomlQuote(`${preset.id}-default`)}`,
    `name = ${tomlQuote(input.mappingMode === 'jit_human' ? 'default-human-jit' : 'default-explicit')}`,
    `mapping_mode = ${tomlQuote(input.mappingMode)}`,
    'token_ttl_secs = 900',
    'enabled = true',
    ...(input.mappingMode === 'explicit_principal' ? tomlRuleSpecific : []),
    '',
    ...buildTomlMatchClaimsLines(matchClaims),
    ...(input.mappingMode === 'jit_human' ? ['', ...tomlRuleSpecific] : []),
  ].join('\n');

  const rotateEndpoint = `${adminUrl}/admin/v1/federation/signing-keys/rotate`;
  const signingKeysEndpoint = `${adminUrl}/admin/v1/federation/signing-keys`;
  const exchangeEndpoint = `${proxyUrl}/v1/oauth/token`;

  const verifyCurl = [
    '# Optional: mint the first Ed25519 signing key proactively (otherwise created on first exchange):',
    `curl -fsS -X POST -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" ${shellSingleQuote(rotateEndpoint)} >/dev/null`,
    `curl -fsS -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" ${shellSingleQuote(signingKeysEndpoint)} | jq`,
    '',
    '# Exchange an external OIDC/CF JWT for a short-lived proxy token (pipe or inspect expires_in without echoing access_token):',
    `curl -fsS -X POST ${shellSingleQuote(exchangeEndpoint)} \\`,
    '  -H "content-type: application/json" \\',
    '  -d \'{"grant_type":"urn:ietf:params:oauth:grant-type:jwt-bearer","assertion":"<external-oidc-jwt>"}\' \\',
    "  | jq '{token_type, expires_in}'",
  ].join('\n');

  return [
    {
      id: 'admin-api',
      title: '1. Register issuer and mapping rule via Admin API (curl)',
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
      subtitle:
        'Initializes or inspects the Ed25519 signing key and confirms token exchange metadata.',
      code: verifyCurl,
    },
  ];
}
