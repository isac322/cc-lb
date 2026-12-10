import type { FederationIssuer, FederationRule } from '../../lib/api';
import {
  buildAuthCliConfigToml,
  buildInstallCommands,
  buildUnixAuthConfigSnippetCode,
  normalizeBaseUrl,
  normalizeProfileName,
  normalizeUnixConfigPath,
  psSingleQuote,
  shellSingleQuote,
  tomlKey,
  tomlQuote,
  type UserAuthMode,
  type UserOnboardingInput,
} from '../federation/setupGenerators';

export type ConnectAuthKind = 'federation' | 'static';
export type ConnectClientId =
  | 'claude'
  | 'codex'
  | 'gemini'
  | 'omp'
  | 'opencode'
  | 'sdk';

export interface ConnectGeneratorInput {
  authKind: ConnectAuthKind;
  client: ConnectClientId;
  proxyOrigin: string;
  adminOrigin?: string;
  federation: {
    authMode: UserAuthMode;
    profileName: string;
    configPath: string;
    issuer: FederationIssuer | null;
    rule: FederationRule | null;
    cfAppUrl: string;
    oidcClientId: string;
    assertionFilePath: string;
  };
}

export interface ConnectSnippet {
  id: string;
  title: string;
  subtitle: string;
  code: string;
}

export interface ProviderEndpointRow {
  provider: 'Anthropic' | 'OpenAI' | 'Gemini' | 'xAI';
  baseUrl: string;
  authHeaders: string;
  notes: string;
}

export function buildProviderEndpointRows(
  proxyOrigin: string,
): ProviderEndpointRow[] {
  const origin = normalizeBaseUrl(proxyOrigin, 'https://proxy.example.com');
  return [
    {
      provider: 'Anthropic',
      baseUrl: `${origin}/anthropic`,
      authHeaders: 'Authorization: Bearer or x-api-key',
      notes: 'Messages (/v1/messages), count_tokens; /v1/models check.',
    },
    {
      provider: 'OpenAI',
      baseUrl: `${origin}/openai/v1 (Codex: /openai/backend-api/codex)`,
      authHeaders: 'Authorization: Bearer (or x-api-key)',
      notes:
        'Responses HTTP + WebSocket; Codex catalog uses ?client_version=...',
    },
    {
      provider: 'Gemini',
      baseUrl: `${origin}/gemini`,
      authHeaders: 'x-goog-api-key or Authorization: Bearer',
      notes: 'v1beta generateContent/countTokens, /v1/models, /gemini/ws.',
    },
    {
      provider: 'xAI',
      baseUrl: `${origin}/xai/v1`,
      authHeaders: 'Authorization: Bearer (or x-api-key)',
      notes:
        'Responses HTTP + WebSocket (/xai/v1/responses), Chat Completions, Images, Audio/TTS, Videos.',
    },
  ];
}

function unixShellConfigExpr(configPath: string): string {
  if (configPath === '$HOME/.config/cc-lb-auth/config.toml') {
    return '"$HOME/.config/cc-lb-auth/config.toml"';
  }
  if (configPath.startsWith('$HOME/')) {
    const rel = configPath.slice('$HOME/'.length);
    if (/^[A-Za-z0-9._/-]+$/.test(rel)) return `"$HOME/${rel}"`;
    return `"$HOME/"${shellSingleQuote(rel)}`;
  }
  return shellSingleQuote(configPath);
}

