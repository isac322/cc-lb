const DASH = '—';

/** Token components of a usage bucket or request event. */
export interface TokenComponents {
  input_tokens?: number | null;
  output_tokens?: number | null;
  cache_creation_input_tokens?: number | null;
  cache_write_input_tokens?: number | null;
  cache_read_input_tokens?: number | null;
}

/**
 * Total tokens the model processed.
 *
 * All components must be summed: `input_tokens` counts only the tokens after the last cache
 * breakpoint, so on a cached workload the cache read and creation/write terms carry most of
 * the volume and an input+output sum understates throughput by an order of magnitude.
 */
export function sumTokens(b: TokenComponents): number {
  return (
    (b.input_tokens ?? 0) +
    (b.output_tokens ?? 0) +
    (b.cache_creation_input_tokens ?? 0) +
    (b.cache_write_input_tokens ?? 0) +
    (b.cache_read_input_tokens ?? 0)
  );
}

export type RequestProtocol = 'http' | 'http_sse' | 'http_stream' | 'websocket';

export function resolveRequestProtocol(event: {
  protocol?: RequestProtocol | null;
  source_kind?: string | null;
  status?: number | null;
  provider_session_id?: string | null;
  provider_connection_id?: string | null;
  sse_event_count?: number | null;
  stream_total_ms?: number | null;
  stream?: boolean | null;
}): RequestProtocol | null {
  if (event.protocol != null) return event.protocol;
  if (event.source_kind === 'renewal') return null;
  if (
    event.status === 101 ||
    event.provider_session_id != null ||
    event.provider_connection_id != null
  ) {
    return 'websocket';
  }
  if (
    event.sse_event_count != null ||
    event.stream_total_ms != null ||
    event.stream === true
  ) {
    return 'http_sse';
  }
  return 'http';
}

export function protocolLabel(
  protocol: RequestProtocol | null | undefined,
): string {
  switch (protocol) {
    case 'websocket':
      return 'WebSocket';
    case 'http_sse':
      return 'HTTP (SSE)';
    case 'http_stream':
      return 'HTTP (Stream)';
    case 'http':
      return 'HTTP';
    default:
      return DASH;
  }
}

export type RequestOutcome =
  | { type: 'partial' }
  | {
      type: 'client_disconnected';
      status: number;
      error_code: string;
      protocol?: RequestProtocol | null;
    }
  | {
      type: 'ws_completed';
      status: number;
      error_code: null;
      protocol: 'websocket';
    }
  | {
      type: 'semantic_error';
      status: number;
      error_code?: string | null;
      upstream_error_type?: string | null;
      label: string;
      protocol?: RequestProtocol | null;
    }
  | {
      type: 'completed';
      status: number;
      error_code?: string | null;
      protocol?: RequestProtocol | null;
    };

export function getRequestOutcome(
  isPartial: boolean,
  status: number,
  error_code?: string | null,
  upstream_error_type?: string | null,
  protocol?: RequestProtocol | null,
): RequestOutcome {
  if (isPartial) return { type: 'partial' };
  if (protocol === 'websocket') {
    if (error_code === 'client_closed_request') {
      return {
        type: 'client_disconnected',
        status,
        error_code,
        protocol,
      };
    }
    if (error_code == null && upstream_error_type == null && status < 400) {
      return {
        type: 'ws_completed',
        status,
        error_code: null,
        protocol,
      };
    }
    return {
      type: 'semantic_error',
      status,
      error_code,
      upstream_error_type,
      label: upstream_error_type || error_code || 'Request failed',
      protocol,
    };
  }
  if (status === 499 && error_code === 'client_closed_request') {
    return { type: 'client_disconnected', status, error_code };
  }
  // A recorded error_code on a 2xx means the response was delivered to the
  // client as a success but the request still ended abnormally (mid-stream
  // error, upstream refusal, context-window overflow, …). The wire status
  // stays 200 while the outcome is an error, so any terminal error code —
  // not a per-code allowlist — marks the row.
  if (status >= 200 && status < 300 && error_code != null) {
    return {
      type: 'semantic_error',
      status,
      error_code,
      upstream_error_type,
      label: upstream_error_type || error_code || 'Request failed',
    };
  }
  return { type: 'completed', status, error_code };
}

export function statusTone(s: number): 'ok' | 'warn' | 'danger' | 'neutral' {
  if (s >= 500) return 'danger';
  if (s >= 400) return 'warn';
  if (s >= 200 && s < 300) return 'ok';
  return 'neutral';
}

/** Text ink for an explicit status tone (`*-text` tokens only). */
export const STATUS_TONE_TEXT_CLASS: Record<
  'ok' | 'warn' | 'danger' | 'neutral',
  string
> = {
  ok: 'text-traffic-success-text',
  warn: 'text-warn-text',
  danger: 'text-danger-text',
  neutral: 'text-text-muted',
};

/** Text ink for an explicit HTTP status; null/unknown stays neutral. */
export function httpStatusTextClass(status: number | null | undefined): string {
  return STATUS_TONE_TEXT_CLASS[statusTone(status ?? 0)];
}

export function requestOutcomeTone(
  outcome: RequestOutcome,
): 'ok' | 'warn' | 'danger' | 'neutral' {
  if (outcome.type === 'partial') return 'neutral';
  if (outcome.type === 'client_disconnected') return 'warn';
  if (outcome.type === 'ws_completed') return 'ok';
  if (outcome.type === 'semantic_error') return 'danger';
  return statusTone(outcome.status);
}

export function cacheHitRatio(components: TokenComponents): number | null {
  const input = components.input_tokens ?? 0;
  const created = components.cache_creation_input_tokens ?? 0;
  const written = components.cache_write_input_tokens ?? 0;
  const read = components.cache_read_input_tokens ?? 0;
  const denom = input + created + written + read;
  if (denom <= 0) return null;
  return read / denom;
}

export function cacheMissRatio(components: TokenComponents): number | null {
  const input = components.input_tokens ?? 0;
  const created = components.cache_creation_input_tokens ?? 0;
  const written = components.cache_write_input_tokens ?? 0;
  const read = components.cache_read_input_tokens ?? 0;
  const denom = input + created + written + read;
  if (denom <= 0) return null;
  return (input + created + written) / denom;
}
