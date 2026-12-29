import type { ConnectIssuer, ConnectRule } from '../../lib/api';
import {
  buildAuthCliConfigToml,
  buildInstallCommands,
  buildUnixAuthConfigSnippetCode,
  normalizeBaseUrl,
  normalizeProfileName,
  normalizeUnixConfigPath,
  shellSingleQuote,
  tomlKey,
  tomlQuote,
  type UserAuthMode,
  type UserOnboardingInput,
} from '../federation/setupGenerators';

export type ConnectAuthKind = 'federation' | 'static';
export type ConnectClientId =
  'claude' | 'codex' | 'gemini' | 'muse' | 'omp' | 'opencode' | 'sdk';

/** Stands for an address nobody has given yet, so nobody mistakes it for one. */
const OPEN_PROXY_URL = 'https://<your-cc-lb-host>';

export interface ConnectGeneratorInput {
  authKind: ConnectAuthKind;
  client: ConnectClientId;
  proxyOrigin: string;
  adminOrigin?: string;
  federation: {
    authMode: UserAuthMode;
    profileName: string;
    configPath: string;
    issuer: ConnectIssuer | null;
    rule: ConnectRule | null;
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
  provider: 'Anthropic' | 'OpenAI' | 'Gemini' | 'xAI' | 'Muse';
  baseUrl: string;
  authHeaders: string;
  notes: string;
}

export function buildProviderEndpointRows(
  proxyOrigin: string,
): ProviderEndpointRow[] {
  const origin = normalizeBaseUrl(proxyOrigin, OPEN_PROXY_URL);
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
    {
      provider: 'Muse',
      baseUrl: `${origin}/muse/v1 (Anthropic SDK: /muse)`,
      authHeaders: 'Authorization: Bearer or x-api-key',
      notes:
        'Responses, Messages, Chat Completions, Images, Videos, Files, Containers, 3D, ASR and voice WebSocket. Muse Code also calls /muse-code/* at the origin root.',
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
} {
  const origin = normalizeBaseUrl(input.proxyOrigin, OPEN_PROXY_URL);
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
  };
}

function buildStaticKeyPrepSteps(
  origin: string,
  adminOrigin?: string,
): {
  contextLines: string[];
  setupSteps: string[];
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
      `1. Check whether \`"$HOME/.config/cc-lb/proxy-key"\` exists as a non-symlink, non-empty regular file (\`chmod 600\`). If missing or empty, **STOP here** without asking for the secret in chat; instruct me to:\n   - Issue a proxy key at \`${adminUrl}/principals\` (create a principal first if none exists)\n   - Run this exact command in a terminal so the key is saved with \`0600\` and never echoed:\n     \`umask 077 && mkdir -p "$HOME/.config/cc-lb" && printf 'Paste cc-lb proxy key: ' && read -rs K && echo && printf '%s' "$K" > "$HOME/.config/cc-lb/proxy-key" && unset K\``,
    ],
  };
}

/**
 * How a client obtains its cc-lb credential.
 *
 * - `proxy_header`: the IAP / WARP proxy injects the identity header, so the
 *   client only needs the placeholder key `warp`.
 * - `command`: `helperCmd` prints the credential on stdout. Clients with a
 *   native credential helper run it themselves; `launchCmd` is the variant
 *   for clients that can only read an environment variable at startup.
 */
interface ClientCredential {
  mode: 'proxy_header' | 'command';
  federated: boolean;
  helperCmd: string;
  launchCmd: string;
  tokenTtlSecs: number | null;
}

const STATIC_KEY_HELPER = 'cat "$HOME/.config/cc-lb/proxy-key"';

function buildClientCredential(input: ConnectGeneratorInput): ClientCredential {
  if (input.authKind === 'federation') {
    if (input.federation.authMode === 'proxy_header') {
      return {
        mode: 'proxy_header',
        federated: true,
        helperCmd: '',
        launchCmd: '',
        tokenTtlSecs: null,
      };
    }
    const profile = shellSingleQuote(
      normalizeProfileName(input.federation.profileName),
    );
    const cfgExpr = unixShellConfigExpr(
      normalizeUnixConfigPath(input.federation.configPath),
    );
    return {
      mode: 'command',
      federated: true,
      helperCmd: `cc-lb-auth token --config ${cfgExpr} --profile ${profile}`,
      launchCmd: `cc-lb-auth token --force-refresh --config ${cfgExpr} --profile ${profile}`,
      tokenTtlSecs: input.federation.rule?.token_ttl_secs ?? null,
    };
  }
  return {
    mode: 'command',
    federated: false,
    helperCmd: STATIC_KEY_HELPER,
    launchCmd: STATIC_KEY_HELPER,
    tokenTtlSecs: null,
  };
}