function buildFederationPrepSteps(input: ConnectGeneratorInput): {
  contextLines: string[];
  setupSteps: string[];
  tokenCmd: string;
  statusCmd: string;
  configToml: string;
} {
  const origin = normalizeBaseUrl(
    input.proxyOrigin,
    'https://proxy.example.com',
  );
  const issuerLabel = input.federation.issuer
    ? `${input.federation.issuer.name} (${input.federation.issuer.issuer_url})`
    : 'configured federation issuer';
  const automaticRuleSelection =
    'the server picks the single most specific matching rule and denies access if it cannot pick one';
  const ruleLabel = input.federation.rule
    ? `${input.federation.rule.name} (${input.federation.rule.id})`
    : `Automatic (${automaticRuleSelection})`;

  if (input.federation.authMode === 'proxy_header') {
    const headerName =
      input.federation.issuer?.proxy_header?.trim() ||
      'cf-access-jwt-assertion';
    return {
      contextLines: [
        `- Proxy Origin: \`${origin}\``,
        `- Authentication: Direct IAP proxy header (\`${headerName}\`, Zero-CLI — no \`cc-lb-auth\` or static key required)`,
        `- Issuer: ${issuerLabel} · Rule matching: Automatic (${automaticRuleSelection})`,
      ],
      setupSteps: [
        `1. Confirm requests to \`${origin}\` traverse your IAP / WARP tunnel so upstream injects \`${headerName}\`.`,
      ],
      tokenCmd: '',
      statusCmd: '',
      configToml: '',
    };
  }

  const profileName = normalizeProfileName(input.federation.profileName);
  const profileKey = tomlKey(profileName);
  const configPath = normalizeUnixConfigPath(input.federation.configPath);
  const cfgExpr = unixShellConfigExpr(configPath);
  const fedInput: UserOnboardingInput = {
    proxyUrl: origin,
    authMode: input.federation.authMode,
    profileName,
    configPath,
    issuer: input.federation.issuer,
    rule: input.federation.rule,
    cfAppUrl: input.federation.cfAppUrl,
    oidcClientId: input.federation.oidcClientId,
    assertionFilePath: input.federation.assertionFilePath,
  };
  const configToml = buildAuthCliConfigToml(fedInput).trimEnd();
  const tokenCmd = `cc-lb-auth token --config ${cfgExpr} --profile ${shellSingleQuote(profileName)}`;
  const statusCmd = `cc-lb-auth status --config ${cfgExpr} --profile ${shellSingleQuote(profileName)}`;

  const loginStep =
    input.federation.authMode === 'oidc'
      ? `3. Run \`cc-lb-auth login --config ${cfgExpr} --profile ${shellSingleQuote(profileName)}\` once (pass \`--device-code\` on headless hosts), then verify \`${tokenCmd} >/dev/null && ${statusCmd}\` without printing tokens.`
      : input.federation.authMode === 'cloudflare_access'
        ? `3. Verify Cloudflare Access session (\`cloudflared access login\` if needed), then test \`${tokenCmd} >/dev/null && ${statusCmd}\` without printing tokens.`
        : `3. Confirm \`${input.federation.assertionFilePath || '/var/run/secrets/oidc/token'}\` exists as a regular file (symlinked Kubernetes projected token and Secret mounts are fine), then verify \`${tokenCmd} >/dev/null && ${statusCmd}\` without printing tokens.`;

  return {
    contextLines: [
      `- Proxy Origin: \`${origin}\``,
      `- Authentication: Federated short-lived JWT via \`cc-lb-auth\` (\`${input.federation.authMode}\`)`,
      `- Issuer: ${issuerLabel} · Rule: ${ruleLabel}`,
      `- \`cc-lb-auth\` config: \`${configPath}\` · Profile: \`${profileName}\``,
    ],
    setupSteps: [
      '1. Ensure `cc-lb-auth` is installed (`command -v cc-lb-auth`); if missing, download `https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh` (or `install-auth.ps1` on Windows) to a temp file, run it, remove the temp file, or build via `cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked`.',
      `2. Write or merge \`[profiles.${profileKey}]\` into \`${configPath}\` safely (refuse symlinks, stage at \`0600\`, preserve existing unrelated profiles):\n\`\`\`toml\n${configToml}\n\`\`\``,
      loginStep,
    ],
    tokenCmd,
    statusCmd,
    configToml,
  };
}

