import { describe, expect, it } from 'vitest';
import type { RequestEvent } from '../../../lib/api';
import type { RequestEventWithPhase } from '../../../lib/RequestEventTypes';
import {
  computeLatencyAttribution,
  computeStageGroups,
  deriveOtherSetup,
  deriveProxyTimelineDuration,
  deriveSetupOverhead,
  hasSetupTimingBreakdown,
  setupTimingTotal,
} from './computeStageGroups';

function ev(overrides: Partial<RequestEvent>): RequestEventWithPhase {
  return {
    ts: 1234567890,
    request_id: 'req_test',
    status: 200,
    duration_ms: 0,
    _phase: 'final',
    ...overrides,
  } satisfies RequestEventWithPhase;
}

describe('computeStageGroups', () => {
  it('returns all zero groups for empty event', () => {
    expect(computeStageGroups(ev({}))).toEqual({
      internalPre: 0,
      setupOverhead: 0,
      wait: 0,
      upstream: 0,
      body: 0,
      internalPost: 0,
      unaccounted: 0,
      accounted: 0,
      rawResidual: 0,
    });
  });

  it('sums internal pre stages', () => {
    const r = computeStageGroups(
      ev({
        auth_ms: 50,
        route_ms: 30,
        limit_reserve_ms: 10,
        shape_ms: 5,
        sign_ms: 2,
        duration_ms: 1000,
      }),
    );
    expect(r.internalPre).toBe(97);
  });

  it('sums wait stages', () => {
    const r = computeStageGroups(
      ev({
        bulkhead_wait_ms: 3,
        dns_ms: 100,
        duration_ms: 1000,
      }),
    );
    expect(r.wait).toBe(103);
  });

  it('derives upstream as connect + remaining ttfb', () => {
    const r = computeStageGroups(
      ev({
        bulkhead_wait_ms: 5,
        dns_ms: 20,
        connect_ms: 75,
        upstream_ttfb_ms: 500,
        duration_ms: 1000,
      }),
    );
    // connect_ms (75) + (ttfb 500 - bulkhead 5 - dns 20 - connect 75) = 75 + 400 = 475
    expect(r.upstream).toBe(475);
  });

  it('clamps upstream to connect only when ttfb less than sum of pre-stages', () => {
    const r = computeStageGroups(
      ev({
        bulkhead_wait_ms: 50,
        dns_ms: 200,
        connect_ms: 300,
        upstream_ttfb_ms: 100,
        duration_ms: 1000,
      }),
    );
    // upstream_post_handshake = max(0, 100 - 50 - 200 - 300) = 0; upstream = connect_ms (300)
    expect(r.upstream).toBe(300);
  });

  it('counts retry overhead as accounted time', () => {
    const r = computeStageGroups(
      ev({
        duration_ms: 731,
        request_body_read_ms: 16,
        auth_ms: 5,
        proxy_setup_ms: 0,
        sign_ms: 56,
        upstream_ttfb_ms: 120,
        retry_overhead_ms: 531,
      }),
    );
    expect(r.wait).toBe(531);
    expect(r.unaccounted).toBe(3);
  });

  it('computes unaccounted as duration minus sum', () => {
    const r = computeStageGroups(ev({ auth_ms: 100, duration_ms: 500 }));
    expect(r.unaccounted).toBe(400);
  });

  it('clamps unaccounted to zero when sum exceeds duration', () => {
    const r = computeStageGroups(ev({ auth_ms: 1000, duration_ms: 100 }));
    expect(r.unaccounted).toBe(0);
  });

  it('handles warm pool (dns and connect both undefined)', () => {
    const r = computeStageGroups(
      ev({
        bulkhead_wait_ms: 2,
        upstream_ttfb_ms: 800,
        upstream_body_ms: 200,
        duration_ms: 1010,
      }),
    );
    expect(r.wait).toBe(2);
    // upstream = 0 (connect_ms undefined) + (800 - 2 - 0 - 0) = 798
    expect(r.upstream).toBe(798);
    expect(r.unaccounted).toBe(10);
  });

  it('derives setup_overhead as proxy_setup_ms minus route+limit_reserve', () => {
    expect(
      deriveSetupOverhead(
        ev({
          proxy_setup_ms: 235,
          auth_ms: 0,
          route_ms: 0,
          limit_reserve_ms: 2,
        }),
      ),
    ).toBe(233);
  });

  it('clamps setup_overhead to zero when named sub-stages exceed proxy_setup_ms', () => {
    expect(
      deriveSetupOverhead(
        ev({ proxy_setup_ms: 10, route_ms: 40, limit_reserve_ms: 0 }),
      ),
    ).toBe(0);
  });

  it('counts authentication next to proxy setup, not inside it', () => {
    const groups = computeStageGroups(
      ev({
        auth_ms: 16,
        request_body_read_ms: 5,
        route_ms: 2,
        proxy_setup_ms: 7,
        upstream_ttfb_ms: 600,
        upstream_body_ms: 1000,
        duration_ms: 1630,
      }),
    );
    expect(groups.setupOverhead).toBe(5);
    expect(groups.internalPre).toBe(28);
    expect(groups.unaccounted).toBe(2);
  });

  it('returns zero setup_overhead when proxy_setup_ms is undefined', () => {
    expect(deriveSetupOverhead(ev({ auth_ms: 100 }))).toBe(0);
  });

  it('folds setup_overhead into internalPre and reduces unaccounted', () => {
    const r = computeStageGroups(
      ev({
        auth_ms: 0,
        route_ms: 0,
        limit_reserve_ms: 2,
        shape_ms: 0,
        sign_ms: 0,
        proxy_setup_ms: 235,
        upstream_ttfb_ms: 1000,
        upstream_body_ms: 500,
        duration_ms: 1780,
      }),
    );
    expect(r.setupOverhead).toBe(235 - 2);
    expect(r.internalPre).toBe(235);
    expect(r.unaccounted).toBe(1780 - 235 - 1000 - 500);
  });

  it('preserves the proxy setup total while exposing measured setup stages', () => {
    const event = ev({
      proxy_setup_ms: 20,
      auth_ms: 2,
      route_ms: 1,
      limit_reserve_ms: 1,
      json_parse_ms: 0.125,
      cache_structure_ms: 1,
      cache_token_key_ms: 0.25,
      cache_count_lookup_ms: 2,
      cache_tokenizer_queue_ms: 0.5,
      cache_serialize_ms: 3,
      cache_tokenize_ms: 4,
      prepare_signer_ms: 1.125,
      duration_ms: 100,
    });

    expect(hasSetupTimingBreakdown(event)).toBe(true);
    expect(setupTimingTotal(event)).toBe(12);
    expect(deriveOtherSetup(event)).toBe(6);
    expect(deriveSetupOverhead(event)).toBe(18);
    expect(computeStageGroups(event).internalPre).toBe(22);
  });

  it('distinguishes a measured zero from a missing setup timing', () => {
    const measuredZero = ev({
      proxy_setup_ms: 5,
      cache_tokenize_ms: 0,
    });
    const legacy = ev({ proxy_setup_ms: 5 });

    expect(hasSetupTimingBreakdown(measuredZero)).toBe(true);
    expect(hasSetupTimingBreakdown(legacy)).toBe(false);
    expect(setupTimingTotal(measuredZero)).toBe(0);
    expect(deriveOtherSetup(measuredZero)).toBe(5);
    expect(deriveSetupOverhead(legacy)).toBe(5);
  });

  it('clamps Other setup when measured stages exceed proxy setup', () => {
    const event = ev({
      proxy_setup_ms: 2,
      auth_ms: 1,
      json_parse_ms: 4,
    });
    expect(deriveOtherSetup(event)).toBe(0);
    expect(deriveSetupOverhead(event)).toBe(2);
  });

  it('does not derive Other setup for an in-flight partial row', () => {
    const partial = {
      event_id: 'evt-partial',
      request_id: 'req-partial',
      ts: 1,
      ts_ms: 1000,
      last_update_ms: 1001,
      elapsed_ms: 1,
      stream: false,
      cache_structure_ms: 0.25,
      _phase: 'partial',
    } satisfies RequestEventWithPhase;

    expect(hasSetupTimingBreakdown(partial)).toBe(true);
    expect(setupTimingTotal(partial)).toBe(0.25);
    expect(deriveOtherSetup(partial)).toBe(0);
    expect(computeStageGroups(partial).internalPre).toBe(0);
  });

  it('suppresses partial residuals so elapsed time is not mislabeled as unaccounted', () => {
    const partial = {
      event_id: 'evt-partial-residual',
      request_id: 'req-partial-residual',
      ts: 1,
      ts_ms: 1000,
      last_update_ms: 1500,
      elapsed_ms: 500,
      stream: false,
      auth_ms: 25,
      _phase: 'partial',
    } satisfies RequestEventWithPhase;

    expect(deriveProxyTimelineDuration(partial)).toBe(500);
    expect(computeStageGroups(partial)).toMatchObject({
      accounted: 0,
      rawResidual: 0,
      unaccounted: 0,
    });
  });

  it('accounts for a complete proxy request with a sub-10ms residual', () => {
    const event = ev({
      source_kind: 'proxy',
      duration_ms: 1500,
      request_body_read_ms: 100,
      request_body_bytes: 854336,
      proxy_setup_ms: 200,
      shape_ms: 10,
      sign_ms: 5,
      upstream_ttfb_ms: 300,
      upstream_body_ms: 875,
      finalize_ms: 5,
    });

    const groups = computeStageGroups(event);
    expect(groups.internalPre).toBe(315);
    expect(groups.upstream).toBe(300);
    expect(groups.body).toBe(875);
    expect(groups.internalPost).toBe(5);
    expect(groups.accounted).toBe(1495);
    expect(groups.rawResidual).toBe(5);
    expect(groups.unaccounted).toBe(5);
    expect(event.request_body_bytes).toBe(854336);
  });

  it('counts a completed stream body once when both body timings are present', () => {
    const groups = computeStageGroups(
      ev({
        source_kind: 'proxy',
        duration_ms: 1000,
        request_body_read_ms: 100,
        proxy_setup_ms: 100,
        upstream_ttfb_ms: 100,
        stream_total_ms: 600,
        upstream_body_ms: 600,
        finalize_ms: 100,
      }),
    );

    expect(groups.body).toBe(600);
    expect(groups.accounted).toBe(1000);
    expect(groups.rawResidual).toBe(0);
  });

  it('uses the partial stream elapsed time once for a cancelled 499', () => {
    const groups = computeStageGroups(
      ev({
        source_kind: 'proxy',
        status: 499,
        duration_ms: 1000,
        request_body_read_ms: 50,
        proxy_setup_ms: 100,
        upstream_ttfb_ms: 200,
        upstream_body_ms: 600,
        stream_total_ms: 900,
        finalize_ms: 40,
      }),
    );

    expect(groups.body).toBe(600);
    expect(groups.accounted).toBe(990);
    expect(groups.rawResidual).toBe(10);
    expect(groups.unaccounted).toBe(10);
  });

  it('uses one source-specific cycle for final renewal events', () => {
    const groups = computeStageGroups(
      ev({
        source_kind: 'renewal',
        duration_ms: 500,
      }),
    );

    expect(groups).toMatchObject({
      internalPre: 0,
      wait: 0,
      upstream: 0,
      body: 0,
      internalPost: 0,
      accounted: 500,
      rawResidual: 0,
      unaccounted: 0,
    });
  });

  it('exposes signed over-accounting instead of hiding it behind the clamp', () => {
    const groups = computeStageGroups(
      ev({
        source_kind: 'proxy',
        duration_ms: 100,
        request_body_read_ms: 40,
        proxy_setup_ms: 40,
        upstream_ttfb_ms: 40,
        upstream_body_ms: 40,
        finalize_ms: 40,
      }),
    );

    expect(groups.accounted).toBe(200);
    expect(groups.rawResidual).toBe(-100);
    expect(groups.unaccounted).toBe(0);
  });
});

