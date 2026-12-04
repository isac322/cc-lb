import { describe, expect, test } from 'vitest';
import type { FederationIssuer, FederationRule } from '../../lib/api';
import {
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  buildAuthCliConfigToml,
  buildUserManualSnippets,
  buildUserOnboardingPrompt,
  inferAuthModeForIssuer,
  parseAndValidateMatchClaims,
  shellSingleQuote,
  tomlQuote,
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
  test('inferAuthModeForIssuer maps issuer URLs to expected client mode', () => {
    expect(inferAuthModeForIssuer(cfIssuer)).toBe('cloudflare_access');
    expect(inferAuthModeForIssuer(googleIssuer)).toBe('oidc');
    expect(inferAuthModeForIssuer(ghaIssuer)).toBe('workload_file');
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
      issuer: googleIssuer,
      rule: sampleRule,
    });
    expect(oidcToml).not.toContain('allow_insecure_http');
    expect(oidcToml).toContain('federation_rule_id = "fdrl_eng"');
    expect(oidcToml).toContain('[profiles.default.oidc]');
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

  test('buildUserOnboardingPrompt verifies merged profile explicitly and never exposes raw tokens', () => {
    const oidcPrompt = buildUserOnboardingPrompt({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'oidc',
      issuer: googleIssuer,
      rule: sampleRule,
    });
    expect(oidcPrompt).toContain('set -o noclobber');
    expect(oidcPrompt).toContain('[IO.FileMode]::CreateNew');
    expect(oidcPrompt).toContain(
      'cc-lb-auth --config <cfg> --profile <name> token >/dev/null',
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

  test('manual snippets enforce atomic creation, non-fallthrough on existing config, PATH lookup on Windows, and separated key rotation', () => {
    const userSnippets = buildUserManualSnippets({
      proxyUrl: "https://proxy.example.com/team's",
      authMode: 'cloudflare_access',
      issuer: cfIssuer,
      cfAppUrl: 'https://proxy.example.com',
    });
    const unixCfg = userSnippets.find((s) => s.id === 'config')?.code ?? '';
    expect(unixCfg).toContain('set -o noclobber');
    expect(unixCfg).toContain('skipped verification.');
    expect(unixCfg).toContain(
      '"$bin" --config "$cfg" --profile default token >/dev/null',
    );
    expect(unixCfg).toContain('[profiles.work]');

    const winCfg = userSnippets.find((s) => s.id === 'config-win')?.code ?? '';
    expect(winCfg).toContain('Get-Command cc-lb-auth');
    expect(winCfg).toContain('[IO.FileMode]::CreateNew');
    expect(winCfg).toContain('if ($created)');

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
    // Admin REST snippet checks exact issuer_url reuse & stops on name conflict
    expect(adminSnippets[0]?.code).toContain('select(.issuer_url == $url)');
    expect(adminSnippets[0]?.code).toContain(
      'select(.name == $name and .issuer_url != $url)',
    );
    // Verification snippet preserves curl exit code and excludes rotate POST
    expect(adminSnippets[2]?.code).not.toContain('/signing-keys/rotate');
    expect(adminSnippets[2]?.code).toContain('resp="$(curl -fsS -X POST');
    // Deliberate rotation lives in its own snippet
    expect(adminSnippets[3]?.code).toContain('/signing-keys/rotate');
  });
});