function buildStaticKeyPrepSteps(
  origin: string,
  adminOrigin?: string,
): {
  contextLines: string[];
  setupSteps: string[];
  keyReadExpr: string;
} {
  const adminUrl = normalizeBaseUrl(
    adminOrigin || origin,
    'https://admin.example.com',
  );
  return {
    contextLines: [
      `- Proxy Origin: \`${origin}\``,
      '- Authentication: Static proxy key (`sk-cclb-...` stored at `"$HOME/.config/cc-lb/proxy-key"`, mode `0600`)',
    ],
    setupSteps: [
      `1. Check whether \`"$HOME/.config/cc-lb/proxy-key"\` exists as a non-symlink, non-empty regular file (\`chmod 600\`). If missing or empty, **STOP here** without asking for the secret in chat; instruct me to:\n   - Issue a proxy key at \`${adminUrl}/principals\` (create a principal first if none exists)\n   - Run this exact command in a terminal so the key is saved with \`0600\` and never echoed:\n     \`umask 077 && mkdir -p "$HOME/.config/cc-lb" && read -rsp 'Paste cc-lb proxy key: ' K && echo && printf '%s' "$K" > "$HOME/.config/cc-lb/proxy-key" && unset K\``,
    ],
    keyReadExpr: '$(cat "$HOME/.config/cc-lb/proxy-key")',
  };
}

