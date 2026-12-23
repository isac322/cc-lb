import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { ApiKeyProvider, RequestEvent } from '../../../lib/api';
import type { RequestEventWithPhase } from '../../../lib/RequestEventTypes';
import { createSdkUser } from '../../../lib/test-utils/ui-sdk';
import {
  buildSseMarkers,
  buildStageDetails,
  computeMarkerTracks,
  LatencyTimeline,
} from './LatencyTimeline';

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

describe('buildStageDetails', () => {
  it('places retry overhead before the reported attempt', () => {
    const event = ev({
      duration_ms: 1000,
      auth_ms: 5,
      proxy_setup_ms: 15,
      route_ms: 15,
      retry_overhead_ms: 500,
      shape_ms: 10,
      sign_ms: 20,
      upstream_ttfb_ms: 100,
      stream_total_ms: 350,
      stream_message_start_ms: 7,
    });
    const keys = buildStageDetails(event).map((stage) => stage.key);
    expect(keys.indexOf('retry_overhead')).toBeGreaterThan(
      keys.indexOf('route'),
    );
    expect(keys.indexOf('retry_overhead')).toBeLessThan(keys.indexOf('shape'));
    expect(
      buildSseMarkers(event).find((marker) => marker.key === 'message_start')
        ?.absMs,
    ).toBe(657);
  });

  it('indexes stages within a group and gives each a distinct shade', () => {
    const stages = buildStageDetails(
      ev({
        duration_ms: 100,
        auth_ms: 2,
        route_ms: 3,
        limit_reserve_ms: 4,
        shape_ms: 5,
        sign_ms: 6,
      }),
    );
    const internalPre = stages.filter((s) => s.group === 'internal_pre');
    expect(internalPre.map((s) => s.key)).toEqual([
      'auth',
      'route',
      'limit_reserve',
      'shape',
      'sign',
    ]);
    expect(internalPre.map((s) => s.index)).toEqual([0, 1, 2, 3, 4]);
    const uniqueFills = new Set(internalPre.map((s) => s.fill));
    expect(uniqueFills.size).toBe(5);
  });

  it('drops fields that are zero or undefined', () => {
    const stages = buildStageDetails(
      ev({
        duration_ms: 100,
        auth_ms: 4,
        route_ms: 0,
        shape_ms: 10,
      }),
    );
    expect(stages.map((s) => s.key)).toEqual(['auth', 'shape']);
  });

  it('derives upstream_wait from upstream_ttfb minus queue/dns/connect', () => {
    const stages = buildStageDetails(
      ev({
        duration_ms: 5000,
        bulkhead_wait_ms: 20,
        dns_ms: 30,
        connect_ms: 100,
        upstream_ttfb_ms: 500,
      }),
    );
    const uw = stages.find((s) => s.key === 'upstream_wait');
    expect(uw?.ms).toBe(500 - 20 - 30 - 100);
  });

  it('picks stream_relay for streaming events and body_collect for non-stream', () => {
    const streaming = buildStageDetails(
      ev({
        duration_ms: 1000,
        sse_event_count: 5,
        stream_total_ms: 900,
        upstream_body_ms: 400,
      }),
    );
    expect(streaming.map((s) => s.key)).toContain('stream_relay');
    expect(streaming.map((s) => s.key)).not.toContain('body_collect');

    const nonStream = buildStageDetails(
      ev({
        duration_ms: 500,
        upstream_body_ms: 350,
      }),
    );
    expect(nonStream.map((s) => s.key)).toContain('body_collect');
    expect(nonStream.map((s) => s.key)).not.toContain('stream_relay');
  });

  it('inserts setup_overhead between limit_reserve and shape when proxy_setup_ms is set', () => {
    const stages = buildStageDetails(
      ev({
        duration_ms: 1000,
        auth_ms: 0,
        route_ms: 0,
        limit_reserve_ms: 2,
        proxy_setup_ms: 235,
        shape_ms: 4,
        sign_ms: 3,
      }),
    );
    const internalPre = stages.filter((s) => s.group === 'internal_pre');
    expect(internalPre.map((s) => s.key)).toEqual([
      'limit_reserve',
      'setup_overhead',
      'shape',
      'sign',
    ]);
    const overhead = internalPre.find((s) => s.key === 'setup_overhead')!;
    expect(overhead.ms).toBe(235 - 2);
  });

  it('omits setup_overhead when proxy_setup_ms is undefined', () => {
    const stages = buildStageDetails(ev({ duration_ms: 500, auth_ms: 10 }));
    expect(stages.map((s) => s.key)).not.toContain('setup_overhead');
  });

  it('replaces legacy setup overhead with eight measured stages and Other setup', () => {
    const stages = buildStageDetails(
      ev({
        proxy_setup_ms: 20,
        auth_ms: 2,
        route_ms: 1,
        limit_reserve_ms: 1,
        json_parse_ms: 0.125,
        cache_tokenizer_queue_ms: 0.25,
        cache_structure_ms: 0.5,
        cache_serialize_ms: 1,
        cache_token_key_ms: 1.5,
        cache_count_lookup_ms: 2,
        cache_tokenize_ms: 0,
        prepare_signer_ms: 3,
      }),
    );
    const internalPre = stages.filter(
      (stage) => stage.group === 'internal_pre',
    );

    expect(internalPre.map((stage) => stage.key)).toEqual([
      'auth',
      'json_parse_ms',
      'cache_tokenizer_queue_ms',
      'cache_structure_ms',
      'cache_serialize_ms',
      'cache_token_key_ms',
      'cache_count_lookup_ms',
      'cache_tokenize_ms',
      'route',
      'limit_reserve',
      'prepare_signer_ms',
      'other_setup',
    ]);
    expect(stages.find((stage) => stage.key === 'cache_tokenize_ms')?.ms).toBe(
      0,
    );
    expect(stages.find((stage) => stage.key === 'other_setup')?.ms).toBe(9.625);
    expect(stages.map((stage) => stage.key)).not.toContain('setup_overhead');
  });

  it('keeps completed setup timings on partial rows without inventing missing stages', () => {
    const stages = buildStageDetails({
      event_id: 'evt-partial',
      request_id: 'req-partial',
      ts: 1,
      ts_ms: 1000,
      last_update_ms: 1001,
      elapsed_ms: 1,
      stream: false,
      json_parse_ms: 0,
      cache_structure_ms: 0.25,
      _phase: 'partial',
    });

    expect(stages.map((stage) => stage.key)).toEqual([
      'json_parse_ms',
      'cache_structure_ms',
    ]);
    expect(stages[0]?.ms).toBe(0);
  });

  it('orders request ingress before proxy work and Finalize after the response body', () => {
    const stages = buildStageDetails(
      ev({
        source_kind: 'proxy',
        duration_ms: 100,
        request_body_read_ms: 5,
        request_body_bytes: 854336,
        proxy_setup_ms: 10,
        shape_ms: 2,
        sign_ms: 1,
        upstream_ttfb_ms: 20,
        upstream_body_ms: 50,
        finalize_ms: 10,
      }),
    );

    expect(stages.map((stage) => stage.key)).toEqual([
      'request_body_read',
      'setup_overhead',
      'shape',
      'sign',
      'upstream_wait',
      'body_collect',
      'finalize',
    ]);
    expect(stages.find((stage) => stage.key === 'request_body_read')?.ms).toBe(
      5,
    );
    expect(stages.find((stage) => stage.key === 'finalize')?.ms).toBe(10);
  });

  it('selects one complete stream body stage when both body fields match', () => {
    const stages = buildStageDetails(
      ev({
        source_kind: 'proxy',
        duration_ms: 1000,
        stream_total_ms: 600,
        upstream_body_ms: 600,
      }),
    );

    expect(
      stages.filter((stage) =>
        ['stream_relay', 'body_collect', 'partial_stream'].includes(stage.key),
      ),
    ).toMatchObject([{ key: 'stream_relay', ms: 600 }]);
  });

  it('labels a cancelled 499 body as a partial stream', () => {
    const stages = buildStageDetails(
      ev({
        source_kind: 'proxy',
        status: 499,
        duration_ms: 700,
        upstream_body_ms: 640,
        stream_total_ms: 690,
      }),
    );

    expect(
      stages.filter((stage) =>
        ['stream_relay', 'body_collect', 'partial_stream'].includes(stage.key),
      ),
    ).toMatchObject([
      {
        key: 'partial_stream',
        label: 'Partial stream (client cancelled)',
        ms: 640,
      },
    ]);
  });

  it('builds only one Renewal cycle for final renewal events', () => {
    const stages = buildStageDetails(
      ev({
        source_kind: 'renewal',
        duration_ms: 500,
      }),
    );

    expect(stages).toMatchObject([
      { key: 'renewal_cycle', label: 'Renewal cycle', ms: 500 },
    ]);
  });

  it('keeps measured-zero renewal distinct from a missing duration', () => {
    const measuredZero = buildStageDetails(
      ev({
        source_kind: 'renewal',
        duration_ms: 0,
      }),
    );
    const missing = buildStageDetails(
      ev({
        source_kind: 'renewal',
        duration_ms: undefined,
      }),
    );

    expect(measuredZero).toMatchObject([
      { key: 'renewal_cycle', label: 'Renewal cycle', ms: 0 },
    ]);
    expect(missing).toEqual([]);
  });

  it('shows measured zero for new parent stages but omits missing and null', () => {
    const measuredZero = buildStageDetails(
      ev({
        source_kind: 'proxy',
        duration_ms: 100,
        request_body_read_ms: 0,
        finalize_ms: 0,
      }),
    );
    const missing = buildStageDetails(
      ev({
        source_kind: 'proxy',
        duration_ms: 100,
      }),
    );
    const explicitNull = buildStageDetails(
      ev({
        source_kind: 'proxy',
        duration_ms: 100,
        request_body_read_ms: null,
        finalize_ms: null,
      }),
    );

    expect(measuredZero.map((stage) => stage.key)).toEqual([
      'request_body_read',
      'finalize',
    ]);
    expect(missing).toEqual([]);
    expect(explicitNull).toEqual([]);
  });
});

