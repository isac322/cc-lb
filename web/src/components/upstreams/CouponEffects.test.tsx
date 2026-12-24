import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  type CouponEffectRow,
  type CouponEffects as Effects,
  presentCouponEffects,
} from '../../lib/couponPresentation';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import { CouponEffects } from './CouponEffects';

vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

function show(effects: Effects) {
  render(
    <CouponEffects effects={effects} upstreamId="u" provider="anthropic" />,
  );
  return screen.getAllByRole('listitem').map((item) => item.textContent ?? '');
}

function row(overrides: Partial<CouponEffectRow> = {}): CouponEffectRow {
  return {
    window: '5h',
    label: '5-hour',
    current: {
      window: '5h',
      label: '5-hour',
      percentUsed: 60,
      state: 'fresh',
      source: 'quota',
    },
    effect: 'reset',
    schedule: 'confirmed_after_use',
    resetsAtUnixSecs: null,
    ...overrides,
  };
}

afterEach(cleanup);

describe('expected limit changes', () => {
  it('shows the current use beside what the reset leaves', () => {
    const [text] = show({ rows: [row()], otherLimitsUnchanged: false });
    expect(text).toContain('5-hour limit');
    expect(text).toContain('60% used');
    expect(text).toContain('0% used');
  });

  it('never presents an old reading as current use', () => {
    const [text] = show({
      rows: [
        row({
          current: {
            window: '5h',
            label: '5-hour',
            percentUsed: 87,
            state: 'stale',
            source: 'quota',
          },
        }),
      ],
      otherLimitsUnchanged: false,
    });
    expect(text).toContain('87% when last read');
    expect(text).not.toContain('87% used');
  });

  it('says when a limit has no reading instead of showing zero', () => {
    show({
      rows: [
        row({
          current: {
            window: '5h',
            label: '5-hour',
            percentUsed: null,
            state: 'unknown',
            source: null,
          },
        }),
      ],
      otherLimitsUnchanged: false,
    });
    expect(screen.getByText('No reading')).toBeDefined();
  });

  it('separates the Fable share, the emptied limits and those that stay', () => {
    show({
      rows: [
        row(),
        row({ window: '7d', effect: 'fable_weekly', schedule: 'unchanged' }),
        row({
          window: '7d_sonnet',
          effect: 'unchanged',
          schedule: 'unchanged',
        }),
        row({ window: '7d_opus', effect: 'unchanged', schedule: 'unchanged' }),
      ],
      otherLimitsUnchanged: false,
    });
    expect(screen.getByText('Fable share given back')).toBeDefined();
    expect(screen.getByText(/Use by other models stays counted/)).toBeDefined();
    const kept = screen.getByText('Stays as it is').nextElementSibling;
    expect(
      within(kept as HTMLElement)
        .getAllByRole('listitem')
        .map((item) => item.textContent),
    ).toEqual([
      'Weekly limit, Sonnet only60% used',
      'Weekly limit, Opus only60% used',
    ]);
  });

  it('empties the weekly limits of a weekly grant and nothing else', () => {
    const effects = presentCouponEffects(
      {
        id: 'full-reset-2611',
        label: 'Weekly limit reset',
        type: 'weekly',
        gives_back_weekly: false,
        unavailable_reason: null,
        resets_total: 1,
        resets_left: 1,
        starts_at: null,
        ends_at: '2026-12-01T00:00:00Z',
        clears: ['7d', '7d_overage_included'],
        paused: false,
        usable_now: true,
        use_requires_limit: true,
        percent_used: { '7d': 100, '7d_overage_included': 80 },
        blocking: [],
      },
      [
        {
          window: '5h',
          utilization: 0.2,
          state: 'fresh',
          resets_at_unix_secs: null,
        },
        {
          window: '7d',
          utilization: 1,
          state: 'fresh',
          resets_at_unix_secs: null,
        },
        {
          window: '7d_fable',
          utilization: 0.8,
          state: 'fresh',
          resets_at_unix_secs: null,
        },
        {
          window: '7d_sonnet',
          utilization: 0.3,
          state: 'fresh',
          resets_at_unix_secs: null,
        },
      ],
      { provider: 'anthropic', providerFresh: true },
    );
    const rows = show(effects);
    expect(rows).toHaveLength(4);
    expect(rows[0]).toMatch(/^Weekly limit.*100% used.*0% used/);
    expect(rows[1]).toMatch(/^Weekly limit, Fable only.*80% used.*0% used/);
    expect(rows[2]).toBe('5-hour limit20% used');
    expect(rows[3]).toBe('Weekly limit, Sonnet only30% used');
  });

  it('gives no reset time for a restarted window, only for an unchanged one', () => {
    const future = Date.now() / 1000 + 3600;
    const [text] = show({
      rows: [row({ resetsAtUnixSecs: future, schedule: 'updated_after_use' })],
      otherLimitsUnchanged: true,
    });
    expect(text).not.toMatch(/resets/i);
    expect(
      screen.getByText('Other model and feature limits stay as they are.'),
    ).toBeDefined();
    cleanup();
    const [kept] = show({
      rows: [row({ resetsAtUnixSecs: future, schedule: 'unchanged' })],
      otherLimitsUnchanged: false,
    });
    expect(kept).toContain('as before');
  });
});