function buildClientPathsAndMergeBlock(
  input: ConnectGeneratorInput,
  tokenCommand: string | null,
): {
  providerPaths: string[];
  mergeInstructions: string[];
  verifyCommand: string;
} {
  const origin = normalizeBaseUrl(
    input.proxyOrigin,
    'https://proxy.example.com',
  );
  const anthropicUrl = `${origin}/anthropic`;
  const openaiV1Url = `${origin}/openai/v1`;
  const codexBackendUrl = `${origin}/openai/backend-api/codex`;
  const codexOmpUrl = `${origin}/openai/backend-api`;
  const geminiUrl = `${origin}/gemini`;
  const xaiUrl = `${origin}/xai/v1`;

  const isProxyHeader =
    input.authKind === 'federation' &&
    input.federation.authMode === 'proxy_header';
  const helperCmd = tokenCommand ?? 'cat "$HOME/.config/cc-lb/proxy-key"';
  const credExpr = isProxyHeader
    ? 'warp'
    : tokenCommand
      ? `$(${tokenCommand})`
      : '$(cat "$HOME/.config/cc-lb/proxy-key")';
  const verifyAuthHeaderFlag = isProxyHeader
    ? '-H "x-api-key: warp"'
    : '-H "Authorization: Bearer $TOKEN"';
  const verifyGeminiHeaderFlag = isProxyHeader
    ? '-H "x-goog-api-key: warp"'
    : '-H "x-goog-api-key: $TOKEN"';
  const credAssignment = isProxyHeader ? null : `TOKEN="${credExpr}"`;
  const ompApiKeyValue = isProxyHeader ? 'warp' : `!${helperCmd}`;

  function buildSingleVerifyCommand(curlArgs: string): string {
    const prefix = credAssignment ? `${credAssignment} && ` : '';
    return `( ${prefix}r=$(curl -sS -o /dev/null -w '%{http_code} %{content_type}' ${curlArgs}) && case "$r" in "200 application/json"*) echo "OK" ;; *) echo "Unexpected response: $r" >&2; exit 1 ;; esac )`;
  }

  function buildMultiVerifyCommand(curlArgLines: readonly string[]): string {
    const lines = [
      '(',
      '  cclb_check() { r=$(curl -sS -o /dev/null -w \'%{http_code} %{content_type}\' "$@") || return 1; case "$r" in "200 application/json"*) return 0 ;; *) echo "Unexpected response: $r" >&2; return 1 ;; esac; }',
      ...(credAssignment ? [`  ${credAssignment}`] : []),
      ...curlArgLines.map((args, idx) =>
        idx === curlArgLines.length - 1
          ? `  cclb_check ${args} && echo "OK"`
          : `  cclb_check ${args} && \\`,
      ),
      ')',
    ];
    return lines.join('\n');
  }

  switch (input.client) {
    case 'claude':
      return {
        providerPaths: [
          `- Anthropic base URL: \`${anthropicUrl}\` (never bare \`${origin}\`; unprefixed \`/v1/models\` returns 404)`,
        ],
        mergeInstructions: isProxyHeader
          ? [
              `Merge into \`~/.claude/settings.json\` WITHOUT overwriting unrelated settings:`,
              `- Set \`"env"."ANTHROPIC_BASE_URL"\` to \`${JSON.stringify(anthropicUrl)}\``,
              `- Set \`"env"."ANTHROPIC_API_KEY"\` to \`"warp"\` (placeholder key; omit \`apiKeyHelper\` — the IAP / WARP proxy supplies the identity header).`,
            ]
          : [
              `Merge into \`~/.claude/settings.json\` WITHOUT overwriting unrelated settings:`,
              `- Set \`"apiKeyHelper"\` to \`${JSON.stringify(helperCmd)}\` (uses \`"$HOME"\` so it resolves cleanly across subshells)`,
              `- Set \`"env"."ANTHROPIC_BASE_URL"\` to \`${JSON.stringify(anthropicUrl)}\``,
              `- Do NOT export a conflicting \`ANTHROPIC_API_KEY\` in shell rc files; clear it if present so \`apiKeyHelper\` takes precedence cleanly.`,
            ],
        verifyCommand: buildSingleVerifyCommand(
          `${verifyAuthHeaderFlag} -H "anthropic-version: 2023-06-01" ${shellSingleQuote(`${anthropicUrl}/v1/models`)}`,
        ),
      };

    case 'codex':
      return {
        providerPaths: [
          `- Codex native Responses base URL: \`${codexBackendUrl}\` (recommended for Codex CLI; catalog \`${codexBackendUrl}/models\`, realtime WS \`${codexBackendUrl}/realtime\`)`,
          `- Public OpenAI Responses alternative (API-key compatible): \`${openaiV1Url}\``,
        ],
        mergeInstructions: [
          `Merge into \`~/.codex/config.toml\` WITHOUT deleting existing \`[hooks.*]\`, \`[tui]\`, or \`[projects.*]\` entries (do NOT name the provider \`openai\` or \`ollama\`—those are reserved by Codex):`,
          `\`\`\`toml`,
          `model_provider = "cclb"`,
          `experimental_realtime_ws_base_url = ${tomlQuote(`${codexBackendUrl}/realtime`)}`,
          ``,
          `[features]`,
          `standalone_web_search = true`,
          ``,
          `[model_providers.cclb]`,
          `name = "OpenAI"`,
          `base_url = ${tomlQuote(codexBackendUrl)}`,
          `model_catalog_url = ${tomlQuote(`${codexBackendUrl}/models`)}`,
          `env_key = "CC_LB_PROXY_KEY"`,
          `wire_api = "responses"`,
          `supports_websockets = true`,
          `supports_standalone_web_search = true`,
          ``,
          `[model_providers.cclb.capabilities]`,
          `external_web_access = true`,
          `remote_compaction = "v2"`,
          ``,
          `[model_providers.cclb.http_headers]`,
          `x-openai-actor-authorization = "cclb"`,
          `\`\`\``,
          `- Ensure the shell/wrapper launching \`codex\` exports \`export CC_LB_PROXY_KEY="${credExpr}"\` (keep it out of \`config.toml\`; \`OPENAI_BASE_URL\` is ignored by Codex).`,
        ],
        verifyCommand: buildSingleVerifyCommand(
          `${verifyAuthHeaderFlag} -H "x-openai-actor-authorization: cclb" ${shellSingleQuote(`${codexBackendUrl}/models?client_version=0.100.0`)}`,
        ),
      };

    case 'gemini':
      return {
        providerPaths: [
          `- Gemini HTTP base URL: \`${geminiUrl}\` (serves \`/gemini/v1beta/models/...\`, \`/gemini/v1/models\`, WS \`/gemini/ws/...\`)`,
        ],
        mergeInstructions: [
          `Configure Gemini CLI environment exports (do NOT embed static keys in dotfiles; load dynamically at shell startup):`,
          `- \`export GOOGLE_GEMINI_BASE_URL=${shellSingleQuote(geminiUrl)}\` (note: variable name is \`GOOGLE_GEMINI_BASE_URL\`, not \`GEMINI_API_BASE_URL\`)`,
          `- \`export GEMINI_API_KEY="${credExpr}"\` (cc-lb accepts both static keys and federated Ed25519 JWTs via \`x-goog-api-key\` / \`Authorization: Bearer\`).`,
        ],
        verifyCommand: buildSingleVerifyCommand(
          `${verifyGeminiHeaderFlag} ${shellSingleQuote(`${geminiUrl}/v1beta/models`)}`,
        ),
      };

    case 'omp':
      return {
        providerPaths: [
          `- Anthropic override path: \`${anthropicUrl}\` (with \`compat.replayUnsignedThinking: false\` + \`serverSideFallback: true\`)`,
          `- OpenAI Codex override path: \`${codexOmpUrl}\` (\`auth: apiKey\`, \`api: openai-codex-responses\`)`,
          `- OpenAI public v1 path: \`${openaiV1Url}\` (\`api: openai-responses\`)`,
          `- Gemini path: \`${geminiUrl}\``,
          `- xAI (Grok) path: \`${xaiUrl}\` (\`api: openai-responses\`; built-in \`xai-oauth\` override also needs \`auth: apiKey\`)`,
        ],
        mergeInstructions: [
          isProxyHeader
            ? `Merge provider overrides into \`~/.omp/agent/models.yml\` WITHOUT deleting unrelated entries, using placeholder key \`"warp"\` (IAP proxy injects the identity header):`
            : `Merge provider overrides into \`~/.omp/agent/models.yml\` WITHOUT deleting unrelated entries, using command-backed credentials (\`!...\`) with \`"$HOME"\` so oh-my-pi never persists raw secrets:`,
          `\`\`\`yaml`,
          `providers:`,
          `  anthropic:`,
          `    baseUrl: ${tomlQuote(anthropicUrl)}`,
          `    apiKey: ${tomlQuote(ompApiKeyValue)}`,
          `    compat:`,
          `      replayUnsignedThinking: false`,
          `    serverSideFallback: true`,
          `  openai-codex:`,
          `    baseUrl: ${tomlQuote(codexOmpUrl)}`,
          `    apiKey: ${tomlQuote(ompApiKeyValue)}`,
          `    auth: apiKey`,
          `    api: openai-codex-responses`,
          `  openai:`,
          `    baseUrl: ${tomlQuote(openaiV1Url)}`,
          `    apiKey: ${tomlQuote(ompApiKeyValue)}`,
          `    api: openai-responses`,
          `  google:`,
          `    baseUrl: ${tomlQuote(geminiUrl)}`,
          `    apiKey: ${tomlQuote(ompApiKeyValue)}`,
          `  xai:`,
          `    baseUrl: ${tomlQuote(xaiUrl)}`,
          `    apiKey: ${tomlQuote(ompApiKeyValue)}`,
          `    api: openai-responses`,
          `  xai-oauth:`,
          `    baseUrl: ${tomlQuote(xaiUrl)}`,
          `    apiKey: ${tomlQuote(ompApiKeyValue)}`,
          `    auth: apiKey`,
          `    api: openai-responses`,
          `\`\`\``,
        ],
        verifyCommand: buildMultiVerifyCommand([
          `${verifyAuthHeaderFlag} -H "anthropic-version: 2023-06-01" ${shellSingleQuote(`${anthropicUrl}/v1/models`)}`,
          `${verifyAuthHeaderFlag} ${shellSingleQuote(`${openaiV1Url}/models`)}`,
          `${verifyAuthHeaderFlag} -H "x-openai-actor-authorization: cclb" ${shellSingleQuote(`${codexBackendUrl}/models?client_version=0.100.0`)}`,
          `${verifyAuthHeaderFlag} ${shellSingleQuote(`${geminiUrl}/v1/models`)}`,
          `${verifyAuthHeaderFlag} ${shellSingleQuote(`${xaiUrl}/models`)}`,
        ]),
      };

    case 'opencode':
      return {
        providerPaths: [
          `- Anthropic baseURL: \`${anthropicUrl}\``,
          `- OpenAI baseURL: \`${openaiV1Url}\``,
          `- Gemini baseURL: \`${geminiUrl}\``,
          `- xAI (Grok) baseURL: \`${xaiUrl}\``,
        ],
        mergeInstructions: [
          `Merge provider definitions into \`~/.config/opencode/opencode.json\` using \`{env:CC_LB_PROXY_KEY}\` (never embed plaintext secrets):`,
          `\`\`\`json`,
          JSON.stringify(
            {
              $schema: 'https://opencode.ai/config.json',
              provider: {
                anthropic: {
                  options: {
                    baseURL: anthropicUrl,
                    apiKey: '{env:CC_LB_PROXY_KEY}',
                  },
                },
                openai: {
                  options: {
                    baseURL: openaiV1Url,
                    apiKey: '{env:CC_LB_PROXY_KEY}',
                  },
                },
                google: {
                  options: {
                    baseURL: geminiUrl,
                    apiKey: '{env:CC_LB_PROXY_KEY}',
                  },
                },
                xai: {
                  options: {
                    baseURL: xaiUrl,
                    apiKey: '{env:CC_LB_PROXY_KEY}',
                  },
                },
              },
            },
            null,
            2,
          ),
          `\`\`\``,
          `Ensure the launch environment exports \`export CC_LB_PROXY_KEY="${credExpr}"\`.`,
        ],
        verifyCommand: buildMultiVerifyCommand([
          `${verifyAuthHeaderFlag} -H "anthropic-version: 2023-06-01" ${shellSingleQuote(`${anthropicUrl}/v1/models`)}`,
          `${verifyAuthHeaderFlag} ${shellSingleQuote(`${xaiUrl}/models`)}`,
        ]),
      };

    case 'sdk':
      return {
        providerPaths: [
          `- Anthropic SDK: \`ANTHROPIC_BASE_URL=${anthropicUrl}\` (\`Authorization: Bearer\` or \`x-api-key\`)`,
          `- OpenAI SDK: \`OPENAI_BASE_URL=${openaiV1Url}\` (\`Authorization: Bearer\`)`,
          `- Google Gemini SDK: \`GOOGLE_GEMINI_BASE_URL=${geminiUrl}\` (\`x-goog-api-key\` or \`Authorization: Bearer\`)`,
          `- xAI (OpenAI-compatible) SDK: \`base_url=${xaiUrl}\` (\`Authorization: Bearer\`)`,
        ],
        mergeInstructions: isProxyHeader
          ? [
              `Update the project's \`.env\` / SDK client configuration with explicit provider paths (unprefixed \`/v1/models\` and xAI calls without \`/xai/v1\` return 404):`,
              `- Use placeholder key \`warp\` (\`ANTHROPIC_API_KEY=warp\`, \`OPENAI_API_KEY=warp\`, \`GEMINI_API_KEY=warp\`, \`XAI_API_KEY=warp\`); the IAP / WARP reverse proxy supplies the identity header.`,
            ]
          : [
              `Update the project's \`.env\` / SDK client configuration with explicit provider paths (unprefixed \`/v1/models\` and xAI calls without \`/xai/v1\` return 404):`,
              `- Load credentials dynamically via \`${helperCmd}\` rather than hardcoding secrets.`,
            ],
        verifyCommand: buildMultiVerifyCommand([
          `${verifyAuthHeaderFlag} -H "anthropic-version: 2023-06-01" ${shellSingleQuote(`${anthropicUrl}/v1/models`)}`,
          `${verifyAuthHeaderFlag} ${shellSingleQuote(`${openaiV1Url}/models`)}`,
          `${verifyGeminiHeaderFlag} ${shellSingleQuote(`${geminiUrl}/v1beta/models`)}`,
          `${verifyAuthHeaderFlag} ${shellSingleQuote(`${xaiUrl}/models`)}`,
        ]),
      };
  }
}

