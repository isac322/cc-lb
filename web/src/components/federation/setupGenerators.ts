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
  allowUnrestricted?: boolean;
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

export interface MatchClaimsValidationResult {
  claims: Record<string, unknown>;
  error: string | null;
}

const ALLOWED_MATCH_CLAIM_KEYS = new Set([
  'sub_exact',
  'sub_prefix',
  'email',
  'email_domain',
  'groups_any',
  'exact_claims',
  'allow_unverified_email',
]);

const STRING_MATCH_KEYS = [
  'sub_exact',
  'sub_prefix',
  'email',
  'email_domain',
] as const;

export const IDP_PRESETS: Record<AdminIdpPreset, IdpPresetDefaults> = {
  cloudflare_access: {
    id: 'cloudflare_access',
    label: 'Cloudflare Access',
    issuerUrlPlaceholder: 'https://<team>.cloudflareaccess.com',
    jwksUriExample: 'https://<team>.cloudflareaccess.com/cdn-cgi/access/certs',
    audienceExample: '<cloudflare-access-aud-tag>',
    suggestedAuthMode: 'cloudflare_access',
    notes:
      'Set jwks_uri to /cdn-cgi/access/certs and copy the Application Audience (AUD) tag. Standard Cloudflare Access JWTs omit email_verified, so the default rule uses sub_exact; only use email/email_domain with allow_unverified_email: true when your Access policy enforces verified identity.',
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

export function isLoopbackHostname(hostname: string): boolean {
  return (
    hostname === '127.0.0.1' ||
    hostname === 'localhost' ||
    hostname === '::1' ||
    hostname === '[::1]'
  );
}

export function isLoopbackHttpUrl(rawUrl: string): boolean {
  try {
    const parsed = new URL(rawUrl);
    return parsed.protocol === 'http:' && isLoopbackHostname(parsed.hostname);
  } catch {
    return false;
  }
}

export function validateEndpointInput(
  raw: string,
  label: string,
  { required = true }: { required?: boolean } = {},
): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return required ? `${label} is required.` : null;
  }
  for (let i = 0; i < trimmed.length; i += 1) {
    const code = trimmed.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) {
      return `${label} must not contain whitespace or control characters.`;
    }
  }
  if (/\s/.test(trimmed)) {
    return `${label} must not contain whitespace.`;
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return `${label} must be a valid URL (for example https://proxy.example.com).`;
  }
  if (parsed.username || parsed.password) {
    return `${label} must not contain embedded URL credentials.`;
  }
  if (parsed.protocol === 'https:') {
    return parsed.hostname ? null : `${label} URL is missing a hostname.`;
  }
  if (parsed.protocol === 'http:') {
    if (!isLoopbackHostname(parsed.hostname)) {
      return `${label} must use https:// (http:// is allowed only for loopback hosts).`;
    }
    return null;
  }
  return `${label} must use https:// (or loopback http:// for local testing).`;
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