describe('buildSseMarkers', () => {
  it('shifts SSE offsets by internalPre + upstream_ttfb to place markers on the request axis', () => {
    const markers = buildSseMarkers(
      ev({
        duration_ms: 2000,
        auth_ms: 10,
        route_ms: 5,
        upstream_ttfb_ms: 500,
        stream_first_content_delta_ms: 20,
        stream_last_chunk_ms: 1000,
      }),
    );
    const first = markers.find((m) => m.key === 'first_delta')!;
    expect(first.relayMs).toBe(20);
    expect(first.absMs).toBe(515 + 20);
    const last = markers.find((m) => m.key === 'last_chunk')!;
    expect(last.absMs).toBe(515 + 1000);
  });

  it('folds setup_overhead into relayStart so SSE markers stay aligned with the timeline', () => {
    const markers = buildSseMarkers(
      ev({
        duration_ms: 2000,
        auth_ms: 0,
        route_ms: 0,
        limit_reserve_ms: 2,
        proxy_setup_ms: 235,
        shape_ms: 0,
        sign_ms: 0,
        upstream_ttfb_ms: 500,
        stream_first_content_delta_ms: 20,
      }),
    );
    const first = markers.find((m) => m.key === 'first_delta')!;
    expect(first.absMs).toBe(2 + (235 - 2) + 500 + 20);
  });

  it('keeps SSE marker offsets anchored to proxy_setup_ms for new rows', () => {
    const markers = buildSseMarkers(
      ev({
        proxy_setup_ms: 20,
        auth_ms: 2,
        route_ms: 1,
        limit_reserve_ms: 1,
        json_parse_ms: 4,
        cache_structure_ms: 20,
        upstream_ttfb_ms: 500,
        stream_first_content_delta_ms: 20,
      }),
    );
    const first = markers.find((marker) => marker.key === 'first_delta');
    expect(first?.absMs).toBe(2 + 20 + 500 + 20);
  });
});

