import { describe, expect, test } from 'vitest';
import type { FederationIssuer, FederationRule } from '../../lib/api';
import {
  authHelperInstallMethod,
  buildConnectAgentPrompt,
  buildConnectHandoverGuide,
  buildConnectManualSnippets,
  buildConnectPlan,
  buildProviderEndpointRows,
  type ConnectClientId,
  type ConnectSnippet,
  validateStaticProxyOrigin,
} from './connectGenerators';

const sampleIssuer: FederationIssuer = {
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

const baseFederation = {
  authMode: 'oidc' as const,
  profileName: 'default',
  configPath: '$HOME/.config/cc-lb-auth/config.toml',
  issuer: sampleIssuer,
  rule: sampleRule,
  cfAppUrl: 'https://proxy.example.com',
  oidcClientId: '',
  assertionFilePath: '/var/run/secrets/oidc/token',
};

describe('connectGenerators', () => {
  const fedInput = (client: ConnectClientId) => ({
    authKind: 'federation' as const,
    client,
    proxyOrigin: 'https://proxy.example.com',
    federation: baseFederation,
  });
  const snippetCode = (snippets: ConnectSnippet[], id: string) =>
    snippets.find((s) => s.id === id)?.code ?? '';
  const helper =
    'cc-lb-auth token --config "$HOME/.config/cc-lb-auth/config.toml" --profile \'default\'';

  test('validateStaticProxyOrigin accepts LAN HTTP and HTTPS URLs and rejects unsafe inputs', () => {
    expect(
      validateStaticProxyOrigin(
        'https://proxy.example.com',
        'Proxy Origin URL',
      ),
    ).toBeNull();
    expect(
      validateStaticProxyOrigin(
        'http://192.168.10.25:8080',
        'Proxy Origin URL',
      ),
    ).toBeNull();
    expect(
      validateStaticProxyOrigin('http://127.0.0.1:4000/', 'Proxy Origin URL'),
    ).toBeNull();

    expect(validateStaticProxyOrigin('', 'Proxy Origin URL')).toMatch(
      /required/i,
    );
    expect(
      validateStaticProxyOrigin('ftp://proxy.example.com', 'Proxy Origin URL'),
    ).toMatch(/https:\/\/ or http:\/\//i);
    expect(
      validateStaticProxyOrigin(
        'https://user:pass@proxy.example.com',
        'Proxy Origin URL',
      ),
    ).toMatch(/credentials/i);
    expect(
      validateStaticProxyOrigin(
        'https://proxy.example.com?foo=bar',
        'Proxy Origin URL',
      ),
    ).toMatch(/query string/i);
    expect(
      validateStaticProxyOrigin(
        'https://proxy.example.com/{bad}',
        'Proxy Origin URL',
      ),
    ).toMatch(/brackets/i);
  });

  test('buildProviderEndpointRows returns every provider, and Codex, with prefixed paths', () => {
    const rows = buildProviderEndpointRows('https://proxy.example.com///');
    expect(rows.map((r) => [r.id, r.provider, r.baseUrl])).toEqual([
      ['anthropic', 'Anthropic', 'https://proxy.example.com/anthropic'],
      ['openai', 'OpenAI', 'https://proxy.example.com/openai/v1'],
      ['codex', 'OpenAI', 'https://proxy.example.com/openai/backend-api/codex'],
      ['gemini', 'Gemini', 'https://proxy.example.com/gemini'],
      ['xai', 'xAI', 'https://proxy.example.com/xai/v1'],
    ]);
  });

  test('installs the helper with the method the server release supports', () => {
    expect(
      ['2.2.1', 'v2.1.9', '2.2.2', '2.3.0-rc.1', '3.0.0', undefined, 'dev'].map(
        authHelperInstallMethod,
      ),
    ).toEqual([
      'cargo',
      'cargo',
      'installer',
      'installer',
      'installer',
      'either',
      'either',
    ]);
    const install = (serverVersion: string) =>
      snippetCode(
        buildConnectManualSnippets({ ...fedInput('claude'), serverVersion }),
        'install-auth',
      );
    expect(install('2.2.1')).toContain('cargo install');
    expect(install('2.2.1')).not.toContain('install-auth.sh');
    expect(install('3.0.0')).toContain('install-auth.sh');
    expect(install('3.0.0')).not.toContain('cargo install');
  });

  test('the plan names every credential the prompt removes, and none when it keeps them', () => {
    const removes = (client: ConnectClientId) =>
      buildConnectPlan(fedInput(client))
        .flatMap((step) => step.replaces ?? [])
        .join(' ');
    expect(removes('claude')).toContain('ANTHROPIC_API_KEY');
    expect(removes('claude')).toContain('ANTHROPIC_AUTH_TOKEN');
    expect(removes('codex')).toContain('CC_LB_PROXY_KEY');
    for (const client of ['gemini', 'omp', 'opencode'] as const) {
      expect(removes(client)).not.toBe('');
    }
    expect(removes('sdk')).toBe('');
  });

  test('the guide for someone else has every step by hand and no admin address', () => {
    const input = {
      ...fedInput('sdk'),
      authKind: 'static' as const,
      audience: 'other' as const,
      adminOrigin: 'https://admin.example.com',
    };
    const guide = buildConnectHandoverGuide(input);
    for (const step of buildConnectManualSnippets(input)) {
      expect(guide).toContain(step.title);
      expect(guide).toContain(step.code);
    }
    expect(guide).toContain('Ask your cc-lb admin');
    expect(guide).not.toContain('admin.example.com');
  });

  test('the browser sign-in profile matches the client the identity provider registered', () => {
    const profile = (
      issuer_url: string,
      match_claims: FederationRule['match_claims'] = {},
    ) =>
      snippetCode(
        buildConnectManualSnippets({
          ...fedInput('claude'),
          federation: {
            ...baseFederation,
            issuer: { ...sampleIssuer, issuer_url },
            rule: { ...sampleRule, match_claims },
          },
        }),
        'auth-toml',
      );
    const google = profile('https://accounts.google.com');
    expect(google).not.toContain('redirect_port');
    expect(google).not.toContain('scopes =');

    const offline = 'scopes = ["openid", "profile", "email", "offline_access"';
    const entra = profile('https://login.microsoftonline.com/tenant/v2.0');
    expect(entra).toContain('redirect_port = 8400');
    expect(entra).toContain(`${offline}]`);

    const groups = { groups_any: ['eng'] };
    expect(profile('https://acme.okta.com', groups)).toContain(
      `${offline}, "groups"]`,
    );
    // A custom authorization server refuses a `groups` scope it does not have.
    expect(profile('https://id.acme.com/oauth2/default', groups)).toContain(
      `${offline}]`,
    );

    const other = profile('https://sso.example.com');
    expect(other).toContain('redirect_port = 8400');
    expect(other).not.toContain('scopes =');
  });

  test('buildConnectAgentPrompt covers all six clients with zero-token verification in both static and federation modes', () => {
    const clients: ConnectClientId[] = [
      'claude',
      'codex',
      'gemini',
      'omp',
      'opencode',
      'sdk',
    ];
    for (const client of clients) {
      const staticPrompt = buildConnectAgentPrompt({
        authKind: 'static',
        client,
        proxyOrigin: 'http://192.0.2.10:8080',
        adminOrigin: 'http://192.0.2.10:8081',
        federation: baseFederation,
      });
      expect(staticPrompt).toContain('192.0.2.10:8080');
      expect(staticPrompt).toContain('.config/cc-lb/proxy-key');
      expect(staticPrompt).toContain('0 generation tokens');

      const fedPrompt = buildConnectAgentPrompt({
        authKind: 'federation',
        client,
        proxyOrigin: 'https://proxy.example.com',
        federation: baseFederation,
      });
      expect(fedPrompt).toContain('cc-lb-auth token');
      expect(fedPrompt).toContain('google-corp');
      expect(fedPrompt).toContain('0 generation tokens');
    }
  });

  test('buildConnectManualSnippets uses Nix-aligned Codex and Claude configs', () => {
    const codexSnippets = buildConnectManualSnippets({
      authKind: 'static',
      client: 'codex',
      proxyOrigin: 'https://proxy.example.com',
      federation: baseFederation,
    });
    const tomlSnippet = codexSnippets.find((s) => s.id === 'codex-toml');
    expect(tomlSnippet?.code).toContain('model_provider = "cclb"');
    expect(tomlSnippet?.code).toContain(
      'https://proxy.example.com/openai/backend-api/codex',
    );
    expect(tomlSnippet?.code).toContain(
      'x-openai-actor-authorization = "cclb"',
    );

    const claudeFedSnippets = buildConnectManualSnippets({
      authKind: 'federation',
      client: 'claude',
      proxyOrigin: 'https://proxy.example.com',
      federation: baseFederation,
    });
    expect(claudeFedSnippets.some((s) => s.id === 'install-auth')).toBe(true);
    const authToml = claudeFedSnippets.find((s) => s.id === 'auth-toml');
    expect(authToml?.code).not.toContain(
      'cat > "$HOME/.config/cc-lb-auth/config.toml"',
    );
    expect(authToml?.code).toContain('if [ -L "$cfg" ]');
    expect(authToml?.code).toContain('if [ -e "$cfg" ]');
    expect(authToml?.code).toContain('Existing $cfg preserved');
    expect(authToml?.code).toContain('publish_atomic "$tmp_cfg" "$cfg"');
    expect(authToml?.code).toContain(
      '# If merging into an existing config.toml, add [profiles.default]',
    );
    const claudeJson = claudeFedSnippets.find((s) => s.id === 'claude-json');
    expect(claudeJson?.code).toContain('cc-lb-auth token');
    expect(claudeJson?.code).toContain('https://proxy.example.com/anthropic');
    expect(buildConnectAgentPrompt(fedInput('claude'))).toContain(
      'Remove `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`',
    );
  });

  test('federated Codex uses the native provider auth command instead of an env key', () => {
    const codexSnippets = buildConnectManualSnippets(fedInput('codex'));
    const toml = snippetCode(codexSnippets, 'codex-toml');
    expect(
      codexSnippets.find((s) => s.id === 'codex-toml')?.subtitle,
    ).toContain('remove env_key');
    expect(toml).toContain('[model_providers.cclb.auth]');
    expect(toml).toContain('command = "/bin/sh"');
    expect(toml).toContain(`args = ["-c", ${JSON.stringify(helper)}]`);
    expect(toml).toContain('refresh_interval_ms = 60000');
    expect(toml).not.toContain('env_key');
    expect(toml).not.toContain('CC_LB_PROXY_KEY');

    const prompt = buildConnectAgentPrompt(fedInput('codex'));
    expect(prompt).toContain('[model_providers.cclb.auth]');
    expect(prompt).toContain('once on HTTP 401');
  });

  test('Gemini CLI reads a fresh launch-time token because it has no credential helper', () => {
    const snippets = buildConnectManualSnippets(fedInput('gemini'));
    expect(snippetCode(snippets, 'gemini-settings')).toContain(
      '"selectedType": "gemini-api-key"',
    );
    const wrapper = snippetCode(snippets, 'gemini-env');
    expect(wrapper).toContain('gemini() {');
    expect(wrapper).toContain(
      'GEMINI_API_KEY="$(cc-lb-auth token --force-refresh --config',
    );
    expect(wrapper).toContain('command gemini "$@"');
    expect(wrapper).not.toContain('export GEMINI_API_KEY');

    const prompt = buildConnectAgentPrompt(fedInput('gemini'));
    expect(prompt).toContain('has no credential-helper setting');
    expect(prompt).toContain("outlives the rule's token TTL (900s)");
  });

  test('federated OpenCode uses a request hook plugin and versioned provider base URLs', () => {
    const snippets = buildConnectManualSnippets(fedInput('opencode'));
    const config = JSON.parse(snippetCode(snippets, 'opencode-json'));
    expect(config.providers).toEqual({
      anthropic: {
        settings: { baseURL: 'https://proxy.example.com/anthropic/v1' },
      },
      openai: { settings: { baseURL: 'https://proxy.example.com/openai/v1' } },
      google: {
        settings: { baseURL: 'https://proxy.example.com/gemini/v1beta' },
      },
      xai: { settings: { baseURL: 'https://proxy.example.com/xai/v1' } },
    });
    const plugin = snippetCode(snippets, 'opencode-plugin');
    expect(plugin).toContain('ctx.session.hook("http.request"');
    expect(plugin).toContain(
      '["https://proxy.example.com/anthropic/", "x-api-key"]',
    );
    expect(plugin).toContain('event.request.url.startsWith(prefix)');
    const defaultPortPlugin = snippetCode(
      buildConnectManualSnippets({
        ...fedInput('opencode'),
        proxyOrigin: 'https://Proxy.Example.com:443',
      }),
      'opencode-plugin',
    );
    expect(defaultPortPlugin).toContain(
      '["https://proxy.example.com/xai/", "authorization"]',
    );
    expect(plugin).toContain(`const HELPER = ${JSON.stringify(helper)}`);

    const staticSnippets = buildConnectManualSnippets({
      ...fedInput('opencode'),
      authKind: 'static',
    });
    expect(staticSnippets.some((s) => s.id === 'opencode-plugin')).toBe(false);
    expect(snippetCode(staticSnippets, 'opencode-json')).toContain(
      '"apiKey": "{file:~/.config/cc-lb/proxy-key}"',
    );
  });

  test('oh-my-pi Gemini override includes the v1beta path', () => {
    const models = snippetCode(
      buildConnectManualSnippets(fedInput('omp')),
      'omp-models',
    );
    expect(models).toContain(
      'baseUrl: "https://proxy.example.com/gemini/v1beta"',
    );
    expect(models).toContain(`apiKey: ${JSON.stringify(`!${helper}`)}`);
  });

  test('SDK snippets resolve the credential per request through SDK callbacks', () => {
    const snippets = buildConnectManualSnippets(fedInput('sdk'));
    const python = snippetCode(snippets, 'sdk-python');
    expect(python).toContain(`HELPER = ${JSON.stringify(helper)}`);
    expect(python).toContain('api_key=cc_lb_token');
    expect(python).toContain('credentials=lambda *, force_refresh=False');
    expect(python).toContain('api_version="v1beta"');
    const typescript = snippetCode(snippets, 'sdk-typescript');
    expect(typescript).toContain('apiKey: ccLbToken');
    expect(typescript).toContain('apiVersion: "v1beta"');
  });

  test('proxy_header mode generates Zero-CLI prompts and manual snippets across clients', () => {
    const proxyIssuer: FederationIssuer = {
      ...sampleIssuer,
      id: 'fdis_cf',
      name: 'cloudflare-access',
      issuer_url: 'https://runbear.cloudflareaccess.com',
      proxy_header: 'cf-access-jwt-assertion',
    };
    const proxyFed = {
      ...baseFederation,
      authMode: 'proxy_header' as const,
      issuer: proxyIssuer,
    };

    const clients: ConnectClientId[] = [
      'claude',
      'codex',
      'gemini',
      'omp',
      'opencode',
      'sdk',
    ];
    for (const client of clients) {
      const prompt = buildConnectAgentPrompt({
        authKind: 'federation',
        client,
        proxyOrigin: 'https://cc-lb-proxy.runbear.io',
        federation: proxyFed,
      });
      expect(prompt).toContain('cf-access-jwt-assertion');
      expect(prompt).toContain('2. ');
      expect(prompt).toContain('3. Verify connectivity');
      expect(prompt).toContain('warp');
      expect(prompt).not.toContain('cc-lb-auth token');
      if (client === 'omp') {
        expect(prompt).toContain('xai-oauth:');
        expect(prompt).toContain('auth: apiKey');
      }
      if (client === 'sdk') {
        expect(prompt).toContain('XAI_API_KEY=warp');
      }
    }

    const claudeManual = buildConnectManualSnippets({
      authKind: 'federation',
      client: 'claude',
      proxyOrigin: 'https://cc-lb-proxy.runbear.io',
      federation: proxyFed,
    });
    expect(claudeManual.map((s) => s.id)).toEqual([
      'claude-json',
      'verify-zero-token',
    ]);
    expect(claudeManual[0]?.title).toBe('1. ~/.claude/settings.json');
    expect(claudeManual[1]?.title).toBe('2. 0-token endpoint check');
    expect(claudeManual[0]?.code).toContain('"ANTHROPIC_API_KEY": "warp"');
    expect(claudeManual[0]?.code).not.toContain('apiKeyHelper');
  });

  test('verify commands require HTTP 200 application/json so 302 redirects and SPA HTML fallbacks fail', () => {
    const clients: ConnectClientId[] = [
      'claude',
      'codex',
      'gemini',
      'omp',
      'opencode',
      'sdk',
    ];
    for (const client of clients) {
      const prompt = buildConnectAgentPrompt({
        authKind: 'static',
        client,
        proxyOrigin: 'https://proxy.example.com',
        federation: baseFederation,
      });
      expect(prompt).toContain('%{http_code} %{content_type}');
      expect(prompt).toContain('"200 application/json"*');
      expect(prompt).not.toMatch(/curl -fsS .* >\/dev\/null && echo "OK"/);
    }
  });
});