export function parseAndValidateMatchClaims(
  rawMatchHint: string | undefined,
  idpPreset: AdminIdpPreset,
  allowUnrestricted = false,
): MatchClaimsValidationResult {
  const raw = rawMatchHint?.trim() ?? '';
  if (!raw) {
    if (allowUnrestricted) {
      return { claims: {}, error: null };
    }
    if (idpPreset === 'github_actions') {
      return {
        claims: { exact_claims: { repository: '<owner>/<repo>' } },
        error: null,
      };
    }
    if (idpPreset === 'cloudflare_access') {
      return {
        claims: { sub_exact: '<cloudflare-access-sub>' },
        error: null,
      };
    }
    return {
      claims: { email_domain: '<your-company.com>' },
      error: null,
    };
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return {
      claims: {},
      error:
        'Claim match JSON is not valid JSON. Example: {"email_domain":"company.com"}',
    };
  }

  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return {
      claims: {},
      error: 'Claim match JSON must be a JSON object.',
    };
  }

  const obj = parsed as Record<string, unknown>;
  for (const key of Object.keys(obj)) {
    if (!ALLOWED_MATCH_CLAIM_KEYS.has(key)) {
      return {
        claims: {},
        error: `Unknown claim filter key "${key}". Allowed keys: sub_exact, sub_prefix, email, email_domain, groups_any, exact_claims, allow_unverified_email.`,
      };
    }
  }

  const normalized: Record<string, unknown> = {};
  let hasConstraint = false;

  for (const key of STRING_MATCH_KEYS) {
    if (key in obj && obj[key] !== undefined && obj[key] !== null) {
      if (typeof obj[key] !== 'string' || !obj[key].trim()) {
        return {
          claims: {},
          error: `Claim filter "${key}" must be a non-empty string.`,
        };
      }
      normalized[key] = obj[key].trim();
      hasConstraint = true;
    }
  }

  if ('groups_any' in obj && obj.groups_any !== undefined) {
    if (
      !Array.isArray(obj.groups_any) ||
      obj.groups_any.some((g) => typeof g !== 'string' || !g.trim())
    ) {
      return {
        claims: {},
        error:
          'Claim filter "groups_any" must be an array of non-empty strings.',
      };
    }
    if (obj.groups_any.length > 0) {
      normalized.groups_any = obj.groups_any.map((g) => (g as string).trim());
      hasConstraint = true;
    }
  }

  if ('exact_claims' in obj && obj.exact_claims !== undefined) {
    if (
      !obj.exact_claims ||
      typeof obj.exact_claims !== 'object' ||
      Array.isArray(obj.exact_claims)
    ) {
      return {
        claims: {},
        error:
          'Claim filter "exact_claims" must be an object mapping claim names to non-empty strings.',
      };
    }
    const exactOut: Record<string, string> = {};
    for (const [k, v] of Object.entries(
      obj.exact_claims as Record<string, unknown>,
    )) {
      if (!k.trim() || typeof v !== 'string' || !v.trim()) {
        return {
          claims: {},
          error:
            'Every entry in "exact_claims" must map a non-empty key to a non-empty string.',
        };
      }
      exactOut[k.trim()] = v.trim();
    }
    if (Object.keys(exactOut).length > 0) {
      normalized.exact_claims = exactOut;
      hasConstraint = true;
    }
  }

  if (
    'allow_unverified_email' in obj &&
    obj.allow_unverified_email !== undefined
  ) {
    if (typeof obj.allow_unverified_email !== 'boolean') {
      return {
        claims: {},
        error: 'Claim filter "allow_unverified_email" must be true or false.',
      };
    }
    normalized.allow_unverified_email = obj.allow_unverified_email;
  }

  if (!hasConstraint && !allowUnrestricted) {
    return {
      claims: {},
      error:
        'Claim filter has no active constraint (an empty matcher allows every valid token from the issuer). Add a filter or enable "Allow unrestricted rule".',
    };
  }

  return { claims: normalized, error: null };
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
          '4. After writing/merging the target profile, run `cc-lb-auth --config <cfg> --profile <name> login` once (or `--device-code` on headless hosts) so the user completes interactive OIDC sign-in.',
          '5. Verify token exchange for that exact profile without printing any secret: run `cc-lb-auth --config <cfg> --profile <name> token >/dev/null && cc-lb-auth --config <cfg> --profile <name> status` (PowerShell: `$null = & $bin --config $cfg --profile $name token; if ($LASTEXITCODE -ne 0) { throw }; & $bin --config $cfg --profile $name status`). Never pass `--format json` or echo raw tokens.',
        ]
      : input.authMode === 'cloudflare_access'
        ? [
            '4. After writing/merging the target profile, verify Cloudflare Access session (`cloudflared access login` only if needed) and test that exact profile without printing secrets: run `cc-lb-auth --config <cfg> --profile <name> token >/dev/null && cc-lb-auth --config <cfg> --profile <name> status`. Never pass `--format json` or echo raw tokens.',
          ]
        : [
            '4. After writing/merging the target profile, confirm the assertion file is a non-symlink regular file, then test that exact profile without printing secrets: run `cc-lb-auth --config <cfg> --profile <name> token >/dev/null && cc-lb-auth --config <cfg> --profile <name> status`. Never pass `--format json` or echo raw tokens.',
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
    '2. Ensure `cc-lb-auth` is installed and resolvable (`Get-Command cc-lb-auth` / `command -v cc-lb-auth`):',
    '   - Download `https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh` (macOS/Linux, installs to `~/.local/bin`) or `install-auth.ps1` (Windows, installs to `$env:LOCALAPPDATA\\cc-lb-auth\\bin`) to a temporary file, run it, verify `--version`, and delete the temporary installer.',
    '   - If no published `cc-lb-v*` release attaches `cc-lb-auth-v*-SHA256SUMS.txt` yet, build from source instead (`cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked`) and confirm `cc-lb-auth --version`.',
    '3. Configure `cc-lb-auth` safely without clobbering existing files or following symlinks:',
    '   - Unix path: `~/.config/cc-lb-auth/config.toml` (`set -o noclobber` + `umask 077` / `chmod 600`; refuse symlinks). Windows PowerShell path: `$env:USERPROFILE\\.config\\cc-lb-auth\\config.toml` (`[IO.FileMode]::CreateNew` + user `CC_LB_AUTH_CONFIG` or `--config` when `HOME` is unset).',
    '   - If the config file does not exist, create it atomically with the profile below. If it already exists, stop and merge only a distinct `[profiles.<name>]` block (avoiding duplicate `[profiles.default]` TOML keys) before running step 4.',
    '```toml',
    configToml,
    '```',
    ...loginSteps,
    `${mergeStep}. Merge client configuration cleanly without deleting unrelated settings:`,
    `   - For Claude Code, update \`~/.claude/settings.json\` so \`apiKeyHelper\` runs \`"cc-lb-auth token"\` (or \`"cc-lb-auth --profile <name> token"\` / full path if needed) and \`env.ANTHROPIC_BASE_URL\` is \`${JSON.stringify(proxyUrl)}\`.`,
    '   - For oh-my-pi (19.4.0+), update `~/.omp/agent/models.yml` to declare `api: "anthropic-messages"` and a `models` list (or override an existing built-in provider) with `apiKey: "!cc-lb-auth token"` and `authHeader: true`.',
    `${verifyStep}. Verify end-to-end readiness with \`cc-lb-auth --config <cfg> --profile <name> status\` and report which files were changed.`,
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

  const { claims: matchClaims } = parseAndValidateMatchClaims(
    input.matchHint,
    input.idpPreset,
    input.allowUnrestricted,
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
    `1. Inspect current state with \`GET ${adminUrl}/admin/v1/federation/issuers\`, \`/rules\`, and \`/signing-keys\` (on a fresh deployment, the first active Ed25519 key is minted on demand during the first token exchange or via explicit \`POST /admin/v1/federation/signing-keys/rotate\`).`,
    `2. Resolve the OIDC issuer safely without repointing unrelated trust configurations:`,
    `   - Check exact \`issuer_url\` matches in \`GET ${adminUrl}/admin/v1/federation/issuers\`. If an exact \`issuer_url\` match already exists, reuse its \`id\` (or confirm with the operator before updating its \`audiences\`/\`jwks_uri\`/\`enabled\` via \`PATCH ${adminUrl}/admin/v1/federation/issuers/{id}\` with \`If-Match: W/"<revision>"\`).`,
    `   - If the target \`name\` already belongs to a DIFFERENT \`issuer_url\`, STOP and ask the operator for a distinct issuer \`name\` or explicit migration rather than overwriting existing rules' issuer trust.`,
    `   - Otherwise create the issuer with \`POST ${adminUrl}/admin/v1/federation/issuers\`:`,
    '```json',
    JSON.stringify(issuerPayload, null, 2),
    '```',
    `3. Create the mapping rule via \`POST ${adminUrl}/admin/v1/federation/rules\` (or update an existing rule on that exact issuer with \`PATCH ${adminUrl}/admin/v1/federation/rules/{id}\` and revision):`,
    '```json',
    JSON.stringify(mappingPayload, null, 2),
    '```',
    `4. Confirm \`GET ${adminUrl}/admin/v1/federation/issuers\` and \`/rules\` show \`enabled: true\`, verify signing keys via \`GET ${adminUrl}/admin/v1/federation/signing-keys\` (first key mints on first \`POST ${proxyUrl}/v1/oauth/token\` exchange unless explicitly rotated with \`POST /admin/v1/federation/signing-keys/rotate\`), and hand off the \`User onboarding\` configuration without printing raw tokens.`,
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
  const namedProfileToml = configToml
    .replace(/^default_profile = "default"\n\n/, '')
    .replace('[profiles.default]', '[profiles.work]')
    .replace('[profiles.default.oidc]', '[profiles.work.oidc]');

  const unixVerifyCreated =
    input.authMode === 'oidc'
      ? [
          '  "$bin" --config "$cfg" --profile default login',
          '  "$bin" --config "$cfg" --profile default token >/dev/null',
          '  "$bin" --config "$cfg" --profile default status',
        ].join('\n')
      : [
          '  "$bin" --config "$cfg" --profile default token >/dev/null',
          '  "$bin" --config "$cfg" --profile default status',
        ].join('\n');

  const unixPostMergeCmd =
    input.authMode === 'oidc'
      ? 'cc-lb-auth --config "$HOME/.config/cc-lb-auth/config.toml" --profile work login && cc-lb-auth --config "$HOME/.config/cc-lb-auth/config.toml" --profile work token >/dev/null && cc-lb-auth --config "$HOME/.config/cc-lb-auth/config.toml" --profile work status'
      : 'cc-lb-auth --config "$HOME/.config/cc-lb-auth/config.toml" --profile work token >/dev/null && cc-lb-auth --config "$HOME/.config/cc-lb-auth/config.toml" --profile work status';

  const psVerifyCreated =
    input.authMode === 'oidc'
      ? [
          '  & $bin --config $cfgPath --profile default login',
          '  & $bin --config $cfgPath --profile default token | Out-Null',
          '  if ($LASTEXITCODE -ne 0) { throw "cc-lb-auth token failed" }',
          '  & $bin --config $cfgPath --profile default status',
        ].join('\n')
      : [
          '  & $bin --config $cfgPath --profile default token | Out-Null',
          '  if ($LASTEXITCODE -ne 0) { throw "cc-lb-auth token failed" }',
          '  & $bin --config $cfgPath --profile default status',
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
        'Uses atomic noclobber creation to refuse symlinks and concurrent overwrites; stops before verification if a file already exists.',
      code: [
        'bin="$(command -v cc-lb-auth || echo "$HOME/.local/bin/cc-lb-auth")"',
        'cfg="$HOME/.config/cc-lb-auth/config.toml"',
        'mkdir -p "$HOME/.config/cc-lb-auth" && chmod 700 "$HOME/.config/cc-lb-auth"',
        'if (set -o noclobber; umask 077; cat > "$cfg" <<\'EOF\'',
        configToml,
        'EOF',
        '); then',
        '  chmod 600 "$cfg"',
        unixVerifyCreated,
        'else',
        '  echo "Existing $cfg (or symlink) preserved — skipped verification."',
        '  echo "Merge a named profile manually, then run the verification command below."',
        'fi',
        '',
        '# If merging into an existing config.toml, add a distinct profile section:',
        `# ${namedProfileToml.split('\n').join('\n# ')}`,
        '# Then verify that profile after merging:',
        `# ${unixPostMergeCmd}`,
      ].join('\n'),
    },
    {
      id: 'config-win',
      title: '2b. Configure cc-lb-auth (Windows PowerShell)',
      subtitle:
        'Resolves cc-lb-auth from PATH or %LOCALAPPDATA%, uses atomic CreateNew, and avoids verifying before manual merge.',
      code: [
        '$cmd = Get-Command cc-lb-auth -ErrorAction SilentlyContinue',
        '$bin = if ($cmd) { $cmd.Source } else { Join-Path $env:LOCALAPPDATA "cc-lb-auth\\bin\\cc-lb-auth.exe" }',
        'if (-not (Test-Path -LiteralPath $bin -PathType Leaf)) { throw "cc-lb-auth binary not found on PATH or at $bin" }',
        '$cfgDir = Join-Path $env:USERPROFILE ".config\\cc-lb-auth"',
        '$cfgPath = Join-Path $cfgDir "config.toml"',
        "$newCfg = @'",
        configToml,
        "'@",
        'if ((Test-Path -LiteralPath $cfgPath) -and ((Get-Item -LiteralPath $cfgPath).Attributes -band [IO.FileAttributes]::ReparsePoint)) {',
        '  throw "Refusing reparse point / symlink at $cfgPath"',
        '}',
        'New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null',
        '$created = $false',
        'try {',
        '  $fs = [IO.File]::Open($cfgPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)',
        '  try {',
        '    $bytes = [Text.UTF8Encoding]::new($false).GetBytes($newCfg)',
        '    $fs.Write($bytes, 0, $bytes.Length)',
        '  } finally { $fs.Dispose() }',
        '  $created = $true',
        '} catch [IO.IOException] {',
        '  Write-Host "Existing $cfgPath preserved — merge a named [profiles.<name>] section, then verify with --config $cfgPath --profile <name>."',
        '}',
        'if ($created) {',
        '  [Environment]::SetEnvironmentVariable("CC_LB_AUTH_CONFIG", $cfgPath, "User")',
        '  $env:CC_LB_AUTH_CONFIG = $cfgPath',
        psVerifyCreated,
        '}',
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
  const { claims: matchClaims } = parseAndValidateMatchClaims(
    input.matchHint,
    input.idpPreset,
    input.allowUnrestricted,
  );

  const issuerName = `${preset.id}-default`;
  const issuerPayload = {
    name: issuerName,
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
    `ISSUERS_URL=${shellSingleQuote(issuerEndpoint)}`,
    `TARGET_URL=${shellSingleQuote(issuerUrl)}`,
    `TARGET_NAME=${shellSingleQuote(issuerName)}`,
    'existing_json="$(curl -fsS -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" "$ISSUERS_URL")"',
    'ISSUER_ID="$(printf \'%s\\n\' "$existing_json" | jq -r --arg url "$TARGET_URL" \'.issuers[]? | select(.issuer_url == $url) | .id\' | head -n 1)"',
    'if [ -z "$ISSUER_ID" ]; then',
    '  name_conflict="$(printf \'%s\\n\' "$existing_json" | jq -r --arg name "$TARGET_NAME" --arg url "$TARGET_URL" \'.issuers[]? | select(.name == $name and .issuer_url != $url) | .issuer_url\' | head -n 1)"',
    '  if [ -n "$name_conflict" ]; then',
    '    echo "Issuer name $TARGET_NAME already points to $name_conflict; pick a distinct name or migrate explicitly." >&2',
    '    exit 1',
    '  fi',
    '  ISSUER_ID="$(curl -fsS -X POST "$ISSUERS_URL" \\',
    '    -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \\',
    '    -H "content-type: application/json" \\',
    `    -d ${shellSingleQuote(JSON.stringify(issuerPayload, null, 2))} \\`,
    '    | jq -r .id)"',
    'fi',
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
    `name = ${tomlQuote(issuerName)}`,
    `issuer_url = ${tomlQuote(issuerUrl)}`,
    ...(effectiveJwksUri ? [`jwks_uri = ${tomlQuote(effectiveJwksUri)}`] : []),
    `audiences = [${audiences.map((a) => tomlQuote(a)).join(', ')}]`,
    'enabled = true',
    '',
    '[[federation.rules]]',
    `issuer_id = ${tomlQuote(issuerName)}`,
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
    '# Inspect signing keys (first key mints automatically on first exchange):',
    `curl -fsS -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" ${shellSingleQuote(signingKeysEndpoint)} | jq`,
    '',
    '# Exchange an external OIDC/CF JWT and preserve HTTP failure status before filtering:',
    `resp="$(curl -fsS -X POST ${shellSingleQuote(exchangeEndpoint)} \\`,
    '  -H "content-type: application/json" \\',
    '  -d \'{"grant_type":"urn:ietf:params:oauth:grant-type:jwt-bearer","assertion":"<external-oidc-jwt>"}\')"',
    "printf '%s\\n' \"$resp\" | jq '{token_type, expires_in}'",
  ].join('\n');

  const rotateCurl = [
    '# Deliberately mint a new active Ed25519 key (demotes previous active key to verify_only):',
    `curl -fsS -X POST -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" ${shellSingleQuote(rotateEndpoint)} | jq '{kid: .signing_key.kid, status: .signing_key.status}'`,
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
      title: '3. Verify signing key status and RFC 7523 exchange',
      subtitle:
        'Inspects signing keys and tests token exchange without mutating keys or echoing tokens.',
      code: verifyCurl,
    },
    {
      id: 'rotate-key',
      title: '4. Rotate Ed25519 signing key (optional, deliberate action)',
      subtitle:
        'Use only when intentionally rotating active signing keys or minting an initial key ahead of first exchange.',
      code: rotateCurl,
    },
  ];
}
