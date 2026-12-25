import { cleanup, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { renderRouted } from '../../lib/test-utils/routed';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import { RequestEventsTable } from './RequestEventsTable';

vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

const render = (ui: ReactElement) => renderRouted(ui);

describe('RequestEventsTable - Live & Outcomes', () => {
  beforeEach(() => {
    vi.stubGlobal(
      'fetch',
      vi.fn(() => Promise.reject(new Error('network disabled in test'))),
    );
  });

  afterEach(() => {
    vi.restoreAllMocks();
    cleanup();
    vi.unstubAllGlobals();
  });

  const principalNameMap = new Map<string, string>();

  it('replaces an in-progress row with the final upstream stream error', () => {
    const partialEvent = {
      event_id: 'evt_stream_error',
      request_id: 'req_stream_error',
      ts: 1718553120,
      ts_ms: 1718553120000,
      status: 0,
      duration_ms: 0,
      _phase: 'partial',
    } satisfies RequestEventWithPhase;

    const { container, rerender } = render(
      <RequestEventsTable
        events={[partialEvent]}
        principalNameMap={principalNameMap}
      />,
    );

    const status = () => {
      const headers = Array.from(
        container.querySelectorAll('thead th'),
        (th) => th.textContent,
      );
      return container.querySelectorAll('[data-request-id] td')[
        headers.indexOf('Status')
      ]?.textContent;
    };
    expect(status()).toBe('In progress');

    const finalEvent = {
      ...partialEvent,
      status: 200,
      duration_ms: 12,
      error_code: 'upstream_stream_error',
      upstream_error_type: 'overloaded_error',
      upstream_error_message: 'Overloaded',
      _phase: 'final',
    } satisfies RequestEventWithPhase;

    rerender(
      <RequestEventsTable
        events={[finalEvent]}
        principalNameMap={principalNameMap}
      />,
    );

    expect(status()).toBe('Overloaded 200');
  });

  describe('Drawer Live Updates', () => {
    it('updates an already-open drawer when the event transitions from partial to richer partial to final', async () => {
      // Room for the details beside the table; jsdom measures nothing.
      vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(
        new DOMRect(0, 0, 1300, 0),
      );
      const user = userEvent.setup();
      const partialEvent = {
        event_id: 'evt_live',
        request_id: 'req_live_test',
        ts: 1718553120,
        ts_ms: 1718553120000,
        status: 0,
        duration_ms: 0,
        _phase: 'partial',
      } satisfies RequestEventWithPhase;

      const { rerender } = render(
        <RequestEventsTable
          events={[partialEvent]}
          principalNameMap={principalNameMap}
        />,
      );

      // Open the drawer
      const row = document.querySelector('[data-request-id="evt_live"]');
      if (!row) throw new Error('Row not found');
      await user.click(row);

      // Drawer should show "In progress"
      expect(screen.getAllByText('In progress').length).toBeGreaterThan(0);

      // Rerender with richer partial
      const richerPartialEvent = {
        ...partialEvent,
        thread_id: 'sess_123',
        model: 'claude-3-opus',
        principal_id: 'prin_456',
      } satisfies RequestEventWithPhase;

      rerender(
        <RequestEventsTable
          events={[richerPartialEvent]}
          principalNameMap={principalNameMap}
        />,
      );

      // Drawer should update without reopening
      expect(screen.getAllByText('sess_123').length).toBeGreaterThan(0);
      expect(screen.getAllByText('3-opus').length).toBeGreaterThan(0);
      expect(screen.getAllByText('prin_456').length).toBeGreaterThan(0);
      expect(screen.getAllByText('In progress').length).toBeGreaterThan(0);

      // Rerender with final event
      const finalEvent = {
        ...richerPartialEvent,
        status: 200,
        duration_ms: 1500,
        _phase: 'final',
      } satisfies RequestEventWithPhase;

      rerender(
        <RequestEventsTable
          events={[finalEvent]}
          principalNameMap={principalNameMap}
        />,
      );

      const inspector = within(
        screen.getByRole('complementary', { name: /request/i }),
      );
      expect(inspector.queryByText('In progress')).toBeNull();
      expect(inspector.getAllByText(/^OK/).length).toBeGreaterThan(0);
      expect(inspector.getAllByText('1.5 s').length).toBeGreaterThan(0);

      // Rerender without the event (e.g. it was removed or scrolled out)
      rerender(
        <RequestEventsTable events={[]} principalNameMap={principalNameMap} />,
      );

      // Drawer should close cleanly (or at least not show the stale event)
      expect(screen.queryByText('sess_123')).toBeNull();
    });

    it('shows only the observed service tier badge in the table when the final update arrives', async () => {
      cleanup();
      const partialEvent = {
        event_id: 'evt_badges',
        request_id: 'req_badges',
        ts: 1718553120,
        ts_ms: 1718553120000,
        status: 0,
        duration_ms: 0,
        model: 'gemini-2.5-pro',
        thinking_budget_tokens: 18000,
        thinking_level: 'low',
        _phase: 'partial',
      } satisfies RequestEventWithPhase;

      const { rerender } = render(
        <RequestEventsTable
          events={[partialEvent]}
          principalNameMap={principalNameMap}
        />,
      );

      // No service_tier yet → no tier badge; thinking level is never shown in the table.
      expect(screen.queryByText('priority')).toBeNull();
      expect(screen.queryByText('low')).toBeNull();

      // Rerender with final event that includes service_tier
      const finalEvent = {
        ...partialEvent,
        status: 200,
        duration_ms: 1500,
        service_tier: 'priority',
        thinking_tokens: 8200,
        _phase: 'final',
      } satisfies RequestEventWithPhase;

      rerender(
        <RequestEventsTable
          events={[finalEvent]}
          principalNameMap={principalNameMap}
        />,
      );

      // Tier badge appears; reasoning is never shown in the table.
      expect(screen.getByText('priority')).toBeDefined();
      expect(screen.queryByText('low')).toBeNull();
      expect(screen.queryByText('low · 8.2k')).toBeNull();
      expect(screen.queryByText('high · 8.2k')).toBeNull();
    });

    it('updates live row to omit OpenAI default tier while showing ultrafast', () => {
      cleanup();
      const baseEvent = {
        event_id: 'evt_openai_live',
        request_id: 'req_openai_live',
        ts: 1718553120,
        ts_ms: 1718553120000,
        status: 0,
        duration_ms: 0,
        model: 'gpt-6.2-sol',
        _phase: 'partial',
      } satisfies RequestEventWithPhase;

      const { rerender } = render(
        <RequestEventsTable
          events={[baseEvent]}
          principalNameMap={principalNameMap}
        />,
      );

      rerender(
        <RequestEventsTable
          events={[
            {
              ...baseEvent,
              status: 200,
              duration_ms: 900,
              service_tier: 'default',
              _phase: 'final',
            },
          ]}
          principalNameMap={principalNameMap}
        />,
      );
      expect(screen.queryByText('default')).toBeNull();

      rerender(
        <RequestEventsTable
          events={[
            {
              ...baseEvent,
              event_id: 'evt_openai_live_ultra',
              status: 200,
              duration_ms: 400,
              service_tier: 'ultrafast',
              _phase: 'final',
            },
          ]}
          principalNameMap={principalNameMap}
        />,
      );
      expect(screen.getByText('ultrafast')).toBeDefined();
    });
  });
});
