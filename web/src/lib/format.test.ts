import { describe, expect, it } from 'vitest';
import {
  cacheHitRatio,
  cacheMissRatio,
  getRequestOutcome,
  protocolLabel,
  requestOutcomeTone,
  resolveRequestProtocol,
  sumTokens,
} from './format';

describe('cache ratios', () => {
  it('returns null for a zero denominator', () => {
    const components = {};
    expect(cacheHitRatio(components)).toBeNull();
    expect(cacheMissRatio(components)).toBeNull();
  });

  it('reports a pure cache hit', () => {
    const components = { cache_read_input_tokens: 500 };
    expect(cacheHitRatio(components)).toBe(1);
    expect(cacheMissRatio(components)).toBe(0);
  });

  it('reports a pure cache creation miss', () => {
    const components = { cache_creation_input_tokens: 500 };
    expect(cacheHitRatio(components)).toBe(0);
    expect(cacheMissRatio(components)).toBe(1);
  });

  it('includes input, creation, write, and read tokens in the denominator and sumTokens', () => {
    const components = {
      input_tokens: 200,
      cache_creation_input_tokens: 300,
      cache_read_input_tokens: 500,
    };
    expect(cacheHitRatio(components)).toBe(0.5);
    expect(cacheMissRatio(components)).toBe(0.5);

    const openaiWritten = {
      input_tokens: 200,
      output_tokens: 100,
      cache_write_input_tokens: 300,
      cache_read_input_tokens: 500,
    };
    expect(sumTokens(openaiWritten)).toBe(1100);
    expect(cacheHitRatio(openaiWritten)).toBe(0.5);
    expect(cacheMissRatio(openaiWritten)).toBe(0.5);
  });
});

describe('getRequestOutcome', () => {
  it('returns partial for isPartial=true', () => {
    expect(getRequestOutcome(true, 200, null)).toEqual({ type: 'partial' });
  });
  it('returns client_disconnected for 499 + client_closed_request', () => {
    expect(getRequestOutcome(false, 499, 'client_closed_request')).toEqual({
      type: 'client_disconnected',
      status: 499,
      error_code: 'client_closed_request',
    });
  });
  it('returns completed for 499 with other error code', () => {
    expect(getRequestOutcome(false, 499, 'other_error')).toEqual({
      type: 'completed',
      status: 499,
      error_code: 'other_error',
    });
  });
  it('returns completed for 0/terminal_dropped', () => {
    expect(getRequestOutcome(false, 0, 'terminal_dropped')).toEqual({
      type: 'completed',
      status: 0,
      error_code: 'terminal_dropped',
    });
  });
  it('returns completed for 504/tower_timeout', () => {
    expect(getRequestOutcome(false, 504, 'tower_timeout')).toEqual({
      type: 'completed',
      status: 504,
      error_code: 'tower_timeout',
    });
  });
  it('returns completed for 200', () => {
    expect(getRequestOutcome(false, 200, null)).toEqual({
      type: 'completed',
      status: 200,
      error_code: null,
    });
  });
  it('returns semantic_error for a completed 2xx upstream stream error', () => {
    expect(
      getRequestOutcome(
        false,
        200,
        'upstream_stream_error',
        'overloaded_error',
      ),
    ).toEqual({
      type: 'semantic_error',
      status: 200,
      error_code: 'upstream_stream_error',
      upstream_error_type: 'overloaded_error',
      label: 'overloaded_error',
    });
  });
  it('falls back to the terminal error code when the upstream type is absent', () => {
    expect(
      getRequestOutcome(false, 200, 'upstream_stream_error', null),
    ).toEqual({
      type: 'semantic_error',
      status: 200,
      error_code: 'upstream_stream_error',
      upstream_error_type: null,
      label: 'upstream_stream_error',
    });
  });
  it('returns semantic_error for a 2xx upstream refusal', () => {
    expect(
      getRequestOutcome(false, 200, 'upstream_refusal', 'refusal'),
    ).toEqual({
      type: 'semantic_error',
      status: 200,
      error_code: 'upstream_refusal',
      upstream_error_type: 'refusal',
      label: 'refusal',
    });
  });
  it('returns semantic_error for any 2xx row carrying a terminal error code', () => {
    expect(getRequestOutcome(false, 200, 'terminal_without_partial')).toEqual({
      type: 'semantic_error',
      status: 200,
      error_code: 'terminal_without_partial',
      upstream_error_type: undefined,
      label: 'terminal_without_partial',
    });
  });
  it('keeps an HTTP error numeric even when structured upstream details exist', () => {
    expect(
      getRequestOutcome(false, 429, 'upstream_4xx', 'rate_limit_error'),
    ).toEqual({
      type: 'completed',
      status: 429,
      error_code: 'upstream_4xx',
    });
  });

  it('classifies websocket outcomes without surfacing HTTP 101 errors on normal completion', () => {
    expect(getRequestOutcome(false, 101, null, null, 'websocket')).toEqual({
      type: 'ws_completed',
      status: 101,
      error_code: null,
      protocol: 'websocket',
    });
    expect(
      requestOutcomeTone(
        getRequestOutcome(false, 101, null, null, 'websocket'),
      ),
    ).toBe('ok');

    const wsDisconnected = getRequestOutcome(
      false,
      101,
      'client_closed_request',
      null,
      'websocket',
    );
    expect(wsDisconnected).toEqual({
      type: 'client_disconnected',
      status: 101,
      error_code: 'client_closed_request',
      protocol: 'websocket',
    });
    expect(requestOutcomeTone(wsDisconnected)).toBe('warn');

    const wsError = getRequestOutcome(
      false,
      101,
      'upstream_connection_closed',
      'upstream_error',
      'websocket',
    );
    expect(wsError.type).toBe('semantic_error');
    expect(requestOutcomeTone(wsError)).toBe('danger');

    const wsSyntheticError = getRequestOutcome(
      false,
      502,
      'upstream_5xx',
      null,
      'websocket',
    );
    expect(wsSyntheticError).toEqual({
      type: 'semantic_error',
      status: 502,
      error_code: 'upstream_5xx',
      upstream_error_type: null,
      label: 'upstream_5xx',
      protocol: 'websocket',
    });
    expect(requestOutcomeTone(wsSyntheticError)).toBe('danger');
  });
});

describe('resolveRequestProtocol & protocolLabel', () => {
  it('prefers explicit protocol and handles renewals and legacy fallbacks', () => {
    expect(
      resolveRequestProtocol({ protocol: 'http_stream', status: 200 }),
    ).toBe('http_stream');
    expect(
      resolveRequestProtocol({ source_kind: 'renewal', status: 200 }),
    ).toBeNull();
    expect(resolveRequestProtocol({ status: 101 })).toBe('websocket');
    expect(
      resolveRequestProtocol({ status: 200, provider_session_id: 'resp_1' }),
    ).toBe('websocket');
    expect(resolveRequestProtocol({ status: 200, sse_event_count: 3 })).toBe(
      'http_sse',
    );
    expect(resolveRequestProtocol({ status: 200, stream: true })).toBe(
      'http_sse',
    );
    expect(resolveRequestProtocol({ status: 200 })).toBe('http');

    expect(protocolLabel('websocket')).toBe('WebSocket');
    expect(protocolLabel('http_sse')).toBe('HTTP (SSE)');
    expect(protocolLabel('http_stream')).toBe('HTTP (Stream)');
    expect(protocolLabel('http')).toBe('HTTP');
    expect(protocolLabel(null)).toBe('—');
  });
});