export function buildConnectAgentPrompt(input: ConnectGeneratorInput): string {
  const origin = normalizeBaseUrl(
    input.proxyOrigin,
    'https://proxy.example.com',
  );
  const prep =
    input.authKind === 'federation'
      ? buildFederationPrepSteps(input)
      : buildStaticKeyPrepSteps(origin, input.adminOrigin);
  const tokenCmd = 'tokenCmd' in prep ? prep.tokenCmd : null;
  const { providerPaths, mergeInstructions, verifyCommand } =
    buildClientPathsAndMergeBlock(input, tokenCmd);

  const clientStepNum = prep.setupSteps.length + 1;
  const verifyStepNum = clientStepNum + 1;

  const clientTitleMap: Record<ConnectClientId, string> = {
    claude: 'Claude Code',
    codex: 'Codex CLI',
    gemini: 'Gemini CLI',
    omp: 'oh-my-pi',
    opencode: 'OpenCode',
    sdk: 'Anthropic / OpenAI / Gemini / xAI SDKs',
  };

  return [
    `Configure ${clientTitleMap[input.client]} on this workstation to connect to cc-lb.`,
    '',
    'Target cc-lb context:',
    ...prep.contextLines,
    ...providerPaths,
    '',
    'Steps:',
    ...prep.setupSteps,
    `${clientStepNum}. ${mergeInstructions.join('\n   ')}`,
    `${verifyStepNum}. Verify connectivity with 0 generation tokens (must exit 0 without printing credentials):`,
    '```sh',
    verifyCommand,
    '```',
    '',
    'Report which files were updated and whether verification passed.',
  ].join('\n');
}

