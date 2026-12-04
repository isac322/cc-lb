import { describe, expect, test } from 'vitest';
import type { FederationIssuer, FederationRule } from '../../lib/api';
import {
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  buildAuthCliConfigToml,
  buildUserManualSnippets,
  buildUserOnboardingPrompt,
  inferAuthModeForIssuer,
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

  test('buildAuthCliConfigToml formats all three assertion modes and loopback flag', () => {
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
      assertionFilePath: '/tmp/oidc.jwt',
    });
    expect(fileToml).toContain('assertion_file = "/tmp/oidc.jwt"');
  });

  test('buildUserOnboardingPrompt includes install, config, and agent integration', () => {
    const prompt = buildUserOnboardingPrompt({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'oidc',
      issuer: googleIssuer,
      rule: sampleRule,
    });
    expect(prompt).toContain('install-auth.sh');
    expect(prompt).toContain('cc-lb-auth login');
    expect(prompt).toContain('~/.claude/settings.json');
    expect(prompt).toContain('~/.omp/agent/models.yml');
    expect(prompt).toContain('fdrl_eng');
  });

  test('buildAdminSetupPrompt covers Cloudflare Access and GitHub Actions presets without secrets', () => {
    const cfPrompt = buildAdminSetupPrompt({
      adminUrl: 'https://admin.example.com',
      proxyUrl: 'https://proxy.example.com',
      idpPreset: 'cloudflare_access',
      mappingMode: 'jit_human',
    });
    expect(cfPrompt).toContain('/cdn-cgi/access/certs');
    expect(cfPrompt).toContain('$CC_LB_ADMIN_TOKEN');
    expect(cfPrompt).toContain('/admin/v1/federation/issuers');
    expect(cfPrompt).toContain('/admin/v1/federation/rules');
    expect(cfPrompt).not.toMatch(/sk-ant-|Bearer\s+[A-Za-z0-9._-]{20,}/);

    const ghaPrompt = buildAdminSetupPrompt({
      adminUrl: 'https://admin.example.com',
      idpPreset: 'github_actions',
      mappingMode: 'explicit_principal',
    });
    expect(ghaPrompt).toContain('https://token.actions.githubusercontent.com');
    expect(ghaPrompt).toContain('"mapping_mode": "explicit_principal"');
  });

  test('manual snippet builders generate complete Unix, Windows, TOML, and client snippets', () => {
    const userSnippets = buildUserManualSnippets({
      proxyUrl: 'https://proxy.example.com',
      authMode: 'cloudflare_access',
      issuer: cfIssuer,
      cfAppUrl: 'https://proxy.example.com',
    });
    expect(userSnippets.map((s) => s.id)).toEqual([
      'install',
      'install-win',
      'config',
      'claude-code',
      'omp',
      'curl',
    ]);
    expect(userSnippets[0]?.code).toContain('install-auth.sh');
    expect(userSnippets[1]?.code).toContain('install-auth.ps1');

    const adminSnippets = buildAdminManualSnippets({
      adminUrl: 'https://admin.example.com',
      idpPreset: 'google_workspace',
      mappingMode: 'jit_human',
    });
    expect(adminSnippets.map((s) => s.id)).toEqual([
      'admin-api',
      'toml-seed',
      'verify-exchange',
    ]);
    expect(adminSnippets[1]?.code).toContain('[[federation.issuers]]');
  });
});
