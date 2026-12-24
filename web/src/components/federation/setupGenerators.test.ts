import { describe, expect, test } from 'vitest';
import type { FederationIssuer, FederationRule } from '../../lib/api';
import {
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  buildAuthCliConfigToml,
  buildUserManualSnippets,
  buildUserOnboardingPrompt,
  inferAuthModeForIssuer,
  normalizeAndValidateFallbackSubjectClaim,
  normalizeAndValidateProxyHeader,
  parseAndValidateMatchClaims,
  shellSingleQuote,
  tomlQuote,
  validateConfigPath,
  validateEndpointInput,
} from './setupGenerators';

const cfIssuer: FederationIssuer = {
  id: 'fdis_cf',
  name: 'cf-prod',
  issuer_url: 'https://runbear.cloudflareaccess.com',
  jwks_uri: 'https://runbear.cloudflareaccess.com/cdn-cgi/access/certs',
  inline_jwks: null,
  audiences: ['aud-cf-123'],
  enabled: true,
  seeded_by_config: false,
  revision: 1,
  created_at_unix_secs: 1700000000,
  updated_at_unix_secs: 1700000000,
};

const googleIssuer: FederationIssuer = {
  id: 'fdis_google',
  name: 'google-corp',
  issuer_url: 'https://accounts.google.com',
  jwks_uri: null,
  inline_jwks: null,
  audiences: ['client-xyz.apps.googleusercontent.com'],
  enabled: true,
  seeded_by_config: false,
  revision: 1,
  created_at_unix_secs: 1700000000,
  updated_at_unix_secs: 1700000000,
};

const ghaIssuer: FederationIssuer = {
  id: 'fdis_gha',
  name: 'github-actions',
  issuer_url: 'https://token.actions.githubusercontent.com',
  jwks_uri: null,
  inline_jwks: null,
  audiences: ['https://proxy.example.com'],
  enabled: true,
  seeded_by_config: false,
  revision: 1,
  created_at_unix_secs: 1700000000,
  updated_at_unix_secs: 1700000000,
};

const sampleRule: FederationRule = {
  id: 'fdrl_eng',
  issuer_id: 'fdis_google',
  name: 'eng-jit',
  match_claims: { email_domain: 'example.com' },
  mapping_mode: 'jit_human',
  target_principal_id: null,
  jit_template: {
    name_prefix: 'fed-',
    allowed_models: [],
    allowed_upstreams: [],
    default_limits: [],
  },
  token_ttl_secs: 900,
  enabled: true,
  seeded_by_config: false,
  revision: 1,
  created_at_unix_secs: 1700000000,
  updated_at_unix_secs: 1700000000,
};