describe('computeLatencyAttribution', () => {
  it('splits a completed request into the five responsibility totals', () => {
    const result = computeLatencyAttribution(
      ev({
        source_kind: 'proxy',
        duration_ms: 1000,
        request_body_read_ms: 100,
        request_body_wait_ms: 30,
        request_body_process_ms: 20,
        proxy_setup_ms: 150,
        auth_ms: 50,
        route_ms: 20,
        limit_reserve_ms: 10,
        json_parse_ms: 5,
        cache_tokenizer_queue_ms: 5,
        cache_structure_ms: 5,
        cache_serialize_ms: 5,
        retry_overhead_ms: 75,
        shape_ms: 25,
        sign_ms: 10,
        upstream_ttfb_ms: 300,
        bulkhead_wait_ms: 10,
        dns_ms: 20,
        connect_ms: 30,
        stream_total_ms: 240,
        response_body_wait_ms: 100,
        response_body_process_ms: 20,
        response_body_downstream_poll_gap_ms: 10,
        finalize_ms: 50,
      }),
    );

    expect(
      Object.fromEntries(
        result.responsibilities.map((group) => [group.label, group.valueMs]),
      ),
    ).toEqual({
      Client: 40,
      'cc-lb': 335,
      Connecting: 50,
      'Waiting for provider': 340,
      'Not attributed': 235,
    });
    expect(
      result.responsibilities.reduce(
        (total, group) => total + group.valueMs,
        0,
      ),
    ).toBe(result.totalMs);
  });

  it('does not double-count timings whose additive parent is absent', () => {
    const result = computeLatencyAttribution(
      ev({
        source_kind: 'proxy',
        duration_ms: 120,
        request_body_read_ms: null,
        request_body_wait_ms: 10,
        request_body_process_ms: 5,
        proxy_setup_ms: undefined,
        auth_ms: 5,
        route_ms: 2,
        limit_reserve_ms: 1,
        json_parse_ms: 48,
      }),
    );

    expect(result.downstreamMs).toBe(10);
    expect(result.ccLbMs).toBe(61);
    expect(result.unattributedMs).toBe(49);
    expect(
      result.downstreamMs +
        result.ccLbMs +
        result.upstreamNetMs +
        result.upstreamWaitMs +
        result.unattributedMs,
    ).toBe(result.totalMs);
  });

  it('suppresses in-flight residuals and keeps final renewal as one cycle', () => {
    const partial = computeLatencyAttribution({
      event_id: 'evt-partial-attribution',
      request_id: 'req-partial-attribution',
      ts: 1,
      ts_ms: 1000,
      last_update_ms: 1500,
      elapsed_ms: 500,
      stream: false,
      auth_ms: 25,
      _phase: 'partial',
    });
    const renewal = computeLatencyAttribution(
      ev({ source_kind: 'renewal', duration_ms: 500 }),
    );

    expect(partial.totalMs).toBe(500);
    expect(partial.ccLbMs).toBe(25);
    expect(partial.unattributedMs).toBe(0);
    expect(renewal.responsibilities).toMatchObject([
      {
        key: 'renewal',
        label: 'Renewal cycle',
        valueMs: 500,
        observed: true,
      },
    ]);
  });
});

