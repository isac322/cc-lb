import { type RequestProtocol, resolveRequestProtocol } from '../../lib/format';
import { effectiveObservedKind } from '../../lib/harnessIdentity';
import {
  PROVIDER_LABELS,
  type ProviderFamily,
  providersForRequestEventKind,
} from '../../lib/providers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { explainErrorCode } from '../../lib/requestErrorCodes';

export type RequestResultKind =
  | 'ok'
  | 'progress'
  | 'cancelled'
  | 'rate-limited'
  | 'overloaded'
  | 'cap'
  | 'error';

/** Where the fix for a failed request lives. */
export type RequestFix = 'upstream' | 'principal-caps' | 'principal-routing';

export interface RequestResult {
  kind: RequestResultKind;
  /** The outcome in words: "OK", "Rate limited by Anthropic". */
  label: string;
  tone: 'good' | 'neutral' | 'bad';
  /** HTTP code, or the transport when the code says nothing. */
  code: string | null;
  fix: RequestFix | null;
}

export const RESULT_TONE_CLASS: Record<RequestResult['tone'], string> = {
  good: 'text-traffic-success-text',
  neutral: 'text-text',
  bad: 'text-danger-text',
};

/** Outcomes cc-lb decided itself, by `error_code`. */
const OWN_RESULTS: Record<string, string> = {
  authentication_failed: 'Key not accepted',
  body_read_failed: 'Request not received',
  body_too_large: 'Request too large',
  compat_unsupported_parameter: 'Unsupported parameter',
  drain_rejected: 'cc-lb was shutting down',
  invalid_json: 'Invalid JSON',
  key_expired: 'Key expired',
  key_revoked: 'Key revoked',
  limit_unavailable: 'Caps not checked',
  limit_unsatisfiable: 'Larger than its cap',
  method_not_allowed: 'Method not allowed',
  model_not_allowed: 'Model not allowed',
  operation_not_supported: 'Not supported',
  output_cap_exceeded: 'Over the output cap',
  principal_disabled: 'Principal is off',
  principal_missing: 'Principal not found',
  route_no_upstream_after_filter: 'No upstream allowed',
  route_not_configured: 'No upstream available',
  route_not_found: 'Unknown path',
  router_pipeline_unavailable: 'Router plugin failed',
  signer_failed: 'Upstream sign-in failed',
  terminal_dropped: 'No result recorded',
  tower_timeout: 'Timed out in cc-lb',
  upstream_affinity_unavailable: 'Session upstream unavailable',
  upstream_context_window_exceeded: 'Context too long',
  upstream_dispatch_failed: 'Upstream unreachable',
  upstream_refusal: 'Refused by the model',
};

/** The provider in running text: "xAI", without the product in brackets. */
export function providerName(provider: ProviderFamily): string {
  return PROVIDER_LABELS[provider].replace(/ \(.*\)$/, '');
}

function isCancelled(event: RequestEventWithPhase): boolean {
  return (
    event._phase === 'final' &&
    (event.status === 499 || event.error_code === 'client_closed_request')
  );
}

function codeText(
  status: number,
  protocol: RequestProtocol | null | undefined,
): string {
  // A WebSocket upgrade or a delivered 2xx is not the outcome's code.
  if (protocol === 'websocket') return 'WebSocket';
  return status > 0 ? String(status) : '';
}

