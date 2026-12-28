import { type RequestProtocol, resolveRequestProtocol } from '../../lib/format';
import { effectiveObservedKind } from '../../lib/harnessIdentity';
import {
  inferProviderFromModel,
  PROVIDER_LABELS,
  type ProviderFamily,
  providersForRequestEventKind,
} from '../../lib/providers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { explainErrorCode, isExhaustedPool } from '../../lib/requestErrorCodes';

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
  /**
   * The same in a row, where the provider's logo already names who answered:
   * "Rate limited". cc-lb's own refusals never share words with a provider's.
   * No wider than "Sign-in rejected"; the Status column is sized to that.
   */
  short: string;
  tone: 'good' | 'neutral' | 'bad';
  /** HTTP code, or the transport when the code says nothing. */
  code: string | null;
  /** `code` in a row. */
  shortCode: string | null;
  fix: RequestFix | null;
}

export const RESULT_TONE_CLASS: Record<RequestResult['tone'], string> = {
  good: 'text-traffic-success-text',
  neutral: 'text-text',
  bad: 'text-danger-text',
};

/** In full, and in a row where that is too long. */
type Words = readonly [label: string, short?: string];

/** Outcomes cc-lb decided itself, by `error_code`: in full, and in a row. */
const OWN_RESULTS: Record<string, Words> = {
  authentication_failed: ['Key not accepted', 'Unknown key'],
  body_read_failed: ['Request not received', 'Not received'],
  body_too_large: ['Request too large', 'Too large'],
  compat_unsupported_parameter: ['Unsupported parameter', 'Bad parameter'],
  drain_rejected: ['cc-lb was shutting down', 'cc-lb stopping'],
  invalid_json: ['Invalid JSON'],
  key_expired: ['Key expired'],
  key_revoked: ['Key revoked'],
  limit_unavailable: ['Caps not checked', 'Cap unchecked'],
  limit_unsatisfiable: ['Larger than its cap', 'Over its cap'],
  method_not_allowed: ['Method not allowed', 'Wrong method'],
  model_not_allowed: ['Model not allowed', 'Model blocked'],
  muse_subscription_requires_muse_code: [
    'For Muse Code only',
    'Muse Code only',
  ],
  operation_not_supported: ['Not supported'],
  output_cap_exceeded: ['Over the output cap', 'Output cap'],
  principal_disabled: ['Principal is off'],
  principal_missing: ['Principal not found', 'No principal'],
  route_no_upstream_after_filter: ['No upstream allowed', 'No upstream'],
  route_not_configured: ['No upstream available', 'No upstream'],
  route_not_found: ['Unknown path'],
  router_pipeline_unavailable: ['Router plugin failed', 'Router failed'],
  signer_failed: ['Upstream sign-in failed', 'Signing failed'],
  terminal_dropped: ['No result recorded', 'No result'],
  tower_timeout: ['Timed out in cc-lb', 'cc-lb timeout'],
  upstream_affinity_unavailable: [
    'Session upstream unavailable',
    'Session stuck',
  ],
  upstream_context_window_exceeded: ['Context too long', 'Context full'],
  upstream_dispatch_failed: ['Upstream unreachable', 'Unreachable'],
  upstream_refusal: ['Refused by the model', 'Model refused'],
};

/** The provider in running text: "xAI", without the product in brackets. */
export function providerName(provider: ProviderFamily): string {
  return PROVIDER_LABELS[provider].replace(/ \(.*\)$/, '');
}

/** The client left first, so the recorded message is not the provider's. */
export function clientLeft(event: RequestEventWithPhase): boolean {
  return (
    event._phase === 'final' &&
    event.upstream_error_type === 'client_closed_request'
  );
}

