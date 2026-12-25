import {
  cleanup,
  fireEvent,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type RequestEventKind, RequestEventKindSchema } from '../../lib/api';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { renderRouted } from '../../lib/test-utils/routed';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import { providerForEvent, RequestEventsTable } from './RequestEventsTable';
import type * as RequestResultModule from './requestResult';

const rowWork = vi.hoisted(() => vi.fn());
vi.mock('./requestResult', async (importOriginal) => {
  const actual = await importOriginal<typeof RequestResultModule>();
  return {
    ...actual,
    requestResult: (...args: Parameters<typeof actual.requestResult>) => {
      rowWork();
      return actual.requestResult(...args);
    },
  };
});

vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

const render = (ui: ReactElement) => renderRouted(ui);

describe('RequestEventsTable', () => {
  it('infers every request kind through the shared provider taxonomy', () => {
    const expected: Record<
      RequestEventKind,
      'anthropic' | 'openai' | 'gemini' | null
    > = {
      messages: 'anthropic',
      count_tokens: null,
      openai_responses: null,
      gemini_generate_content: 'gemini',
      gemini_count_tokens: 'gemini',
      chat_completions: null,
      completions: null,
      embeddings: null,
      moderations: 'openai',
      audio: null,
      images: null,
      codex_auxiliary: 'openai',
      gemini_predict: 'gemini',
      models: null,
      files: null,
      other: null,
      renewal: null,
      unclassified: null,
    };
    for (const kind of RequestEventKindSchema.options) {
      expect(
        providerForEvent({
          event_kind: kind,
        } as RequestEventWithPhase),
      ).toBe(expected[kind]);
    }
  });
  it('infers unrouted provider from model prefix and avoids fake provider logos on empty unrouted rows', () => {
    expect(
      providerForEvent({
        event_kind: 'chat_completions',
        model: 'openai/gpt-5.4',
      } as RequestEventWithPhase),
    ).toBe('openai');
    expect(
      providerForEvent({
        event_kind: 'chat_completions',
        model: 'o3-mini',
      } as RequestEventWithPhase),
    ).toBe('openai');
    expect(
      providerForEvent({
        event_kind: 'chat_completions',
        model: 'claude-sonnet-4-6',
      } as RequestEventWithPhase),
    ).toBe('anthropic');
    expect(
      providerForEvent({
        event_kind: 'chat_completions',
        model: 'gemini-2.5-pro',
      } as RequestEventWithPhase),
    ).toBe('gemini');
    expect(
      providerForEvent({
        event_kind: 'chat_completions',
        model: 'grok-4',
      } as RequestEventWithPhase),
    ).toBe('xai');
    expect(
      providerForEvent({
        event_kind: 'images',
        model: 'grok-imagine-image',
      } as RequestEventWithPhase),
    ).toBe('xai');
    expect(
      providerForEvent({
        event_kind: 'audio',
        model: 'grok-tts',
      } as RequestEventWithPhase),
    ).toBe('xai');

    const { container } = render(
      <RequestEventsTable
        events={[
          {
            event_id: 'evt_unrouted_404',
            request_id: 'req_unrouted_404',
            ts: 1718553120,
            status: 404,
            duration_ms: 2,
            event_kind: 'models',
            _phase: 'final',
          } satisfies RequestEventWithPhase,
        ]}
        principalNameMap={new Map()}
      />,
    );
    const noModel = screen.getByText('No model');
    const modelCell = noModel.closest('td');
    expect(modelCell?.querySelector('svg')).toBeNull();
    expect(container.querySelector('[title="Anthropic provider"]')).toBeNull();
  });
  it('uses the recorded ingress provider of an unrouted row over the page scope', () => {
    for (const ingress_provider of ['anthropic', 'muse'] as const) {
      expect(
        providerForEvent(
          { event_kind: 'messages', ingress_provider } as RequestEventWithPhase,
          undefined,
          'openai',
        ),
      ).toBe(ingress_provider);
    }
  });

  it('keeps an older unrouted Messages row on Anthropic', () => {
    expect(
      providerForEvent(
        { event_kind: 'messages' } as RequestEventWithPhase,
        undefined,
        'muse',
      ),
    ).toBe('anthropic');
  });
  it('attributes shared kinds to the upstream that served them, not the model', () => {
    const providers = new Map([
      ['up-muse', 'muse'],
      ['up-anthropic', 'anthropic'],
    ] as const);
    for (const [upstream_id, model, expected] of [
      ['up-muse', 'custom-alias', 'muse'],
      ['up-anthropic', 'muse-spark-1.3', 'anthropic'],
    ] as const) {
      expect(
        providerForEvent(
          {
            event_kind: 'messages',
            upstream_id,
            model,
          } as RequestEventWithPhase,
          providers,
        ),
      ).toBe(expected);
    }
  });
  it('uses the active provider scope for shared request kinds without inventory identity', () => {
    const event = {
      event_kind: 'chat_completions',
    } as RequestEventWithPhase;
    expect(providerForEvent(event, undefined, 'openai')).toBe('openai');
    expect(providerForEvent(event, undefined, 'gemini')).toBe('gemini');
    expect(providerForEvent(event, undefined, 'xai')).toBe('xai');
  });
  beforeEach(() => {
    vi.stubGlobal(
      'fetch',
      vi.fn(() => Promise.reject(new Error('network disabled in test'))),
    );
    rowWork.mockClear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
    cleanup();
    vi.unstubAllGlobals();
  });

  const principalNameMap = new Map<string, string>();

  const base = {
    ts: 1718553120,
    ts_ms: 1718553120000,
    status: 200,
    duration_ms: 100,
    _phase: 'final',
  } as const;
  const event = (
    id: string,
    overrides: Partial<RequestEventWithPhase> = {},
  ): RequestEventWithPhase =>
    ({
      ...base,
      event_id: id,
      request_id: `req-${id}`,
      ...overrides,
    }) as RequestEventWithPhase;
  const rowOf = (id: string) => {
    const row = document.querySelector<HTMLElement>(
      `[data-request-id="${id}"]`,
    );
    if (!row) throw new Error(`No row for ${id}`);
    return row;
  };
  const headers = () =>
    screen.getAllByRole('columnheader').map((cell) => cell.textContent);
  const cellOf = (id: string, column: string) =>
    within(rowOf(id)).getAllByRole('cell')[headers().indexOf(column)]!;

  it('renders again only the row whose request changed', () => {
    const events = ['a', 'b', 'c'].map((id) => event(id));
    const { rerender } = render(
      <RequestEventsTable
        events={events}
        principalNameMap={principalNameMap}
      />,
    );
    expect(rowWork).toHaveBeenCalledTimes(3);
    rowWork.mockClear();
    rerender(
      <RequestEventsTable
        events={events}
        principalNameMap={principalNameMap}
      />,
    );
    expect(rowWork).not.toHaveBeenCalled();
    rerender(
      <RequestEventsTable
        events={[events[0]!, event('b', { status: 500 }), events[2]!]}
        principalNameMap={principalNameMap}
      />,
    );
    expect(rowWork).toHaveBeenCalledTimes(1);
    expect(rowOf('b').textContent).toContain('500');
  });

  it('reserves a full row per request while loading, then says it is empty', () => {
    const { container, rerender } = render(
      <RequestEventsTable
        events={[]}
        principalNameMap={principalNameMap}
        loading
        reservedRowCount={3}
        columns={{ principal: false }}
      />,
    );
    const rows = container.querySelectorAll('tbody tr');
    expect(rows).toHaveLength(3);
    expect(headers()).not.toContain('Principal');
    for (const row of rows) {
      expect(row.querySelectorAll('td')).toHaveLength(headers().length);
    }
    rerender(
      <RequestEventsTable events={[]} principalNameMap={principalNameMap} />,
    );
    expect(screen.getByText('No requests')).toBeDefined();
  });

  it('gives up Took first and Session next as the room shrinks', () => {
    const width = vi.spyOn(Element.prototype, 'getBoundingClientRect');
    const columnsAt = (px: number) => {
      width.mockReturnValue(new DOMRect(0, 0, px, 0));
      const view = render(
        <RequestEventsTable
          events={[event('a')]}
          principalNameMap={principalNameMap}
        />,
      );
      const found = view.container.querySelector('thead') ? headers() : [];
      view.unmount();
      return found;
    };
    const all = columnsAt(1200);
    expect(all).toContain('Took');
    expect(all).not.toContain('Kind');
    expect(columnsAt(980)).toEqual(all.filter((name) => name !== 'Took'));
    expect(columnsAt(900)).toEqual(
      all.filter((name) => name !== 'Took' && name !== 'Session'),
    );
    // Two values share a cell, then cards without a header.
    expect(columnsAt(720)).toContain('Principal, upstream');
    expect(columnsAt(350)).toEqual([]);
    width.mockRestore();
  });

  it('docks the detail only where rows keep one line beside it', async () => {
    const width = vi.spyOn(Element.prototype, 'getBoundingClientRect');
    const detailAt = async (px: number) => {
      width.mockReturnValue(new DOMRect(0, 0, px, 0));
      const view = render(
        <RequestEventsTable
          events={[event('a')]}
          principalNameMap={principalNameMap}
        />,
      );
      fireEvent.click(
        view.container.querySelector('tr[data-request-id]') as HTMLElement,
      );
      await screen.findByRole('button', { name: /^Close/ });
      const docked = screen.queryByRole('complementary') !== null;
      view.unmount();
      return docked;
    };
    expect(await detailAt(1152)).toBe(false);
    expect(await detailAt(1312)).toBe(true);
    width.mockRestore();
  });

  it('is one Tab stop on its first row, beside the legend', async () => {
    const user = userEvent.setup();
    const { rerender } = render(
      <RequestEventsTable
        events={[]}
        loading
        principalNameMap={principalNameMap}
      />,
    );
    // Loading leaves the header alone; its controls must not keep the stop.
    rerender(
      <RequestEventsTable
        events={[event('a'), event('b'), event('c')]}
        principalNameMap={principalNameMap}
      />,
    );
    const legend = screen.getByRole('button', { name: 'Bar colours' });
    await user.tab();
    expect(document.activeElement).toBe(legend);
    await waitFor(() => expect(rowOf('a').tabIndex).toBe(0));
    await user.tab();
    expect(document.activeElement).toBe(rowOf('a'));
    await user.keyboard('{ArrowDown}');
    expect(document.activeElement).toBe(rowOf('b'));
    await user.keyboard('{End}');
    expect(document.activeElement).toBe(rowOf('c'));
    await user.keyboard('{Home}');
    expect(document.activeElement).toBe(rowOf('a'));
    await user.tab();
    expect(rowOf('a').closest('table')?.contains(document.activeElement)).toBe(
      false,
    );
  });

  it('opens the right one of two attempts of a request, and hands focus back', async () => {
    // Room for the details beside the table; jsdom measures nothing.
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(0, 0, 1300, 0),
    );
    const user = userEvent.setup();
    render(
      <RequestEventsTable
        events={[
          event('first', { request_id: 'same' }),
          event('second', { request_id: 'same', status: 500 }),
        ]}
        principalNameMap={principalNameMap}
      />,
    );
    rowOf('second').focus();
    await user.keyboard('{Enter}');
    expect(rowOf('second').getAttribute('aria-current')).toBe('true');
    expect(rowOf('first').getAttribute('aria-current')).toBeNull();
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(rowOf('second').getAttribute('aria-current')).toBeNull();
      expect(document.activeElement).toBe(rowOf('second'));
    });
  });

  it('opens a request by a click on a figure and leaves Enter to its breakdown', async () => {
    const user = userEvent.setup();
    render(
      <RequestEventsTable
        events={[event('a', { input_tokens: 900, output_tokens: 10 })]}
        principalNameMap={principalNameMap}
      />,
    );
    const tokens = screen.getByRole('button', { name: /^Tokens 900 in/ });
    tokens.focus();
    await user.keyboard('{Enter}');
    expect(rowOf('a').getAttribute('aria-current')).toBeNull();
    await user.click(tokens);
    expect(rowOf('a').getAttribute('aria-current')).toBe('true');
  });

  it('opens a request in place by a click on its time, where ages tick', async () => {
    const user = userEvent.setup();
    render(
      <RequestEventsTable
        compact
        events={[event('a')]}
        principalNameMap={principalNameMap}
      />,
    );
    let leaves = false;
    const onClick = (click: MouseEvent) => {
      leaves = !click.defaultPrevented;
      click.preventDefault();
    };
    window.addEventListener('click', onClick);
    const time = rowOf('a').querySelector('a [title]') as HTMLElement;
    await user.click(time);
    window.removeEventListener('click', onClick);
    expect(leaves).toBe(false);
    expect(rowOf('a').getAttribute('aria-current')).toBe('true');
  });

  it('names missing values, and never a cache hit without a prompt', () => {
    render(
      <RequestEventsTable
        events={[
          event('none'),
          event('some', { input_tokens: 10, cache_read_input_tokens: 30 }),
          event('zero', { input_tokens: 20 }),
          event('almost', { input_tokens: 1, cache_read_input_tokens: 999 }),
        ]}
        principalNameMap={principalNameMap}
      />,
    );
    expect(headers()).not.toContain('Cache hit');
    expect(cellOf('none', 'Tokens').textContent).toBe('—No tokens');
    expect(cellOf('none', 'Cost').textContent).toBe('—No cost recorded');
    expect(cellOf('none', 'Session').textContent).toBe('—No session');
    expect(cellOf('some', 'Tokens').textContent).toMatch(/ 75% hit$/);
    expect(cellOf('zero', 'Tokens').textContent).toMatch(/ 0% hit$/);
    // A partial hit never reads as a full one.
    expect(cellOf('almost', 'Tokens').textContent).toMatch(/ 99% hit$/);
  });

  it('marks requests of one session alike and others differently', () => {
    render(
      <RequestEventsTable
        events={[
          event('a1', { thread_id: 'sess-a-1' }),
          event('b1', { thread_id: 'sess-b-2' }),
          event('a2', { thread_id: 'sess-a-1' }),
        ]}
        principalNameMap={principalNameMap}
      />,
    );
    const dot = (id: string) =>
      cellOf(id, 'Session').querySelector<HTMLElement>('[style]')?.style
        .backgroundColor;
    expect(dot('a1')).toBeTruthy();
    expect(dot('a2')).toBe(dot('a1'));
    expect(dot('b1')).not.toBe(dot('a1'));
  });

  it('shortens Claude model names only, and keeps the full name to read', () => {
    render(
      <RequestEventsTable
        events={[
          event('a', { model: 'claude-sonnet-4-6' }),
          event('b', { model: 'my-claude-proxy' }),
        ]}
        principalNameMap={principalNameMap}
      />,
    );
    expect(cellOf('a', 'Model').textContent).toBe('sonnet-4-6');
    expect(
      within(cellOf('a', 'Model')).getByTitle('claude-sonnet-4-6'),
    ).toBeDefined();
    expect(cellOf('b', 'Model').textContent).toBe('my-claude-proxy');
  });

  it.each([
    ['OK 200', 'OK 200', {}],
    [
      'Cancelled 499',
      'Cancelled 499',
      { status: 499, error_code: 'client_closed_request' },
    ],
    [
      'No result',
      'No result recorded',
      { status: 0, error_code: 'terminal_dropped' },
    ],
    [
      'cc-lb timeout 504',
      'Timed out in cc-lb 504',
      { status: 504, error_code: 'tower_timeout' },
    ],
    [
      'Rate limited 429',
      'Rate limited by Anthropic 429',
      {
        status: 429,
        event_kind: 'messages',
        error_code: 'upstream_4xx',
        upstream_error_type: 'rate_limit_error',
      },
    ],
    [
      'cc-lb cap 429',
      'Cap set in cc-lb 429',
      { status: 429, error_code: 'limit_rejected' },
    ],
    [
      'Overloaded 200',
      'Overloaded 200',
      {
        error_code: 'upstream_stream_error',
        upstream_error_type: 'overloaded_error',
      },
    ],
  ] as [string, string, Partial<RequestEventWithPhase>][])(
    'says who refused or ended a request: %s for %s',
    (short, full, overrides) => {
      render(
        <RequestEventsTable
          events={[event('a', overrides)]}
          principalNameMap={principalNameMap}
        />,
      );
      const cell = cellOf('a', 'Status');
      const shown = cell.querySelector('[aria-hidden="true"]') ?? cell;
      expect(shown.textContent).toBe(short);
      expect(within(cell).getByTitle(full)).toBeDefined();
      const heard = cell.querySelector('.sr-only') ?? cell;
      expect(heard.textContent).toBe(full);
    },
  );

  it('filters by the value of a cell without opening the request', async () => {
    const user = userEvent.setup();
    const onFilter = vi.fn();
    const onSelect = vi.fn();
    render(
      <RequestEventsTable
        events={[event('a', { principal_id: 'p1', model: 'gpt-6' })]}
        principalNameMap={new Map([['p1', 'Ada']])}
        onFilter={onFilter}
        onSelect={onSelect}
      />,
    );
    await user.click(screen.getByRole('button', { name: 'Filter by Ada' }));
    expect(onFilter).toHaveBeenCalledExactlyOnceWith(
      'principal_id',
      'p1',
      'Ada',
    );
    expect(onSelect).not.toHaveBeenCalled();
  });

  it('renders two events with the same request_id but distinct event_id as separate rows', () => {
    const events: RequestEventWithPhase[] = [
      {
        event_id: 'evt_1',
        request_id: 'req_same',
        ts: 1718553120,
        ts_ms: 1718553120000,
        status: 200,
        duration_ms: 100,
        _phase: 'final',
      } satisfies RequestEventWithPhase,
      {
        event_id: 'evt_2',
        request_id: 'req_same',
        ts: 1718553121,
        ts_ms: 1718553121000,
        status: 500,
        duration_ms: 150,
        _phase: 'final',
      } satisfies RequestEventWithPhase,
    ];

    render(
      <RequestEventsTable
        events={events}
        principalNameMap={principalNameMap}
      />,
    );

    // Should render two rows (plus header and sentinel)
    const rows = screen.getAllByRole('row');
    // Header + 2 data rows
    expect(rows.length).toBeGreaterThanOrEqual(3);

    // Check that both statuses are rendered
    expect(screen.getByText('200')).toBeDefined();
    expect(screen.getByText('500')).toBeDefined();
  });

  it('handles JS int overflow gracefully', () => {
    const events: RequestEventWithPhase[] = [
      {
        event_id: 'evt_overflow',
        request_id: 'req_overflow',
        ts: 1718553120,
        ts_ms: 1718553120000,
        status: 200,
        duration_ms: 2 ** 53,
        input_tokens: 2 ** 53,
        output_tokens: 2 ** 53,
        cost_usd_micros: 2 ** 53,
        _phase: 'final',
      } satisfies RequestEventWithPhase,
    ];

    render(
      <RequestEventsTable
        events={events}
        principalNameMap={principalNameMap}
      />,
    );

    const text = screen.getAllByRole('table')[0].textContent || '';
    expect(text).not.toContain('NaN');
    expect(text).not.toContain('Infinity');
    expect(text).not.toMatch(/(?<![a-zA-Z])-0(?![a-zA-Z0-9])/);
    expect(text).not.toContain('undefined');

    // Should contain em-dash for overflowed values
    const dashes = screen.getAllByText('—');
    expect(dashes.length).toBeGreaterThan(0);
  });

  describe('Column widths', () => {
    const shortEvents: RequestEventWithPhase[] = [
      {
        event_id: 'evt_short',
        request_id: 'req_short',
        ts: 1718553120,
        ts_ms: 1718553120000,
        status: 200,
        duration_ms: 100,
        principal_id: 'p_short',
        upstream_name: 'up',
        thread_id: 'sess-1',
        request_kind: 'main',
        model: 'claude-haiku-4-5',
        _phase: 'final',
      },
    ];
    const longPrincipalId = 'p_long';
    const longEvents: RequestEventWithPhase[] = [
      {
        event_id: 'evt_long',
        request_id: 'req_long',
        ts: 1718553121,
        ts_ms: 1718553121000,
        status: 200,
        duration_ms: 100,
        principal_id: longPrincipalId,
        upstream_name: 'u'.repeat(60),
        thread_id: '01234567-89ab-cdef-0123-456789abcdef',
        request_kind: 'custom-kind-abcdefgh',
        model: `claude-${'m'.repeat(33)}`,
        thinking_level: 'high',
        service_tier: 'priority',
        _phase: 'final',
      },
      {
        event_id: 'evt_partial',
        request_id: 'req_partial',
        ts: 1718553122,
        ts_ms: 1718553122000,
        status: 0,
        duration_ms: 0,
        _phase: 'partial',
      },
      {
        event_id: 'evt_disconnect',
        request_id: 'req_disconnect',
        ts: 1718553123,
        ts_ms: 1718553123000,
        status: 499,
        error_code: 'client_closed_request',
        duration_ms: 100,
        _phase: 'final',
      },
      {
        event_id: 'evt_semantic',
        request_id: 'req_semantic',
        ts: 1718553124,
        ts_ms: 1718553124000,
        status: 200,
        error_code: 'upstream_stream_error',
        upstream_error_type: 'overloaded_error',
        duration_ms: 100,
        _phase: 'final',
      },
    ];
    const names = new Map([
      ['p_short', 'alice'],
      [longPrincipalId, 'P'.repeat(60)],
    ]);

    it('never derives a column width from row content', () => {
      const { container, rerender } = render(
        <RequestEventsTable events={shortEvents} principalNameMap={names} />,
      );
      const before = container.querySelector('colgroup')?.outerHTML;
      expect(before).toBeDefined();

      rerender(
        <RequestEventsTable
          events={[...longEvents, ...shortEvents]}
          principalNameMap={names}
        />,
      );

      expect(container.querySelector('colgroup')?.outerHTML).toBe(before);
      const headers = Array.from(
        container.querySelectorAll('thead th'),
        (th) => th.textContent,
      );
      const cols = container.querySelectorAll('colgroup > col');
      expect(cols).toHaveLength(headers.length);
    });
  });

  it('fills the table exactly and gives spare room to names before figures', () => {
    const rect = vi.spyOn(Element.prototype, 'getBoundingClientRect');
    const widthsAt = (px: number) => {
      rect.mockReturnValue(new DOMRect(0, 0, px, 0));
      const view = render(
        <RequestEventsTable
          events={[event('a')]}
          principalNameMap={principalNameMap}
        />,
      );
      const labels = headers();
      const widths = Array.from(
        view.container.querySelectorAll<HTMLElement>('colgroup > col'),
        (col) => Number.parseFloat(col.style.width) * 16,
      );
      view.unmount();
      return new Map(labels.map((name, index) => [name, widths[index] ?? 0]));
    };
    const total = (widths: Map<string, number>) =>
      [...widths.values()].reduce((sum, value) => sum + value, 0);
    const laptop = widthsAt(1152);
    const full = widthsAt(1440);
    rect.mockRestore();
    expect(total(laptop)).toBeCloseTo(1152, 1);
    expect(total(full)).toBeCloseTo(1440, 1);
    const gain = (name: string) =>
      (full.get(name) ?? 0) - (laptop.get(name) ?? 0);
    for (const name of ['Principal', 'Upstream', 'Model'])
      for (const figure of ['Tokens', 'Cost', 'Took'])
        expect(gain(name)).toBeGreaterThan(gain(figure));
  });

  it('names empty principal, upstream and model cells for screen readers', () => {
    render(
      <RequestEventsTable
        events={[
          {
            event_id: 'evt_nulls',
            request_id: 'req_nulls',
            ts: 1718553120,
            status: 200,
            duration_ms: 100,
            _phase: 'final',
          },
        ]}
        principalNameMap={principalNameMap}
      />,
    );

    expect(screen.getByText('No principal')).toBeDefined();
    expect(screen.getByText('No upstream')).toBeDefined();
    expect(screen.getByText('No model')).toBeDefined();
  });

  describe('Cost Tooltip', () => {
    it('shows positive cost categories and keeps the authoritative total', async () => {
      const user = userEvent.setup();
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_cost_1',
          request_id: 'req_cost_1',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          cost_input_micros: 1000,
          cost_output_micros: 2000,
          cost_cache_creation_5m_micros: 0,
          cost_cache_creation_1h_micros: 0,
          cost_cache_read_micros: 500,
          cost_usd_micros: 3500,
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      const costCell = screen.getByRole('button', {
        name: 'Cost $0.0035, show breakdown',
      });

      // Hover over the cost cell to trigger the tooltip
      await user.hover(costCell);

      // Wait for the popover to appear (Hint has a 200ms delay)
      const inputLabel = await screen.findAllByText(
        'Uncached input',
        {},
        { timeout: 1000 },
      );
      expect(inputLabel.length).toBeGreaterThan(0);

      // Check tooltip contents
      const tooltips = await screen.findAllByText('Cost');
      expect(tooltips.length).toBeGreaterThan(0);

      // Zero-cost and absent categories stay out of the popover.
      expect(screen.queryByText('Cache write 5m')).toBeNull();
      expect(screen.queryByText('Cache write 1h')).toBeNull();
      expect(screen.queryByText('Cache write 30m')).toBeNull();
      expect(screen.queryByText('Cache write 12h')).toBeNull();

      // Check values
      expect(screen.getAllByText('$0.0010').length).toBeGreaterThan(0);
      expect(screen.getAllByText('$0.0020').length).toBeGreaterThan(0);
      expect(screen.getAllByText('$0.0005').length).toBeGreaterThan(0);

      // Reported zero-value rows remain visible; unavailable categories do not.
      // Check total
      expect(screen.getAllByText('Total').length).toBeGreaterThan(0);
      // The exact total remains in the accessible trigger and tooltip.
      const totals = screen.getAllByText('$0.0035');
      expect(totals.length).toBeGreaterThanOrEqual(1);
    });

    it('shows <$0.0001 instead of $0.0000 for sub-0.0001 positive components', async () => {
      const user = userEvent.setup();
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_sub_cent_micros',
          request_id: 'req_sub_cent_micros',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          cost_input_micros: 6,
          cost_output_micros: 6_500,
          cost_cache_read_micros: 155_400,
          cost_usd_micros: 161_906,
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      const costCell = screen.getByRole('button', {
        name: 'Cost $0.1619, show breakdown',
      });
      await user.hover(costCell);

      const subUnit = await screen.findAllByText(
        '<$0.0001',
        {},
        { timeout: 1000 },
      );
      expect(subUnit.length).toBeGreaterThan(0);
      expect(screen.queryByText('$0.0000')).toBeNull();
    });

    it('shows em-dash for partial rows', async () => {
      const user = userEvent.setup();
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_cost_partial',
          request_id: 'req_cost_partial',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 0,
          cost_input_micros: 0,
          cost_output_micros: 0,
          cost_cache_creation_5m_micros: 0,
          cost_cache_creation_1h_micros: 0,
          cost_cache_read_micros: 0,
          cost_usd_micros: 0,
          _phase: 'partial',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      const costCell = screen.getByRole('button', {
        name: 'Cost Est. —, show breakdown',
      });

      // Hover over the cost cell to trigger the tooltip
      await user.hover(costCell);

      // Wait for the popover to appear
      const estimateLabels = await screen.findAllByText(
        'Estimated cost',
        {},
        { timeout: 1000 },
      );
      expect(estimateLabels.length).toBeGreaterThan(0);

      // Check tooltip contents
      const tooltips = await screen.findAllByText('Estimated cost');
      expect(tooltips.length).toBeGreaterThan(0);

      // Zero-estimate partial rows omit zero-value component rows instead of
      // presenting muted rows, showing the note and em-dash Total.
      expect(screen.getByText('No billable cost')).toBeDefined();
      for (const label of [
        'Uncached input',
        'Output',
        'Cache write 5m',
        'Cache write 1h',
        'Cache read',
      ]) {
        expect(screen.queryByText(label)).toBeNull();
      }
      const totalLabel = screen.getByText('Total');
      expect(totalLabel.parentElement?.textContent).toContain('—');
    });
  });

  describe('Badges', () => {
    it.each([
      ['claude-sonnet-4-5', undefined],
      ['gpt-5', undefined],
      ['gemini-2.5-pro', 'HIGH'],
      ['gemini-2.5-pro', null],
    ] as const)(
      'omits reasoning and thinking level badges from the table for %s (thinking_level=%s) while showing priority tier',
      (model, thinkingLevel) => {
        render(
          <RequestEventsTable
            events={[
              {
                event_id: 'evt_no_level',
                request_id: 'req_no_level',
                ts: 1718553120,
                status: 200,
                duration_ms: 100,
                model,
                thinking_level: thinkingLevel,
                reasoning_effort: 'max',
                thinking_budget_tokens: 18000,
                service_tier: 'priority',
                _phase: 'final',
              },
            ]}
            principalNameMap={principalNameMap}
          />,
        );

        expect(screen.queryByText('high')).toBeNull();
        expect(screen.queryByText('max')).toBeNull();
        expect(screen.getByText('priority')).toBeDefined();
      },
    );

    it('does not render the reasoning badge in the table even when reasoning fields are set', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_reasoning',
          request_id: 'req_reasoning',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'claude-3-5-sonnet',
          reasoning_effort: 'max',
          thinking_budget_tokens: 18000,
          thinking_tokens: 8200,
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.queryByText('max · 8.2k')).toBeNull();
      expect(screen.queryByText('high · 8.2k')).toBeNull();
      expect(screen.queryByText(/low|medium|high|xhigh|max/)).toBeNull();
    });

    it('renders no reasoning badge when thinking_budget_tokens, reasoning_effort, and thinking_tokens are omitted', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_no_reasoning',
          request_id: 'req_no_reasoning',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'claude-3-5-sonnet',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(
        screen.queryByText(/low ·|medium ·|high ·|xhigh ·|max ·/),
      ).toBeNull();
    });

    it('renders priority badge when service_tier is priority', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_fast',
          request_id: 'req_fast',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'claude-3-5-sonnet',
          service_tier: 'priority',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.getByText('priority')).toBeDefined();
    });

    it('renders no badge when service_tier is standard', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_standard',
          request_id: 'req_standard',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'claude-3-5-sonnet',
          service_tier: 'standard',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.queryByText('standard')).toBeNull();
      expect(screen.queryByText('priority')).toBeNull();
    });

    it('renders batch badge when service_tier is batch', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_batch',
          request_id: 'req_batch',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'claude-3-5-sonnet',
          service_tier: 'batch',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.getByText('batch')).toBeDefined();
      expect(screen.queryByText('priority')).toBeNull();
    });

    it('renders flex badge when service_tier is flex', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_flex',
          request_id: 'req_flex',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'claude-3-5-sonnet',
          service_tier: 'flex',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.getByText('flex')).toBeDefined();
      expect(screen.queryByText('priority')).toBeNull();
    });

    it('hides the Gemini unspecified service tier badge', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_gemini_unspecified',
          request_id: 'req_gemini_unspecified',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'gemini-2.5-pro',
          service_tier: 'unspecified',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.queryByText('unspecified')).toBeNull();
    });

    it('hides base OpenAI default and auto service tier badges', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_openai_default',
          request_id: 'req_openai_default',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'gpt-6.2-sol',
          service_tier: 'default',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
        {
          event_id: 'evt_openai_auto',
          request_id: 'req_openai_auto',
          ts: 1718553121,
          ts_ms: 1718553121000,
          status: 200,
          duration_ms: 100,
          model: 'gpt-6.2-sol',
          service_tier: 'auto',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.queryByText('default')).toBeNull();
      expect(screen.queryByText('auto')).toBeNull();
    });

    it('renders ultrafast badge when service_tier is ultrafast', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_openai_ultrafast',
          request_id: 'req_openai_ultrafast',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'gpt-6.2-sol',
          service_tier: 'ultrafast',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.getByText('ultrafast')).toBeDefined();
    });

    it('renders no priority badge when service_tier is omitted', () => {
      const events: RequestEventWithPhase[] = [
        {
          event_id: 'evt_no_tier',
          request_id: 'req_no_tier',
          ts: 1718553120,
          ts_ms: 1718553120000,
          status: 200,
          duration_ms: 100,
          model: 'claude-3-5-sonnet',
          _phase: 'final',
        } satisfies RequestEventWithPhase,
      ];

      render(
        <RequestEventsTable
          events={events}
          principalNameMap={principalNameMap}
        />,
      );

      expect(screen.queryByText('priority')).toBeNull();
      expect(screen.queryByText('standard')).toBeNull();
      expect(screen.queryByText('batch')).toBeNull();
    });
  });
});