function providerFailure(
  event: RequestEventWithPhase & { _phase: 'final' },
  who: string,
): Pick<RequestResult, 'kind' | 'label'> {
  const type = (event.upstream_error_type ?? '').toLowerCase();
  const { status } = event;
  if (type.includes('rate_limit') || type.includes('usage_limit')) {
    return { kind: 'rate-limited', label: `Rate limited by ${who}` };
  }
  if (type.includes('overloaded') || status === 529) {
    return { kind: 'overloaded', label: 'Overloaded' };
  }
  if (type.includes('invalid_request')) {
    return { kind: 'error', label: 'Invalid request' };
  }
  if (type.includes('authentication') || status === 401) {
    return { kind: 'error', label: `Sign-in rejected by ${who}` };
  }
  if (type.includes('permission') || status === 403) {
    return { kind: 'error', label: `Refused by ${who}` };
  }
  if (type.includes('not_found') || status === 404) {
    return { kind: 'error', label: `Not found at ${who}` };
  }
  if (status === 429) {
    return { kind: 'rate-limited', label: `Rate limited by ${who}` };
  }
  if (status >= 500) return { kind: 'error', label: `Error at ${who}` };
  if (status >= 400) return { kind: 'error', label: `Rejected by ${who}` };
  return { kind: 'error', label: 'Failed mid-response' };
}

/**
 * The outcome of one request in words. cc-lb's own refusals are named as such,
 * so a cap set here never reads as a provider limit.
 */
export function requestResult(
  event: RequestEventWithPhase,
  provider: ProviderFamily | null,
): RequestResult {
  const protocol = resolveRequestProtocol(event);
  if (event._phase === 'partial') {
    return {
      kind: 'progress',
      label: 'In progress',
      tone: 'neutral',
      code: protocol === 'websocket' ? 'WebSocket' : null,
      fix: null,
    };
  }
  const code = codeText(event.status, protocol) || null;
  if (isCancelled(event)) {
    return {
      kind: 'cancelled',
      label: 'Cancelled',
      tone: 'neutral',
      code,
      fix: null,
    };
  }
  const errorCode = event.error_code || null;
  const failed =
    event.status >= 400 || errorCode != null || !!event.upstream_error_type;
  if (!failed) {
    return { kind: 'ok', label: 'OK', tone: 'good', code, fix: null };
  }
  const target =
    errorCode == null ? null : explainErrorCode(errorCode, event.status).target;
  const fix: RequestFix | null =
    target === 'principal-limits'
      ? 'principal-caps'
      : target === 'principal-router'
        ? 'principal-routing'
        : target;
  if (
    errorCode === 'limit_rejected' &&
    ![400, 401, 403, 503].includes(event.status)
  ) {
    return { kind: 'cap', label: 'Cap set in cc-lb', tone: 'bad', code, fix };
  }
  const ownLabel =
    errorCode === 'limit_rejected'
      ? event.status === 401
        ? 'Key expired or revoked'
        : 'Refused by cc-lb'
      : errorCode
        ? OWN_RESULTS[errorCode]
        : undefined;
  if (ownLabel) {
    return { kind: 'error', label: ownLabel, tone: 'bad', code, fix };
  }
  const who = provider ? providerName(provider) : 'the upstream';
  return { ...providerFailure(event, who), tone: 'bad', code, fix };
}

/** Whether the provider, rather than cc-lb or the client, ended the request. */
export function isProviderFailure(event: RequestEventWithPhase): boolean {
  return (
    event._phase === 'final' && !isCancelled(event) && hasProviderError(event)
  );
}

/** Whether the provider reported an error, however the request ended. */
export function hasProviderError(event: RequestEventWithPhase): boolean {
  return (
    event._phase === 'final' &&
    Boolean(
      event.upstream_error_type ||
        event.upstream_error_code ||
        event.upstream_error_message,
    )
  );
}

const KIND_LABELS: Record<string, string> = {
  advisor: 'Advisor',
  auto_thinking: 'Auto thinking',
  compaction: 'Compaction',
  guardian: 'Guardian',
  look_at: 'Vision',
  main: 'Main',
  memory: 'Memory',
  notification: 'Notification',
  prewarm: 'Warm-up',
  recap: 'Recap',
  review: 'Review',
  session_title: 'Title',
  side: 'Side question',
  subagent: 'Subagent',
  unknown: 'Unknown kind',
};

export function requestKindLabel(kind: string): string {
  const words = kind.replaceAll('_', ' ');
  return KIND_LABELS[kind] ?? words.charAt(0).toUpperCase() + words.slice(1);
}