export function buildConnectManualSnippets(
  input: ConnectGeneratorInput,
): ConnectSnippet[] {
  const origin = normalizeBaseUrl(
    input.proxyOrigin,
    'https://proxy.example.com',
  );
  const snippets: ConnectSnippet[] = [];

  const isProxyHeader =
    input.authKind === 'federation' &&
    input.federation.authMode === 'proxy_header';

  let helperCmd = 'cat "$HOME/.config/cc-lb/proxy-key"';
  let credExpr = isProxyHeader
    ? 'warp'
    : '$(cat "$HOME/.config/cc-lb/proxy-key")';

  if (input.authKind === 'federation' && !isProxyHeader) {
    const profileName = normalizeProfileName(input.federation.profileName);
    const configPath = normalizeUnixConfigPath(input.federation.configPath);
    const cfgExpr = unixShellConfigExpr(configPath);
    const fedInput: UserOnboardingInput = {
      proxyUrl: origin,
      authMode: input.federation.authMode,
      profileName,
      configPath,
      issuer: input.federation.issuer,
      rule: input.federation.rule,
      cfAppUrl: input.federation.cfAppUrl,
      oidcClientId: input.federation.oidcClientId,
      assertionFilePath: input.federation.assertionFilePath,
    };
    const install = buildInstallCommands();
    helperCmd = `cc-lb-auth token --config ${cfgExpr} --profile ${shellSingleQuote(profileName)}`;
    credExpr = `$(${helperCmd})`;

    snippets.push({
      id: 'install-auth',
      title: '1. Install cc-lb-auth CLI (macOS / Linux)',
      subtitle: 'Installs verified cc-lb-auth into ~/.local/bin.',
      code: install.unix,
    });
    snippets.push({
      id: 'auth-toml',
      title: `2. ${configPath} (chmod 600)`,
      subtitle: `Profile [${tomlKey(profileName)}] for ${input.federation.authMode} — creates atomically if absent or preserves existing profiles with a non-destructive merge block.`,
      code: buildUnixAuthConfigSnippetCode(fedInput),
    });
  } else if (input.authKind !== 'federation') {
    snippets.push({
      id: 'save-static-key',
      title: '1. Store proxy key safely (chmod 600)',
      subtitle: 'Reads key once without echoing into shell history.',
      code: [
        'umask 077 && mkdir -p "$HOME/.config/cc-lb"',
        'read -rsp "Paste cc-lb proxy key: " K && echo && printf "%s" "$K" > "$HOME/.config/cc-lb/proxy-key" && unset K',
      ].join('\n'),
    });
  }

  const { mergeInstructions, verifyCommand } = buildClientPathsAndMergeBlock(
    input,
    input.authKind === 'federation' && !isProxyHeader ? helperCmd : null,
  );
  const stepNum = snippets.length + 1;
  const codexBackendUrl = `${origin}/openai/backend-api/codex`;

  if (input.client === 'claude') {
    snippets.push({
      id: 'claude-json',
      title: `${stepNum}. ~/.claude/settings.json`,
      subtitle: `Anthropic endpoint ${origin}/anthropic (verified with Claude Code).`,
      code: JSON.stringify(
        isProxyHeader
          ? {
              env: {
                ANTHROPIC_BASE_URL: `${origin}/anthropic`,
                ANTHROPIC_API_KEY: 'warp',
              },
            }
          : {
              apiKeyHelper: helperCmd,
              env: { ANTHROPIC_BASE_URL: `${origin}/anthropic` },
            },
        null,
        2,
      ),
    });
  } else if (input.client === 'codex') {
    snippets.push({
      id: 'codex-toml',
      title: `${stepNum}. ~/.codex/config.toml`,
      subtitle: `Nix-aligned Codex provider block (${codexBackendUrl}).`,
      code: [
        'model_provider = "cclb"',
        `experimental_realtime_ws_base_url = ${tomlQuote(`${codexBackendUrl}/realtime`)}`,
        '',
        '[features]',
        'standalone_web_search = true',
        '',
        '[model_providers.cclb]',
        'name = "OpenAI"',
        `base_url = ${tomlQuote(codexBackendUrl)}`,
        `model_catalog_url = ${tomlQuote(`${codexBackendUrl}/models`)}`,
        'env_key = "CC_LB_PROXY_KEY"',
        'wire_api = "responses"',
        'supports_websockets = true',
        'supports_standalone_web_search = true',
        '',
        '[model_providers.cclb.capabilities]',
        'external_web_access = true',
        'remote_compaction = "v2"',
        '',
        '[model_providers.cclb.http_headers]',
        'x-openai-actor-authorization = "cclb"',
        '',
        '# Shell environment when launching codex:',
        `export CC_LB_PROXY_KEY="${credExpr}"`,
      ].join('\n'),
    });
  } else if (input.client === 'gemini') {
    snippets.push({
      id: 'gemini-env',
      title: `${stepNum}. Gemini CLI environment`,
      subtitle: `Gemini endpoint ${origin}/gemini.`,
      code: [
        `export GOOGLE_GEMINI_BASE_URL=${shellSingleQuote(`${origin}/gemini`)}`,
        `export GEMINI_API_KEY="${credExpr}"`,
      ].join('\n'),
    });
  } else {
    snippets.push({
      id: 'client-config',
      title: `${stepNum}. Client configuration (${input.client})`,
      subtitle: 'All provider paths verified against cc-lb ingress routes.',
      code: mergeInstructions.join('\n'),
    });
  }

  snippets.push({
    id: 'verify-zero-token',
    title: `${stepNum + 1}. 0-token endpoint check`,
    subtitle:
      'Confirms auth + exact provider path routing without spending tokens.',
    code: verifyCommand,
  });

  void psSingleQuote;
  return snippets;
}

