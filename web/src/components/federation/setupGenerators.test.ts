import { describe, expect, test } from 'vitest';
import type { FederationIssuer, FederationRule } from '../../lib/api';
import {
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  buildAuthCliConfigToml,
  buildUserManualSnippets,
  buildUserOnboardingPrompt,
  inferAuthModeForIssuer,
  shellSingleQuote,
  tomlQuote,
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

  test('buildUserOnboardingPrompt never instructs --format json and numbers steps sequentially', () => {
    const oidcPrompt = buildUserOnboardingPrompt({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'oidc',
      issuer: googleIssuer,
      rule: sampleRule,
    });
    expect(oidcPrompt).toContain('install-auth.sh');
    expect(oidcPrompt).toContain('cargo install --git');
    expect(oidcPrompt).toContain('cc-lb-auth login');
    expect(oidcPrompt).toContain('cc-lb-auth token >/dev/null');
    expect(oidcPrompt).not.toContain('token --format json');
    expect(oidcPrompt).toContain('6. Merge client configuration');
    expect(oidcPrompt).toContain('7. Verify end-to-end readiness');

    const cfPrompt = buildUserOnboardingPrompt({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'cloudflare_access',
      issuer: cfIssuer,
      cfAppUrl: 'https://proxy.example.com',
    });
    expect(cfPrompt).toContain('5. Merge client configuration');
    expect(cfPrompt).toContain('6. Verify end-to-end readiness');
    expect(cfPrompt).not.toContain('token --format json');
  });

  test('buildAdminSetupPrompt covers Cloudflare Access allow_unverified_email, PATCH updates, Okta client ID, and GitHub Actions', () => {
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
    expect(cfPrompt).toContain('"allow_unverified_email": true');
    expect(cfPrompt).toContain(
      'PATCH https://admin.example.com/admin/v1/federation/issuers/{id}',
    );
    expect(cfPrompt).toContain('/admin/v1/federation/signing-keys/rotate');
    expect(cfPrompt).not.toMatch(/sk-ant-|Bearer\s+[A-Za-z0-9._-]{20,}/);

    const oktaPrompt = buildAdminSetupPrompt({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'okta',
      mappingMode: 'explicit_principal',
    });
    expect(oktaPrompt).toContain('<okta-native-client-id>');
    expect(oktaPrompt).toContain('"mapping_mode": "explicit_principal"');
  });

  test('manual snippet builders preserve existing config, cover Windows, oh-my-pi models, and emit valid startup TOML', () => {
    const userSnippets = buildUserManualSnippets({
      proxyUrl: "https://proxy.example.com/team's",
      authMode: 'cloudflare_access',
      issuer: cfIssuer,
      cfAppUrl: 'https://proxy.example.com',
    });
    expect(userSnippets.map((s) => s.id)).toEqual([
      'install',
      'install-win',
      'install-cargo',
      'config',
      'config-win',
      'claude-code',
      'omp',
      'curl',
    ]);
    expect(userSnippets[0]?.code).toContain('cc-lb-auth-v*-SHA256SUMS.txt');
    expect(userSnippets[2]?.code).toContain('cargo install --git');
    // Symlink & existing-file guards present, no raw token stdout printing.
    expect(userSnippets[3]?.code).toContain('if [ -L "$cfg" ]');
    expect(userSnippets[3]?.code).toContain('elif [ -e "$cfg" ]');
    expect(userSnippets[3]?.code).toContain('token >/dev/null');
    expect(userSnippets[4]?.code).toContain('CC_LB_AUTH_CONFIG');
    // oh-my-pi 19.4.0+ models + api fields included.
    expect(userSnippets[6]?.code).toContain('api: "anthropic-messages"');
    expect(userSnippets[6]?.code).toContain('models:');
    // Single-quote shell escaping works cleanly.
    expect(userSnippets[7]?.code).toContain(
      "'https://proxy.example.com/team'\\''s/v1/messages'",
    );

    const jitAdminSnippets = buildAdminManualSnippets({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com:8080',
      idpPreset: 'cloudflare_access',
      customIssuerUrl: 'https://custom-cf.cloudflareaccess.com',
      mappingMode: 'jit_human',
    });
    expect(jitAdminSnippets.map((s) => s.id)).toEqual([
      'admin-api',
      'toml-seed',
      'verify-exchange',
    ]);
    expect(jitAdminSnippets[0]?.code).toContain('/admin/v1/federation/issuers');
    expect(jitAdminSnippets[0]?.code).toContain('/admin/v1/federation/rules');
    expect(jitAdminSnippets[1]?.code).toContain(
      'jwks_uri = "https://custom-cf.cloudflareaccess.com/cdn-cgi/access/certs"',
    );
    expect(jitAdminSnippets[1]?.code).toContain(
      'allow_unverified_email = true',
    );
    expect(jitAdminSnippets[1]?.code).toContain(
      '[federation.rules.jit_template]',
    );
    expect(jitAdminSnippets[2]?.code).toContain(
      'https://proxy.example.com:8080/v1/oauth/token',
    );

    const explicitAdminSnippets = buildAdminManualSnippets({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'google_workspace',
      mappingMode: 'explicit_principal',
    });
    expect(explicitAdminSnippets[1]?.code).toContain(
      'target_principal_name = "<existing-principal-name>"',
    );
  });
});