/** One file or shell block the user merges to configure a client. */
interface ClientArtifact {
  id: string;
  title: string;
  subtitle: string;
  lang: 'json' | 'toml' | 'yaml' | 'sh' | 'ts' | 'python';
  code: string;
}

interface ClientSetup {
  providerPaths: string[];
  /** Prompt-only guidance placed before the artifacts. */
  instructions: string[];
  artifacts: ClientArtifact[];
  verifyCommand: string;
}

/**
 * Serializes a URL the way `Request.url` does (lowercase host, default port
 * dropped) so prefix checks against request URLs match.
 */
function serializedUrl(url: string): string {
  return URL.canParse(url) ? new URL(url).href : url;
}

function tokenLifetimeHint(cred: ClientCredential): string {
  return cred.tokenTtlSecs
    ? `the rule's token TTL (${cred.tokenTtlSecs}s)`
    : "the rule's token TTL";
}

function buildClientSetup(
  input: ConnectGeneratorInput,
  cred: ClientCredential,
): ClientSetup {
  const origin = normalizeBaseUrl(input.proxyOrigin, OPEN_PROXY_URL);
  const anthropicUrl = `${origin}/anthropic`;
  const openaiV1Url = `${origin}/openai/v1`;
  const codexBackendUrl = `${origin}/openai/backend-api/codex`;
  const codexOmpUrl = `${origin}/openai/backend-api`;
  const geminiUrl = `${origin}/gemini`;
  const xaiUrl = `${origin}/xai/v1`;
  const museUrl = `${origin}/muse/v1`;

  const isProxyHeader = cred.mode === 'proxy_header';
  const verifyAuthHeaderFlag = isProxyHeader
    ? '-H "x-api-key: warp"'
    : '-H "Authorization: Bearer $TOKEN"';
  const verifyGeminiHeaderFlag = isProxyHeader
    ? '-H "x-goog-api-key: warp"'
    : '-H "x-goog-api-key: $TOKEN"';
  const credAssignment = isProxyHeader ? null : `TOKEN="$(${cred.helperCmd})"`;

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
          ? `  cclb_check ${args} && echo "OK" || exit 1`
          : `  cclb_check ${args} && \\`,
      ),
      // Muse is optional, and a pool with only Muse Code subscriptions refuses
      // these clients by design. Report its state without failing the check.
      `  r=$(curl -sS -w '\\n%{http_code} %{content_type}' ${museModelsCheck})`,
      '  case "$r" in',
      '    *muse_subscription_requires_muse_code*) echo "Muse: Muse Code only; add a Muse API key upstream for this client" ;;',
      '    *) s=$(printf \'%s\\n\' "$r" | tail -n 1); case "$s" in "200 application/json"*) echo "Muse: OK" ;; *) echo "Muse: not available ($s)" ;; esac ;;',
      '  esac',
      ')',
    ];
    return lines.join('\n');
  }

  const anthropicModelsCheck = `${verifyAuthHeaderFlag} -H "anthropic-version: 2023-06-01" ${shellSingleQuote(`${anthropicUrl}/v1/models`)}`;
  const openaiModelsCheck = `${verifyAuthHeaderFlag} ${shellSingleQuote(`${openaiV1Url}/models`)}`;
  const codexModelsCheck = `${verifyAuthHeaderFlag} -H "x-openai-actor-authorization: cclb" ${shellSingleQuote(`${codexBackendUrl}/models?client_version=0.100.0`)}`;
  const geminiModelsCheck = `${verifyGeminiHeaderFlag} ${shellSingleQuote(`${geminiUrl}/v1beta/models`)}`;
  const xaiModelsCheck = `${verifyAuthHeaderFlag} ${shellSingleQuote(`${xaiUrl}/models`)}`;
  const museModelsCheck = `${verifyAuthHeaderFlag} ${shellSingleQuote(`${museUrl}/models`)}`;

  switch (input.client) {
    case 'claude':
      return {
        providerPaths: [
          `- Anthropic base URL: \`${anthropicUrl}\` (never bare \`${origin}\`; unprefixed \`/v1/models\` returns 404)`,
        ],
        instructions: isProxyHeader
          ? [
              'Set the placeholder key `warp` and omit `apiKeyHelper`; the IAP / WARP proxy supplies the identity header.',
            ]
          : [
              `Claude Code runs \`apiKeyHelper\` natively and sends its output as \`x-api-key\` / \`Authorization: Bearer\`; it re-runs the helper after 5 minutes, once a cached JWT has expired, and on HTTP 401.`,
              'Remove `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` from the settings `env` block and from shell rc files: either one takes precedence over `apiKeyHelper` and disables it.',
            ],
        artifacts: [
          {
            id: 'claude-json',
            title: '~/.claude/settings.json',
            subtitle: isProxyHeader
              ? 'Merge without overwriting unrelated settings. Placeholder key; the proxy injects identity.'
              : 'Merge without overwriting unrelated settings, and remove ANTHROPIC_API_KEY / ANTHROPIC_AUTH_TOKEN from env and shell rc files (either disables apiKeyHelper). Claude Code re-runs the helper on expiry or 401.',
            lang: 'json',
            code: JSON.stringify(
              isProxyHeader
                ? {
                    env: {
                      ANTHROPIC_BASE_URL: anthropicUrl,
                      ANTHROPIC_API_KEY: 'warp',
                    },
                  }
                : {
                    apiKeyHelper: cred.helperCmd,
                    env: { ANTHROPIC_BASE_URL: anthropicUrl },
                  },
              null,
              2,
            ),
          },
        ],
        verifyCommand: buildSingleVerifyCommand(anthropicModelsCheck),
      };

    case 'codex':
      return {
        providerPaths: [
          `- Codex native Responses base URL: \`${codexBackendUrl}\` (recommended for Codex CLI; catalog \`${codexBackendUrl}/models\`, realtime WS \`${codexBackendUrl}/realtime\`)`,
          `- Public OpenAI Responses alternative (API-key compatible): \`${openaiV1Url}\``,
        ],
        instructions: [
          'Merge into the user-level `~/.codex/config.toml` (Codex ignores `model_providers` in project config) WITHOUT deleting existing `[hooks.*]`, `[tui]`, or `[projects.*]` entries. Do NOT name the provider `openai` or `ollama`; those are reserved by Codex.',
          isProxyHeader
            ? 'Export `CC_LB_PROXY_KEY=warp` in the shell that launches `codex`; the IAP / WARP proxy supplies the identity header.'
            : 'Codex runs `[model_providers.cclb.auth]` natively and sends its output as `Authorization: Bearer`. It re-runs the command every `refresh_interval_ms` and once on HTTP 401, including before reconnecting the Responses WebSocket. `args` are not shell-expanded, so the command goes through `/bin/sh -c`. Do not also set `env_key` or `experimental_bearer_token` (Codex rejects the combination), and remove any `CC_LB_PROXY_KEY` export.',
        ],
        artifacts: [
          {
            id: 'codex-toml',
            title: '~/.codex/config.toml',
            subtitle: isProxyHeader
              ? `Codex provider block (${codexBackendUrl}) with the placeholder key.`
              : 'Replace any existing [model_providers.cclb] block: remove env_key, experimental_bearer_token, and the CC_LB_PROXY_KEY export, because Codex refuses to start when they are combined with auth. Codex re-runs the auth command on a timer and on 401.',
            lang: 'toml',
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
              ...(isProxyHeader ? ['env_key = "CC_LB_PROXY_KEY"'] : []),
              'wire_api = "responses"',
              'supports_websockets = true',
              'supports_standalone_web_search = true',
              ...(isProxyHeader
                ? []
                : [
                    '',
                    '[model_providers.cclb.auth]',
                    'command = "/bin/sh"',
                    `args = ["-c", ${tomlQuote(cred.helperCmd)}]`,
                    'timeout_ms = 15000',
                    'refresh_interval_ms = 60000',
                  ]),
              '',
              '[model_providers.cclb.capabilities]',
              'external_web_access = true',
              'remote_compaction = "v2"',
              '',
              '[model_providers.cclb.http_headers]',
              'x-openai-actor-authorization = "cclb"',
              ...(isProxyHeader
                ? [
                    '',
                    '# Shell environment when launching codex:',
                    '# export CC_LB_PROXY_KEY="warp"',
                  ]
                : []),
            ].join('\n'),
          },
        ],
        verifyCommand: buildSingleVerifyCommand(codexModelsCheck),
      };

    case 'gemini': {
      const keyExpr = isProxyHeader ? 'warp' : `$(${cred.launchCmd})`;
      return {
        providerPaths: [
          `- Gemini HTTP base URL: \`${geminiUrl}\` (serves \`/gemini/v1beta/models/...\`, \`/gemini/v1/models\`, WS \`/gemini/ws/...\`)`,
        ],
        instructions: [
          'Gemini CLI has no credential-helper setting: it reads `GEMINI_API_KEY` once at startup and never re-reads it. Do not export the key globally; add a `gemini` shell function to the user’s shell rc file so each launch reads a current credential, and set `security.auth.selectedType` to `gemini-api-key` (headless runs otherwise fail with "Invalid auth method selected").',
          ...(cred.federated && !isProxyHeader
            ? [
                `The function mints a fresh token per launch (\`--force-refresh\`). A session that outlives ${tokenLifetimeHint(cred)} starts failing with HTTP 401; restart Gemini CLI to continue.`,
              ]
            : []),
        ],
        artifacts: [
          {
            id: 'gemini-settings',
            title: '~/.gemini/settings.json',
            subtitle: 'Merge without overwriting unrelated settings.',
            lang: 'json',
            code: JSON.stringify(
              { security: { auth: { selectedType: 'gemini-api-key' } } },
              null,
              2,
            ),
          },
          {
            id: 'gemini-env',
            title: 'Shell rc (~/.zshrc or ~/.bashrc)',
            subtitle:
              cred.federated && !isProxyHeader
                ? 'Gemini CLI has no credential helper; this reads a fresh token at each launch. Restart sessions that outlive the token TTL.'
                : `Gemini endpoint ${geminiUrl}; the key is read at each launch.`,
            lang: 'sh',
            code: [
              'gemini() {',
              `  GOOGLE_GEMINI_BASE_URL=${shellSingleQuote(geminiUrl)} \\`,
              `  GEMINI_API_KEY="${keyExpr}" \\`,
              '  command gemini "$@"',
              '}',
            ].join('\n'),
          },
        ],
        verifyCommand: buildSingleVerifyCommand(geminiModelsCheck),
      };
    }

    case 'muse': {
      const command = isProxyHeader ? 'printf %s warp' : cred.helperCmd;
      const settings = {
        schema_version: 1,
        provider: 'meta',
        endpoint_transport: {
          base_url: museUrl,
          auth: 'command',
          bearer_command: ['/bin/sh', '-c', command],
          // Federated tokens can expire before the default 3000 s refresh.
          ...(cred.federated && !isProxyHeader
            ? { bearer_refresh_secs: 300 }
            : {}),
        },
      };
      // A pool with only Muse Code subscriptions refuses curl by design. That
      // answer still proves the origin, the path and the cc-lb credential.
      const verifyCommand = [
        '(',
        ...(credAssignment ? [`  ${credAssignment}`] : []),
        `  r=$(curl -sS -w '\\n%{http_code} %{content_type}' ${museModelsCheck}) || exit 1`,
        '  case "$(printf \'%s\\n\' "$r" | tail -n 1)" in',
        '    "200 application/json"*) echo "OK" ;;',
        '    *) case "$r" in',
        '      *muse_subscription_requires_muse_code*) echo "OK: connected; this pool serves Muse Code only" ;;',
        '      *) echo "Unexpected response: $(printf \'%s\\n\' "$r" | tail -n 1)" >&2; exit 1 ;;',
        '    esac ;;',
        '  esac',
        ')',
      ].join('\n');
      return {
        providerPaths: [
          `- Muse base URL: \`${museUrl}\` (Muse Code also requests \`${origin}/muse-code/*\` at the origin root)`,
        ],
        instructions: [
          'Merge into the user-level `~/.config/muse/settings.json` (or `$XDG_CONFIG_HOME/muse/settings.json`) WITHOUT deleting unrelated settings. Muse Code ignores `auth: "command"` in enterprise-managed configuration.',
          'Keep `auth: "command"`. Signing in with `muse login` and changing only `base_url` sends the key Meta issued to that account, not a cc-lb key, so cc-lb rejects it.',
          isProxyHeader
            ? 'The command prints the placeholder key `warp`; the IAP / WARP proxy supplies the identity header.'
            : 'Muse Code runs `bearer_command` on a schedule and once more after HTTP 401, and keeps the output in memory only. The command must print one token and nothing else.',
          'Restart Muse Code after saving. `muse usage` reports the account signed in on this machine, not the cc-lb pool.',
        ],
        artifacts: [
          {
            id: 'muse-settings',
            title: '~/.config/muse/settings.json',
            subtitle:
              'Merge without overwriting unrelated settings. Keep auth set to command: signing in and changing only base_url sends Meta’s key, not a cc-lb key.',
            lang: 'json',
            code: JSON.stringify(settings, null, 2),
          },
        ],
        verifyCommand,
      };
    }

    case 'omp': {
      const ompApiKey = tomlQuote(
        isProxyHeader ? 'warp' : `!${cred.helperCmd}`,
      );
      return {
        providerPaths: [
          `- Anthropic override path: \`${anthropicUrl}\` (with \`compat.replayUnsignedThinking: false\` + \`serverSideFallback: true\`)`,
          `- OpenAI Codex override path: \`${codexOmpUrl}\` (\`auth: apiKey\`, \`api: openai-codex-responses\`)`,
          `- OpenAI public v1 path: \`${openaiV1Url}\` (\`api: openai-responses\`)`,
          `- Gemini path: \`${geminiUrl}/v1beta\``,
          `- xAI (Grok) path: \`${xaiUrl}\` (\`api: openai-responses\`; built-in \`xai-oauth\` override also needs \`auth: apiKey\`)`,
          `- Muse (Meta) path: \`${museUrl}\` (provider \`meta\`, \`api: openai-responses\`)`,
        ],
        instructions: [
          'Merge provider overrides into `~/.omp/agent/models.yml` WITHOUT deleting unrelated entries.',
          isProxyHeader
            ? 'Use the placeholder key `"warp"`; the IAP / WARP proxy injects the identity header.'
            : 'oh-my-pi runs a quoted `!command` key natively through `/bin/sh -c`, caches the output, and re-runs it on HTTP 401, so raw secrets never land in the file.',
        ],
        artifacts: [
          {
            id: 'omp-models',
            title: '~/.omp/agent/models.yml',
            subtitle: isProxyHeader
              ? 'Provider overrides with the placeholder key.'
              : 'Provider overrides with a command-backed key that oh-my-pi re-runs on 401.',
            lang: 'yaml',
            code: [
              'providers:',
              '  anthropic:',
              `    baseUrl: ${tomlQuote(anthropicUrl)}`,
              `    apiKey: ${ompApiKey}`,
              '    compat:',
              '      replayUnsignedThinking: false',
              '    serverSideFallback: true',
              '  openai-codex:',
              `    baseUrl: ${tomlQuote(codexOmpUrl)}`,
              `    apiKey: ${ompApiKey}`,
              '    auth: apiKey',
              '    api: openai-codex-responses',
              '  openai:',
              `    baseUrl: ${tomlQuote(openaiV1Url)}`,
              `    apiKey: ${ompApiKey}`,
              '    api: openai-responses',
              '  google:',
              `    baseUrl: ${tomlQuote(`${geminiUrl}/v1beta`)}`,
              `    apiKey: ${ompApiKey}`,
              '  xai:',
              `    baseUrl: ${tomlQuote(xaiUrl)}`,
              `    apiKey: ${ompApiKey}`,
              '    api: openai-responses',
              '  xai-oauth:',
              `    baseUrl: ${tomlQuote(xaiUrl)}`,
              `    apiKey: ${ompApiKey}`,
              '    auth: apiKey',
              '    api: openai-responses',
              '  meta:',
              `    baseUrl: ${tomlQuote(museUrl)}`,
              `    apiKey: ${ompApiKey}`,
              '    api: openai-responses',
            ].join('\n'),
          },
        ],
        verifyCommand: buildMultiVerifyCommand([
          anthropicModelsCheck,
          openaiModelsCheck,
          codexModelsCheck,
          `${verifyAuthHeaderFlag} ${shellSingleQuote(`${geminiUrl}/v1/models`)}`,
          xaiModelsCheck,
        ]),
      };
    }

    case 'opencode': {
      const usePlugin = cred.federated && !isProxyHeader;
      const apiKey = isProxyHeader
        ? 'warp'
        : usePlugin
          ? null
          : '{file:~/.config/cc-lb/proxy-key}';
      const provider = (baseURL: string) => ({
        settings: apiKey ? { baseURL, apiKey } : { baseURL },
      });
      const config = JSON.stringify(
        {
          $schema: 'https://opencode.ai/config.json',
          providers: {
            anthropic: provider(`${anthropicUrl}/v1`),
            openai: provider(openaiV1Url),
            google: provider(`${geminiUrl}/v1beta`),
            xai: provider(xaiUrl),
            meta: provider(museUrl),
          },
        },
        null,
        2,
      );
      return {
        providerPaths: [
          `- Anthropic baseURL: \`${anthropicUrl}/v1\``,
          `- OpenAI baseURL: \`${openaiV1Url}\``,
          `- Gemini baseURL: \`${geminiUrl}/v1beta\``,
          `- xAI (Grok) baseURL: \`${xaiUrl}\``,
          `- Muse (Meta) baseURL: \`${museUrl}\` (provider \`meta\`)`,
        ],
        instructions: [
          'Requires OpenCode 2.x. Merge into `~/.config/opencode/opencode.json` WITHOUT deleting unrelated entries.',
          usePlugin
            ? 'OpenCode has no credential-helper setting: `{env:...}` and `{file:...}` are read only when the config loads, and its background service keeps that value. Install the global plugin below instead; its `http.request` hook runs the helper for every model request (`cc-lb-auth` caches and refreshes the token). Leave `apiKey` unset for these providers and do not add them through `/connect`.'
            : isProxyHeader
              ? 'Use the placeholder key `warp`; the IAP / WARP proxy injects the identity header.'
              : 'The `{file:...}` reference reads the stored key when the config loads, so the key never lands in the file.',
          ...(usePlugin
            ? []
            : [
                'If `~/.config/opencode/plugins/cc-lb-auth/` exists from an earlier federation setup, delete it; it would replace this key with a federated token.',
              ]),
        ],
        artifacts: [
          {
            id: 'opencode-json',
            title: '~/.config/opencode/opencode.json',
            subtitle: usePlugin
              ? 'Provider base URLs only; the plugin supplies credentials.'
              : 'Provider base URLs and key reference (OpenCode 2.x). Delete ~/.config/opencode/plugins/cc-lb-auth/ if an earlier federation setup created it.',
            lang: 'json',
            code: config,
          },
          ...(usePlugin
            ? [
                {
                  id: 'opencode-plugin',
                  title: '~/.config/opencode/plugins/cc-lb-auth/index.ts',
                  subtitle:
                    'Loaded automatically from the global plugins directory. Runs the helper for every model request to this cc-lb origin and never attaches the token to other destinations.',
                  lang: 'ts' as const,
                  code: [
                    'import { execFile } from "node:child_process"',
                    'import { promisify } from "node:util"',
                    '',
                    'const run = promisify(execFile)',
                    `const HELPER = ${JSON.stringify(cred.helperCmd)}`,
                    '// Only requests to these cc-lb routes get the token, whatever the provider ID.',
                    'const ROUTES: [prefix: string, header: string][] = [',
                    `  [${JSON.stringify(serializedUrl(`${anthropicUrl}/`))}, "x-api-key"],`,
                    `  [${JSON.stringify(serializedUrl(`${origin}/openai/`))}, "authorization"],`,
                    `  [${JSON.stringify(serializedUrl(`${geminiUrl}/`))}, "x-goog-api-key"],`,
                    `  [${JSON.stringify(serializedUrl(`${origin}/xai/`))}, "authorization"],`,
                    `  [${JSON.stringify(serializedUrl(`${origin}/muse/`))}, "authorization"],`,
                    ']',
                    'type HttpRequestEvent = { request: { url: string; headers: Headers } }',
                    'type PluginContext = {',
                    '  session: { hook(name: "http.request", fn: (event: HttpRequestEvent) => Promise<void>): Promise<unknown> }',
                    '}',
                    '',
                    'export default {',
                    '  id: "cc-lb-auth",',
                    '  async setup(ctx: PluginContext) {',
                    '    await ctx.session.hook("http.request", async (event) => {',
                    '      const header = ROUTES.find(([prefix]) => event.request.url.startsWith(prefix))?.[1]',
                    '      if (!header) return',
                    '      const token = (await run("/bin/sh", ["-c", HELPER], { timeout: 15_000 })).stdout.trim()',
                    '      event.request.headers.set(header, header === "authorization" ? `Bearer ${token}` : token)',
                    '    })',
                    '  },',
                    '}',
                  ].join('\n'),
                },
              ]
            : []),
        ],
        verifyCommand: buildMultiVerifyCommand([
          anthropicModelsCheck,
          openaiModelsCheck,
          geminiModelsCheck,
          xaiModelsCheck,
        ]),
      };
    }

    case 'sdk': {
      const providerPaths = [
        `- Anthropic SDK: base URL \`${anthropicUrl}\` (\`Authorization: Bearer\` or \`x-api-key\`)`,
        `- OpenAI SDK: base URL \`${openaiV1Url}\` (\`Authorization: Bearer\`)`,
        `- Google Gen AI SDK: base URL \`${geminiUrl}\` with API version \`v1beta\` (\`x-goog-api-key\` or \`Authorization: Bearer\`)`,
        `- xAI through the OpenAI SDK: base URL \`${xaiUrl}\` (\`Authorization: Bearer\`)`,
        `- Muse through the OpenAI SDK: base URL \`${museUrl}\`; through the Anthropic SDK: base URL \`${origin}/muse\``,
      ];
      const verifyCommand = buildMultiVerifyCommand([
        anthropicModelsCheck,
        openaiModelsCheck,
        geminiModelsCheck,
        xaiModelsCheck,
      ]);
      if (isProxyHeader) {
        return {
          providerPaths,
          instructions: [
            "Update the project's `.env` / SDK client configuration with explicit provider paths (unprefixed `/v1/models` returns 404; without `/xai/v1` or `/muse/v1`, `/v1/responses` goes to OpenAI and `/v1/messages` goes to Anthropic). Use placeholder key `warp` (`ANTHROPIC_API_KEY=warp`, `OPENAI_API_KEY=warp`, `GEMINI_API_KEY=warp`, `XAI_API_KEY=warp`, `MODEL_API_KEY=warp`); the IAP / WARP reverse proxy supplies the identity header.",
          ],
          artifacts: [
            {
              id: 'sdk-env',
              title: 'Project .env',
              subtitle:
                'Placeholder keys; the proxy injects identity. The OpenAI SDK has no xAI or Muse base URL variable, so pass those base URLs in code.',
              lang: 'sh',
              code: [
                `ANTHROPIC_BASE_URL=${anthropicUrl}`,
                'ANTHROPIC_API_KEY=warp',
                `OPENAI_BASE_URL=${openaiV1Url}`,
                'OPENAI_API_KEY=warp',
                `GOOGLE_GEMINI_BASE_URL=${geminiUrl}`,
                'GOOGLE_GENAI_API_VERSION=v1beta',
                'GEMINI_API_KEY=warp',
                `# xAI: OpenAI(base_url="${xaiUrl}", api_key="warp")`,
                'XAI_API_KEY=warp',
                `# Muse: OpenAI(base_url="${museUrl}", api_key="warp")`,
                'MODEL_API_KEY=warp',
              ].join('\n'),
            },
          ],
          verifyCommand,
        };
      }
      const helper = JSON.stringify(cred.helperCmd);
      const q = JSON.stringify;
      return {
        providerPaths,
        instructions: [
          'None of the SDKs runs a shell command by itself, but each accepts a credential callback or transport hook that runs before every request. Wire the helper into it instead of reading the credential once at startup, so a refreshed credential is picked up without restarting the process. Use whichever language the project uses.',
        ],
        artifacts: [
          {
            id: 'sdk-python',
            title: 'Python (openai, anthropic, google-genai)',
            subtitle:
              'api_key callable, Anthropic credentials provider, and a google-genai request hook.',
            lang: 'python',
            code: [
              'import subprocess',
              '',
              'import httpx2',
              'from anthropic import AccessToken, Anthropic',
              'from google import genai',
              'from google.genai import types',
              'from openai import OpenAI',
              '',
              `HELPER = ${helper}`,
              '',
              '',
              'def cc_lb_token() -> str:',
              '    return subprocess.run(HELPER, shell=True, check=True, capture_output=True, text=True).stdout.strip()',
              '',
              '',
              `openai = OpenAI(base_url=${q(openaiV1Url)}, api_key=cc_lb_token)`,
              `xai = OpenAI(base_url=${q(xaiUrl)}, api_key=cc_lb_token)`,
              `muse = OpenAI(base_url=${q(museUrl)}, api_key=cc_lb_token)`,
              'anthropic = Anthropic(',
              `    base_url=${q(anthropicUrl)},`,
              '    credentials=lambda *, force_refresh=False: AccessToken(token=cc_lb_token(), expires_at=0),',
              ')',
              'gemini = genai.Client(',
              '    api_key="cc-lb",',
              '    http_options=types.HttpOptions(',
              `        base_url=${q(geminiUrl)},`,
              '        api_version="v1beta",',
              '        httpx_client=httpx2.Client(',
              '            event_hooks={"request": [lambda r: r.headers.__setitem__("x-goog-api-key", cc_lb_token())]}',
              '        ),',
              '    ),',
              ')',
            ].join('\n'),
          },
          {
            id: 'sdk-typescript',
            title: 'TypeScript (openai, @anthropic-ai/sdk, @google/genai)',
            subtitle: 'apiKey callbacks and a @google/genai fetch hook.',
            lang: 'ts',
            code: [
              'import { execFile } from "node:child_process"',
              'import { promisify } from "node:util"',
              'import Anthropic from "@anthropic-ai/sdk"',
              'import { GoogleGenAI } from "@google/genai"',
              'import OpenAI from "openai"',
              '',
              'const run = promisify(execFile)',
              `const HELPER = ${helper}`,
              'const ccLbToken = async () => (await run("/bin/sh", ["-c", HELPER])).stdout.trim()',
              '',
              `export const openai = new OpenAI({ baseURL: ${q(openaiV1Url)}, apiKey: ccLbToken })`,
              `export const xai = new OpenAI({ baseURL: ${q(xaiUrl)}, apiKey: ccLbToken })`,
              `export const muse = new OpenAI({ baseURL: ${q(museUrl)}, apiKey: ccLbToken })`,
              `export const anthropic = new Anthropic({ baseURL: ${q(anthropicUrl)}, apiKey: ccLbToken })`,
              'export const gemini = new GoogleGenAI({',
              '  apiKey: "cc-lb",',
              '  httpOptions: {',
              `    baseUrl: ${q(geminiUrl)},`,
              '    apiVersion: "v1beta",',
              '    fetch: async (url, init) => {',
              '      const headers = new Headers(init?.headers)',
              '      headers.set("x-goog-api-key", await ccLbToken())',
              '      return fetch(url, { ...init, headers })',
              '    },',
              '  },',
              '})',
            ].join('\n'),
          },
        ],
        verifyCommand,
      };
    }
  }
}

