import { cleanup, fireEvent, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../../../lib/api';
import {
  type CacheKeepaliveDetail,
  CacheKeepaliveDetailSchema,
  type CacheKeepaliveGap,
  type CacheKeepaliveTurn,
} from '../../../../lib/cacheKeepaliveApi';
import * as locale from '../../../../lib/locale';
import * as queries from '../../../../lib/queries';
import { cacheKeepaliveRenewedDetailFixture } from '../../../../lib/test-utils/cacheKeepalive-fixtures';
import {
  failedQuery,
  pendingQuery,
  successQuery,
} from '../../../../lib/test-utils/hook-results';
import { renderRouted } from '../../../../lib/test-utils/routed';
import { SessionDetailPane } from '../SessionDetailPane';

type DetailQuery = ReturnType<typeof queries.useCacheKeepaliveSessionDetail>;

const BASE = 1_700_000_000_000;
const NO_OUTCOMES = {
  not_needed: 0,
  observed: 0,
  pending: 0,
  no_follow_up: 0,
  unknown: 0,
};

const turnOf = (
  overrides: Partial<CacheKeepaliveTurn> = {},
): CacheKeepaliveTurn => ({
  ...cacheKeepaliveRenewedDetailFixture.turns[0],
  ...overrides,
});

const pulseOf = (
  overrides: Partial<CacheKeepaliveGap['pulses'][number]> = {},
): CacheKeepaliveGap['pulses'][number] => ({
  pulse_number: 1,
  time_ms: BASE + 270_000,
  offset_sec: 270,
  since_prev_renewal_sec: null,
  spent_usd: 0.006,
  hit: true,
  ...overrides,
});

const gapOf = (
  overrides: Partial<CacheKeepaliveGap> = {},
): CacheKeepaliveGap => ({
  cycle_id: 'cycle-1',
  pause_at_ms: BASE,
  cached_tokens: 20_000,
  pulses: [],
  ending_kind: 'followup_hit',
  ending_at_ms: BASE + 300_000,
  natural_expiry_ms: null,
  total_duration_sec: 300,
  since_last_renewal_sec: null,
  spent_usd: 0,
  avoided_usd: 0.12,
  net_pnl_usd: 0.12,
  ...overrides,
});

const detailOf = (
  overrides: Partial<CacheKeepaliveDetail> = {},
): CacheKeepaliveDetail => ({
  ...cacheKeepaliveRenewedDetailFixture,
  ...overrides,
});

function mockQuery(result: unknown) {
  return vi
    .spyOn(queries, 'useCacheKeepaliveSessionDetail')
    .mockReturnValue(result as DetailQuery);
}

function renderPane({ sessionId = 'session', onClose = () => {} } = {}) {
  return renderRouted(
    <SessionDetailPane
      principalId="p-123"
      sessionId={sessionId}
      onClose={onClose}
    />,
  );
}

function showSession(overrides: Partial<CacheKeepaliveDetail> = {}) {
  mockQuery(successQuery(detailOf(overrides)));
  return renderPane();
}

function useZone(timeZone: string) {
  vi.spyOn(locale, 'useTimezone').mockReturnValue({
    timezone: timeZone,
    effective: timeZone,
    setTimezone: vi.fn(),
  });
}

const timeline = () => screen.getByTestId('session-detail-time-rail');
const point = (id: string, scope: ParentNode = document) => {
  const element = scope.querySelector<HTMLElement>(`[data-rail-point="${id}"]`);
  if (!element) throw new Error(`No timeline point ${id}`);
  return element;
};
const openPoint = (id: string, scope?: ParentNode) => {
  fireEvent.click(point(id, scope));
  return within(screen.getByRole('tooltip'));
};
/** The value beside a label in the details of a timeline point. */
const fact = (tip: ReturnType<typeof within>, label: string) =>
  tip.getByText(label).nextElementSibling?.textContent;
const closePoint = () => fireEvent.keyDown(document, { key: 'Escape' });

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('SessionDetailPane', () => {
  it('announces that the detail is loading', () => {
    mockQuery(pendingQuery());
    renderPane();
    const pane = screen.getByTestId('session-detail-loading');
    expect(pane.getAttribute('aria-busy')).toBe('true');
    expect(screen.getByRole('status').textContent).toBe(
      'Loading session detail',
    );
  });

  it('says a removed session is gone and leads back to the list', () => {
    const onClose = vi.fn();
    // A cached copy must not outlive its record.
    mockQuery({
      ...failedQuery(new ApiError(404, 'not_found', null, 'Not found')),
      data: detailOf(),
    });
    renderPane({ onClose });
    expect(screen.getByRole('alert').textContent).toContain(
      'This session is no longer available',
    );
    expect(screen.queryByTestId('session-detail-content')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Back to sessions' }));
    expect(onClose).toHaveBeenCalledOnce();
  });

  it('shows the server message and retries when the detail cannot be read', () => {
    const refetch = vi.fn();
    mockQuery(failedQuery(new Error('database is busy'), { refetch }));
    renderPane();
    expect(screen.getByRole('alert').textContent).toContain('database is busy');
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(refetch).toHaveBeenCalledOnce();
  });

  it('keeps the last detail on screen when a refresh fails', () => {
    const refetch = vi.fn();
    mockQuery({
      ...successQuery(detailOf({ net_pnl: 2.5 }), { refetch }),
      isError: true,
      error: new Error('offline'),
    });
    renderPane();
    expect(screen.getByText('Saved $2.5000')).toBeDefined();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(refetch).toHaveBeenCalledOnce();
  });

  it('names the error of a failed renewal and what the session cost', () => {
    showSession({
      state: 'failed',
      is_active: false,
      error: 'renewal dispatch unavailable',
      net_pnl: -4.04,
      total_spent: 4.04,
      total_avoided: 0,
    });
    expect(screen.getByText('Failed')).toBeDefined();
    expect(screen.getByText('renewal dispatch unavailable')).toBeDefined();
    expect(screen.getByText('Cost $4.0400 more than it saved')).toBeDefined();
  });

  it('gives every timeline point its time and distances', () => {
    showSession({ turns: [], gaps: [gapOf({ pulses: [pulseOf()] })] });
    for (const id of ['start', 'pulse-1', 'end']) {
      fireEvent.focus(point(id));
      const tip = within(screen.getByRole('tooltip'));
      expect(fact(tip, 'Time')).toBeTruthy();
      expect(fact(tip, 'Since the last message')).toBeTruthy();
      expect(fact(tip, 'Since the last renewal')).toBeTruthy();
      fireEvent.blur(point(id));
    }
    expect(screen.queryByRole('tooltip')).toBeNull();
  });

  it('walks one timeline with the arrow, Home and End keys', () => {
    showSession({ turns: [], gaps: [gapOf({ pulses: [pulseOf()] })] });
    const stops = Array.from(
      timeline().querySelectorAll<HTMLElement>('[data-rail-point]'),
    );
    expect(stops.filter((stop) => stop.tabIndex === 0)).toHaveLength(1);
    stops[0].focus();
    for (const [key, id] of [
      ['ArrowRight', 'pulse-1'],
      ['End', 'end'],
      ['ArrowLeft', 'pulse-1'],
      ['Home', 'start'],
    ]) {
      fireEvent.keyDown(document.activeElement!, { key });
      expect(document.activeElement).toBe(point(id));
      expect(point(id).tabIndex).toBe(0);
    }
  });

  it('places renewals in proportion to when they happened', () => {
    const pulses = Array.from({ length: 12 }, (_, index) =>
      pulseOf({
        pulse_number: index + 1,
        time_ms: BASE + (index + 1) * 270_000,
        offset_sec:
          index === 10 ? 2980 : index === 11 ? 3250 : (index + 1) * 270,
        hit: false,
      }),
    );
    showSession({
      state: 'capped',
      is_active: false,
      max_attempts: 12,
      turns: [],
      gaps: [
        gapOf({
          pulses,
          ending_kind: 'capped_no_followup',
          ending_at_ms: BASE + 3_250_000,
          total_duration_sec: 3250,
        }),
      ],
    });
    const left = (id: string) => Number.parseFloat(point(id).style.left);
    expect(left('pulse-11')).toBeCloseTo(85.855, 2);
    expect(left('pulse-12')).toBe(93);
    expect(
      screen.getByRole('button', {
        name: /^No next message after 12 of 12 renewals/,
      }),
    ).toBeDefined();
  });

  it('derives the first renewal of a 30-minute cache from its settings', () => {
    showSession({
      state: 'scheduled',
      is_active: true,
      ttl: '30m',
      turns: [],
      gaps: [],
      config_snapshot: {
        lead_5m: 30,
        lead_1h: 300,
        max_renewals: 12,
        max_duration: 14_400,
        snapshot_bytes: 8_388_608,
      },
    });
    expect(
      screen.getByText('Next renewal 29m 30s after the last message'),
    ).toBeDefined();
    expect(screen.queryByRole('table')).toBeNull();
  });

  it('promises no renewal for 12-hour retention', () => {
    showSession({
      state: 'not_tracked',
      is_active: false,
      ttl: '12h',
      net_pnl: null,
      total_avoided: null,
      total_spent: 0,
      turns: [],
      gaps: [],
    });
    expect(
      screen.getByTestId('cache-keepalive-12h-retention').textContent,
    ).toContain('never renewed');
    expect(screen.queryByTestId('session-detail-time-rail')).toBeNull();
    expect(screen.queryByText(/Next renewal/)).toBeNull();
    expect(screen.getByText('Savings unknown')).toBeDefined();
    expect(screen.getByText(/avoided cost unknown/)).toBeDefined();
    expect(screen.queryByRole('table')).toBeNull();
  });

  it.each([
    ['scheduled', true, 'scheduled_waiting', true],
    ['renewed', true, 'scheduled_waiting', true],
    ['renewed', true, 'followup_hit', false],
    ['scheduled', false, 'scheduled_waiting', false],
    ['in_request', false, 'scheduled_waiting', false],
    ['expired', false, 'scheduled_waiting', false],
    ['in_request', false, 'followup_pending', false],
    ['expired', false, 'followup_pending', false],
    ['cancelled', false, 'scheduled_waiting', false],
    ['failed', false, 'scheduled_waiting', false],
    ['capped', false, 'scheduled_waiting', false],
    ['not_tracked', false, 'scheduled_waiting', false],
  ] as const)(
    'only promises a next renewal while one is due (%s, active=%s, ending=%s)',
    (state, isActive, endingKind, promised) => {
      showSession({
        state,
        is_active: isActive,
        turns: [],
        gaps: [gapOf({ ending_kind: endingKind })],
      });
      const rail = within(timeline());
      expect(rail.queryByText(/Next renewal/) !== null).toBe(promised);
      expect(rail.queryByText('No renewals') !== null).toBe(!promised);
      expect(rail.getByText('+$0.1200')).toBeDefined();
    },
  );

  it.each([false, true])(
    'explains a running request without claiming it ended (history: %s)',
    (withHistory) => {
      showSession({
        state: 'in_request',
        is_active: false,
        cancel_reason: null,
        reason: 'A real request is in progress',
        turns: [],
        gaps: withHistory ? [gapOf()] : [],
      });
      expect(screen.getByText('In use')).toBeDefined();
      expect(screen.getByText('Waits for the running request.')).toBeDefined();
      expect(
        screen.queryByText(/Returned|Failed|Next renewal|Renewals stopped/),
      ).toBeNull();
      expect(screen.queryByTestId('session-detail-time-rail') !== null).toBe(
        withHistory,
      );
    },
  );

  it.each(['in_request', 'expired'] as const)(
    'keeps the outcome open while the next message of an %s session is unconfirmed',
    (state) => {
      const detail = CacheKeepaliveDetailSchema.parse(
        detailOf({
          state,
          is_active: false,
          is_last_pending: true,
          evidence_status: 'pending',
          follow_up_outcomes: { ...NO_OUTCOMES, pending: 1 },
          turns: [],
          gaps: [
            gapOf({
              pulses: [pulseOf()],
              ending_kind: 'followup_pending',
              ending_at_ms: BASE + 370_000,
              total_duration_sec: 370,
            }),
          ],
        }),
      );
      mockQuery(successQuery(detail));
      renderPane();
      expect(
        within(timeline()).getByText(/^Waiting to confirm the next message/),
      ).toBeDefined();
      expect(screen.queryByText(/No next message|Next renewal/)).toBeNull();
      expect(point('end').getAttribute('aria-label')).toMatch(
        /^Waiting to confirm/,
      );
    },
  );

  it('closes an unanswered pause even while the session keeps renewing', () => {
    showSession({
      state: 'renewed',
      is_active: true,
      turns: [],
      gaps: [
        gapOf({
          pulses: [pulseOf()],
          ending_kind: 'ttl_expired_no_followup',
          ending_at_ms: BASE + 570_000,
          total_duration_sec: 570,
          net_pnl_usd: -0.006,
        }),
      ],
    });
    expect(within(timeline()).getByText(/^No next message by/)).toBeDefined();
    expect(within(timeline()).queryByText(/Waiting/)).toBeNull();
    expect(point('end').getAttribute('aria-label')).toMatch(
      /^No next message, cache expired/,
    );
  });

  it.each([false, true])(
    'gives the reason a session expired (history: %s)',
    (withHistory) => {
      showSession({
        state: 'expired',
        is_active: false,
        cancel_reason: null,
        reason: 'Request did not complete before its deadline',
        error: null,
        turns: withHistory ? [turnOf()] : [],
        gaps: [],
      });
      expect(screen.getByText('Expired')).toBeDefined();
      expect(
        screen.getByText('Request did not complete before its deadline'),
      ).toBeDefined();
      expect(
        screen.queryByText(/In use|Returned|Failed|Next renewal/),
      ).toBeNull();
      expect(screen.queryByTestId('session-detail-time-rail') !== null).toBe(
        withHistory,
      );
    },
  );

  it.each([
    ['new_request', 'new message arrived'],
    ['user_turn_detected', 'waiting for a person'],
    ['ambiguous_turn', 'unclear whether it would continue'],
    ['retention_recorded', 'not needed'],
    ['renewal_not_beneficial', 'would not pay off'],
    ['session_identity_changed', 'session changed identity'],
    ['snapshot_too_large', 'request too large'],
    ['cached_prefix_too_small', 'too little cached'],
    ['zero_token_renewal_unsupported', 'model cannot be renewed'],
    ['completed_not_renewable', 'response cannot be renewed'],
  ] as const)(
    'explains why renewals stopped (%s), with or without a timeline',
    (cancelReason, expected) => {
      for (const gaps of [[], [gapOf()]]) {
        showSession({
          state: 'cancelled',
          is_active: false,
          cancel_reason: cancelReason,
          reason: 'agent-in-turn - first renewal in 4m 30s',
          turns: [],
          gaps,
        });
        expect(screen.getByText(`Renewals stopped: ${expected}`)).toBeDefined();
        expect(screen.queryByText(/first renewal in/)).toBeNull();
        expect(screen.queryByText(/In use|Failed/)).toBeNull();
        cleanup();
      }
    },
  );

  it.each([null, undefined])(
    'drops the outdated schedule of a returned session without a cause (%s)',
    (cancelReason) => {
      showSession({
        state: 'cancelled',
        is_active: false,
        cancel_reason: cancelReason,
        reason: 'agent-in-turn - first renewal in 4m 30s',
        turns: [],
        gaps: [],
      });
      expect(screen.getByText('Returned')).toBeDefined();
      expect(screen.queryByText(/first renewal in/)).toBeNull();
    },
  );

  it('puts renewals on their own pause and lists the ones that fit none', () => {
    const turn = (
      cycle_id: string | null,
      time_ms: number,
      hit: boolean,
      pnl: number | null,
    ) =>
      turnOf({
        cycle_id,
        turn_number: 1,
        time_ms,
        renewals: hit ? 1 : 0,
        followed_up: hit ? true : null,
        pnl,
        pending: false,
      });
    const gap = (cycle_id: string, pause: number) =>
      gapOf({
        cycle_id,
        pause_at_ms: pause,
        pulses: [pulseOf({ time_ms: pause + 270_000 })],
        ending_at_ms: pause + 290_000,
        total_duration_sec: 290,
      });
    showSession({
      turns: [
        turn('current-cycle', BASE + 870_000, false, null),
        turn(null, BASE + 570_000, true, 0.03),
        turn('previous-cycle', BASE + 270_000, true, 0.1),
      ],
      gaps: [gap('previous-cycle', BASE), gap('current-cycle', BASE + 600_000)],
    });
    expect(screen.queryByRole('table')).toBeNull();
    for (const [name, net, next] of [
      ['Pause 1', '+$0.1000', 'Seen'],
      ['Pause 2', '—', 'Unknown'],
    ]) {
      const tip = openPoint(
        'pulse-1',
        screen.getByRole('region', { name: `${name} timeline` }),
      );
      expect(fact(tip, 'Net')).toBe(net);
      expect(fact(tip, 'Next message')).toBe(next);
      closePoint();
    }
    const other = within(
      screen.getByRole('region', { name: 'Additional renewal evidence' }),
    );
    expect(other.getAllByRole('listitem')).toHaveLength(1);
    expect(other.getByText('renewed')).toBeDefined();
    expect(other.getByText('+$0.0300')).toBeDefined();
  });

  it.each([
    ['UTC', '2026-11-10T23:58:00Z', '2026-11-11T00:02:00Z'],
    ['Asia/Seoul', '2026-11-10T14:58:00Z', '2026-11-10T15:02:00Z'],
  ])('dates the times of a pause across midnight in %s', (zone, from, to) => {
    vi.spyOn(Date, 'now').mockReturnValue(Date.parse('2026-11-11T12:00:00Z'));
    useZone(zone);
    showSession({
      turns: [
        turnOf({
          cycle_id: 'midnight',
          turn_number: 1,
          time_ms: Date.parse(from) + 30_000,
        }),
        turnOf({
          cycle_id: 'midnight',
          turn_number: 2,
          time_ms: Date.parse(to) - 30_000,
        }),
      ],
      gaps: [
        gapOf({
          cycle_id: 'midnight',
          pause_at_ms: Date.parse(from),
          ending_at_ms: Date.parse(to),
          total_duration_sec: 240,
        }),
      ],
    });
    expect(screen.getByText(/^idle from yesterday, 23:58:00/)).toBeDefined();
    expect(screen.getByText(/^Next message today, 00:02:00/)).toBeDefined();
    const times = Array.from(
      screen
        .getByRole('region', { name: 'Additional renewal evidence' })
        .querySelectorAll('time'),
    );
    expect(times.map((time) => time.dateTime)).toEqual([
      new Date(Date.parse(from) + 30_000).toISOString(),
      new Date(Date.parse(to) - 30_000).toISOString(),
    ]);
    expect(times[0].textContent).toContain('Yesterday, ');
    expect(times[1].textContent).toContain('Today, ');
  });

  it('leaves the date out of times from today', () => {
    vi.spyOn(Date, 'now').mockReturnValue(Date.parse('2026-11-11T12:00:00Z'));
    useZone('UTC');
    showSession({
      turns: [],
      gaps: [
        gapOf({
          pause_at_ms: Date.parse('2026-11-11T09:00:00Z'),
          ending_at_ms: Date.parse('2026-11-11T09:04:00Z'),
          total_duration_sec: 240,
        }),
      ],
    });
    expect(screen.getByText(/^idle from 09:00:00/)).toBeDefined();
    expect(screen.getByText(/^Next message 09:04:00/)).toBeDefined();
    expect(screen.queryByText(/Today/)).toBeNull();
  });

  it('counts what followed the pauses, leaving out the zeros', () => {
    showSession({
      evidence_status: 'unknown',
      follow_up_outcomes: {
        observed: 0,
        not_needed: 3,
        no_follow_up: 10,
        unknown: 1,
        pending: 2,
      },
    });
    expect(screen.getByText(/^Next messages:/).textContent).toBe(
      'Next messages: 3 before a renewal was needed, 10 never came, 1 unknown, 2 still awaited',
    );
  });

  it.each([
    [271, BASE + 300_000],
    [300, BASE + 300_000],
    [271, null],
  ])(
    'shows renewals nobody needed as a loss (next message at %ss, expiry %s)',
    (nextSec, naturalExpiry) => {
      useZone('UTC');
      showSession({
        turns: [
          turnOf({
            cycle_id: 'redundant',
            turn_number: 1,
            time_ms: BASE + 270_000,
            followed_up: false,
            pending: false,
            pnl: -0.006,
          }),
        ],
        gaps: [
          gapOf({
            cycle_id: 'redundant',
            pulses: [pulseOf()],
            ending_kind: 'followup_before_expiry',
            ending_at_ms: BASE + nextSec * 1000,
            natural_expiry_ms: naturalExpiry,
            total_duration_sec: nextSec,
            since_last_renewal_sec: nextSec - 270,
            spent_usd: 0.006,
            avoided_usd: 0,
            net_pnl_usd: -0.006,
          }),
        ],
      });
      const label = point('end').getAttribute('aria-label');
      expect(label).toContain('renewals not needed, -$0.0060');
      expect(label).not.toContain('saved');
      const warm = screen.getByText(/^The original cache was still warm/);
      expect(warm.querySelector('time')?.dateTime).toBe(
        naturalExpiry === null
          ? undefined
          : new Date(naturalExpiry).toISOString(),
      );

      const ending = openPoint('end');
      expect(ending.queryByText('Original cache expiry') !== null).toBe(
        naturalExpiry !== null,
      );
      const renewal = openPoint('pulse-1');
      expect(fact(renewal, 'Next message')).toBe('Not needed');
      expect(fact(renewal, 'Net')).toBe('-$0.0060');
    },
  );

  it.each([
    [0.02, true],
    [0, false],
    [-0.006, false],
    [null, false],
  ])('calls only a positive amount saved (%s)', (net, saved) => {
    showSession({
      turns: [],
      gaps: [
        gapOf({
          avoided_usd: net === null ? null : net + 0.006,
          net_pnl_usd: net,
        }),
      ],
    });
    expect(point('end').getAttribute('aria-label')?.includes('saved')).toBe(
      saved,
    );
  });

  it.each([true, false])(
    'pins the facts of a renewal until dismissed (hit: %s)',
    (hit) => {
      useZone('UTC');
      const pulseMs = Date.parse('2026-11-11T09:00:21.291Z');
      showSession({
        turns: [
          turnOf({
            cycle_id: 'real-cycle',
            turn_number: 1,
            time_ms: pulseMs + 709,
            renewals: hit ? 1 : 0,
            pnl: hit ? 0.0326 : -0.0123,
            followed_up: hit,
            pending: false,
          }),
        ],
        gaps: [
          gapOf({
            cycle_id: 'real-cycle',
            pause_at_ms: pulseMs - 270_000,
            pulses: [pulseOf({ time_ms: pulseMs, spent_usd: 0.0123, hit })],
            ending_at_ms: pulseMs + 30_000,
            net_pnl_usd: 0.0326,
          }),
        ],
      });
      expect(
        screen.queryByRole('region', { name: 'Additional renewal evidence' }),
      ).toBeNull();
      const pulse = point('pulse-1');
      const tip = openPoint('pulse-1');
      expect(pulse.getAttribute('aria-pressed')).toBe('true');
      fireEvent.blur(pulse);
      const details = screen.getByRole('tooltip');
      expect(pulse.getAttribute('aria-describedby')).toBe(details.id);
      expect(tip.getByText(hit ? 'Renewed' : 'Missed')).toBeDefined();
      expect(fact(tip, 'Time')).toBe('Nov 11, 09:00:21');
      expect(fact(tip, 'Since the last message')).toBe('+4m 30s');
      expect(fact(tip, 'Since the last renewal')).toBe('First renewal');
      expect(fact(tip, 'Spent')).toBe('$0.0123');
      expect(fact(tip, 'Net')).toBe(hit ? '+$0.0326' : '-$0.0123');
      expect(fact(tip, 'Next message')).toBe(hit ? 'Seen' : 'None');

      fireEvent.pointerDown(details);
      expect(screen.queryByRole('tooltip')).not.toBeNull();
      closePoint();
      expect(screen.queryByRole('tooltip')).toBeNull();
      fireEvent.click(pulse);
      fireEvent.click(pulse);
      expect(screen.queryByRole('tooltip')).toBeNull();
      fireEvent.click(pulse);
      fireEvent.pointerDown(document.body);
      expect(screen.queryByRole('tooltip')).toBeNull();
    },
  );

  it('matches renewals by number first and by time only within three seconds', () => {
    const turn = (
      cycle_id: string,
      turn_number: number,
      time_ms: number,
      pnl: number,
    ) =>
      turnOf({
        cycle_id,
        turn_number,
        time_ms,
        pnl,
        followed_up: true,
        pending: false,
      });
    showSession({
      turns: [
        turn('other-cycle', 1, BASE, 9),
        turn('matching-cycle', 2, BASE + 2000, 0.12),
        turn('matching-cycle', 9, BASE - 2500, 0.0326),
        turn('matching-cycle', 10, BASE + 24_000, 7),
      ],
      gaps: [
        gapOf({
          cycle_id: 'matching-cycle',
          pause_at_ms: BASE - 270_000,
          pulses: [
            pulseOf({ pulse_number: 99, time_ms: BASE }),
            pulseOf({
              pulse_number: 2,
              time_ms: BASE + 10_000,
              offset_sec: 280,
            }),
            pulseOf({
              pulse_number: 3,
              time_ms: BASE + 20_000,
              offset_sec: 290,
            }),
          ],
          total_duration_sec: 320,
        }),
      ],
    });
    for (const [id, net] of [
      ['pulse-99', '+$0.0326'],
      ['pulse-2', '+$0.1200'],
      ['pulse-3', '—'],
    ]) {
      expect(fact(openPoint(id), 'Net')).toBe(net);
      closePoint();
    }
    const other = within(
      screen.getByRole('region', { name: 'Additional renewal evidence' }),
    );
    expect(other.getByText('+$9.0000')).toBeDefined();
    expect(other.getByText('+$7.0000')).toBeDefined();
  });

  it('marks spending divided over old renewals as an estimate', () => {
    showSession({
      total_spent: 0.0326,
      turns: [turnOf({ cycle_id: null, turn_number: 4, pending: true })],
      gaps: [],
    });
    const tip = openPoint('pulse-1');
    expect(tip.getByText('Renewal #4')).toBeDefined();
    expect(fact(tip, 'Spent (estimate)')).toBe('$0.0326');
    expect(fact(tip, 'Next message')).toBe('Waiting');
  });

  it('lists recorded renewals in a table when the session has no timeline', () => {
    showSession({
      ttl: '12h',
      gaps: [],
      turns: [
        turnOf({
          cycle_id: 'historical',
          pending: false,
          followed_up: null,
          pnl: null,
        }),
      ],
    });
    expect(screen.queryByTestId('session-detail-time-rail')).toBeNull();
    const table = within(
      screen.getByRole('table', { name: 'Pause 1 renewals' }),
    );
    expect(table.getByText('Unknown')).toBeDefined();
    expect(table.getByText('—')).toBeDefined();
  });

  it.each([0, 2000])(
    'tells pauses without an ID apart by time (record %sms later)',
    (delay) => {
      const pulseTimes = [BASE, BASE + 600_000];
      showSession({
        turns: pulseTimes.map((time, index) =>
          turnOf({
            cycle_id: null,
            turn_number: index + 1,
            time_ms: time + delay,
            pnl: index === 0 ? 0.0326 : -0.0123,
            followed_up: index === 0,
            pending: false,
          }),
        ),
        gaps: pulseTimes.map((time) =>
          gapOf({
            cycle_id: null,
            pause_at_ms: time - 270_000,
            pulses: [pulseOf({ time_ms: time })],
            ending_kind: 'ttl_expired_no_followup',
            ending_at_ms: time + 300_000,
            total_duration_sec: 570,
          }),
        ),
      });
      const rails = screen.getAllByRole('region', { name: 'Pause timeline' });
      expect(rails).toHaveLength(2);
      for (const [index, rail] of rails.entries()) {
        const tip = openPoint('pulse-1', rail);
        expect(fact(tip, 'Net')).toBe(index === 0 ? '+$0.0326' : '-$0.0123');
        expect(fact(tip, 'Next message')).toBe(index === 0 ? 'Seen' : 'None');
        closePoint();
      }
      expect(
        screen.queryByRole('region', { name: 'Additional renewal evidence' }),
      ).toBeNull();
    },
  );

  it.each(['cycle-b', null])(
    'keeps equal renewal numbers of interleaved pauses apart (%s)',
    (secondCycle) => {
      const pauses = [
        { cycle: 'cycle-a', time: BASE + 10_000, net: 0.0326, next: true },
        { cycle: secondCycle, time: BASE + 2000, net: -0.0123, next: false },
      ];
      showSession({
        turns: pauses.map(({ cycle, time, net, next }) =>
          turnOf({
            cycle_id: cycle,
            turn_number: 2,
            time_ms: time,
            pnl: net,
            followed_up: next,
            pending: false,
          }),
        ),
        gaps: pauses.map(({ cycle, time, net }) =>
          gapOf({
            cycle_id: cycle,
            pause_at_ms: time - 270_000,
            pulses: [pulseOf({ pulse_number: 2, time_ms: time })],
            ending_kind: 'ttl_expired_no_followup',
            ending_at_ms: time + 300_000,
            total_duration_sec: 570,
            net_pnl_usd: net,
          }),
        ),
      });
      const rails = within(timeline()).getAllByRole('region');
      expect(rails).toHaveLength(2);
      for (const [index, rail] of rails.entries()) {
        const tip = openPoint('pulse-2', rail);
        expect(fact(tip, 'Net')).toBe(index === 0 ? '+$0.0326' : '-$0.0123');
        expect(fact(tip, 'Next message')).toBe(index === 0 ? 'Seen' : 'None');
        closePoint();
      }
      expect(
        screen.queryByRole('region', { name: 'Additional renewal evidence' }),
      ).toBeNull();
    },
  );

  it('closes pinned facts when another session with the same pauses opens', () => {
    const detail = detailOf({
      id: 'session-a',
      turns: [],
      gaps: [gapOf({ cycle_id: null, pulses: [pulseOf()] })],
    });
    const query = mockQuery(successQuery(detail));
    const view = (sessionId: string) => (
      <SessionDetailPane
        principalId="p-123"
        sessionId={sessionId}
        onClose={() => {}}
      />
    );
    const { rerender } = renderRouted(view('session-a'));
    openPoint('pulse-1');
    rerender(view('session-a'));
    expect(screen.getByRole('tooltip')).toBeDefined();
    query.mockReturnValue(
      successQuery({ ...detail, id: 'session-b' }) as DetailQuery,
    );
    rerender(view('session-b'));
    expect(screen.queryByRole('tooltip')).toBeNull();
    expect(point('pulse-1').getAttribute('aria-pressed')).toBe('false');
  });
});