describe('computeMarkerTracks', () => {
  it('assigns markers within minSpacePct to different tracks', () => {
    const total = 4520;
    const markers = buildSseMarkers(
      ev({
        duration_ms: total,
        auth_ms: 4,
        route_ms: 2,
        limit_reserve_ms: 3,
        shape_ms: 10,
        sign_ms: 3,
        upstream_ttfb_ms: 780,
        stream_message_start_ms: 5,
        stream_content_block_start_ms: 40,
        stream_first_content_delta_ms: 55,
        stream_last_content_delta_ms: 3600,
        stream_message_stop_ms: 3650,
        stream_last_chunk_ms: 3700,
      }),
    );
    const staggered = computeMarkerTracks(markers, total, 6);
    const byKey = Object.fromEntries(staggered.map((m) => [m.key, m.track]));
    expect(byKey.message_start).toBe(0);
    expect(byKey.content_block_start).toBe(1);
    expect(byKey.first_delta).toBe(2);
    expect(byKey.last_delta).toBe(0);
    expect(byKey.message_stop).toBe(1);
    expect(byKey.last_chunk).toBe(2);
  });

  it('reuses lower tracks once markers are far enough apart', () => {
    const total = 1000;
    const markers: Parameters<typeof computeMarkerTracks>[0] = [
      {
        key: 'a',
        label: 'A',
        relayMs: 0,
        absMs: 0,
        color: 'text-white',
      },
      {
        key: 'b',
        label: 'B',
        relayMs: 0,
        absMs: 100,
        color: 'text-white',
      },
    ];
    const staggered = computeMarkerTracks(markers, total, 6);
    expect(staggered.map((m) => m.track)).toEqual([0, 0]);
  });
});