describe('live session attribution', () => {
  const live = {
    event_id: 'evt-live',
    request_id: 'req-live',
    ts: 1,
    ts_ms: 1000,
    source_kind: 'proxy',
    status: 101,
    protocol: 'websocket',
    event_kind: 'gemini_generate_content',
    duration_ms: 10100,
    request_body_read_ms: 200,
    request_body_wait_ms: 200,
    upstream_ttfb_ms: 150,
    upstream_body_ms: 9750,
    _phase: 'final',
  } satisfies RequestEventWithPhase;

  it('separates the provider wait from open connection time', () => {
    const result = computeLatencyAttribution({
      ...live,
      response_body_wait_ms: 500,
    });
    expect(result.upstreamWaitMs).toBe(650);
    expect(result.liveSessionMs).toBe(9250);
    expect(result.unattributedMs).toBe(0);
  });

  it('shows Gemini Live rows stored without a wait as session time', () => {
    const result = computeLatencyAttribution(live);
    expect(result.liveSessionMs).toBe(9750);
    expect(result.unattributedMs).toBe(0);
  });

  it('recognizes OpenAI Realtime but not a Responses turn', () => {
    const openai = {
      ...live,
      event_kind: 'openai_responses',
      response_body_wait_ms: 500,
    } satisfies RequestEventWithPhase;
    expect(computeLatencyAttribution(openai).liveSessionMs).toBe(9250);
    const turn = computeLatencyAttribution({
      ...openai,
      response_body_process_ms: 50,
    });
    expect(turn.liveSessionMs).toBe(0);
    expect(turn.unattributedMs).toBe(9200);
    const legacy = computeLatencyAttribution({
      ...openai,
      response_body_wait_ms: null,
    });
    expect(legacy.liveSessionMs).toBe(0);
  });
});
