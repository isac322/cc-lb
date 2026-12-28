import {
  act,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import type { ComponentProps } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { renderRouted } from '../../lib/test-utils/routed';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import { RequestEventInspector } from './RequestEventDrawer';

const states = vi.hoisted(() => ({ byId: new Map() }));

vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => ({ ...upstreamStatesOf(), byId: states.byId }),
}));

const TS = 1_718_553_120;

function finalEvent(fields: object = {}): RequestEventWithPhase {
  return {
    _phase: 'final',
    event_id: 'evt',
    request_id: 'req',
    ts: TS,
    ts_ms: TS * 1000,
    status: 200,
    duration_ms: 150,
    ...fields,
  } as RequestEventWithPhase;
}

type InspectorProps = Partial<ComponentProps<typeof RequestEventInspector>>;

function inspector(event: RequestEventWithPhase | null, props: InspectorProps) {
  return (
    <RequestEventInspector
      event={event}
      principalName={null}
      onClose={() => {}}
      {...props}
    />
  );
}

function renderDetail(
  event: RequestEventWithPhase | null,
  props: InspectorProps = {},
) {
  const view = renderRouted(inspector(event, props));
  return {
    ...view,
    show: (next: RequestEventWithPhase) =>
      view.rerender(inspector(next, props)),
  };
}

const panel = () => screen.getByRole('dialog');
const title = () =>
  within(panel()).getAllByRole('heading', { level: 2 })[0].textContent;
const group = (name: RegExp) => within(panel()).getByRole('button', { name });
const openGroup = (name: RegExp) => fireEvent.click(group(name));
const fact = (label: string) =>
  screen.queryByText(label, { selector: 'dt' })?.nextElementSibling
    ?.textContent ?? null;

/** Answers the detail request, which holds fields the list row has not. */
function respondWithDetail() {
  let answer: ((response: Response) => void) | undefined;
  vi.stubGlobal(
    'fetch',
    vi.fn((input: RequestInfo | URL) =>
      String(input).includes('/admin/v1/events/detail')
        ? new Promise<Response>((resolve) => {
            answer = resolve;
          })
        : new Promise<Response>(() => {}),
    ),
  );
  return async (response: Response) => {
    await waitFor(() => expect(answer).toBeDefined());
    await act(async () => answer?.(response));
  };
}

