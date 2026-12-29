// Plain-language explanations for request-log `error_code` values. The codes
// mirror the fixed catalog in cc-lb-engine `terminal_observer::error_codes`;
// anything outside it (future codes, plugin-provided values) falls back to a
// generic sentence and keeps the raw code visible.

/** Config surface that can resolve the failure, when there is one. */
export type ErrorCodeTarget =
  'principal-router' | 'principal-limits' | 'upstream';

/** DOM ids of the principal detail cards the explanations link to. */
export const PRINCIPAL_ROUTER_ANCHOR = 'principal-router';
export const PRINCIPAL_LIMITS_ANCHOR = 'principal-default-limits';

export interface ErrorCodeExplanation {
  /** What happened, when the result's title does not say it already. */
  summary?: string;
  nextStep: string | null;
  target: ErrorCodeTarget | null;
  known: boolean;
}

type ErrorCodeCopy = Omit<ErrorCodeExplanation, 'known'>;

const KNOWN: Record<string, ErrorCodeCopy> = {
  body_too_large: {
    nextStep: 'Send a smaller request.',
    target: null,
  },
  body_read_failed: {
    nextStep: 'Retry the request; check the client connection if it repeats.',
    target: null,
  },
  invalid_json: {
    nextStep: 'Fix the request payload in the client.',
    target: null,
  },
  authentication_failed: {
    nextStep: 'Check that the client sends a valid, unrevoked key.',
    target: null,
  },
  principal_missing: {
    nextStep: 'Check that the principal still exists.',
    target: null,
  },
  router_pipeline_unavailable: {
    nextStep: 'Review the router chain on the principal.',
    target: 'principal-router',
  },
  route_no_upstream_after_filter: {
    nextStep:
      'Loosen the filter chain on the principal’s router, or enable an upstream it allows.',
    target: 'principal-router',
  },
  route_not_configured: {
    nextStep:
      'Review the principal’s router and shape plugin, and check that the chosen upstream exists and is enabled.',
    target: 'principal-router',
  },
  route_not_found: {
    summary: 'No proxy endpoint matches the requested path.',
    nextStep: 'Check the URL the client calls.',
    target: null,
  },
  method_not_allowed: {
    nextStep: 'Check the HTTP method the client uses.',
    target: null,
  },
  operation_not_supported: {
    summary: 'The requested operation is not supported.',
    nextStep: 'Use a supported endpoint or provider.',
    target: null,
  },
  compat_unsupported_parameter: {
    summary:
      'The request uses a parameter unsupported by the subscription upstream.',
    nextStep: 'Remove the parameter or use an API-key upstream.',
    target: 'upstream',
  },
  drain_rejected: {
    nextStep: 'Retry once the proxy is back up.',
    target: null,
  },
  upstream_affinity_unavailable: {
    nextStep: '409: turn its upstream on or start a new thread. 503: retry.',
    target: 'upstream',
  },
  limit_rejected: {
    nextStep: 'Try again later, or raise the cap.',
    target: 'principal-limits',
  },
  signer_failed: {
    nextStep:
      'Check the upstream’s credentials; reconnect it if they are unreadable or expired.',
    target: 'upstream',
  },
  upstream_dispatch_failed: {
    nextStep: 'Check the upstream’s endpoint and network reachability.',
    target: 'upstream',
  },
  upstream_4xx: {
    nextStep: null,
    target: 'upstream',
  },
  upstream_5xx: {
    nextStep: 'Retry; if it repeats, check the upstream’s status.',
    target: 'upstream',
  },
  upstream_stream_error: {
    summary: 'The upstream reported an error while streaming the response.',
    nextStep: 'Retry.',
    target: 'upstream',
  },
  upstream_refusal: {
    nextStep: null,
    target: null,
  },
  upstream_context_window_exceeded: {
    nextStep:
      'Shorten the conversation or switch to a model with a larger context.',
    target: null,
  },
  upstream_abnormal_stop: {
    summary: 'The model stopped before it completed the response.',
    nextStep: 'See the upstream error below for the model’s stop reason.',
    target: null,
  },
  tower_timeout: {
    nextStep: 'Retry; check the upstream’s latency if it repeats.',
    target: null,
  },
  terminal_dropped: {
    nextStep: null,
    target: null,
  },
  client_closed_request: {
    nextStep: null,
    target: null,
  },
  model_not_allowed: {
    nextStep:
      'Add the model to the principal’s allowed models, or switch the client to an allowed model.',
    target: 'principal-limits',
  },
  principal_disabled: {
    nextStep:
      'Re-enable the principal in Principals if it should continue sending requests.',
    target: 'principal-limits',
  },
  key_revoked: {
    nextStep:
      'Issue a new proxy key or switch the client to an active credential.',
    target: 'principal-limits',
  },
  key_expired: {
    nextStep: 'Issue a new proxy key or rotate the client credential.',
    target: 'principal-limits',
  },
  output_cap_exceeded: {
    nextStep: 'Lower max output tokens, or raise the cap.',
    target: 'principal-limits',
  },
  limit_unsatisfiable: {
    nextStep: 'Reduce the request size or raise the principal’s cap.',
    target: 'principal-limits',
  },
  limit_unavailable: {
    nextStep:
      'Retry shortly; if it persists, check pricing catalog or limit storage health.',
    target: null,
  },
  muse_subscription_requires_muse_code: {
    summary:
      'Only Muse Code subscriptions matched, and Meta limits those to requests from Muse Code.',
    nextStep:
      'Add a pay-as-you-go Muse API key upstream for other clients, or send the request from Muse Code.',
    target: null,
  },
};

export const REQUEST_ERROR_CODES = Object.keys(KNOWN);

const EXHAUSTED_POOL: ErrorCodeCopy = {
  summary:
    'Every subscription that could serve this request has used up its quota.',
  nextStep:
    'Wait for a limit to reset, or allow another subscription or an API key on the principal’s router.',
  target: 'principal-router',
};

/** Whether cc-lb refused because every matching subscription ran out of quota. */
export function isExhaustedPool(code: string, status?: number | null): boolean {
  return code === 'route_no_upstream_after_filter' && status === 429;
}

// Older events used limit_rejected for several distinct admission failures.
const LEGACY_LIMIT_REJECTIONS: Partial<Record<number, ErrorCodeCopy>> = {
  400: {
    summary: 'The request violated a configured output-token cap.',
    nextStep: KNOWN.output_cap_exceeded.nextStep,
    target: 'principal-limits',
  },
  401: {
    nextStep: 'Rotate or reissue the client’s proxy key.',
    target: 'principal-limits',
  },
  403: {
    summary:
      'A principal policy or access check rejected the request (such as an unallowed model or disabled principal).',
    nextStep: 'Check the principal’s allowed models and enabled status.',
    target: 'principal-limits',
  },
  503: {
    summary: 'A limit backend or cost-estimation check was unavailable.',
    nextStep:
      'Retry shortly; if it persists, check limit storage or pricing catalog health.',
    target: null,
  },
};

export function explainErrorCode(
  code: string,
  status?: number | null,
): ErrorCodeExplanation {
  const byStatus = isExhaustedPool(code, status)
    ? EXHAUSTED_POOL
    : code === 'limit_rejected' && status != null
      ? LEGACY_LIMIT_REJECTIONS[status]
      : undefined;
  const known = byStatus ?? KNOWN[code];
  if (known) return { ...known, known: true };
  return {
    summary:
      'The request ended with an error the dashboard has no description for.',
    nextStep: null,
    target: null,
    known: false,
  };
}
