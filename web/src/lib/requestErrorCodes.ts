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
  summary: string;
  nextStep: string | null;
  target: ErrorCodeTarget | null;
  known: boolean;
}

type ErrorCodeCopy = Omit<ErrorCodeExplanation, 'known'>;

const KNOWN: Record<string, ErrorCodeCopy> = {
  body_too_large: {
    summary: 'The request body was larger than the proxy accepts.',
    nextStep: 'Send a smaller request.',
    target: null,
  },
  body_read_failed: {
    summary: 'The proxy could not read the request body from the client.',
    nextStep: 'Retry the request; check the client connection if it repeats.',
    target: null,
  },
  invalid_json: {
    summary: 'The request body was not valid JSON.',
    nextStep: 'Fix the request payload in the client.',
    target: null,
  },
  authentication_failed: {
    summary: 'The proxy could not authenticate the request’s API key.',
    nextStep: 'Check that the client sends a valid, unrevoked key.',
    target: null,
  },
  principal_missing: {
    summary: 'The key authenticated, but its principal could not be loaded.',
    nextStep: 'Check that the principal still exists.',
    target: null,
  },
  router_pipeline_unavailable: {
    summary:
      'The principal’s router plugin chain could not run for this request.',
    nextStep: 'Review the router chain on the principal.',
    target: 'principal-router',
  },
  route_no_upstream_after_filter: {
    summary:
      'The router’s filters removed every upstream, so none could serve the request.',
    nextStep:
      'Loosen the filter chain on the principal’s router, or enable an upstream it allows.',
    target: 'principal-router',
  },
  route_not_configured: {
    summary:
      'The router did not resolve to an available upstream for this request.',
    nextStep:
      'Review the principal’s router and check that the chosen upstream exists and is enabled.',
    target: 'principal-router',
  },
  route_not_found: {
    summary: 'No proxy endpoint matches the requested path.',
    nextStep: 'Check the URL the client calls.',
    target: null,
  },
  method_not_allowed: {
    summary: 'The endpoint exists but does not accept this HTTP method.',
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
    summary: 'The proxy was draining for shutdown and refused new requests.',
    nextStep: 'Retry once the proxy is back up.',
    target: null,
  },
  upstream_affinity_unavailable: {
    summary:
      'The upstream owning this session state is disabled, ineligible, or unknown (409), or affinity storage failed or routing state was stale (503).',
    nextStep:
      'For 409 conflicts, re-enable the owning upstream or start a fresh thread; for 503, retry once routing state refreshes or check proxy storage.',
    target: 'upstream',
  },
  limit_rejected: {
    summary: 'A rate limit on this principal or key rejected the request.',
    nextStep: 'Wait for the window to reset, or raise the principal’s limits.',
    target: 'principal-limits',
  },
  signer_failed: {
    summary:
      'The proxy could not prepare the upstream credentials for this request.',
    nextStep:
      'Check the upstream’s credentials; reconnect it if they are unreadable or expired.',
    target: 'upstream',
  },
  upstream_dispatch_failed: {
    summary: 'The request could not be delivered to the upstream.',
    nextStep: 'Check the upstream’s endpoint and network reachability.',
    target: 'upstream',
  },
  upstream_4xx: {
    summary: 'The upstream rejected the request with a client error.',
    nextStep: 'See the upstream error below for the reason.',
    target: 'upstream',
  },
  upstream_5xx: {
    summary: 'The upstream failed with a server error.',
    nextStep: 'Retry; if it repeats, check the upstream’s status.',
    target: 'upstream',
  },
  upstream_stream_error: {
    summary: 'The upstream reported an error while streaming the response.',
    nextStep: 'See the upstream error below; retry if it was transient.',
    target: 'upstream',
  },
  upstream_refusal: {
    summary: 'The model refused to complete the request.',
    nextStep: null,
    target: null,
  },
  upstream_context_window_exceeded: {
    summary: 'The request exceeded the model’s context window.',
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
    summary: 'The request took longer than the proxy’s timeout.',
    nextStep: 'Retry; check the upstream’s latency if it repeats.',
    target: null,
  },
  terminal_dropped: {
    summary: 'The request ended without a recorded outcome.',
    nextStep: null,
    target: null,
  },
  client_closed_request: {
    summary: 'The client closed the connection before the response finished.',
    nextStep: null,
    target: null,
  },
  model_not_allowed: {
    summary:
      'The requested model is not in this principal’s allowed models list.',
    nextStep:
      'Add the model to the principal’s allowed models, or switch the client to an allowed model.',
    target: 'principal-limits',
  },
  principal_disabled: {
    summary: 'This principal is disabled.',
    nextStep:
      'Re-enable the principal in Principals if it should continue sending requests.',
    target: 'principal-limits',
  },
  key_revoked: {
    summary: 'The proxy key used for this request has been revoked.',
    nextStep:
      'Issue a new proxy key or switch the client to an active credential.',
    target: 'principal-limits',
  },
  key_expired: {
    summary: 'The proxy key used for this request has expired.',
    nextStep: 'Issue a new proxy key or rotate the client credential.',
    target: 'principal-limits',
  },
  output_cap_exceeded: {
    summary:
      'The request’s output token bound violated a configured output-token cap.',
    nextStep:
      'Send a non-negative output token bound within the principal’s configured cap. If you need more output, raise the cap.',
    target: 'principal-limits',
  },
  limit_unsatisfiable: {
    summary:
      'This single request’s estimated size exceeds the configured limit cap and cannot fit even in an empty window.',
    nextStep: 'Reduce the request size or raise the principal’s limit cap.',
    target: 'principal-limits',
  },
  limit_unavailable: {
    summary:
      'The proxy could not evaluate a configured rate, cost, or concurrency limit for this request.',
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

// Older events used limit_rejected for several distinct admission failures.
const LEGACY_LIMIT_REJECTIONS: Partial<Record<number, ErrorCodeCopy>> = {
  400: {
    summary: 'The request violated a configured output-token cap.',
    nextStep: KNOWN.output_cap_exceeded.nextStep,
    target: 'principal-limits',
  },
  401: {
    summary: 'The proxy key used for this request was expired or revoked.',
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
  const legacy =
    code === 'limit_rejected' && status != null
      ? LEGACY_LIMIT_REJECTIONS[status]
      : undefined;
  const known = legacy ?? KNOWN[code];
  if (known) return { ...known, known: true };
  return {
    summary:
      'The request ended with an error the dashboard has no description for.',
    nextStep: null,
    target: null,
    known: false,
  };
}
