import type { FederationIssuer, FederationRule } from '../../lib/api';
import {
  browserClientToml,
  browserSignInClient,
  OFFLINE_SCOPES,
  REDIRECT_URI,
} from '../federation/browserClient';
import { CLOUDFLARED_CHECK, cloudflaredLogin } from '../federation/cloudflared';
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
  'claude' | 'codex' | 'gemini' | 'omp' | 'opencode' | 'sdk';

export type ConnectAudience = 'self' | 'other';

export interface ConnectGeneratorInput {
  authKind: ConnectAuthKind;
  client: ConnectClientId;
  proxyOrigin: string;
  adminOrigin?: string;
  /** `other`: the reader has no admin access, so the text never sends them to it. */
  audience?: ConnectAudience;
  /** Version of the running cc-lb server; picks the helper install method. */
  serverVersion?: string;
  federation: {
    authMode: UserAuthMode;
    profileName: string;
    configPath: string;
    issuer: FederationIssuer | null;
    rule: FederationRule | null;
    /** The issuer's rules, for when the server picks one. */
    candidateRules?: readonly FederationRule[];
    cfAppUrl: string;
    oidcClientId: string;
    assertionFilePath: string;
  };
}

type SnippetLang = 'json' | 'toml' | 'yaml' | 'sh' | 'ts' | 'python';

export interface ConnectSnippet {
  id: string;
  /** The numbered step: "2. ~/.codex/config.toml". */
  title: string;
  /** The same step without its number. */
  name: string;
  /** Goes into the copied guide, where nothing else explains the step. */
  subtitle: string;
  /** What the page says instead; absent when the title is enough. */
  pageNote?: string;
  /** A command to run; otherwise text that belongs in a file. */
  run: boolean;
  lang: SnippetLang;
  code: string;
}

/** One thing the generated text does, in words: `text`, then `code`. */
export interface ConnectPlanStep {
  text: string;
  /** The file or address the step touches. */
  code?: string;
  /** What the reader would otherwise be surprised by. */
  note?: string;
  /**
   * Credentials or sign-in settings of the reader that this step takes away.
   * One short line above Copy; `note` says where and why.
   */
  replaces?: string;
}

export interface ConnectExample {
  id: string;
  label: string;
  code: string;
}

