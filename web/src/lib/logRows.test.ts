import { describe, expect, it } from 'vitest';
import {
  type RequestEvent,
  type RequestEventKind,
  RequestEventKindSchema,
  type RequestEventPartial,
} from './api';
import {
  effectiveRequestEventKind,
  filterLiveEventsByUnixSeconds,
  filterLogRows,
  filterLogRowsByStatusClass,
  isGenerationRequestEvent,
  mergeLogRows,
  REQUEST_EVENT_KIND_LABELS,
} from './logRows';
import type { LiveEventMap } from './upsertReducer';

function makeFinal(
  eventId: string,
  requestId: string,
  tsMs: number,
): RequestEvent {
  return {
    event_id: eventId,
    request_id: requestId,
    ts: tsMs / 1000,
    ts_ms: tsMs,
    status: 200,
    duration_ms: 10,
  };
}

function makePartial(
  eventId: string,
  requestId: string,
  tsMs: number,
): RequestEventPartial {
  return {
    event_id: eventId,
    request_id: requestId,
    ts: tsMs / 1000,
    ts_ms: tsMs,
  };
}

describe('catalog operation event kinds', () => {
  it('accepts backend labels and keeps non-generation operations out of generation filtering', () => {
    for (const [kind, generation] of [
      ['chat_completions', true],
      ['completions', true],
      ['embeddings', false],
      ['moderations', false],
      ['audio', true],
      ['images', true],
      ['codex_auxiliary', false],
      ['gemini_predict', true],
    ] as const) {
      expect(RequestEventKindSchema.parse(kind)).toBe(kind);
      expect(effectiveRequestEventKind({ event_kind: kind })).toBe(kind);
      expect(REQUEST_EVENT_KIND_LABELS[kind]).toBeTruthy();
      expect(isGenerationRequestEvent({ event_kind: kind })).toBe(generation);
      expect(
        isGenerationRequestEvent({ event_kind: kind, source_kind: 'renewal' }),
      ).toBe(false);
    }
  });
});

describe('mergeLogRows', () => {
  it('deduplicates by event identity without collapsing retries sharing a request id', () => {
    const live: LiveEventMap = new Map([
      [
        'live-event',
        {
          phase: 'partial',
          event: makePartial('live-event', 'shared-request', 100),
        },
      ],
      [
        'shared-event',
        {
          phase: 'final',
          event: makeFinal('shared-event', 'live-request', 200),
        },
      ],
    ]);
    const historical = [
      makeFinal('historical-event', 'shared-request', 400),
      makeFinal('shared-event', 'historical-request', 300),
    ];

    const rows = mergeLogRows(live, historical);

    expect(rows).toHaveLength(3);
    expect(rows.map(({ event_id }) => event_id)).toEqual([
      'historical-event',
      'shared-event',
      'live-event',
    ]);
    expect(rows.map(({ _phase }) => _phase)).toEqual([
      'final',
      'final',
      'partial',
    ]);
  });

  it('keeps all loaded history while preserving partial rows', () => {
    const live: LiveEventMap = new Map();
    for (let index = 0; index < 100; index += 1) {
      const eventId = `partial-${index}`;
      live.set(eventId, {
        phase: 'partial',
        event: makePartial(eventId, `partial-request-${index}`, index),
      });
    }
    const historical = Array.from({ length: 600 }, (_, index) =>
      makeFinal(`final-${index}`, `final-request-${index}`, 1000 + index),
    );

    const rows = mergeLogRows(live, historical);

    expect(rows).toHaveLength(700);
    expect(rows.filter(({ _phase }) => _phase === 'partial')).toHaveLength(100);
    expect(rows.filter(({ _phase }) => _phase === 'final')).toHaveLength(600);
    expect(rows[0]?.event_id).toBe('final-599');
    expect(rows.at(-1)?.event_id).toBe('partial-0');
  });

  it('keeps every supplied partial and final row', () => {
    const live: LiveEventMap = new Map();
    for (let index = 0; index < 503; index += 1) {
      const eventId = `partial-${index}`;
      live.set(eventId, {
        phase: 'partial',
        event: makePartial(eventId, `partial-request-${index}`, index),
      });
    }

    const rows = mergeLogRows(live, [
      makeFinal('final', 'final-request', 1000),
    ]);

    expect(rows).toHaveLength(504);
    expect(rows.filter(({ _phase }) => _phase === 'partial')).toHaveLength(503);
    expect(rows.filter(({ _phase }) => _phase === 'final')).toHaveLength(1);
    expect(rows[0]?.event_id).toBe('final');
    expect(rows.at(-1)?.event_id).toBe('partial-0');
  });

  it('preserves final row identity across merges for unchanged source events', () => {
    const historical = [
      makeFinal('a', 'req-a', 200),
      makeFinal('b', 'req-b', 100),
    ];

    const first = mergeLogRows(new Map(), historical);
    const second = mergeLogRows(new Map(), historical);

    expect(second[0]).toBe(first[0]);
    expect(second[1]).toBe(first[1]);
  });

  it('preserves live final row identity across version bumps', () => {
    const event = makeFinal('live', 'req-live', 300);
    const live: LiveEventMap = new Map([['live', { phase: 'final', event }]]);

    const first = mergeLogRows(live, []);
    const second = mergeLogRows(live, []);

    expect(second[0]).toBe(first[0]);
  });
});