function isCancelled(event: RequestEventWithPhase): boolean {
  return (
    event._phase === 'final' &&
    (event.status === 499 ||
      event.error_code === 'client_closed_request' ||
      clientLeft(event))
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
): Pick<RequestResult, 'kind' | 'label' | 'short'> {
  const type = (event.upstream_error_type ?? '').toLowerCase();
  const { status } = event;
  if (type.includes('rate_limit') || type.includes('usage_limit')) {
    return {
      kind: 'rate-limited',
      label: `Rate limited by ${who}`,
      short: 'Rate limited',
    };
  }
  if (type.includes('overloaded') || status === 529) {
    return { kind: 'overloaded', label: 'Overloaded', short: 'Overloaded' };
  }
  if (type.includes('invalid_request')) {
    return {
      kind: 'error',
      label: 'Invalid request',
      short: 'Invalid request',
    };
  }
  if (type.includes('authentication') || status === 401) {
    return {
      kind: 'error',
      label: `Sign-in rejected by ${who}`,
      short: 'Sign-in rejected',
    };
  }
  if (type.includes('permission') || status === 403) {
    return { kind: 'error', label: `Refused by ${who}`, short: 'Refused' };
  }
  if (type.includes('not_found') || status === 404) {
    return { kind: 'error', label: `Not found at ${who}`, short: 'Not found' };
  }
  if (status === 429) {
    return {
      kind: 'rate-limited',
      label: `Rate limited by ${who}`,
      short: 'Rate limited',
    };
  }
  if (status >= 500)
    return { kind: 'error', label: `Error at ${who}`, short: 'Provider error' };
  if (status >= 400)
    return { kind: 'error', label: `Rejected by ${who}`, short: 'Rejected' };
  return {
    kind: 'error',
    label: 'Failed mid-response',
    short: 'Failed midway',
  };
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
  const partial = event._phase === 'partial';
  const websocket = protocol === 'websocket';
  const code = partial
    ? websocket
      ? 'WebSocket'
      : null
    : codeText(event.status, protocol) || null;
  const shortCode = websocket ? 'WS' : code;
  const codes = { code, shortCode };
  const plain = (
    kind: RequestResultKind,
    label: string,
    tone: RequestResult['tone'],
  ): RequestResult => ({
    kind,
    label,
    short: label,
    tone,
    ...codes,
    fix: null,
  });
  if (partial) return plain('progress', 'In progress', 'neutral');
  if (isCancelled(event)) {
    // A Live or Realtime session, which records how the client left it.
    return websocket && clientLeft(event)
      ? {
          ...plain('cancelled', 'Session ended early', 'neutral'),
          short: 'Ended early',
        }
      : plain('cancelled', 'Cancelled', 'neutral');
  }
  const errorCode = event.error_code || null;
  const failed =
    event.status >= 400 || errorCode != null || !!event.upstream_error_type;
  if (!failed) return plain('ok', 'OK', 'good');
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
    return {
      kind: 'cap',
      label: 'Cap set in cc-lb',
      short: 'cc-lb cap',
      tone: 'bad',
      ...codes,
      fix,
    };
  }
  const own: Words | undefined =
    errorCode === 'limit_rejected'
      ? event.status === 401
        ? ['Key expired or revoked', 'Key not valid']
        : ['Refused by cc-lb', 'cc-lb refused']
      : errorCode && isExhaustedPool(errorCode, event.status)
        ? ['All subscriptions used up', 'No quota left']
        : errorCode
          ? OWN_RESULTS[errorCode]
          : undefined;
  if (own) {
    const [label, short = label] = own;
    return { kind: 'error', label, short, tone: 'bad', ...codes, fix };
  }
  const who = provider ? providerName(provider) : 'the upstream';
  return { ...providerFailure(event, who), tone: 'bad', ...codes, fix };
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
    !clientLeft(event) &&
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
  if (event.ingress_provider != null) return event.ingress_provider;
  // Rows without a recorded ingress provider predate Muse.
  const inferred = providersForRequestEventKind(event.event_kind).filter(
    (provider) => provider !== 'muse',
  );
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
  return inferProviderFromModel(event.model);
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