describe('federation setupGenerators', () => {
  test('inferAuthModeForIssuer maps issuer URLs and proxy_header to expected client mode', () => {
    expect(
      inferAuthModeForIssuer({
        ...cfIssuer,
        proxy_header: 'cf-access-jwt-assertion',
      }),
    ).toBe('proxy_header');
    expect(inferAuthModeForIssuer(cfIssuer)).toBe('cloudflare_access');
    expect(inferAuthModeForIssuer(googleIssuer)).toBe('oidc');
    expect(inferAuthModeForIssuer(ghaIssuer)).toBe('workload_file');
    expect(
      inferAuthModeForIssuer({
        ...ghaIssuer,
        issuer_url:
          'https://container.googleapis.com/v1/projects/p/locations/us-east4/clusters/c',
      }),
    ).toBe('workload_file');
    expect(inferAuthModeForIssuer(null)).toBe('cloudflare_access');
  });

  test('tomlQuote and shellSingleQuote safely escape backslashes and apostrophes', () => {
    expect(tomlQuote('C:\\Users\\alice\\oidc.jwt')).toBe(
      '"C:\\\\Users\\\\alice\\\\oidc.jwt"',
    );
    expect(shellSingleQuote("https://example.com/'quoted'")).toBe(
      "'https://example.com/'\\''quoted'\\'''",
    );
  });

  test('validateEndpointInput rejects non-HTTPS non-loopback, newlines, credentials, and malformed URLs', () => {
    expect(
      validateEndpointInput('https://proxy.example.com', 'Proxy URL'),
    ).toBeNull();
    expect(
      validateEndpointInput('http://127.0.0.1:8080', 'Proxy URL'),
    ).toBeNull();
    expect(
      validateEndpointInput('http://localhost:8080', 'Proxy URL'),
    ).toBeNull();
    expect(
      validateEndpointInput('http://proxy.example.com', 'Proxy URL'),
    ).toMatch(/https:\/\//);
    expect(
      validateEndpointInput('https://user:pass@proxy.example.com', 'Proxy URL'),
    ).toMatch(/credentials/);
    expect(
      validateEndpointInput('https://proxy.example.com\nrm -rf /', 'Proxy URL'),
    ).toMatch(/control characters|whitespace/);
    expect(validateEndpointInput('not a url', 'Proxy URL')).toMatch(
      /whitespace|valid URL/,
    );
    expect(
      validateEndpointInput('https://proxy.example.com?foo=bar', 'Proxy URL'),
    ).toMatch(/query string or fragment/);
    expect(
      validateEndpointInput('https://proxy.example.com#frag', 'Proxy URL'),
    ).toMatch(/query string or fragment/);
    expect(
      validateConfigPath('$HOME/.config/cc-lb-auth/config.toml'),
    ).toBeNull();
    expect(validateConfigPath('$HOME/.config/bad\npath')).toMatch(
      /control characters/,
    );
    expect(validateConfigPath('$HOME/.config/`id`.toml')).toMatch(/backticks/);
    expect(
      validateEndpointInput('https:proxy.example.com', 'Proxy URL'),
    ).toMatch(/must start with https:\/\//);
    expect(
      validateEndpointInput('https://proxy.example.com\\bad', 'Proxy URL'),
    ).toMatch(/must start with https:\/\//);
    expect(
      validateEndpointInput('https:////proxy.example.com', 'Proxy URL'),
    ).toMatch(/must start with https:\/\//);
    expect(
      validateEndpointInput('https://proxy.example.com/[1-2]', 'Proxy URL'),
    ).toMatch(/brackets/);
    expect(
      validateEndpointInput('https://proxy.example.com/{a,b}', 'Proxy URL'),
    ).toMatch(/brackets/);
  });

  test('Kubernetes Service HTTP is accepted only where cc-lb-auth accepts it', () => {
    const clusterUrls = [
      'http://cc-lb.llm-proxy.svc.cluster.local:8080',
      'http://cc-lb.llm-proxy.svc:8080',
      'http://pod-0.cc-lb.llm-proxy.svc.cluster.local:8080',
    ];
    for (const url of clusterUrls) {
      expect(
        validateEndpointInput(url, 'Proxy URL', { allowClusterHttp: true }),
      ).toBeNull();
      // Admin and issuer URLs keep the loopback-only boundary.
      expect(validateEndpointInput(url, 'Admin URL')).toMatch(
        /allowed only for loopback hosts\)/,
      );
    }
    for (const url of [
      'http://proxy.example.com',
      'http://10.0.0.12:8080',
      'http://cc-lb:8080',
      'http://cc-lb.llm-proxy:8080',
      'http://llm-proxy.svc:8080',
      'http://cc-lb.llm-proxy.svc.example.com:8080',
      'http://cc_lb.llm-proxy.svc:8080',
    ]) {
      expect(
        validateEndpointInput(url, 'Proxy URL', { allowClusterHttp: true }),
      ).toMatch(/Kubernetes Service names/);
    }

    const toml = buildAuthCliConfigToml({
      proxyUrl: 'http://cc-lb.llm-proxy.svc.cluster.local:8080',
      authMode: 'workload_file',
      assertionFilePath: '/var/run/secrets/cc-lb/token',
    });
    expect(toml).toContain(
      'proxy_url = "http://cc-lb.llm-proxy.svc.cluster.local:8080"',
    );
    expect(toml).toContain('allow_insecure_http = true');
    expect(toml).toContain('assertion_file = "/var/run/secrets/cc-lb/token"');
  });

  test('parseAndValidateMatchClaims rejects unknown keys, malformed JSON, and empty matchers unless allowUnrestricted is checked', () => {
    // Safe defaults per preset
    expect(parseAndValidateMatchClaims('', 'cloudflare_access', false)).toEqual(
      {
        claims: { sub_exact: '<cloudflare-access-sub>' },
        error: null,
      },
    );
    expect(parseAndValidateMatchClaims('', 'google_workspace', false)).toEqual({
      claims: { email_domain: '<your-company.com>' },
      error: null,
    });

    // Reject typos / unknown keys
    const unknownRes = parseAndValidateMatchClaims(
      '{"emali_domain":"company.com"}',
      'google_workspace',
      false,
    );
    expect(unknownRes.error).toContain(
      'Unknown claim filter key "emali_domain"',
    );

    // Reject empty {} unless opted in
    const emptyBlocked = parseAndValidateMatchClaims(
      '{}',
      'google_workspace',
      false,
    );
    expect(emptyBlocked.error).toContain('Allow unrestricted rule');
    const emptyAllowed = parseAndValidateMatchClaims(
      '{}',
      'google_workspace',
      true,
    );
    expect(emptyAllowed).toEqual({ claims: {}, error: null });
  });

  test('accepts audiences as a claim constraint and rejects invalid audience lists', () => {
    const parse = (json: string) =>
      parseAndValidateMatchClaims(json, 'google_workspace', false);
    expect(parse('{"audiences_any":[" cc-lb "] }')).toEqual({
      claims: { audiences_any: ['cc-lb'] },
      error: null,
    });
    for (const input of ['"cc-lb"', '[1]', '[" "]']) {
      expect(parse(`{"audiences_any":${input}}`).error).toContain(
        'Claim filter "audiences_any" must be an array of non-empty strings.',
      );
    }
    expect(parse('{"audiences_any":[]}').error).toContain(
      'Allow unrestricted rule',
    );
  });
  test('generates a bootstrap rule with audience filters', () => {
    const snippets = buildAdminManualSnippets({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'cloudflare_access',
      customAudiences: 'cc-lb',
      mappingMode: 'jit_human',
      matchHint: '{"audiences_any":["cc-lb"]}',
    });
    expect(
      snippets.find((snippet) => snippet.id === 'toml-seed')?.code,
    ).toContain('audiences_any = ["cc-lb"]');
  });

  test('buildAuthCliConfigToml formats all three assertion modes, loopback flag, and Windows paths', () => {
    const cfToml = buildAuthCliConfigToml({
      proxyUrl: 'http://127.0.0.1:8080/',
      authMode: 'cloudflare_access',
      issuer: cfIssuer,
      cfAppUrl: 'https://proxy.runbear.io/',
    });
    expect(cfToml).toContain('proxy_url = "http://127.0.0.1:8080"');
    expect(cfToml).toContain('allow_insecure_http = true');
    expect(cfToml).toContain(
      'assertion_command = ["cloudflared", "access", "token", "-app=https://proxy.runbear.io"]',
    );

    const oidcToml = buildAuthCliConfigToml({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'oidc',
      profileName: 'team.prod',
      issuer: googleIssuer,
      rule: sampleRule,
    });
    expect(oidcToml).not.toContain('allow_insecure_http');
    expect(oidcToml).toContain('federation_rule_id = "fdrl_eng"');
    expect(oidcToml).toContain('[profiles."team.prod"]');
    expect(oidcToml).toContain('[profiles."team.prod".oidc]');
    expect(oidcToml).toContain('issuer_url = "https://accounts.google.com"');
    expect(oidcToml).toContain(
      'client_id = "client-xyz.apps.googleusercontent.com"',
    );

    const fileToml = buildAuthCliConfigToml({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'workload_file',
      assertionFilePath: 'C:\\secrets\\oidc.jwt',
    });
    expect(fileToml).toContain('assertion_file = "C:\\\\secrets\\\\oidc.jwt"');
  });

  test('buildUserOnboardingPrompt verifies merged profile explicitly with subcommand before flags and never exposes raw tokens', () => {
    const oidcPrompt = buildUserOnboardingPrompt({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'oidc',
      profileName: 'work',
      configPath: '$HOME/.config/cc-lb-auth/custom.toml',
      issuer: googleIssuer,
      rule: sampleRule,
    });
    expect(oidcPrompt).toContain('POSIX `link`');
    expect(oidcPrompt).toContain('[IO.File]::Move($tmpCfg, $cfgPath)');
    expect(oidcPrompt).toContain(
      '$env:USERPROFILE\\.config\\cc-lb-auth\\custom.toml',
    );
    expect(oidcPrompt).toContain(
      '%USERPROFILE%\\\\.config\\\\cc-lb-auth\\\\custom.toml',
    );
    expect(oidcPrompt).toContain(
      'cc-lb-auth token --config "$HOME/.config/cc-lb-auth/custom.toml" --profile \'work\' >/dev/null',
    );
    expect(oidcPrompt).toContain(
      'apiKey: "!cc-lb-auth token --config \\"$HOME/.config/cc-lb-auth/custom.toml\\" --profile \'work\'"',
    );
    expect(oidcPrompt).not.toContain('token --format json');
    expect(oidcPrompt).toContain('6. Merge client configuration');
    expect(oidcPrompt).toContain('7. Verify end-to-end readiness');
  });

  test('buildAdminSetupPrompt prevents name-collision issuer repointing and defaults Cloudflare to sub_exact', () => {
    const cfPrompt = buildAdminSetupPrompt({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'cloudflare_access',
      customIssuerUrl: 'https://myteam.cloudflareaccess.com',
      mappingMode: 'jit_human',
    });
    expect(cfPrompt).toContain(
      'https://myteam.cloudflareaccess.com/cdn-cgi/access/certs',
    );
    expect(cfPrompt).toContain('"sub_exact": "<cloudflare-access-sub>"');
    expect(cfPrompt).not.toContain('"allow_unverified_email": true');
    expect(cfPrompt).toContain('DIFFERENT `issuer_url`, STOP');
    expect(cfPrompt).not.toMatch(/sk-ant-|Bearer\s+[A-Za-z0-9._-]{20,}/);
  });

  test('manual snippets enforce atomic hard-link creation, Windows split error cleanup, subcommand-first CLI, and guarded admin scripts', () => {
    const userSnippets = buildUserManualSnippets({
      proxyUrl: "https://proxy.example.com/team's",
      authMode: 'cloudflare_access',
      profileName: 'team-prod',
      configPath: '$HOME/.config/cc-lb-auth/work.toml',
      issuer: cfIssuer,
      cfAppUrl: 'https://proxy.example.com',
    });
    const unixCfg = userSnippets.find((s) => s.id === 'config')?.code ?? '';
    expect(unixCfg).toContain('if [ ! -d "$cfg_dir" ]; then');
    expect(unixCfg).toContain('if publish_atomic "$tmp_cfg" "$cfg"; then');
    expect(unixCfg).toContain('link "$1" "$2"');
    expect(unixCfg).toContain('Failed to publish $cfg');
    expect(unixCfg).toContain('skipped verification.');
    expect(unixCfg).toContain(
      '"$bin" token --config "$cfg" --profile \'team-prod\' >/dev/null',
    );
    expect(unixCfg).toContain('[profiles.team-prod]');

    const defaultProfileSnippets = buildUserManualSnippets({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'cloudflare_access',
      issuer: cfIssuer,
      cfAppUrl: 'https://proxy.example.com',
    });
    expect(
      defaultProfileSnippets.find((s) => s.id === 'config')?.code ?? '',
    ).toContain('[profiles.default]');

    const winCfg = userSnippets.find((s) => s.id === 'config-win')?.code ?? '';
    expect(winCfg).toContain('Get-Command cc-lb-auth');
    expect(winCfg).toContain(
      "Join-Path $env:USERPROFILE '.config\\cc-lb-auth\\work.toml'",
    );
    expect(winCfg).toContain('[IO.File]::Move($tmpCfg, $cfgPath)');
    expect(winCfg).toContain('$fs.Flush($true)');
    expect(winCfg).toContain(
      'token --config `"$cfgPath`" --profile \'team-prod\' | Out-Null',
    );
    expect(winCfg).toContain(
      "& $bin token --config $cfgPath --profile 'team-prod' | Out-Null",
    );

    const claudeSnippet =
      userSnippets.find((s) => s.id === 'claude-code')?.code ?? '';
    expect(claudeSnippet).toContain(
      'cc-lb-auth token --config \\"$HOME/.config/cc-lb-auth/work.toml\\" --profile \'team-prod\'',
    );
    const claudeWinSnippet =
      userSnippets.find((s) => s.id === 'claude-code-win')?.code ?? '';
    expect(claudeWinSnippet).toContain(
      'cc-lb-auth token --config \\"%USERPROFILE%\\\\.config\\\\cc-lb-auth\\\\work.toml\\" --profile \\"team-prod\\"',
    );
    const ompSnippet = userSnippets.find((s) => s.id === 'omp')?.code ?? '';
    expect(ompSnippet).toContain(
      '!cc-lb-auth token --config \\"$HOME/.config/cc-lb-auth/work.toml\\" --profile \'team-prod\'',
    );
    expect(ompSnippet).toContain(
      '!cc-lb-auth token --config \\"${USERPROFILE:-$HOME}/.config/cc-lb-auth/work.toml\\" --profile \'team-prod\'',
    );
    const curlSnippet = userSnippets.find((s) => s.id === 'curl')?.code ?? '';
    expect(curlSnippet).toContain('curl -fsS --globoff');
    expect(curlSnippet).toContain(
      'cc-lb-auth token --config "$HOME/.config/cc-lb-auth/work.toml" --profile \'team-prod\'',
    );

    const adminSnippets = buildAdminManualSnippets({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com:8080',
      idpPreset: 'cloudflare_access',
      customIssuerUrl: 'https://custom-cf.cloudflareaccess.com',
      mappingMode: 'jit_human',
    });
    expect(adminSnippets.map((s) => s.id)).toEqual([
      'admin-api',
      'toml-seed',
      'verify-exchange',
      'rotate-key',
    ]);
    // Admin REST snippet guards against empty ISSUER_ID and checks exact issuer_url reuse
    expect(adminSnippets[0]?.code).toContain('set -euo pipefail');
    expect(adminSnippets[0]?.code).toContain('curl -fsS --globoff');
    expect(adminSnippets[0]?.code).toContain('jq -er .id');
    expect(adminSnippets[0]?.code).toContain('select(.issuer_url == $url)');
    expect(adminSnippets[0]?.code).not.toContain('"name_prefix": "fed-"');
    expect(adminSnippets[1]?.code).not.toContain('name_prefix = "fed-"');
    expect(adminSnippets[0]?.code).toContain(
      'select(.name == $name and .issuer_url != $url)',
    );
    // Verification snippet preserves curl exit code with && and excludes rotate POST
    expect(adminSnippets[2]?.code).not.toContain('/signing-keys/rotate');
    expect(adminSnippets[2]?.code).toContain(
      'resp="$(curl -fsS --globoff -X POST',
    );
    expect(adminSnippets[2]?.code).toContain(')" && \\');
    // Deliberate rotation lives in its own snippet
    expect(adminSnippets[3]?.code).toContain('curl -fsS --globoff -X POST');
    expect(adminSnippets[3]?.code).toContain('/signing-keys/rotate');
  });

  test('proxy_header mode emits Zero-CLI onboarding outputs and admin proxy_header payload/TOML', () => {
    const proxyIssuer = {
      ...cfIssuer,
      proxy_header: 'cf-access-jwt-assertion',
    };
    const zeroCliPrompt = buildUserOnboardingPrompt({
      proxyUrl: 'https://cc-lb-proxy.runbear.io',
      authMode: 'proxy_header',
      issuer: proxyIssuer,
    });
    expect(zeroCliPrompt).toContain('Zero-CLI');
    expect(zeroCliPrompt).toContain('cf-access-jwt-assertion');
    expect(zeroCliPrompt).toContain('"warp"');
    expect(zeroCliPrompt).toContain('%{http_code} %{content_type}');
    expect(zeroCliPrompt).toContain('"200 application/json"*');
    expect(zeroCliPrompt).not.toContain('curl -fsS');
    expect(zeroCliPrompt).not.toContain('cc-lb-auth token');

    const zeroCliSnippets = buildUserManualSnippets({
      proxyUrl: 'https://cc-lb-proxy.runbear.io',
      authMode: 'proxy_header',
      issuer: proxyIssuer,
    });
    expect(zeroCliSnippets.map((s) => s.id)).toEqual([
      'claude-code',
      'omp',
      'curl',
    ]);
    expect(zeroCliSnippets[0]?.code).toContain('"ANTHROPIC_API_KEY": "warp"');
    expect(zeroCliSnippets[0]?.code).not.toContain('apiKeyHelper');

    const adminPrompt = buildAdminSetupPrompt({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'cloudflare_access',
      mappingMode: 'jit_human',
      proxyHeader: 'X-Goog-IAP-Jwt-Assertion',
    });
    expect(adminPrompt).toContain('"proxy_header": "x-goog-iap-jwt-assertion"');

    const adminSnippets = buildAdminManualSnippets({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'cloudflare_access',
      mappingMode: 'jit_human',
      proxyHeader: 'cf-access-jwt-assertion',
    });
    expect(adminSnippets[0]?.code).toContain(
      '"proxy_header": "cf-access-jwt-assertion"',
    );
    expect(adminSnippets[0]?.code).toContain('cur_hdr');
    expect(adminSnippets[0]?.code).toContain('REPLACE_PROXY_HEADER');
    expect(adminSnippets[1]?.code).toContain(
      'proxy_header = "cf-access-jwt-assertion"',
    );
  });

  test('normalizeAndValidateProxyHeader matches server validation rules', () => {
    expect(
      normalizeAndValidateProxyHeader('  X-Goog-IAP-Jwt-Assertion '),
    ).toEqual({
      value: 'x-goog-iap-jwt-assertion',
      error: null,
    });
    for (const invalid of [
      'Authorization',
      'request-id',
      'x-request-id',
      'x-forwarded-for',
      'x-session-id',
      'x-app',
      'x-grok-conv-id',
      'x-grok-client-version',
      'x-xai-token-auth',
      'x-custom-\u212aey',
      '123',
      '-bad',
      'bad-',
      'invalid header!',
    ]) {
      expect(
        normalizeAndValidateProxyHeader(invalid).error,
        `${invalid} should fail`,
      ).not.toBeNull();
    }
  });

  test('includes optional fallback_subject_claim in setup outputs and enforces validation rules', () => {
    expect(normalizeAndValidateFallbackSubjectClaim('  common_name  ')).toEqual(
      {
        value: 'common_name',
        error: null,
      },
    );
    expect(normalizeAndValidateFallbackSubjectClaim('clientId')).toEqual({
      value: 'clientId',
      error: null,
    });
    for (const invalid of [
      'sub',
      'SUB',
      'email',
      '1bad',
      'bad claim',
      'a'.repeat(65),
    ]) {
      expect(
        normalizeAndValidateFallbackSubjectClaim(invalid).error,
        `${invalid} should fail`,
      ).not.toBeNull();
    }

    const prompt = buildAdminSetupPrompt({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'cloudflare_access',
      mappingMode: 'explicit_principal',
      proxyHeader: 'cf-access-jwt-assertion',
      fallbackSubjectClaim: 'common_name',
      matchHint: '{"sub_exact":"svc-123.access"}',
    });
    expect(prompt).toContain('"fallback_subject_claim": "common_name"');
    expect(prompt).toContain('`fallback_subject_claim` (`"common_name"`)');
    expect(prompt).toContain('"allow_fallback_subject": true');

    const snippets = buildAdminManualSnippets({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'cloudflare_access',
      mappingMode: 'explicit_principal',
      fallbackSubjectClaim: 'common_name',
      matchHint: '{"sub_exact":"svc-123.access","allow_fallback_subject":true}',
    });
    expect(snippets[0]?.code).toContain(
      '"fallback_subject_claim": "common_name"',
    );
    expect(snippets[0]?.code).toContain('"allow_fallback_subject":true');
    expect(snippets[0]?.code).toContain('REPLACE_FALLBACK_SUBJECT_CLAIM');
    expect(snippets[1]?.code).toContain(
      'fallback_subject_claim = "common_name"',
    );
    expect(snippets[1]?.code).toContain('allow_fallback_subject = true');
  });

  describe('buildAdminSetupPrompt', () => {
    const base = {
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      mappingMode: 'jit_human',
    } as const;
    const presets = [
      'google_workspace',
      'okta',
      'entra_id',
      'cloudflare_access',
      'github_actions',
      'custom_oidc',
    ] as const;

    test.each(presets)(
      '%s: guards secrets, sign-in and changes',
      (idpPreset) => {
        const prompt = buildAdminSetupPrompt({ ...base, idpPreset });
        expect(prompt).toContain('$CC_LB_ADMIN_TOKEN');
        expect(prompt).toMatch(
          /Never ask me for a password, token or client secret/,
        );
        expect(prompt).toMatch(
          /second factor.*stop and leave the browser to me/,
        );
        expect(prompt).toMatch(
          /Before each change at the identity provider.*wait for my yes/,
        );
        expect(prompt).toMatch(
          /already exists there, show me the old and new values/,
        );
        expect(prompt).not.toContain('undefined');
      },
    );

    test('the client it registers is the one Connect configures', () => {
      const prompt = buildAdminSetupPrompt({
        ...base,
        idpPreset: 'okta',
        account: 'https://acme-admin.okta.com/admin/apps',
      });
      const issuerUrl = 'https://acme.okta.com/oauth2/default';
      expect(prompt).toContain(`"issuer_url": "${issuerUrl}"`);
      const profile = buildAuthCliConfigToml({
        proxyUrl: base.proxyUrl,
        authMode: 'oidc',
        issuer: { ...googleIssuer, issuer_url: issuerUrl },
      });
      const port = profile.match(/^redirect_port = (\d+)$/m)?.[1];
      const scopes = profile.match(/^scopes = .*$/m)?.[0];
      expect(port).toBeDefined();
      expect(prompt).toContain(`http://127.0.0.1:${port}/callback`);
      expect(prompt).toContain(`redirect_port = ${port}`);
      expect(scopes).toContain('offline_access');
      expect(prompt).toContain(scopes);
    });

    test('Entra tokens never verify an email, so the tenant is matched', () => {
      const tenant = '11111111-2222-3333-4444-555555555555';
      const prompt = buildAdminSetupPrompt({
        ...base,
        idpPreset: 'entra_id',
        account: tenant,
      });
      expect(prompt).toContain(`"tid": "${tenant}"`);
      expect(prompt).toContain(
        `https://login.microsoftonline.com/${tenant}/v2.0`,
      );
      expect(prompt).not.toContain('"email_domain"');
    });

    test('a provider that starts off, or without a rule, is not tried out', () => {
      const off = buildAdminSetupPrompt({
        ...base,
        idpPreset: 'okta',
        issuerEnabled: false,
      });
      expect(off).toContain('"enabled": false');
      expect(off).toContain('Do not enable anything');
      expect(off).not.toContain('cc-lb-auth login');

      const later = buildAdminSetupPrompt({
        ...base,
        idpPreset: 'okta',
        rule: null,
      });
      expect(later).toContain('Do not create a rule');
      expect(later).not.toContain('"match_claims"');
      expect(later).not.toContain('cc-lb-auth login');
    });

    test('Cloudflare hands people a link with the Access application', () => {
      const prompt = buildAdminSetupPrompt({
        ...base,
        idpPreset: 'cloudflare_access',
      });
      expect(prompt).toContain(
        '/connect?auth=federation&issuer=<issuer id>&accessApp=',
      );
      const behindProxy = buildAdminSetupPrompt({
        ...base,
        idpPreset: 'cloudflare_access',
        proxyHeader: 'cf-access-jwt-assertion',
      });
      expect(behindProxy).not.toContain('accessApp=');
      expect(behindProxy).not.toContain('cloudflared access login');
    });

    test('the GitHub recipe asks for the audience the issuer accepts', () => {
      const prompt = buildAdminSetupPrompt({
        ...base,
        idpPreset: 'github_actions',
        mappingMode: 'explicit_principal',
      });
      const audience = 'https://proxy.example.com';
      expect(prompt).toContain(`"${audience}"`);
      expect(prompt).toContain(`&audience=${encodeURIComponent(audience)}`);
      expect(prompt).toContain('::add-mask::$token');
    });
  });

  test('commands leave the rule out, or a live provider alone, when asked', () => {
    const input = {
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'okta',
      mappingMode: 'jit_human',
    } as const;
    const code = (id: string, snippets: { id: string; code: string }[]) =>
      snippets.find((snippet) => snippet.id === id)?.code;
    const later = buildAdminManualSnippets({ ...input, rule: null });
    expect(code('admin-api', later)).not.toContain('/federation/rules');
    expect(code('toml-seed', later)).not.toContain('[[federation.rules]]');

    // The address may already belong to a provider that is on.
    const off = buildAdminManualSnippets({ ...input, issuerEnabled: false });
    expect(code('admin-api', off)).toContain('ALLOW_LIVE_RULE');
    expect(code('toml-seed', off)).toContain('enabled = false');
  });
});
