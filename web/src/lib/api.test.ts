import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import preflightOkOrg from './__contract__/preflight_ok_org.json';
import {
  API_KEY_ACCESS_NOT_CHECKED,
  ApiError,
  apiKeyAccessOf,
  FinalRequestEventUpdateSchema,
  fetchWithAuth,
  preflightWifCandidate,
  RequestEventPartialSchema,
  recheckWif,
  UpstreamSchema,
  WifCandidatePreflightResponseSchema,
} from './api';

vi.mock('./auth', () => ({
  clearAdminToken: vi.fn(),
  getAdminToken: vi.fn(() => null),
}));

let observedSignal: AbortSignal | undefined;

function stubAbortableFetch(): void {
  vi.stubGlobal(
    'fetch',
    vi.fn((_input: RequestInfo | URL, init?: RequestInit) => {
      const signal = init?.signal;
      if (!signal) {
        return Promise.reject(
          new Error('fetch called without an abort signal'),
        );
      }
      observedSignal = signal;
      return new Promise<Response>((_resolve, reject) => {
        const rejectOnAbort = () => reject(signal.reason);
        if (signal.aborted) {
          rejectOnAbort();
        } else {
          signal.addEventListener('abort', rejectOnAbort, { once: true });
        }
      });
    }),
  );
}

describe('saved WIF re-check in integrated mode', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('recognizes a verified exchange even when the provider rejects inference', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValueOnce(
        Response.json({
          ...preflightOkOrg,
          verdict: 'rejected',
          wif_exchange_verified: true,
        }),
      ),
    );
    await expect(
      recheckWif('saved-wif', new AbortController().signal),
    ).resolves.toBe('ok');
  });
});

describe('saved WIF re-check in split mode', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('waits for the matching receipt and ignores an older successful check', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json(
          { recheck_id: 'wanted', status: 'pending' },
          { status: 202 },
        ),
      )
      .mockResolvedValueOnce(
        Response.json({ wif_recheck: { recheck_id: 'older', status: 'ok' } }),
      )
      .mockResolvedValueOnce(
        Response.json({
          wif_recheck: { recheck_id: 'wanted', status: 'pending' },
        }),
      )
      .mockResolvedValueOnce(
        Response.json({
          wif_recheck: { recheck_id: 'wanted', status: 'rejected' },
        }),
      );
    vi.stubGlobal('fetch', fetchMock);
    const finished = vi.fn();
    const result = recheckWif('saved-wif', new AbortController().signal).then(
      finished,
    );

    await vi.advanceTimersByTimeAsync(2_000);
    expect(finished).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1_000);
    await result;
    expect(finished).toHaveBeenCalledWith('rejected');
    expect(
      fetchMock.mock.calls.map(([url, init]) => [url, init.method]),
    ).toEqual([
      ['/admin/v1/upstreams/saved-wif/preflight', 'POST'],
      ['/admin/v1/upstreams/saved-wif?recheck_id=wanted', 'GET'],
      ['/admin/v1/upstreams/saved-wif?recheck_id=wanted', 'GET'],
      ['/admin/v1/upstreams/saved-wif?recheck_id=wanted', 'GET'],
    ]);
  });

  it('returns a superseded receipt without waiting for the polling deadline', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json(
          { recheck_id: 'wanted', status: 'pending' },
          { status: 202 },
        ),
      )
      .mockResolvedValueOnce(
        Response.json({
          wif_recheck: { recheck_id: 'wanted', status: 'superseded' },
        }),
      );
    vi.stubGlobal('fetch', fetchMock);
    const result = expect(
      recheckWif('saved-wif', new AbortController().signal),
    ).resolves.toBe('superseded');
    await vi.advanceTimersByTimeAsync(1_000);
    await result;
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it('stops polling when the operator leaves the surface', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json(
          { recheck_id: 'wanted', status: 'pending' },
          { status: 202 },
        ),
      );
    vi.stubGlobal('fetch', fetchMock);
    const controller = new AbortController();
    const result = expect(
      recheckWif('saved-wif', controller.signal),
    ).rejects.toMatchObject({ name: 'AbortError' });
    await vi.advanceTimersByTimeAsync(0);
    controller.abort();
    await vi.advanceTimersByTimeAsync(3_000);
    await result;
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});