describe('filterLiveEventsByUnixSeconds', () => {
  it('keeps inclusive preset and custom bounds for retained live rows', () => {
    const live: LiveEventMap = new Map();
    for (const seconds of [99, 100, 150, 200, 201]) {
      const eventId = `event-${seconds}`;
      const requestId = `request-${seconds}`;
      if (seconds === 150) {
        live.set(eventId, {
          phase: 'partial',
          event: makePartial(eventId, requestId, seconds * 1000),
        });
      } else {
        live.set(eventId, {
          phase: 'final',
          event: makeFinal(eventId, requestId, seconds * 1000),
        });
      }
    }

    const filtered = filterLiveEventsByUnixSeconds(live, {
      since: 100,
      until: 200,
    });

    expect([...filtered.keys()]).toEqual([
      'event-100',
      'event-150',
      'event-200',
    ]);
  });

  it('returns the original live map when no bounds are active', () => {
    const live: LiveEventMap = new Map();

    expect(filterLiveEventsByUnixSeconds(live, {})).toBe(live);
  });
});

describe('filterLogRowsByStatusClass', () => {
  it('filters final and partial rows by HTTP status class', () => {
    const live: LiveEventMap = new Map([
      [
        'partial-429',
        {
          phase: 'partial',
          event: {
            ...makePartial('partial-429', 'partial-request', 400),
            upstream_response_status: 429,
          },
        },
      ],
    ]);
    const historical = [
      makeFinal('final-200', 'request-200', 300),
      { ...makeFinal('final-404', 'request-404', 200), status: 404 },
      { ...makeFinal('final-503', 'request-503', 100), status: 503 },
    ];
    const rows = mergeLogRows(live, historical);

    const filtered = filterLogRowsByStatusClass(rows, '4xx');

    expect(filtered.map(({ event_id }) => event_id)).toEqual([
      'partial-429',
      'final-404',
    ]);
  });

  it('returns the original rows when no status class is active', () => {
    const rows = mergeLogRows(new Map(), [makeFinal('final', 'request', 100)]);

    expect(filterLogRowsByStatusClass(rows)).toBe(rows);
  });
});

describe('effectiveRequestEventKind', () => {
  it('lets a renewal source_kind win over any recorded event_kind', () => {
    expect(
      effectiveRequestEventKind({
        source_kind: 'renewal',
        event_kind: 'messages',
      }),
    ).toBe('renewal');
    expect(effectiveRequestEventKind({ source_kind: 'renewal' })).toBe(
      'renewal',
    );
  });

  it('classifies recorded event kinds directly', () => {
    for (const kind of [
      'messages',
      'count_tokens',
      'models',
      'files',
      'other',
      'unclassified',
    ] as const) {
      expect(effectiveRequestEventKind({ event_kind: kind })).toBe(kind);
    }
  });

  it('treats missing or unrecognized kinds as unclassified', () => {
    expect(effectiveRequestEventKind({})).toBe('unclassified');
    expect(effectiveRequestEventKind({ event_kind: null })).toBe(
      'unclassified',
    );
    expect(effectiveRequestEventKind({ source_kind: 'proxy' })).toBe(
      'unclassified',
    );
    expect(effectiveRequestEventKind({ event_kind: 'not-a-kind' })).toBe(
      'unclassified',
    );
  });
});

describe('filterLogRows event_kind', () => {
  function kindRow(
    requestId: string,
    fields: { source_kind?: string; event_kind?: RequestEventKind },
  ) {
    return {
      ...makeFinal(requestId, requestId, 100),
      ...fields,
      _phase: 'final' as const,
    };
  }

  const rows = [
    kindRow('messages', { event_kind: 'messages' }),
    kindRow('count-tokens', { event_kind: 'count_tokens' }),
    kindRow('models', { event_kind: 'models' }),
    kindRow('files', { event_kind: 'files' }),
    kindRow('other', { event_kind: 'other' }),
    kindRow('renewal', { source_kind: 'renewal' }),
    kindRow('renewal-shadowed', {
      source_kind: 'renewal',
      event_kind: 'messages',
    }),
    kindRow('historical-unknown', {}),
  ];

  it('partitions rows into the requested kind', () => {
    const ids = (kind: Parameters<typeof filterLogRows>[1]['event_kind']) =>
      filterLogRows(rows, { event_kind: kind }).map((row) => row.request_id);

    expect(ids('messages')).toEqual(['messages']);
    expect(ids('count_tokens')).toEqual(['count-tokens']);
    expect(ids('models')).toEqual(['models']);
    expect(ids('files')).toEqual(['files']);
    expect(ids('other')).toEqual(['other']);
    expect(ids('renewal')).toEqual(['renewal', 'renewal-shadowed']);
    expect(ids('unclassified')).toEqual(['historical-unknown']);
  });

  it('finds Gemini audio under Audio without moving its endpoint kind', () => {
    const gemini = {
      ...kindRow('gemini-live', { event_kind: 'gemini_generate_content' }),
      audio_activity: 'live' as const,
    };
    const audioRows = [
      kindRow('openai-speech', { event_kind: 'audio' }),
      gemini,
      kindRow('gemini-text', { event_kind: 'gemini_generate_content' }),
      { ...gemini, request_id: 'renewed', source_kind: 'renewal' },
      {
        ...kindRow('audio-embedding', { event_kind: 'embeddings' }),
        audio_activity: 'understanding' as const,
      },
      kindRow('text-embedding', { event_kind: 'embeddings' }),
    ];
    const ids = (event_kind: RequestEventKind) =>
      filterLogRows(audioRows, { event_kind }).map((row) => row.request_id);

    expect(ids('audio')).toEqual([
      'openai-speech',
      'gemini-live',
      'audio-embedding',
    ]);
    expect(ids('gemini_generate_content')).toEqual([
      'gemini-live',
      'gemini-text',
    ]);
  });

  it('applies no kind filtering when event_kind is unset', () => {
    expect(filterLogRows(rows, {})).toHaveLength(rows.length);
  });
});