/**
 * Validates a Proxy Origin URL for Static proxy keys. Unlike Federation
 * (`cc-lb-auth`), plain HTTP against LAN IPs or internal hosts is allowed
 * when operators connect over a private network without TLS.
 */
export function validateStaticProxyOrigin(
  raw: string,
  label: string,
): string | null {
  const trimmed = raw.trim();
  if (!trimmed) {
    return `${label} is required.`;
  }
  for (let i = 0; i < trimmed.length; i += 1) {
    const code = trimmed.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) {
      return `${label} must not contain control characters.`;
    }
  }
  if (/\s/.test(trimmed)) {
    return `${label} must not contain whitespace.`;
  }
  if (!/^https?:\/\/[^/]/i.test(trimmed) || trimmed.includes('\\')) {
    return `${label} must start with https:// or http://.`;
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return `${label} must be a valid URL (for example http://10.0.0.10:8080).`;
  }
  if (parsed.username || parsed.password) {
    return `${label} must not contain embedded URL credentials.`;
  }
  if (
    parsed.search ||
    parsed.hash ||
    trimmed.includes('?') ||
    trimmed.includes('#')
  ) {
    return `${label} must not include a query string or fragment.`;
  }
  const schemeSep = trimmed.indexOf('://');
  const pathStart = schemeSep === -1 ? -1 : trimmed.indexOf('/', schemeSep + 3);
  const rawPath = pathStart === -1 ? '' : trimmed.slice(pathStart);
  if (/[[\]{}]/.test(rawPath) || /[[\]{}]/.test(parsed.pathname)) {
    return `${label} path must not contain "[", "]", "{", or "}" brackets.`;
  }
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
    return `${label} must use https:// or http://.`;
  }
  return parsed.hostname ? null : `${label} URL is missing a hostname.`;
}