describe('LatencyTimeline', () => {
  afterEach(() => {
    cleanup();
  });

  const providerCopyEvent = ev({
    source_kind: 'proxy',
    duration_ms: 1000,
    shape_ms: 10,
    upstream_ttfb_ms: 100,
    stream_message_start_ms: 5,
    stream_content_block_start_ms: 15,
    stream_first_content_delta_ms: 20,
    stream_last_content_delta_ms: 600,
    stream_message_stop_ms: 650,
    stream_last_chunk_ms: 700,
    stream_total_ms: 750,
    sse_event_count: 40,
    content_delta_count: 30,
    ping_count: 2,
    inter_token_avg_ms: 20,
  });

  it.each(['{Enter}', ' '])(
    'requires activation with %j and returns focus after Escape',
    async (key) => {
      const user = createSdkUser();
      render(<LatencyTimeline event={providerCopyEvent} />);
      const [trigger] = within(
        screen.getByRole('region', { name: 'Latency by responsibility' }),
      ).getAllByRole('button');

      await user.tab();
      expect(document.activeElement).toBe(trigger);
      expect(screen.queryByRole('dialog')).toBeNull();

      await user.keyboard(key);
      const popup = await screen.findByRole('dialog');
      await waitFor(() => expect(document.activeElement).toBe(popup));

      await user.keyboard('{Escape}');
      await waitFor(() => {
        expect(screen.queryByRole('dialog')).toBeNull();
        expect(document.activeElement).toBe(trigger);
      });
    },
  );

  async function expectPopoverCopy(
    buttonName: RegExp,
    description: RegExp,
    excluded?: RegExp,
  ) {
    const trigger = screen.getByRole('button', { name: buttonName });
    fireEvent.click(trigger);
    const text = await screen.findByText(description);
    if (excluded) expect(text.textContent).not.toMatch(excluded);
    fireEvent.click(trigger);
    await waitFor(() => {
      expect(screen.queryByText(description)).toBeNull();
    });
  }

  it.each([
    [undefined, /shape the outbound body for the selected upstream/i],
    [null, /shape the outbound body for the selected upstream/i],
    ['openai', /shape the outbound body for OpenAI/i],
    ['gemini', /shape the outbound body for Gemini/i],
  ] satisfies Array<[ApiKeyProvider | null | undefined, RegExp]>)(
    'uses provider-neutral stream explanations with %s provider context',
    async (provider, shapeDescription) => {
      render(<LatencyTimeline event={providerCopyEvent} provider={provider} />);

      const explanations: Array<[RegExp, RegExp]> = [
        [/^Shape 10 ms$/, shapeDescription],
        [/^Stream relay 750 ms$/, /Complete streamed response body relay/i],
        [/^Message start \d+ ms$/, /First stream event — the provider/i],
        [/^Content block start \d+ ms$/, /First content-block event/i],
        [
          /^First content delta \(TTFT\) \d+ ms$/,
          /Time-to-first-token \(TTFT\)\. First streamed content delta/i,
        ],
        [/^Last content delta \d+ ms$/, /Last streamed content delta/i],
        [/^Message stop \d+ ms$/, /Stream completion event — the provider/i],
        [/^Last chunk \d+ ms$/, /Last byte received from the provider/i],
      ];
      for (const [button, description] of explanations) {
        await expectPopoverCopy(
          button,
          description,
          /Anthropic|event:|content_block_delta/,
        );
      }
    },
  );

  it('retains precise Anthropic event and shaping explanations with explicit context', async () => {
    render(<LatencyTimeline event={providerCopyEvent} provider="anthropic" />);

    const explanations: Array<[RegExp, RegExp]> = [
      [/^Shape 10 ms$/, /Anthropic-format shaping of the outbound body/],
      [/^Stream relay 750 ms$/, /Complete SSE response body relay/],
      [
        /^Message start \d+ ms$/,
        /First `event: message_start` frame — Anthropic/,
      ],
      [
        /^Content block start \d+ ms$/,
        /First `event: content_block_start` frame/,
      ],
      [
        /^First content delta \(TTFT\) \d+ ms$/,
        /First `event: content_block_delta`/,
      ],
      [/^Last content delta \d+ ms$/, /Last `event: content_block_delta`/],
      [
        /^Message stop \d+ ms$/,
        /`event: message_stop` — the assistant turn is finalized/,
      ],
      [/^Last chunk \d+ ms$/, /Last byte received from Anthropic/],
    ];
    for (const [button, description] of explanations) {
      await expectPopoverCopy(button, description);
    }
  });

  it.each([
    [undefined, /shape the outbound body for the selected upstream/i],
    ['openai', /shape the outbound body for OpenAI/i],
    ['gemini', /shape the outbound body for Gemini/i],
    ['anthropic', /Anthropic-format shaping/i],
  ] satisfies Array<[ApiKeyProvider | undefined, RegExp]>)(
    'uses the same %s shaping explanation in stage details',
    async (provider, description) => {
      render(<LatencyTimeline event={providerCopyEvent} provider={provider} />);
      fireEvent.click(screen.getByText(/^Stage details \(\d+\)$/));
      await expectPopoverCopy(/^Shape.*Internal pre/, description);
    },
  );

  it.each([
    [undefined, /First stream event — the provider/i],
    ['openai', /First stream event — the provider/i],
    ['gemini', /First stream event — the provider/i],
    ['anthropic', /First `event: message_start` frame — Anthropic/],
  ] satisfies Array<[ApiKeyProvider | undefined, RegExp]>)(
    'uses the same %s explanation in marker details',
    async (provider, description) => {
      render(<LatencyTimeline event={providerCopyEvent} provider={provider} />);
      fireEvent.click(screen.getByText(/^SSE marker details \(\d+\)$/));
      await expectPopoverCopy(/^Message start.*\+/, description);
    },
  );

  it('renders group rows for a streaming event', () => {
    const event = ev({
      duration_ms: 4520,
      auth_ms: 4,
      route_ms: 2,
      limit_reserve_ms: 3,
      shape_ms: 10,
      sign_ms: 3,
      bulkhead_wait_ms: 2,
      upstream_ttfb_ms: 780,
      stream_message_start_ms: 5,
      stream_content_block_start_ms: 40,
      stream_first_content_delta_ms: 55,
      stream_last_content_delta_ms: 3600,
      stream_message_stop_ms: 3650,
      stream_last_chunk_ms: 3700,
      stream_total_ms: 3720,
      sse_event_count: 138,
      content_delta_count: 128,
      ping_count: 6,
      inter_token_avg_ms: 28,
      finalize_ms: 4,
    });
    render(<LatencyTimeline event={event} />);
    expect(screen.getByText('Internal pre')).toBeTruthy();
    expect(screen.getByText('Wait')).toBeTruthy();
    expect(screen.getByText('Upstream')).toBeTruthy();
    expect(screen.getByText('Body')).toBeTruthy();
    expect(screen.getByText('SSE markers')).toBeTruthy();
    const stageDetails = screen
      .getByText(/^Stage details \(\d+\)$/)
      .closest('details');
    expect(stageDetails).not.toBeNull();
    expect(
      within(stageDetails!).getByRole('button', {
        name: /Finalize.*Finalize.*4 ms/,
      }),
    ).toBeTruthy();
  });

  it('shows the same responsibility totals as the compact popover', async () => {
    render(
      <LatencyTimeline
        event={ev({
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
        })}
      />,
    );

    const timeline = screen.getByTestId('latency-timeline-region');
    expect(timeline.getAttribute('data-downstream-ms')).toBe('40');
    expect(timeline.getAttribute('data-cc-lb-ms')).toBe('335');
    expect(timeline.getAttribute('data-upstream-net-ms')).toBe('50');
    expect(timeline.getAttribute('data-upstream-wait-ms')).toBe('340');
    expect(timeline.getAttribute('data-unattributed-ms')).toBe('235');
    expect(
      screen.getByRole('region', { name: 'Latency by responsibility' }),
    ).toBeTruthy();
    expect(
      screen.getByRole('button', {
        name: 'Downstream, 40 ms, 4% of total',
      }),
    ).toBeTruthy();
    expect(
      screen.getByRole('button', {
        name: 'cc-lb, 335 ms, 34% of total',
      }),
    ).toBeTruthy();
    expect(
      screen.getByRole('button', {
        name: 'Upstream net, 50 ms, 5% of total',
      }),
    ).toBeTruthy();
    expect(
      screen.getByRole('button', {
        name: 'Upstream wait, 340 ms, 34% of total',
      }),
    ).toBeTruthy();
    expect(
      screen.getByRole('button', {
        name: 'Unattributed, 235 ms, 24% of total',
      }),
    ).toBeTruthy();

    fireEvent.click(
      screen.getByRole('button', {
        name: 'Upstream wait, 340 ms, 34% of total',
      }),
    );
    expect(
      await screen.findByText(
        /provider generation, upstream transit, and runtime scheduling/i,
      ),
    ).toBeTruthy();
  });

  it('keeps every responsibility visible when recorded timings exceed total', () => {
    render(
      <LatencyTimeline
        event={ev({
          source_kind: 'proxy',
          duration_ms: 100,
          request_body_read_ms: 40,
          proxy_setup_ms: 40,
          upstream_ttfb_ms: 40,
          upstream_body_ms: 40,
          finalize_ms: 40,
        })}
      />,
    );

    const distribution = screen.getByRole('img', {
      name: 'Responsibility distribution',
    });
    const segments = Array.from(
      distribution.querySelectorAll<HTMLElement>('[data-responsibility]'),
    );
    expect(
      segments.map((segment) => [
        segment.getAttribute('data-responsibility'),
        segment.style.width,
      ]),
    ).toEqual([
      ['cc-lb', '40%'],
      ['upstream-wait', '20%'],
      ['unattributed', '40%'],
    ]);
    expect(
      segments.reduce(
        (total, segment) => total + Number.parseFloat(segment.style.width),
        0,
      ),
    ).toBe(100);
  });

  it('leaves unobserved elapsed time empty on live partial rows', () => {
    const partial = {
      event_id: 'evt-partial-responsibility',
      request_id: 'req-partial-responsibility',
      ts: 1,
      ts_ms: 1000,
      last_update_ms: 6000,
      elapsed_ms: 5000,
      stream: true,
      request_body_read_ms: 6,
      request_body_wait_ms: 4,
      request_body_process_ms: 2,
      auth_ms: 2,
      route_ms: 1,
      upstream_ttfb_ms: 500,
      _phase: 'partial',
    } satisfies RequestEventWithPhase;
    render(<LatencyTimeline event={partial} isPartial />);

    const distribution = screen.getByRole('img', {
      name: 'Responsibility distribution',
    });
    const segments = Array.from(
      distribution.querySelectorAll<HTMLElement>('[data-responsibility]'),
    );
    expect(
      Object.fromEntries(
        segments.map((segment) => [
          segment.getAttribute('data-responsibility'),
          segment.style.width,
        ]),
      ),
    ).toEqual({
      downstream: '0.08%',
      'cc-lb': '0.1%',
      'upstream-wait': '10%',
    });
    expect(
      segments.reduce(
        (total, segment) => total + Number.parseFloat(segment.style.width),
        0,
      ),
    ).toBeLessThan(11);
    expect(
      screen.getByRole('button', {
        name: 'Upstream wait, 500 ms, 10% of total',
      }),
    ).toBeTruthy();
  });

  it('announces Warm pool when connection timing is absent', () => {
    render(
      <LatencyTimeline
        event={ev({
          source_kind: 'proxy',
          duration_ms: 100,
          connection_reused: true,
          upstream_ttfb_ms: 20,
        })}
      />,
    );

    expect(
      screen.getByRole('button', {
        name: 'Upstream net, warm pool, 0 ms, 0% of total',
      }),
    ).toBeTruthy();
  });

  it('keeps zero and fractional setup details without overlapping tiny segments', () => {
    const event = ev({
      duration_ms: 1000,
      proxy_setup_ms: 20,
      auth_ms: 2,
      route_ms: 1,
      limit_reserve_ms: 1,
      json_parse_ms: 0,
      cache_structure_ms: 0.125,
      prepare_signer_ms: 3,
    });
    render(<LatencyTimeline event={event} />);

    expect(screen.getByText('0.125 ms')).toBeTruthy();
    expect(screen.getByText('0 ms')).toBeTruthy();
    expect(screen.queryByTestId('latency-segment-json_parse_ms')).toBeNull();
    expect(
      screen.queryByTestId('latency-segment-cache_structure_ms'),
    ).toBeNull();
    expect(
      screen.getByTestId('latency-segment-prepare_signer_ms'),
    ).toBeTruthy();
    expect(screen.getByText('22 ms · 2%')).toBeTruthy();
  });

  it('keeps the latency region height reserved while detail hydrates', () => {
    const event = ev({
      duration_ms: 500,
      auth_ms: 4,
      upstream_ttfb_ms: 200,
      upstream_body_ms: 250,
    });
    const { rerender } = render(
      <LatencyTimeline event={event} isLoading={true} />,
    );

    const pendingRegion = screen.getByTestId('latency-timeline-region');
    expect(pendingRegion.className).toContain('min-h-80');
    expect(pendingRegion.getAttribute('aria-busy')).toBe('true');
    expect(pendingRegion.querySelectorAll('.skeleton').length).toBeGreaterThan(
      0,
    );

    rerender(<LatencyTimeline event={event} />);

    const hydratedRegion = screen.getByTestId('latency-timeline-region');
    expect(hydratedRegion).toBe(pendingRegion);
    expect(hydratedRegion.className).toContain('min-h-80');
    expect(hydratedRegion.getAttribute('aria-busy')).toBeNull();
    expect(screen.getByText('Internal pre')).toBeTruthy();
  });

  it('omits the SSE lane for non-stream events', () => {
    const event = ev({
      duration_ms: 500,
      auth_ms: 4,
      upstream_ttfb_ms: 200,
      upstream_body_ms: 250,
    });
    render(<LatencyTimeline event={event} />);
    expect(screen.queryByText('SSE markers')).toBeNull();
  });

  it('renders request ingress metadata before proxy stages and Finalize after Body', () => {
    render(
      <LatencyTimeline
        event={ev({
          source_kind: 'proxy',
          duration_ms: 100,
          request_body_read_ms: 5,
          request_body_bytes: 854336,
          proxy_setup_ms: 10,
          upstream_ttfb_ms: 20,
          upstream_body_ms: 55,
          finalize_ms: 10,
        })}
      />,
    );

    expect(
      screen
        .getByTestId('latency-segment-request_body_read')
        .getAttribute('aria-label'),
    ).toBe('Request body read 5 ms, Ingress body: 834.3 KB');
    const stageDetails = screen
      .getByText(/^Stage details \(\d+\)$/)
      .closest('details');
    expect(stageDetails).not.toBeNull();
    expect(
      within(stageDetails!).getByRole('button', {
        name: /Request body read.*Ingress body: 834\.3 KB.*5 ms/,
      }),
    ).toBeTruthy();
    const groupRows = screen.getByTestId('latency-stage-groups');
    expect(groupRows).not.toBeNull();
    expect(
      Array.from(
        groupRows!.children,
        (row) => row.firstElementChild?.firstElementChild?.textContent,
      ),
    ).toEqual(['Internal pre', 'Upstream', 'Body', 'Finalize']);
    expect(
      within(stageDetails!).getByRole('button', {
        name: /Finalize.*Finalize.*10 ms/,
      }),
    ).toBeTruthy();

    const internalPreRow = groupRows!.children.item(0) as HTMLElement;
    const requestBodySegment = within(internalPreRow).getByTestId(
      'latency-segment-request_body_read',
    );
    const setupSegment = within(internalPreRow).getByTestId(
      'latency-segment-setup_overhead',
    );
    expect(
      requestBodySegment.compareDocumentPosition(setupSegment) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);

    const requestBodyDetail = within(stageDetails!).getByRole('button', {
      name: /Request body read.*Ingress body: 834\.3 KB.*5 ms/,
    });
    const setupDetail = within(stageDetails!).getByRole('button', {
      name: /Setup overhead.*Internal pre.*10 ms/,
    });
    expect(
      requestBodyDetail.compareDocumentPosition(setupDetail) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).not.toBe(0);
  });

  it('renders a cancelled 499 as Partial stream instead of a completed body', () => {
    render(
      <LatencyTimeline
        event={ev({
          source_kind: 'proxy',
          status: 499,
          duration_ms: 700,
          upstream_body_ms: 640,
          stream_total_ms: 690,
          finalize_ms: 60,
        })}
      />,
    );

    expect(screen.getByText('Partial stream (client cancelled)')).toBeTruthy();
    expect(screen.queryByText('Stream relay')).toBeNull();
    expect(screen.queryByText('Body collect')).toBeNull();
  });

  it('keeps a positive residual above the budget visible', () => {
    render(
      <LatencyTimeline
        event={ev({
          source_kind: 'proxy',
          duration_ms: 100,
          request_body_read_ms: 10,
          proxy_setup_ms: 10,
          upstream_ttfb_ms: 20,
          upstream_body_ms: 30,
          finalize_ms: 10,
        })}
      />,
    );

    const timeline = screen.getByTestId('latency-timeline-region');
    expect(timeline.getAttribute('data-raw-residual-ms')).toBe('20');
    expect(
      within(timeline).getByRole('button', { name: 'Unaccounted 20 ms' }),
    ).toBeTruthy();
    expect(
      within(timeline)
        .getAllByText('Unaccounted')
        .some((label) => label.closest('details') === null),
    ).toBe(true);
  });

  it('renders only Renewal cycle for final renewal source rows', () => {
    render(
      <LatencyTimeline
        event={ev({
          source_kind: 'renewal',
          duration_ms: 500,
        })}
      />,
    );

    expect(screen.getAllByText('Renewal cycle').length).toBeGreaterThan(0);
    expect(
      screen.getByRole('button', {
        name: 'Renewal cycle, 500 ms, 100% of total',
      }),
    ).toBeDefined();
    expect(screen.queryByText('Internal pre')).toBeNull();
    expect(screen.queryByText('Body')).toBeNull();
    expect(screen.queryByText('Finalize')).toBeNull();
    expect(screen.queryByText('Unaccounted')).toBeNull();
  });

  it('renders partial renewal rows with proxy groups instead of an empty Renewal group', () => {
    const partialRenewal = {
      event_id: 'evt-partial-renewal',
      request_id: 'req-partial-renewal',
      ts: 1,
      ts_ms: 1000,
      last_update_ms: 1100,
      elapsed_ms: 100,
      stream: false,
      source_kind: 'renewal',
      cache_structure_ms: 25,
      _phase: 'partial',
    } satisfies RequestEventWithPhase;

    render(<LatencyTimeline event={partialRenewal} isPartial />);

    expect(screen.getByText('Internal pre')).toBeTruthy();
    expect(screen.getByText('Cache structure')).toBeTruthy();
    expect(
      screen.getByTestId('latency-segment-cache_structure_ms'),
    ).toBeTruthy();
    expect(screen.queryByText('Renewal')).toBeNull();
    expect(screen.queryByText('Renewal cycle')).toBeNull();
    expect(screen.queryByText('No latency data recorded.')).toBeNull();
    expect(screen.queryByText('Unaccounted')).toBeNull();
  });

  it('renders a measured zero Renewal cycle instead of the missing-data hint', () => {
    render(
      <LatencyTimeline
        event={ev({
          source_kind: 'renewal',
          duration_ms: 0,
        })}
      />,
    );

    expect(screen.queryByText('No latency data recorded.')).toBeNull();
    expect(screen.getAllByText('Renewal cycle').length).toBeGreaterThan(0);
    const stageDetails = screen
      .getByText(/^Stage details \(\d+\)$/)
      .closest('details');
    expect(stageDetails).not.toBeNull();
    expect(
      within(stageDetails!).getByRole('button', {
        name: /Renewal cycle.*Renewal.*0 ms/,
      }),
    ).toBeTruthy();
  });

  it('keeps a missing Renewal duration on the no-data path', () => {
    render(
      <LatencyTimeline
        event={ev({
          source_kind: 'renewal',
          duration_ms: undefined,
        })}
      />,
    );

    expect(screen.getByText('No latency data recorded.')).toBeTruthy();
    expect(screen.queryByText('Renewal cycle')).toBeNull();
  });

  it('shows a hint when there is no latency data', () => {
    const event = ev({ duration_ms: 0 });
    render(<LatencyTimeline event={event} />);
    expect(screen.getByText('No latency data recorded.')).toBeTruthy();
  });

  it('renders WebSocket terminology, frames counter, and WebSocket markers without SSE labels', () => {
    render(
      <LatencyTimeline
        provider="openai"
        event={ev({
          source_kind: 'proxy',
          event_kind: 'openai_responses',
          protocol: 'websocket',
          status: 101,
          connection_reused: true,
          duration_ms: 1000,
          proxy_setup_ms: 10,
          upstream_ttfb_ms: 200,
          stream_message_start_ms: 0,
          stream_content_block_start_ms: 10,
          stream_first_content_delta_ms: 20,
          stream_last_content_delta_ms: 700,
          stream_message_stop_ms: 760,
          stream_last_chunk_ms: 780,
          stream_total_ms: 780,
          sse_event_count: 0,
          body_chunk_count: 14,
          content_delta_count: 10,
          ping_count: 1,
          inter_token_avg_ms: 75,
          finalize_ms: 10,
        })}
      />,
    );

    expect(screen.getByText('WebSocket markers')).toBeTruthy();
    expect(screen.getByText('WebSocket marker details (6)')).toBeTruthy();
    expect(screen.getByText('Reused socket')).toBeTruthy();
    expect(screen.getByText('frames:')).toBeTruthy();
    expect(screen.queryByText('SSE:')).toBeNull();
    expect(screen.queryByText('SSE markers')).toBeNull();
    expect(screen.getAllByText('First frame wait').length).toBeGreaterThan(0);
    expect(screen.getAllByText('WebSocket relay').length).toBeGreaterThan(0);
    expect(screen.getAllByText('Response created').length).toBeGreaterThan(0);
    expect(screen.getAllByText('Output started').length).toBeGreaterThan(0);
    expect(screen.getAllByText('Response completed').length).toBeGreaterThan(0);
    expect(screen.getAllByText('Last frame').length).toBeGreaterThan(0);
  });

  it('anchors legacy WebSocket markers at 0 when stream_total_ms spans full duration without upstream_ttfb_ms', () => {
    const legacyWs = ev({
      source_kind: 'proxy',
      event_kind: 'openai_responses',
      protocol: 'websocket',
      status: 101,
      duration_ms: 1000,
      proxy_setup_ms: 40,
      upstream_ttfb_ms: undefined,
      stream_first_output_ms: 250,
      stream_last_chunk_ms: 990,
      stream_total_ms: 990,
      body_chunk_count: 6,
    });
    const markers = buildSseMarkers(legacyWs);
    expect(markers.map((m) => [m.key, m.absMs])).toEqual([
      ['first_output', 250],
      ['last_chunk', 990],
    ]);
    render(<LatencyTimeline provider="openai" event={legacyWs} />);
    expect(screen.getAllByText('First output frame').length).toBeGreaterThan(0);
    expect(screen.queryByText('SSE:')).toBeNull();
  });

  it('does not call the first Gemini Live frame output', () => {
    render(
      <LatencyTimeline
        provider="gemini"
        event={ev({
          source_kind: 'proxy',
          event_kind: 'gemini_generate_content',
          protocol: 'websocket',
          status: 101,
          duration_ms: 1000,
          upstream_ttfb_ms: 90,
          stream_first_output_ms: 5,
          stream_last_chunk_ms: 900,
          stream_total_ms: 900,
          body_chunk_count: 6,
        })}
      />,
    );
    expect(screen.getAllByText('First frame').length).toBeGreaterThan(0);
    expect(screen.queryByText('First output frame')).toBeNull();
  });

  it('adapts headings for http_stream and hides marker lane for plain http', () => {
    render(
      <LatencyTimeline
        provider="openai"
        event={ev({
          source_kind: 'proxy',
          protocol: 'http_stream',
          duration_ms: 800,
          upstream_ttfb_ms: 100,
          stream_message_start_ms: 0,
          stream_last_chunk_ms: 600,
          stream_total_ms: 600,
          body_chunk_count: 8,
        })}
      />,
    );
    expect(screen.getByText('Stream markers')).toBeTruthy();
    expect(screen.getByText('Stream marker details (2)')).toBeTruthy();
    expect(screen.getByText('chunks:')).toBeTruthy();
    expect(screen.queryByText('SSE:')).toBeNull();

    cleanup();

    render(
      <LatencyTimeline
        provider="openai"
        event={ev({
          source_kind: 'proxy',
          protocol: 'http',
          duration_ms: 200,
          upstream_ttfb_ms: 150,
          upstream_body_ms: 40,
          stream_last_chunk_ms: 40,
        })}
      />,
    );
    expect(screen.queryByText('SSE markers')).toBeNull();
    expect(screen.queryByText('Stream markers')).toBeNull();
    expect(screen.queryByText('WebSocket markers')).toBeNull();
  });
});
