import type {
  OpenaiOauthCompatOverride,
  OpenaiOauthCompatPolicy,
  Principal,
} from '../../../lib/queries';

/** The server's built-in policy, under what its config reports. */
export const SERVER_DEFAULTS: OpenaiOauthCompatPolicy = {
  store_true: 'coerce',
  sampling: 'drop',
  logprobs: 'drop',
  truncation_auto: 'emulate',
  prompt_cache_in_memory: 'drop',
  prompt_cache_breakpoint: 'drop',
  prompt_cache_options: 'drop',
  system_message_type: 'drop',
  service_tier: 'coerce',
  web_search_preview: 'coerce',
  metadata: 'drop_echo',
  max_tool_calls: 'drop',
  background: 'drop',
  hosted_tools: 'drop_tool',
  compact: 'emulate',
  chat_n: 'emulate',
  chat_stop: 'emulate',
  chat_seed_penalties: 'drop',
  transcription: 'disabled',
};

export type CompatKey = keyof OpenaiOauthCompatPolicy;
export type CompatValue = OpenaiOauthCompatPolicy[CompatKey];

export const COMPAT_GROUPS = [
  { id: 'request', title: 'Request options' },
  { id: 'cache', title: 'Prompt caching' },
  { id: 'tools', title: 'Tools' },
  { id: 'endpoints', title: 'Chat Completions, compact and audio' },
] as const;

export interface CompatField {
  key: CompatKey;
  group: (typeof COMPAT_GROUPS)[number]['id'];
  label: string;
  description: string;
  values: readonly CompatValue[];
}

export const FIELDS: readonly CompatField[] = [
  {
    key: 'store_true',
    group: 'request',
    label: 'Store requests marked true',
    description: 'Controls requests that ask OpenAI to store a response.',
    values: ['coerce', 'reject'],
  },
  {
    key: 'sampling',
    group: 'request',
    label: 'Sampling controls',
    description: 'Handles temperature and top-p on subscription upstreams.',
    values: ['drop', 'reject'],
  },
  {
    key: 'logprobs',
    group: 'request',
    label: 'Log probabilities',
    description: 'Handles log-probability fields in responses requests.',
    values: ['drop', 'reject'],
  },
  {
    key: 'truncation_auto',
    group: 'request',
    label: 'Automatic truncation',
    description: 'Handles truncation: auto when context is too large.',
    values: ['emulate', 'drop', 'reject'],
  },
  {
    key: 'prompt_cache_in_memory',
    group: 'cache',
    label: 'In-memory prompt cache retention',
    description: 'Handles requests that ask for in-memory prompt caching.',
    values: ['drop', 'reject'],
  },
  {
    key: 'prompt_cache_breakpoint',
    group: 'cache',
    label: 'Prompt cache breakpoints',
    description:
      'Handles plain prompt-cache breakpoint markers on default prompt-cache requests. Markers in requests with explicit, TTL, or unknown cache options are always kept.',
    values: ['drop', 'reject', 'passthrough'],
  },
  {
    key: 'prompt_cache_options',
    group: 'cache',
    label: 'Implicit prompt cache options',
    description:
      'Handles prompt_cache_options that are empty or only set mode: implicit. Explicit, TTL, or unknown options are always kept.',
    values: ['drop', 'reject', 'passthrough'],
  },
  {
    key: 'system_message_type',
    group: 'request',
    label: 'System message type',
    description:
      'Handles type: message on role: system input items. Role, content, and order are always kept.',
    values: ['drop', 'reject', 'passthrough'],
  },
  {
    key: 'service_tier',
    group: 'request',
    label: 'Service tier',
    description: 'Handles auto and flex service-tier requests.',
    values: ['coerce', 'reject'],
  },
  {
    key: 'web_search_preview',
    group: 'tools',
    label: 'Web search preview tool',
    description: 'Handles the preview web-search tool on responses.',
    values: ['coerce', 'reject'],
  },
  {
    key: 'metadata',
    group: 'request',
    label: 'Request metadata',
    description: 'Controls metadata, user, and safety identifier fields.',
    values: ['drop_echo', 'drop', 'reject'],
  },
  {
    key: 'max_tool_calls',
    group: 'tools',
    label: 'Maximum tool calls',
    description: 'Handles the max tool calls request limit.',
    values: ['drop', 'reject'],
  },
  {
    key: 'background',
    group: 'request',
    label: 'Background responses',
    description: 'Handles background responses without an API-key upstream.',
    values: ['drop', 'reject'],
  },
  {
    key: 'hosted_tools',
    group: 'tools',
    label: 'Hosted tools',
    description: 'Handles file search and code interpreter tools.',
    values: ['drop_tool', 'reject'],
  },
  {
    key: 'compact',
    group: 'endpoints',
    label: 'Compact responses',
    description: 'Handles the responses compact endpoint.',
    values: ['emulate', 'reject'],
  },
  {
    key: 'chat_n',
    group: 'endpoints',
    label: 'Multiple chat choices',
    description: 'Handles Chat Completions requests with n greater than one.',
    values: ['emulate', 'reject'],
  },
  {
    key: 'chat_stop',
    group: 'endpoints',
    label: 'Chat stop sequences',
    description: 'Handles stop sequences in Chat Completions requests.',
    values: ['emulate', 'drop', 'reject'],
  },
  {
    key: 'chat_seed_penalties',
    group: 'endpoints',
    label: 'Chat seed and penalties',
    description: 'Handles seed, frequency penalty, and presence penalty.',
    values: ['drop', 'reject'],
  },
  {
    key: 'transcription',
    group: 'endpoints',
    label: 'Audio transcription',
    description:
      'Controls audio transcription through the subscription dictation endpoint. The upstream keeps submitted audio for 30 days.',
    values: ['disabled', 'enabled'],
  },
];

const VALUE_LABELS: Record<string, string> = {
  coerce: 'Change to a supported value',
  reject: 'Reject the request',
  drop: 'Ignore the option',
  emulate: 'Emulate it',
  drop_echo: 'Remove upstream, echo in response',
  drop_tool: 'Remove the hosted tool',
  passthrough: 'Forward unchanged',
  disabled: 'Off',
  enabled: 'On',
};

export function compatValueLabel(value: string): string {
  return VALUE_LABELS[value] ?? value;
}

export function countOpenaiOauthCompatOverrides(
  value: Principal['openai_oauth_compat'],
): number {
  return Object.values(value ?? {}).filter((entry) => entry !== undefined)
    .length;
}

/** "3 overrides" or "Server defaults". */
export function openaiCompatSummary(
  value: Principal['openai_oauth_compat'],
): string {
  const count = countOpenaiOauthCompatOverrides(value);
  if (count === 0) return 'Server defaults';
  return count === 1 ? '1 override' : `${count} overrides`;
}

export function copyOverrides(
  value: Principal['openai_oauth_compat'],
): OpenaiOauthCompatOverride {
  return { ...value };
}