const CLIENT_TITLES: Record<ConnectClientId, string> = {
  claude: 'Claude Code',
  codex: 'Codex CLI',
  gemini: 'Gemini CLI',
  muse: 'Muse Code',
  omp: 'oh-my-pi',
  opencode: 'OpenCode',
  sdk: 'Anthropic / OpenAI / Gemini / xAI / Muse SDKs',
};

export function buildConnectAgentPrompt(input: ConnectGeneratorInput): string {
  const origin = normalizeBaseUrl(input.proxyOrigin, OPEN_PROXY_URL);
  const prep =
    input.authKind === 'federation'
      ? buildFederationPrepSteps(input)
      : buildStaticKeyPrepSteps(origin, input.adminOrigin);
  const { providerPaths, instructions, artifacts, verifyCommand } =
    buildClientSetup(input, buildClientCredential(input));

  const clientStepNum = prep.setupSteps.length + 1;
  const verifyStepNum = clientStepNum + 1;

  return [
    `Configure ${CLIENT_TITLES[input.client]} on this workstation to connect to cc-lb.`,
    '',
    'Target cc-lb context:',
    ...prep.contextLines,
    ...providerPaths,
    '',
    'Steps:',
    ...prep.setupSteps,
    `${clientStepNum}. Configure ${CLIENT_TITLES[input.client]}:`,
    ...instructions.map((line) => `   - ${line}`),
    ...artifacts.flatMap((artifact) => [
      `   - \`${artifact.title}\`:`,
      `\`\`\`${artifact.lang}`,
      artifact.code,
      '```',
    ]),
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
  const origin = normalizeBaseUrl(input.proxyOrigin, OPEN_PROXY_URL);
  const snippets: ConnectSnippet[] = [];
  const cred = buildClientCredential(input);

  if (input.authKind === 'federation' && cred.mode === 'command') {
    const profileName = normalizeProfileName(input.federation.profileName);
    const configPath = normalizeUnixConfigPath(input.federation.configPath);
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
    snippets.push({
      id: 'install-auth',
      title: '1. Install cc-lb-auth CLI (macOS / Linux)',
      subtitle: 'Installs verified cc-lb-auth into ~/.local/bin.',
      code: buildInstallCommands().unix,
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
        'printf "Paste cc-lb proxy key: " && read -rs K && echo && printf "%s" "$K" > "$HOME/.config/cc-lb/proxy-key" && unset K',
      ].join('\n'),
    });
  }

  const { artifacts, verifyCommand } = buildClientSetup(input, cred);
  for (const artifact of artifacts) {
    snippets.push({
      id: artifact.id,
      title: `${snippets.length + 1}. ${artifact.title}`,
      subtitle: artifact.subtitle,
      code: artifact.code,
    });
  }

  snippets.push({
    id: 'verify-zero-token',
    title: `${snippets.length + 1}. 0-token endpoint check`,
    subtitle:
      'Confirms auth + exact provider path routing without spending tokens.',
    code: verifyCommand,
  });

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