describe('RequestEventInspector', () => {
  beforeEach(() => {
    states.byId = new Map();
    vi.stubGlobal(
      'fetch',
      vi.fn(() => new Promise<Response>(() => {})),
    );
    // Wide enough to be laid out, too narrow to dock beside the list.
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(0, 0, 400, 800),
    );
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  describe('outcome', () => {
    it.each([
      ['OK200', {}],
      [
        'OKWebSocket',
        { status: 101, protocol: 'websocket', event_kind: 'openai_responses' },
      ],
      ['Cancelled499', { status: 499, error_code: 'client_closed_request' }],
      [
        'CancelledWebSocket',
        {
          status: 101,
          protocol: 'websocket',
          error_code: 'client_closed_request',
        },
      ],
      [
        'Overloaded200',
        {
          error_code: 'upstream_stream_error',
          upstream_error_type: 'overloaded_error',
        },
      ],
      ['Timed out in cc-lb504', { status: 504, error_code: 'tower_timeout' }],
      ['No result recorded', { status: 0, error_code: 'terminal_dropped' }],
      ['Cap set in cc-lb429', { status: 429, error_code: 'limit_rejected' }],
      [
        'Rate limited by Anthropic429',
        {
          status: 429,
          model: 'claude-sonnet-5-5',
          upstream_error_type: 'rate_limit_error',
        },
      ],
    ])('titles the request "%s"', (expected, fields) => {
      renderDetail(finalEvent(fields));
      expect(title()).toBe(expected);
    });

    it('turns a running request into its result when it ends', () => {
      const partial = {
        ...finalEvent(),
        _phase: 'partial',
        elapsed_ms: 120,
      } as RequestEventWithPhase;
      const { show } = renderDetail(partial);
      expect(title()).toBe('In progress');
      expect(fact('Took')).toMatch(/so far/);

      show(finalEvent({ status: 503, error_code: 'drain_rejected' }));
      expect(title()).toBe('cc-lb was shutting down503');
      expect(fact('Took')).not.toMatch(/so far/);
      expect(fact('Error code')).toBe('drain_rejected');
    });
  });

  it('shows the first response of a running Live session', () => {
    const live = {
      event_id: 'evt_live',
      request_id: 'req_live',
      ts: TS,
      ts_ms: TS * 1000,
      elapsed_ms: 5_000,
      event_kind: 'gemini_generate_content',
      protocol: 'websocket',
      _phase: 'partial',
    } as RequestEventWithPhase;
    const { show } = renderDetail(live);
    expect(fact('First response')).toBeNull();
    expect(fact('Estimated cost')).toBe('Not known yet');
    show({ ...live, first_meaningful_output_ms: 640 });
    expect(fact('First response')).toContain('640 ms');
  });

  it('explains a session the client ended without blaming the provider', () => {
    const message =
      'The client closed the session before the last transcript was final (close code 1000).';
    renderDetail(
      finalEvent({
        status: 101,
        protocol: 'websocket',
        error_code: 'client_closed_request',
        upstream_error_type: 'client_closed_request',
        upstream_error_message: message,
      }),
    );
    expect(title()).toBe('Session ended earlyWebSocket');
    expect(screen.getByText(message)).toBeDefined();
    expect(within(panel()).queryByRole('button', { name: /said/ })).toBeNull();
    expect(fact('Error code')).toBe('client_closed_request');
  });

  it('does not count open session time as waiting for the provider', () => {
    renderDetail(
      finalEvent({
        status: 101,
        protocol: 'websocket',
        event_kind: 'gemini_generate_content',
        duration_ms: 10_000,
        upstream_ttfb_ms: 200,
        upstream_body_ms: 9_800,
        response_body_wait_ms: 600,
      }),
    );
    expect(fact('Took')).toMatch(/92% of it in the open session/);
  });

  describe('what to do next', () => {
    it('links a routing failure to the routing of its principal', () => {
      renderDetail(
        finalEvent({
          principal_id: 'principal-7',
          status: 503,
          error_code: 'route_no_upstream_after_filter',
        }),
      );
      expect(title()).toBe('No upstream allowed503');
      expect(panel().textContent).toMatch(/enable an upstream it allows/);
      const link = screen.getByRole('link', { name: 'Open principal routing' });
      expect(link.getAttribute('href')).toBe(
        '/principals?selectedId=principal-7&view=policy#principal-router',
      );
    });

    it('tells subscriptions without quota from a filter that allows none', () => {
      renderDetail(
        finalEvent({
          principal_id: 'principal-7',
          status: 429,
          error_code: 'route_no_upstream_after_filter',
        }),
      );
      expect(title()).toBe('All subscriptions used up429');
      expect(panel().textContent).toMatch(/Wait for a limit to reset/);
      expect(panel().textContent).not.toMatch(/Loosen the filter chain/);
    });

    it.each([
      [403, 'model_not_allowed', 'Model not allowed', /allowed models/],
      [403, 'limit_rejected', 'Refused by cc-lb', /allowed models and enabled/],
      [401, 'limit_rejected', 'Key expired or revoked', /reissue the client/],
      [400, 'limit_rejected', 'Refused by cc-lb', /Lower max output tokens/],
      [503, 'limit_rejected', 'Refused by cc-lb', /limit storage/],
    ])(
      'does not mistake HTTP %s %s for a full cap',
      (status, errorCode, label, nextStep) => {
        renderDetail(finalEvent({ status, error_code: errorCode }));
        expect(title()).toBe(`${label}${status}`);
        expect(panel().textContent).toMatch(nextStep);
        expect(panel().textContent).not.toMatch(/window to reset/);
      },
    );

    it('says that a cap, not the provider, refused the request', () => {
      renderDetail(
        finalEvent({
          principal_id: 'p1',
          status: 429,
          error_code: 'limit_rejected',
        }),
        { principalName: 'emma.rossi' },
      );
      expect(
        screen.getByText(
          'Refused by a cap on emma.rossi, not by the provider.',
        ),
      ).toBeDefined();
      expect(panel().textContent).toMatch(/Try again later, or raise the cap/);
      expect(
        screen
          .getByRole('link', { name: 'Open principal caps' })
          .getAttribute('href'),
      ).toContain('#principal-default-limits');
    });

    it('names the limit that was last read when the provider refuses', () => {
      states.byId = new Map([
        [
          'u1',
          {
            closest: {
              usedPct: 99,
              observedAt: TS - 60,
              name: { full: 'Weekly limit' },
            },
          },
        ],
      ]);
      renderDetail(
        finalEvent({
          upstream_id: 'u1',
          upstream_name: 'claude-max',
          status: 429,
          upstream_error_type: 'rate_limit_error',
        }),
      );
      expect(panel().textContent).toMatch(
        /claude-max last read 99% of its weekly limit at/,
      );
      expect(
        screen
          .getByRole('link', { name: 'Open upstream limits' })
          .getAttribute('href'),
      ).toBe('/upstreams?selectedId=u1');
    });

    it.each([
      ['signer_failed', 502, undefined, '&view=setup'],
      ['upstream_dispatch_failed', 502, undefined, '&view=setup'],
      ['upstream_4xx', 401, 'authentication_error', '&view=setup'],
      ['upstream_4xx', 429, 'rate_limit_error', ''],
      ['upstream_5xx', 500, 'api_error', ''],
    ])(
      'links %s (%s) to the tab that can fix it',
      (error_code, status, upstream_error_type, view) => {
        renderDetail(
          finalEvent({
            upstream_id: 'u1',
            status,
            error_code,
            upstream_error_type,
          }),
        );
        expect(
          screen
            .getByRole('link', { name: /^Open upstream/ })
            .getAttribute('href'),
        ).toBe(`/upstreams?selectedId=u1${view}`);
      },
    );

    it('keeps an unknown error code visible', () => {
      renderDetail(finalEvent({ status: 500, error_code: 'brand_new' }));
      expect(fact('Error code')).toBe('brand_new');
      expect(panel().textContent).toMatch(/no description for/);
    });
  });

  describe('provider error', () => {
    it('shows what the provider said, also for a cancelled request', () => {
      for (const status of [429, 499]) {
        const { unmount } = renderDetail(
          finalEvent({
            status,
            error_code:
              status === 499 ? 'client_closed_request' : 'upstream_4xx',
            upstream_error_type: 'rate_limit_error',
            upstream_error_code: 'resource-exhausted',
            upstream_error_message: 'slow down <markup>',
          }),
        );
        expect(group(/said/).getAttribute('aria-expanded')).toBe('true');
        expect(screen.getByText('slow down <markup>')).toBeDefined();
        expect(
          screen.getByText(/rate_limit_error, resource-exhausted/),
        ).toBeDefined();
        unmount();
      }
    });

    it.each([
      { upstream_error_type: 'rate_limit_error' },
      { upstream_error_message: 'slow down' },
    ])('shows a provider error that records only %j', (fields) => {
      renderDetail(
        finalEvent({ status: 429, error_code: 'upstream_4xx', ...fields }),
      );
      expect(group(/said/)).toBeDefined();
      expect(panel().textContent).toContain(Object.values(fields)[0]);
    });

    it('does not claim one while only the list row is known', () => {
      renderDetail(finalEvent({ status: 502, error_code: 'upstream_5xx' }));
      expect(
        within(panel()).queryByRole('button', { name: /said/ }),
      ).toBeNull();
      expect(fact('Error code')).toBe('upstream_5xx');
    });
  });

  describe('full request', () => {
    it('shows the row at once and adds the detail to the same view', async () => {
      const respond = respondWithDetail();
      const row = finalEvent({ auth_ms: 10, upstream_ttfb_ms: 80 });
      renderDetail(row);
      openGroup(/^Timing/);
      openGroup(/^Client(?!,)/);
      const timeline = screen.getByTestId('latency-timeline-region');
      expect(timeline.getAttribute('aria-busy')).toBeNull();
      expect(screen.queryByText(/response body 2/)).toBeNull();

      await respond(
        Response.json({
          ...row,
          duration_ms: 200,
          upstream_ttfb_ms: 90,
          body_bytes: 2048,
          thinking_level: 'high',
          thinking_tokens: 8200,
          service_tier: 'priority',
        }),
      );
      await waitFor(() => expect(fact('Took')).toMatch(/^200/));
      expect(screen.getByTestId('latency-timeline-region')).toBe(timeline);
      expect(timeline.textContent).toContain('90 ms');
      expect(screen.getByText(/response body 2/)).toBeDefined();
      expect(fact('Reasoning')).toBe('high · 8,200');
      expect(fact('Service tier')).toMatch(/priority/i);
    });

    it('never shows the figures of the request that was open before', () => {
      const { show } = renderDetail(
        finalEvent({ duration_ms: 400, auth_ms: 20, upstream_ttfb_ms: 200 }),
      );
      openGroup(/^Timing/);
      expect(screen.getByText('Before sending')).toBeDefined();

      show(finalEvent({ event_id: 'evt_2', request_id: 'r2', duration_ms: 0 }));
      if (group(/^Timing/).getAttribute('aria-expanded') !== 'true') {
        openGroup(/^Timing/);
      }
      expect(
        screen.getByTestId('latency-timeline-region').getAttribute('aria-busy'),
      ).toBe('true');
      expect(screen.queryByText('Before sending')).toBeNull();
    });

    it('keeps the row and offers a retry when the detail fails', async () => {
      const respond = respondWithDetail();
      renderDetail(finalEvent({ model: 'claude-sonnet' }));
      await respond(new Response('{}', { status: 500 }));
      expect(
        await screen.findByText('Could not load the full request'),
      ).toBeDefined();
      expect(fact('Model')).toBe('claude-sonnet');
      expect(screen.getByRole('button', { name: 'Retry' })).toBeDefined();
    });

    it('explains an ID that is not recorded', () => {
      renderDetail(null, { lookup: { id: 'gone-1', state: 'missing' } });
      expect(panel().textContent).toMatch(/No request with this ID.*gone-1/);
    });
  });

  describe('tokens and cost', () => {
    it('shows the split of both on arrival', () => {
      renderDetail(
        finalEvent({
          input_tokens: 40,
          output_tokens: 10,
          cost_input_micros: 4_000,
          cost_output_micros: 1_000,
          cost_usd_micros: 5_000,
        }),
      );
      expect(group(/^Tokens and cost/).getAttribute('aria-expanded')).toBe(
        'true',
      );
      expect(
        screen.getByRole('row', { name: /Uncached input 40/ }),
      ).toBeDefined();
      expect(
        screen.getByRole('row', { name: /Uncached input \$0\.0040/ }),
      ).toBeDefined();
    });

    it.each([
      [null, 'Not recorded', 'List price unavailable'],
      [0, null, 'No cost'],
      [2_500_000, '$2.5000', 'Per-category cost not recorded'],
    ])('tells an unknown cost from a free one: %s', (micros, text, note) => {
      renderDetail(
        finalEvent({
          input_tokens: 100,
          output_tokens: 10,
          cost_usd_micros: micros,
        }),
      );
      if (text) expect(fact('Cost')).toBe(text);
      else expect(fact('Cost')).toMatch(/^\$0/);
      expect(screen.getByText(note)).toBeDefined();
    });

    it('marks known parts of a cost as a lower bound', () => {
      renderDetail(finalEvent({ input_tokens: 9, cost_input_micros: 4_000 }));
      expect(fact('Cost')).toBe('+$0.0040, partly priced');
    });

    it('shows media units and their cost without token usage', () => {
      renderDetail(
        finalEvent({
          event_kind: 'other',
          model: 'muse-video-2.0',
          cost_usd_micros: 1_100_000,
          cost_source: 'catalog',
          media_usage: { output_video_seconds: 5.5, images: 0 },
        }),
      );
      expect(fact('Cost')).toBe('$1.1000');
      expect(screen.queryByText('No token usage')).toBeNull();
      expect(screen.getByText('Billed by unit, not by token')).toBeDefined();
      const units = screen.getByTestId('media-usage');
      expect(within(units).getByText('Video generated')).toBeDefined();
      expect(within(units).getByText('5.5 s')).toBeDefined();
      expect(within(units).queryByText('Images generated')).toBeNull();
    });

    it('keeps the cost unknown when a voice session delegated work', () => {
      renderDetail(
        finalEvent({
          duration_ms: 90_000,
          event_kind: 'audio',
          model: 'muse-realtime-voice-1.0',
          media_usage: { session_seconds: 90, delegated: true },
        }),
      );
      expect(fact('Cost')).toBe('Not recorded');
      expect(screen.getByText('List price unavailable')).toBeDefined();
      const units = screen.getByTestId('media-usage');
      expect(within(units).getByText('90 s')).toBeDefined();
      expect(fact('Delegated model usage')).toBe('Not reported');
    });

    it('counts tool-use prompt tokens in the total', () => {
      renderDetail(finalEvent({ tool_use_prompt_tokens: 42 }));
      expect(
        screen.getByRole('row', { name: /Tool-use prompt 42/ }),
      ).toBeDefined();
      expect(screen.getByRole('row', { name: /Total 42/ })).toBeDefined();
    });

    it('shows the provider total and server tools of a request without tokens', () => {
      renderDetail(
        finalEvent({
          event_kind: 'images',
          model: 'grok-imagine-image',
          input_tokens: 0,
          output_tokens: 0,
          cost_usd_micros: 70_000,
          cost_source: 'provider_total',
          server_side_tool_usage: {
            SERVER_SIDE_TOOL_WEB_SEARCH: 2,
            SERVER_SIDE_TOOL_X_SEARCH: 1,
          },
        }),
      );
      expect(fact('Cost')).toBe('$0.0700');
      expect(screen.getByText('No token usage')).toBeDefined();
      expect(screen.getByText('Provider-reported total')).toBeDefined();
      expect(fact('Web search')).toBe('2');
      expect(fact('X search')).toBe('1');
    });
  });

  describe('client', () => {
    it.each([
      [{ thinking_budget_tokens: 18_000 }, 'high'],
      [
        { thinking_budget_tokens: 18_000, thinking_tokens: 8200 },
        'high · 8,200',
      ],
      [{ reasoning_effort: 'max', thinking_tokens: 8200 }, 'max · 8,200'],
      [
        {
          thinking_level: 'MINIMAL',
          thinking_budget_tokens: 18_000,
          thinking_tokens: 8200,
        },
        'minimal · 8,200',
      ],
      [{}, null],
    ])('reads reasoning from %j', (fields, expected) => {
      renderDetail(finalEvent(fields));
      openGroup(/^Client(?!,)/);
      expect(fact('Reasoning')).toBe(expected);
    });

    it.each([
      ['priority', /^priority$/i],
      ['FLEX', /^flex$/i],
      ['batch', /^batch$/i],
      ['ultrafast', /^ultrafast$/i],
      ['standard', null],
      ['default', null],
      ['auto', null],
      [undefined, null],
    ])('names a service tier only when it is special: %s', (tier, expected) => {
      renderDetail(finalEvent({ service_tier: tier }));
      openGroup(/^Client(?!,)/);
      if (expected) expect(fact('Service tier')).toMatch(expected);
      else expect(fact('Service tier')).toBeNull();
    });

    it('names what a Gemini request used audio for', () => {
      renderDetail(finalEvent({ audio_activity: 'live' }));
      openGroup(/^Client(?!,)/);
      expect(fact('Audio use')).toBe('Live conversation');
    });

    it('names the provider of the model', () => {
      for (const [fields, props, expected] of [
        [{ event_kind: 'gemini_predict' }, {}, 'Gemini'],
        [{ event_kind: 'imagen_predict' }, {}, 'Gemini'],
        [{ event_kind: 'veo_predict_long_running' }, {}, 'Gemini'],
        [{ provider: 'google', event_kind: 'images' }, {}, 'Gemini'],
        [{ provider: 'gemini', event_kind: 'embeddings' }, {}, 'Gemini'],
        [
          { upstream_id: 'u1', event_kind: 'chat_completions' },
          { providerByUpstream: new Map([['u1', 'openai']]) },
          'OpenAI',
        ],
        [{}, { providerScope: 'xai' }, 'xAI'],
      ] as const) {
        const { unmount } = renderDetail(
          finalEvent({
            status: 429,
            upstream_error_type: 'rate_limit_error',
            ...fields,
          }),
          props as InspectorProps,
        );
        expect(title()).toBe(`Rate limited by ${expected}429`);
        unmount();
      }
    });
  });

  describe('identity', () => {
    const subagent = finalEvent({
      thread_id: 'raw-thread',
      observed_session_id: 'main-session',
      request_kind: 'review',
      claude_agent_id: 'agent-a',
      claude_parent_agent_id: 'agent-parent',
      session_id_source: 'x-claude-code-session-id',
      client_app: 'cli-bg',
      harness_identity: {
        detection: 'identified',
        harness: 'opencode',
        version: '1.2.3',
        source: 'user_agent',
        session_id: 'main-session',
        session_role: 'child',
        thread_id: 'child-thread',
        parent_thread_id: 'parent-thread',
        api_session_id: 'api-session',
        kind: 'subagent',
        kind_source: 'request_signature',
      },
    });

    it('filters by the session it shows, and by the thread separately', () => {
      const onFilter = vi.fn();
      renderDetail(subagent, { onFilter });
      fireEvent.click(
        screen.getByRole('button', { name: 'Filter by this session' }),
      );
      expect(onFilter).toHaveBeenLastCalledWith(
        'session_id',
        'main-session',
        'this session',
      );
      fireEvent.click(
        screen.getByRole('button', { name: 'Filter by this thread' }),
      );
      expect(onFilter).toHaveBeenLastCalledWith(
        'session',
        'raw-thread',
        'this thread',
      );
    });

    it('keeps the observed client apart from the policy kind', () => {
      renderDetail(subagent);
      openGroup(/^Client(?!,)/);
      expect(fact('Client')).toBe('OpenCode 1.2.3');
      expect(fact('Detection')).toBe('Identified from user_agent');
      expect(fact('Request kind')).toBe('Subagent from request_signature');
      expect(fact('Kind for policy')).toBe('Review');
      expect(fact('Session role')).toMatch(/child/i);
      expect(fact('Client app')).toBe('cli-bg');
    });

    it('lists every recorded ID with its own copy button', async () => {
      const writeText = vi.fn(() => Promise.resolve());
      vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText } });
      renderDetail(subagent);
      openGroup(/^Identifiers/);
      for (const id of [
        'req',
        'main-session',
        'child-thread',
        'parent-thread',
        'api-session',
        'raw-thread',
        'agent-a',
        'agent-parent',
      ]) {
        expect(panel().textContent).toContain(id);
      }
      expect(fact('Session source')).toBe('x-claude-code-session-id');
      const agentRow = screen.getByText('Agent ID', { selector: 'dt' })
        .parentElement as HTMLElement;
      fireEvent.click(within(agentRow).getByRole('button', { name: /copy/i }));
      await waitFor(() => expect(writeText).toHaveBeenCalledWith('agent-a'));
    });

    it('leaves out what was not recorded', () => {
      renderDetail(finalEvent());
      expect(fact('Session')).toBe('Not recorded');
      openGroup(/^Client(?!,)/);
      openGroup(/^Identifiers/);
      for (const label of [
        'Request kind',
        'Client app',
        'Session source',
        'Parent session',
        'Agent ID',
        'Parent agent ID',
      ]) {
        expect(fact(label)).toBeNull();
      }
    });
  });

  it('steps with the arrow keys and narrows the page to the minutes around it', () => {
    const onStep = vi.fn();
    const onAnchorRange = vi.fn();
    renderDetail(finalEvent(), {
      onStep,
      onAnchorRange,
      canStep: { previous: false, next: true },
    });
    fireEvent.keyDown(
      within(panel()).getAllByRole('heading', { level: 2 })[0],
      { key: 'ArrowDown' },
    );
    expect(onStep).toHaveBeenCalledExactlyOnceWith(1);
    expect(
      screen
        .getByRole('button', { name: 'Previous request (Up)' })
        .getAttribute('aria-disabled'),
    ).toBe('true');
    fireEvent.click(
      screen.getByRole('button', {
        name: 'Show 5 min before and after this request',
      }),
    );
    expect(onAnchorRange).toHaveBeenCalledWith(TS * 1000, 300);
  });

  it('says when the open request is outside the filter', () => {
    renderDetail(finalEvent(), { outsideFilter: true });
    expect(panel().textContent).toMatch(/Outside the current filter/);
  });
});