/**
 * The filter for the session a row shows. Clients that report a session run
 * subagents in threads of their own, so only the session finds all of its
 * requests; for the others the thread is the session.
 */
export function sessionFilterOf(
  event: RequestEventWithPhase,
): { field: 'session_id' | 'session'; value: string } | null {
  const session = event.harness_identity?.session_id;
  if (session) return { field: 'session_id', value: session };
  return event.thread_id ? { field: 'session', value: event.thread_id } : null;
}

/** The kind of any request, ordinary main-loop ones included. */
export function kindLabel(event: RequestEventWithPhase): string | null {
  const kind = effectiveObservedKind(event)?.trim();
  return kind ? requestKindLabel(kind) : null;
}

/** The kind worth naming in a row: none for ordinary main-loop requests. */
export function notableKind(event: RequestEventWithPhase): string | null {
  const kind = effectiveObservedKind(event)?.trim();
  return kind && kind !== 'main' ? requestKindLabel(kind) : null;
}

const CLAUDE_PREFIX = 'claude-';

/** The model as rows show it: the vendor prefix every Claude model shares is dropped. */
export function shortModel(model: string): string {
  return model.startsWith(CLAUDE_PREFIX)
    ? model.slice(CLAUDE_PREFIX.length)
    : model;
}

const MODEL_PREFIXES: readonly [ProviderFamily, RegExp][] = [
  ['anthropic', /^claude/],
  [
    'openai',
    /^(gpt-|gpt[456]|o[134]|chatgpt|codex|text-embedding|whisper|tts-|dall-e)/,
  ],
  ['gemini', /^(gemini|imagen|veo|gemma)/],
  ['xai', /^grok/],
];

export function providerFromModel(
  model: string | null | undefined,
): ProviderFamily | null {
  const name = model?.trim().toLowerCase().replace(/^.*\//, '');
  if (!name) return null;
  return MODEL_PREFIXES.find(([, prefix]) => prefix.test(name))?.[0] ?? null;
}

export function providerForEvent(
  event: RequestEventWithPhase,
  providerByUpstream?: ReadonlyMap<string, ProviderFamily>,
  providerScope?: ProviderFamily,
): ProviderFamily | null {
  const upstreamProvider =
    event.upstream_id == null
      ? undefined
      : providerByUpstream?.get(event.upstream_id);
  if (upstreamProvider != null) return upstreamProvider;
  const inferred = providersForRequestEventKind(event.event_kind);
  if (inferred.length === 1) return inferred[0];
  if (providerScope) return providerScope;
  // Google endpoints that no upstream or model name identifies.
  if (
    event.provider === 'google' ||
    event.provider === 'gemini' ||
    /^(?:gemini|imagen|veo)_/.test(event.event_kind ?? '')
  ) {
    return 'gemini';
  }
  return providerFromModel(event.model);
}

export function eventIdentity(event: {
  event_id?: string;
  request_id: string;
}): string {
  return event.event_id ?? event.request_id;
}

export interface PromptTokens {
  prompt: number;
  output: number;
  /** Share of the prompt read from cache, 0-1; null without a prompt. */
  cached: number | null;
}

export function promptTokens(event: RequestEventWithPhase): PromptTokens {
  const read = event.cache_read_input_tokens ?? 0;
  const prompt =
    read +
    (event.cache_creation_input_tokens_5m ?? 0) +
    (event.cache_creation_input_tokens_1h ?? 0) +
    (event.cache_write_input_tokens ?? 0) +
    (event.input_tokens ?? 0) +
    Math.max(0, event.tool_use_prompt_tokens ?? 0);
  return {
    prompt,
    output: event.output_tokens ?? 0,
    cached: prompt > 0 ? read / prompt : null,
  };
}

/** Total time so far, or in full once the request ended. */
export function tookMs(event: RequestEventWithPhase): number | null {
  return event._phase === 'final'
    ? event.duration_ms
    : (event.elapsed_ms ?? null);
}