export interface ProviderEndpointRow {
  id: 'anthropic' | 'openai' | 'codex' | 'gemini' | 'xai';
  provider: 'Anthropic' | 'OpenAI' | 'Gemini' | 'xAI';
  /** Set when a provider has more than one address. */
  purpose?: string;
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
      id: 'anthropic',
      provider: 'Anthropic',
      baseUrl: `${origin}/anthropic`,
      authHeaders: 'Authorization: Bearer or x-api-key',
      notes: 'Messages (/v1/messages), count_tokens; /v1/models check.',
    },
    {
      id: 'openai',
      provider: 'OpenAI',
      baseUrl: `${origin}/openai/v1`,
      authHeaders: 'Authorization: Bearer (or x-api-key)',
      notes: 'Responses, HTTP and WebSocket',
    },
    {
      id: 'codex',
      provider: 'OpenAI',
      purpose: 'for Codex CLI',
      baseUrl: `${origin}/openai/backend-api/codex`,
      authHeaders: 'Authorization: Bearer (or x-api-key)',
      notes: 'Responses, HTTP and WebSocket; catalog needs ?client_version=',
    },
    {
      id: 'gemini',
      provider: 'Gemini',
      baseUrl: `${origin}/gemini`,
      authHeaders: 'x-goog-api-key or Authorization: Bearer',
      notes: 'v1beta generateContent/countTokens, /v1/models, /gemini/ws.',
    },
    {
      id: 'xai',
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

/** Saves a pasted proxy key with mode 0600, unseen and out of the history. */
export const SAVE_PROXY_KEY_COMMAND = [
  'umask 077 && mkdir -p "$HOME/.config/cc-lb"',
  'read -rsp "Paste cc-lb proxy key: " K && echo && printf "%s" "$K" > "$HOME/.config/cc-lb/proxy-key" && unset K',
].join('\n');

/** The last release published without ready-made `cc-lb-auth` binaries. */
const LAST_RELEASE_WITHOUT_HELPER = [2, 2, 1] as const;

export type AuthHelperInstallMethod = 'installer' | 'cargo' | 'either';

/**
 * How `cc-lb-auth` can be installed for a given server: from its release
 * binaries, or from source while the release has none. `either` when the
 * version is unknown.
 */
export function authHelperInstallMethod(
  serverVersion?: string,
): AuthHelperInstallMethod {
  const match = /^v?(\d+)\.(\d+)\.(\d+)/.exec(serverVersion?.trim() ?? '');
  if (!match) return 'either';
  for (const [index, last] of LAST_RELEASE_WITHOUT_HELPER.entries()) {
    const part = Number(match[index + 1]);
    if (part !== last) return part > last ? 'installer' : 'cargo';
  }
  return 'cargo';
}

const HELPER_INSTALLER_STEP =
  'download `https://raw.githubusercontent.com/isac322/cc-lb/master/scripts/install-auth.sh` (or `install-auth.ps1` on Windows) to a temp file, run it, remove the temp file';
const HELPER_CARGO_COMMAND =
  '`cargo install --git https://github.com/isac322/cc-lb.git cc-lb-auth-cli --locked`';

const HELPER_INSTALL_STEP: Record<AuthHelperInstallMethod, string> = {
  installer: HELPER_INSTALLER_STEP,
  cargo: `build it with ${HELPER_CARGO_COMMAND}. This needs a Rust toolchain: if \`cargo\` is missing, ask me before you install Rust`,
  either: `${HELPER_INSTALLER_STEP}, or build via ${HELPER_CARGO_COMMAND} (ask me before you install Rust for it)`,
};

const HELPER_INSTALL_NOTE: Record<AuthHelperInstallMethod, string | undefined> =
  {
    installer: undefined,
    cargo: 'Needs Rust.',
    either: undefined,
  };

/** What can go wrong between the profile and the client the provider knows. */
function browserSignInNotes({ federation }: ConnectGeneratorInput): string {
  const { provider, redirectPort } = browserSignInClient(
    federation.issuer?.issuer_url ?? '',
  );
  const notes = [
    ...(provider === 'other'
      ? [
          `If the \`scopes_supported\` list of the provider's \`/.well-known/openid-configuration\` contains \`offline_access\`, add \`${browserClientToml({ scopes: OFFLINE_SCOPES, redirectPort: null })[0]}\` to the \`oidc\` table before the login, so that the sign-in can renew itself.`,
        ]
      : []),
    ...(provider === 'google'
      ? [
          'If Google answers "client_secret is missing", stop and tell me: `cc-lb-auth` cannot send a client secret. Do not work around it.',
        ]
      : []),
    ...(redirectPort !== null
      ? [
          `If the provider refuses the redirect address, stop and tell me: its client has to allow \`${REDIRECT_URI}\`. If port ${redirectPort} is already in use, tell me which program holds it.`,
        ]
      : []),
  ];
  return notes.map((note) => `\n   - ${note}`).join('');
}

function normalizeAccessApp({ federation }: ConnectGeneratorInput): string {
  return normalizeBaseUrl(
    federation.cfAppUrl,
    'https://<your-cf-access-app-host>',
  );
}

interface PrepSteps {
  contextLines: string[];
  setupSteps: string[];
  plan: ConnectPlanStep[];
}

function buildFederationPrepSteps(input: ConnectGeneratorInput): PrepSteps {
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
      plan: [
        {
          text: 'Confirm that requests go through your access proxy on the way to',
          code: origin,
        },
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
    candidateRules: input.federation.candidateRules,
    cfAppUrl: input.federation.cfAppUrl,
    oidcClientId: input.federation.oidcClientId,
    assertionFilePath: input.federation.assertionFilePath,
  };
  const configToml = buildAuthCliConfigToml(fedInput).trimEnd();
  const tokenCmd = `cc-lb-auth token --config ${cfgExpr} --profile ${shellSingleQuote(profileName)}`;
  const statusCmd = `cc-lb-auth status --config ${cfgExpr} --profile ${shellSingleQuote(profileName)}`;

  const accessApp = normalizeAccessApp(input);
  const loginStep =
    input.federation.authMode === 'oidc'
      ? `3. Run \`cc-lb-auth login --config ${cfgExpr} --profile ${shellSingleQuote(profileName)}\` once (pass \`--device-code\` on headless hosts), then verify \`${tokenCmd} >/dev/null && ${statusCmd}\` without printing tokens.${browserSignInNotes(input)}`
      : input.federation.authMode === 'cloudflare_access'
        ? `3. ${CLOUDFLARED_CHECK}\n   - ${cloudflaredLogin(shellSingleQuote(accessApp))}\n   - Then test \`${tokenCmd} >/dev/null && ${statusCmd}\` without printing tokens.`
        : `3. Confirm \`${input.federation.assertionFilePath || '/var/run/secrets/oidc/token'}\` exists as a regular file (symlinked Kubernetes projected token and Secret mounts are fine), then verify \`${tokenCmd} >/dev/null && ${statusCmd}\` without printing tokens.`;
  const loginPlan: ConnectPlanStep =
    input.federation.authMode === 'oidc'
      ? {
          text: `Sign in to ${input.federation.issuer?.name ?? 'your identity provider'} once in the browser`,
          note:
            browserSignInClient(input.federation.issuer?.issuer_url ?? '')
              .provider === 'google'
              ? 'If Google asks for a client secret, this sign-in cannot be used yet. Use a proxy key then.'
              : undefined,
        }
      : input.federation.authMode === 'cloudflare_access'
        ? {
            text: 'Sign in to Cloudflare Access once in the browser, at',
            code: accessApp,
            note: 'Needs cloudflared.',
          }
        : {
            text: 'Check that the token file exists at',
            code:
              input.federation.assertionFilePath ||
              '/var/run/secrets/oidc/token',
          };
  const installMethod = authHelperInstallMethod(input.serverVersion);

  return {
    contextLines: [
      `- Proxy Origin: \`${origin}\``,
      `- Authentication: Federated short-lived JWT via \`cc-lb-auth\` (\`${input.federation.authMode}\`)`,
      `- Issuer: ${issuerLabel} · Rule: ${ruleLabel}`,
      `- \`cc-lb-auth\` config: \`${configPath}\` · Profile: \`${profileName}\``,
    ],
    setupSteps: [
      `1. Ensure \`cc-lb-auth\` is installed (\`command -v cc-lb-auth\`); if missing, ${HELPER_INSTALL_STEP[installMethod]}.`,
      `2. Write or merge \`[profiles.${profileKey}]\` into \`${configPath}\` safely (refuse symlinks, stage at \`0600\`, preserve existing unrelated profiles):\n\`\`\`toml\n${configToml}\n\`\`\``,
      loginStep,
    ],
    plan: [
      {
        text: 'Install the cc-lb sign-in helper if it is missing',
        note: HELPER_INSTALL_NOTE[installMethod],
      },
      {
        text: 'Add a sign-in profile to',
        code: configPath.replace(/^\$HOME\//, '~/'),
      },
      loginPlan,
    ],
  };
}

function buildStaticKeyPrepSteps(
  origin: string,
  { client, audience, adminOrigin }: ConnectGeneratorInput,
): PrepSteps {
  const adminUrl = normalizeBaseUrl(
    adminOrigin || origin,
    'https://admin.example.com',
  );
  const getKey =
    audience === 'other'
      ? 'Ask my cc-lb admin for a proxy key'
      : `Issue a proxy key at \`${adminUrl}/principals\` (create a principal first if none exists)`;
  return {
    plan: [
      client === 'sdk'
        ? {
            text: 'Save a proxy key in',
            code: '~/.config/cc-lb/proxy-key',
          }
        : {
            text: 'Check that a proxy key is saved in',
            code: '~/.config/cc-lb/proxy-key',
          },
    ],
    contextLines: [
      `- Proxy Origin: \`${origin}\``,
      '- Authentication: Static proxy key (`sk-cclb-...` stored at `"$HOME/.config/cc-lb/proxy-key"`, mode `0600`)',
    ],
    setupSteps: [
      `1. Check whether \`"$HOME/.config/cc-lb/proxy-key"\` exists as a non-symlink, non-empty regular file (\`chmod 600\`). If missing or empty, **STOP here** without asking for the secret in chat; instruct me to:\n   - ${getKey}\n   - Run this exact command in a terminal so the key is saved with \`0600\` and never echoed:\n     \`umask 077 && mkdir -p "$HOME/.config/cc-lb" && read -rsp 'Paste cc-lb proxy key: ' K && echo && printf '%s' "$K" > "$HOME/.config/cc-lb/proxy-key" && unset K\``,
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
  pageNote?: string;
  lang: SnippetLang;
  code: string;
  /** Absent for code the reader places in a project themselves. */
  plan?: ConnectPlanStep;
}

/** A shell command that lists models, and how many calls it makes. */
interface VerifyCheck {
  command: string;
  calls: number;
}

interface ClientSetup {
  providerPaths: string[];
  /** Prompt-only guidance placed before the artifacts. */
  instructions: string[];
  artifacts: ClientArtifact[];
  verify: VerifyCheck;
}

/**
 * Serializes a URL the way `Request.url` does (lowercase host, default port
 * dropped) so prefix checks against request URLs match.
 */
function serializedUrl(url: string): string {
  return URL.canParse(url) ? new URL(url).href : url;
}

function tokenLifetimeWords(cred: ClientCredential): string {
  const secs = cred.tokenTtlSecs;
  if (!secs) return 'the sign-in';
  const [count, unit] =
    secs % 3600 === 0
      ? [secs / 3600, 'hour']
      : secs % 60 === 0
        ? [secs / 60, 'minute']
        : [secs, 'second'];
  return `the ${count}-${unit} sign-in`;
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

  const isProxyHeader = cred.mode === 'proxy_header';
  const verifyAuthHeaderFlag = isProxyHeader
    ? '-H "x-api-key: warp"'
    : '-H "Authorization: Bearer $TOKEN"';
  const verifyGeminiHeaderFlag = isProxyHeader
    ? '-H "x-goog-api-key: warp"'
    : '-H "x-goog-api-key: $TOKEN"';
  const credAssignment = isProxyHeader ? null : `TOKEN="$(${cred.helperCmd})"`;

  function buildSingleVerifyCommand(curlArgs: string): VerifyCheck {
    const prefix = credAssignment ? `${credAssignment} && ` : '';
    return {
      command: `( ${prefix}r=$(curl -sS -o /dev/null -w '%{http_code} %{content_type}' ${curlArgs}) && case "$r" in "200 application/json"*) echo "OK" ;; *) echo "Unexpected response: $r" >&2; exit 1 ;; esac )`,
      calls: 1,
    };
  }

  function buildMultiVerifyCommand(
    curlArgLines: readonly string[],
  ): VerifyCheck {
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
    return { command: lines.join('\n'), calls: curlArgLines.length };
  }

  const anthropicModelsCheck = `${verifyAuthHeaderFlag} -H "anthropic-version: 2023-06-01" ${shellSingleQuote(`${anthropicUrl}/v1/models`)}`;
  const openaiModelsCheck = `${verifyAuthHeaderFlag} ${shellSingleQuote(`${openaiV1Url}/models`)}`;
  const codexModelsCheck = `${verifyAuthHeaderFlag} -H "x-openai-actor-authorization: cclb" ${shellSingleQuote(`${codexBackendUrl}/models?client_version=0.100.0`)}`;
  const geminiModelsCheck = `${verifyGeminiHeaderFlag} ${shellSingleQuote(`${geminiUrl}/v1beta/models`)}`;
  const xaiModelsCheck = `${verifyAuthHeaderFlag} ${shellSingleQuote(`${xaiUrl}/models`)}`;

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
            plan: {
              text: 'Point Claude Code at this proxy in',
              replaces: isProxyHeader
                ? 'Replaces ANTHROPIC_API_KEY with a placeholder.'
                : 'Removes ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN.',
              code: '~/.claude/settings.json',
            },
            title: '~/.claude/settings.json',
            subtitle: isProxyHeader
              ? 'Merge without overwriting unrelated settings. Placeholder key; the proxy injects identity.'
              : 'Merge without overwriting unrelated settings, and remove ANTHROPIC_API_KEY / ANTHROPIC_AUTH_TOKEN from env and shell rc files (either disables apiKeyHelper). Claude Code re-runs the helper on expiry or 401.',
            pageNote: isProxyHeader
              ? 'Keep unrelated settings.'
              : 'Keep unrelated settings. Remove ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN here and in shell files.',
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
        verify: buildSingleVerifyCommand(anthropicModelsCheck),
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
            plan: {
              text: 'Point Codex CLI at this proxy in',
              replaces: isProxyHeader
                ? 'Replaces CC_LB_PROXY_KEY with a placeholder.'
                : 'Replaces an earlier cc-lb setup of Codex, including CC_LB_PROXY_KEY.',
              note: isProxyHeader
                ? 'The placeholder is set in the shell that starts Codex.'
                : undefined,
              code: '~/.codex/config.toml',
            },
            title: '~/.codex/config.toml',
            subtitle: isProxyHeader
              ? `Codex provider block (${codexBackendUrl}) with the placeholder key.`
              : 'Replace any existing [model_providers.cclb] block: remove env_key, experimental_bearer_token, and the CC_LB_PROXY_KEY export, because Codex refuses to start when they are combined with auth. Codex re-runs the auth command on a timer and on 401.',
            pageNote: isProxyHeader
              ? undefined
              : 'Replace any [model_providers.cclb] block and remove the CC_LB_PROXY_KEY export; Codex does not start with both.',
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
        verify: buildSingleVerifyCommand(codexModelsCheck),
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
            plan: {
              text: 'Switch Gemini CLI to API key sign-in in',
              replaces: 'Replaces the current Gemini CLI sign-in method.',
              code: '~/.gemini/settings.json',
            },
            title: '~/.gemini/settings.json',
            subtitle: 'Merge without overwriting unrelated settings.',
            pageNote: 'Keep unrelated settings.',
            lang: 'json',
            code: JSON.stringify(
              { security: { auth: { selectedType: 'gemini-api-key' } } },
              null,
              2,
            ),
          },
          {
            id: 'gemini-env',
            plan: {
              text: 'Make the gemini command start through this proxy, in',
              code: '~/.zshrc or ~/.bashrc',
              note:
                cred.federated && !isProxyHeader
                  ? `Gemini CLI reads its key only at launch, so restart it when a session outlasts ${tokenLifetimeWords(cred)}.`
                  : undefined,
            },
            title: 'Shell rc (~/.zshrc or ~/.bashrc)',
            subtitle:
              cred.federated && !isProxyHeader
                ? 'Gemini CLI has no credential helper; this reads a fresh token at each launch. Restart sessions that outlive the token TTL.'
                : `Gemini endpoint ${geminiUrl}; the key is read at each launch.`,
            pageNote:
              cred.federated && !isProxyHeader
                ? 'Restart sessions that outlive the token.'
                : undefined,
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
        verify: buildSingleVerifyCommand(geminiModelsCheck),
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
            plan: {
              text: 'Point Anthropic, OpenAI, Gemini and xAI at this proxy in',
              code: '~/.omp/agent/models.yml',
              replaces:
                'Replaces Anthropic, OpenAI, Gemini and xAI keys in oh-my-pi.',
            },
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
            ].join('\n'),
          },
        ],
        verify: buildMultiVerifyCommand([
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
            plan: {
              text: 'Point Anthropic, OpenAI, Gemini and xAI at this proxy in',
              code: '~/.config/opencode/opencode.json',
              replaces: usePlugin
                ? 'Removes Anthropic, OpenAI, Gemini and xAI keys from OpenCode.'
                : 'Replaces Anthropic, OpenAI, Gemini and xAI keys in OpenCode.',
              note: usePlugin
                ? 'Needs OpenCode 2.x.'
                : 'Needs OpenCode 2.x. A cc-lb-auth plugin from an earlier setup is deleted.',
            },
            title: '~/.config/opencode/opencode.json',
            subtitle: usePlugin
              ? 'Provider base URLs only; the plugin supplies credentials.'
              : 'Provider base URLs and key reference (OpenCode 2.x). Delete ~/.config/opencode/plugins/cc-lb-auth/ if an earlier federation setup created it.',
            pageNote: usePlugin
              ? undefined
              : 'Needs OpenCode 2.x. Delete ~/.config/opencode/plugins/cc-lb-auth/ if it exists.',
            lang: 'json',
            code: config,
          },
          ...(usePlugin
            ? [
                {
                  id: 'opencode-plugin',
                  plan: {
                    text: 'Add a small plugin that signs each request, in',
                    code: '~/.config/opencode/plugins/cc-lb-auth/index.ts',
                  },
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
        verify: buildMultiVerifyCommand([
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
      ];
      const verify = buildMultiVerifyCommand([
        anthropicModelsCheck,
        openaiModelsCheck,
        geminiModelsCheck,
        xaiModelsCheck,
      ]);
      if (isProxyHeader) {
        return {
          providerPaths,
          instructions: [
            "Update the project's `.env` / SDK client configuration with explicit provider paths (unprefixed `/v1/models` and xAI calls without `/xai/v1` return 404). Use placeholder key `warp` (`ANTHROPIC_API_KEY=warp`, `OPENAI_API_KEY=warp`, `GEMINI_API_KEY=warp`, `XAI_API_KEY=warp`); the IAP / WARP reverse proxy supplies the identity header.",
          ],
          artifacts: [
            {
              id: 'sdk-env',
              title: 'Project .env',
              subtitle:
                'Placeholder keys; the proxy injects identity. The OpenAI SDK has no xAI base URL variable, so pass the xAI base URL in code.',
              pageNote:
                'Pass the xAI address in code; the SDK has no variable for it.',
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
              ].join('\n'),
              plan: {
                text: 'Set the proxy addresses and a placeholder key in',
                code: '.env',
                replaces:
                  'Replaces the provider API keys in .env with a placeholder.',
              },
            },
          ],
          verify,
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
        verify,
      };
    }
  }
}

const CLIENT_TITLES: Record<ConnectClientId, string> = {
  claude: 'Claude Code',
  codex: 'Codex CLI',
  gemini: 'Gemini CLI',
  omp: 'oh-my-pi',
  opencode: 'OpenCode',
  sdk: 'Anthropic / OpenAI / Gemini / xAI SDKs',
};

const RESTART_STEP: Record<Exclude<ConnectClientId, 'sdk'>, string> = {
  claude: 'quit and restart Claude Code',
  codex: 'quit Codex CLI and start it again from a new terminal',
  gemini: 'quit Gemini CLI and start it again from a new terminal',
  omp: 'quit and restart oh-my-pi',
  opencode: 'quit OpenCode, including its background service, and restart it',
};

function buildPrepSteps(input: ConnectGeneratorInput): PrepSteps {
  if (input.authKind === 'federation') return buildFederationPrepSteps(input);
  return buildStaticKeyPrepSteps(
    normalizeBaseUrl(input.proxyOrigin, 'https://proxy.example.com'),
    input,
  );
}

/**
 * The generated setup in words, one entry per thing it does. For the SDKs it
 * is what has to be in place before the example code runs.
 */
export function buildConnectPlan(
  input: ConnectGeneratorInput,
): ConnectPlanStep[] {
  const { artifacts, verify } = buildClientSetup(
    input,
    buildClientCredential(input),
  );
  return [
    ...buildPrepSteps(input).plan,
    ...artifacts.flatMap((artifact) => artifact.plan ?? []),
    ...(input.client === 'sdk'
      ? []
      : [
          {
            text:
              verify.calls === 1
                ? 'Send one test call that uses no tokens'
                : `Send ${verify.calls} test calls that use no tokens`,
          },
          { text: `Ask you to restart ${CLIENT_TITLES[input.client]}` },
        ]),
  ];
}

/** Lists models through the proxy: proves sign-in and addresses, costs nothing. */
export function buildConnectVerifyCommand(
  input: ConnectGeneratorInput,
): string {
  return buildClientSetup(input, buildClientCredential(input)).verify.command;
}

/** Code to paste into a project, for clients that are not agents themselves. */
export function buildConnectExamples(
  input: ConnectGeneratorInput,
): ConnectExample[] {
  const { artifacts, verify } = buildClientSetup(
    input,
    buildClientCredential(input),
  );
  return [
    ...artifacts.map(({ id, lang, code }) => ({
      id,
      label:
        lang === 'python'
          ? 'Python'
          : lang === 'ts'
            ? 'TypeScript'
            : 'Environment file',
      code,
    })),
    { id: 'curl', label: 'curl', code: verify.command },
  ];
}

/** The steps by hand as one message, for a developer without this console. */
export function buildConnectHandoverGuide(
  input: ConnectGeneratorInput,
): string {
  return [
    `Connect ${CLIENT_TITLES[input.client]} to our cc-lb proxy.`,
    ...(input.authKind === 'static'
      ? ['', 'You need a proxy key. Ask your cc-lb admin for one.']
      : []),
    ...buildConnectManualSnippets(input).flatMap((snippet) => [
      '',
      snippet.title,
      snippet.subtitle,
      `\`\`\`${snippet.lang}`,
      snippet.code,
      '```',
    ]),
  ].join('\n');
}

export function buildConnectAgentPrompt(input: ConnectGeneratorInput): string {
  const forOther = input.audience === 'other';
  const prep = buildPrepSteps(input);
  const { providerPaths, instructions, artifacts, verify } = buildClientSetup(
    input,
    buildClientCredential(input),
  );

  const clientStepNum = prep.setupSteps.length + 1;
  const verifyStepNum = clientStepNum + 1;

  return [
    ...(forOther
      ? [
          input.client === 'sdk'
            ? 'Paste this into your coding agent, inside your project.'
            : `Paste this into ${CLIENT_TITLES[input.client]}, or into another coding agent on your machine.`,
          '',
        ]
      : []),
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
    verify.command,
    '```',
    '',
    'Report which files were updated and whether verification passed.',
    ...(input.client === 'sdk'
      ? []
      : [
          `Then tell me to ${RESTART_STEP[input.client]}, because a session that is already open keeps its old settings.`,
        ]),
    ...(forOther
      ? [
          'If a request is refused with HTTP 401 or 403, stop, tell me the status code, and ask me to contact my cc-lb admin.',
        ]
      : []),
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
  const addStep = (step: Omit<ConnectSnippet, 'title'>) =>
    snippets.push({ ...step, title: `${snippets.length + 1}. ${step.name}` });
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
      candidateRules: input.federation.candidateRules,
      cfAppUrl: input.federation.cfAppUrl,
      oidcClientId: input.federation.oidcClientId,
      assertionFilePath: input.federation.assertionFilePath,
    };
    const install = buildInstallCommands();
    const fromSource = authHelperInstallMethod(input.serverVersion) === 'cargo';
    addStep({
      id: 'install-auth',
      name: fromSource
        ? 'Install cc-lb-auth CLI from source (macOS / Linux / Windows)'
        : 'Install cc-lb-auth CLI (macOS / Linux)',
      subtitle: fromSource
        ? 'Builds the sign-in helper with Cargo. Needs a Rust toolchain (rustup.rs).'
        : 'Downloads the sign-in helper, checks it, and puts it in ~/.local/bin.',
      pageNote: fromSource ? 'Needs Rust (rustup.rs).' : undefined,
      run: true,
      lang: 'sh',
      code: fromSource ? install.cargo : install.unix,
    });
    if (input.federation.authMode === 'cloudflare_access') {
      addStep({
        id: 'cloudflare-login',
        name: 'Sign in to Cloudflare Access',
        subtitle:
          'Opens the browser once. Needs cloudflared: https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/',
        pageNote:
          'Needs cloudflared: https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/',
        run: true,
        lang: 'sh',
        // It can print the token.
        code: `cloudflared access login ${shellSingleQuote(normalizeAccessApp(input))} >/dev/null`,
      });
    }
    addStep({
      id: 'auth-toml',
      name: `${configPath} (chmod 600)`,
      subtitle: `Adds the profile [${tomlKey(profileName)}]. An existing file is kept; you then get the lines to merge into it.`,
      pageNote:
        'If the file exists, it is kept and you get the lines to merge.',
      run: true,
      lang: 'sh',
      code: buildUnixAuthConfigSnippetCode(fedInput),
    });
  } else if (input.authKind !== 'federation') {
    addStep({
      id: 'save-static-key',
      name: 'Store proxy key safely (chmod 600)',
      subtitle:
        'Asks for the key once, without showing it or leaving it in the shell history.',
      run: true,
      lang: 'sh',
      code: SAVE_PROXY_KEY_COMMAND,
    });
  }

  const { artifacts, verify } = buildClientSetup(input, cred);
  for (const { id, title, subtitle, pageNote, lang, code } of artifacts) {
    addStep({ id, name: title, subtitle, pageNote, run: false, lang, code });
  }

  addStep({
    id: 'verify-zero-token',
    name: '0-token endpoint check',
    subtitle:
      input.client === 'sdk'
        ? 'Prints OK when sign-in and addresses work. Uses no tokens.'
        : `Prints OK when sign-in and addresses work. Uses no tokens. Then ${RESTART_STEP[input.client]}.`,
    pageNote:
      input.client === 'sdk'
        ? 'Prints OK.'
        : `Prints OK. Then ${RESTART_STEP[input.client]}.`,
    run: true,
    lang: 'sh',
    code: verify.command,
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