describe('fetchWithAuth', () => {
  beforeEach(() => {
    observedSignal = undefined;
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.clearAllTimers();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('enforces its deadline when the caller supplies a signal', async () => {
    stubAbortableFetch();
    const externalController = new AbortController();

    const request = fetchWithAuth('/api/test', {
      signal: externalController.signal,
    });
    const rejection = expect(request).rejects.toMatchObject({
      name: 'AbortError',
    });

    await vi.advanceTimersByTimeAsync(30_000);
    await rejection;

    expect(observedSignal?.aborted).toBe(true);
    expect(externalController.signal.aborted).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('propagates caller cancellation immediately', async () => {
    stubAbortableFetch();
    const externalController = new AbortController();
    const reason = new Error('caller cancelled');

    const request = fetchWithAuth('/api/test', {
      signal: externalController.signal,
    });
    const rejection = expect(request).rejects.toBe(reason);
    externalController.abort(reason);

    await rejection;
    expect(observedSignal?.reason).toBe(reason);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('propagates an already-aborted caller signal', async () => {
    stubAbortableFetch();
    const externalController = new AbortController();
    const reason = new Error('already cancelled');
    externalController.abort(reason);

    await expect(
      fetchWithAuth('/api/test', { signal: externalController.signal }),
    ).rejects.toBe(reason);

    expect(observedSignal?.reason).toBe(reason);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('does not abort a completed request later', async () => {
    const externalController = new AbortController();
    vi.stubGlobal(
      'fetch',
      vi.fn((_input: RequestInfo | URL, init?: RequestInit) => {
        observedSignal = init?.signal ?? undefined;
        return Promise.resolve(new Response(null, { status: 204 }));
      }),
    );

    await fetchWithAuth('/api/test', { signal: externalController.signal });

    expect(vi.getTimerCount()).toBe(0);
    externalController.abort(new Error('late cancellation'));
    await vi.advanceTimersByTimeAsync(30_000);
    expect(observedSignal?.aborted).toBe(false);
  });
});

describe('RequestEventPartialSchema', () => {
  const baseFixture = {
    event_id: 'e',
    request_id: 'r',
    ts: null,
    ts_ms: null,
    input_tokens: 100,
    output_tokens: 200,
  };

  it('parses valid partial object with thinking_budget_tokens as number', () => {
    const result = RequestEventPartialSchema.safeParse({
      ...baseFixture,
      thinking_budget_tokens: 18000,
    });
    expect(result.success).toBe(true);
    if (result.success) {
      expect(result.data.thinking_budget_tokens).toBe(18000);
    }
  });

  it('parses valid partial object with thinking_budget_tokens as null', () => {
    const result = RequestEventPartialSchema.safeParse({
      ...baseFixture,
      thinking_budget_tokens: null,
    });
    expect(result.success).toBe(true);
  });

  it('parses valid partial object with thinking_budget_tokens omitted', () => {
    const result = RequestEventPartialSchema.safeParse(baseFixture);
    expect(result.success).toBe(true);
  });

  it.each(['high', null, undefined])(
    'parses optional nullable thinking_level %s on partial events',
    (thinkingLevel) => {
      const result = RequestEventPartialSchema.safeParse({
        ...baseFixture,
        thinking_level: thinkingLevel,
        thinking_budget_tokens: 18000,
        reasoning_effort: 'medium',
        thinking_tokens: 8200,
        service_tier: 'priority',
      });
      expect(result.success).toBe(true);
      if (result.success) {
        expect(result.data.thinking_level).toBe(thinkingLevel);
        expect(result.data.thinking_budget_tokens).toBe(18000);
        expect(result.data.reasoning_effort).toBe('medium');
        expect(result.data.thinking_tokens).toBe(8200);
        expect(result.data.service_tier).toBe('priority');
      }
    },
  );

  it('rejects a non-string partial thinking_level', () => {
    expect(
      RequestEventPartialSchema.safeParse({
        ...baseFixture,
        thinking_level: 3,
      }).success,
    ).toBe(false);
  });

  it('parses tool_use_prompt_tokens as a number', () => {
    const result = RequestEventPartialSchema.safeParse({
      ...baseFixture,
      tool_use_prompt_tokens: 42,
    });
    expect(result.success).toBe(true);
    if (result.success) {
      expect(result.data.tool_use_prompt_tokens).toBe(42);
    }
  });

  it('parses tool_use_prompt_tokens as null', () => {
    const result = RequestEventPartialSchema.safeParse({
      ...baseFixture,
      tool_use_prompt_tokens: null,
    });
    expect(result.success).toBe(true);
    if (result.success) {
      expect(result.data.tool_use_prompt_tokens).toBeNull();
    }
  });

  it('parses an omitted tool_use_prompt_tokens value', () => {
    const result = RequestEventPartialSchema.safeParse(baseFixture);
    expect(result.success).toBe(true);
    if (result.success) {
      expect(result.data.input_tokens).toBe(100);
      expect(result.data.output_tokens).toBe(200);
      expect(result.data.tool_use_prompt_tokens).toBeUndefined();
    }
  });
  it('accepts a recorded event_kind and tolerates it missing', () => {
    const withKind = RequestEventPartialSchema.safeParse({
      ...baseFixture,
      event_kind: 'count_tokens',
    });
    expect(withKind.success).toBe(true);
    if (withKind.success) {
      expect(withKind.data.event_kind).toBe('count_tokens');
    }

    const withoutKind = RequestEventPartialSchema.safeParse(baseFixture);
    expect(withoutKind.success).toBe(true);
    if (withoutKind.success) {
      expect(withoutKind.data.event_kind).toBeUndefined();
    }

    expect(
      RequestEventPartialSchema.safeParse({
        ...baseFixture,
        event_kind: 'not-a-kind',
      }).success,
    ).toBe(false);
  });

  it('rejects partial object with thinking_budget_tokens as string', () => {
    const result = RequestEventPartialSchema.safeParse({
      ...baseFixture,
      thinking_budget_tokens: '18000',
    });
    expect(result.success).toBe(false);
  });

  it('preserves fractional, zero, missing, and nullable request timings', () => {
    const result = RequestEventPartialSchema.safeParse({
      ...baseFixture,
      json_parse_ms: 0.125,
      cache_structure_ms: 0,
      cache_token_key_ms: null,
      cache_count_lookup_ms: 1.5,
      cache_tokenizer_queue_ms: 0.25,
      cache_serialize_ms: 2.75,
      prepare_signer_ms: 4.5,
      request_body_first_chunk_ms: 0.375,
      request_body_receive_ms: null,
      request_body_wait_ms: 0,
      request_body_process_ms: 1.25,
      request_body_chunk_count: 0,
      response_body_wait_ms: 3.5,
      response_body_process_ms: 0,
      retry_overhead_ms: 6.75,
    });
    expect(result.success).toBe(true);
    if (result.success) {
      expect(result.data.cache_structure_ms).toBe(0);
      expect(result.data.cache_tokenize_ms).toBeUndefined();
      expect(result.data.cache_token_key_ms).toBeNull();
      expect(result.data.request_body_first_chunk_ms).toBe(0.375);
      expect(result.data.request_body_receive_ms).toBeNull();
      expect(result.data.request_body_wait_ms).toBe(0);
      expect(result.data.request_body_chunk_count).toBe(0);
      expect(result.data.response_body_process_ms).toBe(0);
      expect(result.data.response_body_downstream_poll_gap_ms).toBeUndefined();
    }
  });

  it('rejects invalid request timing values', () => {
    expect(
      RequestEventPartialSchema.safeParse({
        ...baseFixture,
        request_body_wait_ms: -0.1,
      }).success,
    ).toBe(false);
    expect(
      RequestEventPartialSchema.safeParse({
        ...baseFixture,
        request_body_chunk_count: 1.5,
      }).success,
    ).toBe(false);
    expect(
      RequestEventPartialSchema.safeParse({
        ...baseFixture,
        request_body_chunk_count: -1,
      }).success,
    ).toBe(false);
    expect(
      RequestEventPartialSchema.safeParse({
        ...baseFixture,
        response_body_wait_ms: Number.POSITIVE_INFINITY,
      }).success,
    ).toBe(false);
  });
});

describe('UpstreamSchema', () => {
  const fixture = {
    id: 'upstream-1',
    name: 'Primary',
    kind: 'anthropic_oauth',
    enabled: true,
    base_url: 'https://gateway.example.com/v1/',
    warmup_enabled: true,
    warmup_dialect_plugin: null,
    spec_revision: 3,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  };

  it('preserves a stored base URL and accepts an explicit null', () => {
    expect(UpstreamSchema.parse(fixture).base_url).toBe(
      'https://gateway.example.com/v1/',
    );
    expect(
      UpstreamSchema.parse({ ...fixture, base_url: null }).base_url,
    ).toBeNull();
  });

  it('requires the backend base URL field instead of silently stripping it', () => {
    const { base_url: _baseUrl, ...withoutBaseUrl } = fixture;
    expect(UpstreamSchema.safeParse(withoutBaseUrl).success).toBe(false);
  });
});

describe('Vertex admin API compatibility', () => {
  const base = {
    id: 'vertex-1',
    name: 'Vertex',
    kind: 'vertex_credential',
    enabled: true,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    spec_revision: 1,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
    vertex: {
      project_id: 'runbear',
      location: 'global',
      api_version: 'v1beta1',
      express: false,
      credential_type: 'authorized_user',
      principal_hint: 'operator@example.com',
      quota_project_id: null,
    },
  };

  it('QA-WEB-3 parses legacy, API-key Vertex, and credential Vertex payloads', () => {
    expect(
      UpstreamSchema.parse({
        ...base,
        kind: 'anthropic_oauth',
        vertex: null,
      }).kind,
    ).toBe('anthropic_oauth');
    expect(
      UpstreamSchema.parse({ ...base, kind: 'vertex_api_key' }).vertex?.express,
    ).toBe(false);
    expect(UpstreamSchema.parse(base).vertex?.credential_type).toBe(
      'authorized_user',
    );
    expect(
      apiKeyAccessOf(UpstreamSchema.parse({ ...base, kind: 'vertex_api_key' })),
    ).toBe(API_KEY_ACCESS_NOT_CHECKED);
    expect(apiKeyAccessOf(UpstreamSchema.parse(base))).toBe(
      API_KEY_ACCESS_NOT_CHECKED,
    );
  });
});

describe('FinalRequestEventUpdateSchema', () => {
  it.each(['high', null, undefined])(
    'preserves optional nullable thinking_level %s independently of reasoning and tier',
    (thinkingLevel) => {
      const result = FinalRequestEventUpdateSchema.safeParse({
        event: {
          request_id: 'r',
          status: 200,
          duration_ms: 10,
          thinking_level: thinkingLevel,
          thinking_budget_tokens: 18000,
          reasoning_effort: 'medium',
          thinking_tokens: 8200,
          service_tier: 'priority',
        },
        cursor: 1,
      });
      expect(result.success).toBe(true);
      if (result.success) {
        expect(result.data.event.thinking_level).toBe(thinkingLevel);
        expect(result.data.event.thinking_budget_tokens).toBe(18000);
        expect(result.data.event.reasoning_effort).toBe('medium');
        expect(result.data.event.thinking_tokens).toBe(8200);
        expect(result.data.event.service_tier).toBe('priority');
      }
    },
  );

  it('rejects a non-string final thinking_level', () => {
    expect(
      FinalRequestEventUpdateSchema.safeParse({
        event: { thinking_level: 3 },
        cursor: 1,
      }).success,
    ).toBe(false);
  });

  it('validates request timings on final SSE rows', () => {
    const result = FinalRequestEventUpdateSchema.safeParse({
      event: {
        request_id: 'r',
        status: 200,
        duration_ms: 10,
        json_parse_ms: 0.125,
        cache_tokenize_ms: 0,
        request_body_first_chunk_ms: 0.25,
        request_body_wait_ms: 0,
        request_body_chunk_count: 2,
        response_body_process_ms: null,
        retry_overhead_ms: 1.75,
      },
      cursor: 1,
    });
    expect(result.success).toBe(true);
    if (result.success) {
      expect(result.data.event.request_body_first_chunk_ms).toBe(0.25);
      expect(result.data.event.request_body_wait_ms).toBe(0);
      expect(result.data.event.request_body_chunk_count).toBe(2);
      expect(result.data.event.response_body_process_ms).toBeNull();
      expect(result.data.event.retry_overhead_ms).toBe(1.75);
    }
  });

  it('rejects invalid final request timings', () => {
    const result = FinalRequestEventUpdateSchema.safeParse({
      event: {
        request_id: 'r',
        status: 200,
        duration_ms: 10,
        response_body_downstream_poll_gap_ms: Number.POSITIVE_INFINITY,
      },
      cursor: 1,
    });
    expect(result.success).toBe(false);
  });

  it('accepts observed identities and old snapshots in both live phases', () => {
    const base = {
      event_id: 'e1',
      request_id: 'r1',
      ts: 1,
      ts_ms: 1_000,
      thread_id: 'thread-raw',
      request_kind: 'main',
    };
    const identity = {
      detection: 'identified',
      harness: 'codex',
      version: '1.2.3',
      session_id: 'logical-id',
      thread_id: 'client-thread',
      parent_thread_id: null,
      api_session_id: 'api-thread',
      session_role: 'main',
      kind: 'review',
      kind_source: 'client_metadata',
    };
    for (const harness_identity of [identity, undefined]) {
      const snapshot = { ...base, harness_identity };
      const partial = RequestEventPartialSchema.parse(snapshot);
      const final = FinalRequestEventUpdateSchema.parse({
        event: { ...snapshot, status: 200, duration_ms: 15 },
        cursor: 2,
      }).event;

      for (const event of [partial, final]) {
        expect(event.thread_id).toBe('thread-raw');
        expect(event.request_kind).toBe('main');
        expect(event.harness_identity).toEqual(harness_identity);
      }
    }
  });

  it('parses cost_source and server_side_tool_usage on partial and final events', () => {
    const partial = RequestEventPartialSchema.safeParse({
      event_id: 'e1',
      request_id: 'r1',
      ts: 1,
      ts_ms: 1000,
      cost_source: 'provider_total',
      server_side_tool_usage: { SERVER_SIDE_TOOL_WEB_SEARCH: 2 },
    });
    expect(partial.success).toBe(true);
    if (partial.success) {
      expect(partial.data.cost_source).toBe('provider_total');
      expect(partial.data.server_side_tool_usage).toEqual({
        SERVER_SIDE_TOOL_WEB_SEARCH: 2,
      });
    }

    const final = FinalRequestEventUpdateSchema.safeParse({
      event: {
        request_id: 'r1',
        status: 200,
        duration_ms: 10,
        cost_source: 'catalog',
        server_side_tool_usage: null,
      },
      cursor: 1,
    });
    expect(final.success).toBe(true);
    if (final.success) {
      expect(final.data.event.cost_source).toBe('catalog');
      expect(final.data.event.server_side_tool_usage).toBeNull();
    }
  });
});

describe('fetchWithAuth error message fallback & preflightWifCandidate wire DTO', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('falls back to error code and HTTP status when statusText and detail are empty (HTTP/2)', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        new Response(
          JSON.stringify({ error: 'invalid_wif_preflight_request' }),
          {
            status: 400,
            statusText: '',
            headers: { 'Content-Type': 'application/json' },
          },
        ),
      ),
    );

    await expect(
      fetchWithAuth('/admin/v1/upstreams/wif/preflight'),
    ).rejects.toMatchObject({
      name: 'ApiError',
      status: 400,
      code: 'invalid_wif_preflight_request',
      message: 'invalid_wif_preflight_request',
    });
  });

  it('falls back to Request failed (status) on non-JSON HTTP/2 errors without statusText', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        new Response('not-json', {
          status: 502,
          statusText: '',
        }),
      ),
    );

    try {
      await fetchWithAuth('/admin/v1/upstreams/wif/preflight');
      expect.unreachable('expected ApiError');
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError);
      expect((err as ApiError).message).toBe('Request failed (502)');
    }
  });

  it('sends flat top-level Vertex fields and accepts unverified stage3 status', async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      new Response(
        JSON.stringify({
          verdict: 'ok',
          detail: 'Stage 1 & Stage 2 verified (Stage 3 unverified)',
          checked_at: 1700000000,
          stages: {
            stage1: { status: 'passed', detail: 'ok', summary: null },
            stage2: { status: 'passed', detail: 'ok', summary: null },
            stage3: {
              status: 'unverified',
              detail: 'Stage 3 unverified',
              summary: 'HTTP 404',
            },
          },
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      ),
    );
    vi.stubGlobal('fetch', fetchMock);

    const parsed = await preflightWifCandidate({
      kind: 'vertex_credential',
      wif_config: {
        version: 1,
        identity_id: 'gke-runbear-local-metadata',
        exchange: {
          kind: 'google_direct_metadata',
          quota_project_id: 'project-9860b797-ff6a-42bc-bcc',
          scopes: ['https://www.googleapis.com/auth/cloud-platform'],
        },
      },
      project_id: 'project-9860b797-ff6a-42bc-bcc',
      location: 'global',
      express: false,
      api_version: 'v1beta1',
    });

    expect(parsed.stages.stage3.status).toBe('unverified');
    const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    const sent = JSON.parse(String(init.body));
    expect(sent).toMatchObject({
      kind: 'vertex_credential',
      project_id: 'project-9860b797-ff6a-42bc-bcc',
      location: 'global',
      express: false,
      api_version: 'v1beta1',
    });
    expect(sent.vertex).toBeUndefined();
    expect(WifCandidatePreflightResponseSchema.safeParse(parsed).success).toBe(
      true,
    );
  });
});
