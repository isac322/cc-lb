import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { poolGroupPlaceholders } from '../components/upstreams/quotaWindowVisibility';
import { PoolQuotaLegend } from '../designs/default/OverviewPage';
import type { PoolHistoryWindowResponse } from '../lib/api';
import {
  poolQuotaWindowsPresent,
  poolWindowPace,
  poolWindowResets,
} from '../routes/-overviewPoolQuota';

const NOW = 1_700_000_000;
const GEMINI = ['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d'];

afterEach(cleanup);

function reading(
  window: string,
  eligible: number,
  used: number | null,
): PoolHistoryWindowResponse {
  return {
    window,
    latest: null,
    current: {
      snapshot_at_unix_secs: NOW,
      utilization: used == null ? null : used / 100,
      utilization_percent: used,
      contributing_upstreams: used == null ? 0 : eligible,
      eligible_upstreams: eligible,
      stale_upstreams: used == null ? eligible : 0,
      max_observed_at_unix_millis: used == null ? null : NOW * 1000,
      max_staleness_secs: 300,
      pool_pace_fraction: used == null ? null : 0.54,
      next_reset_unix_secs: used == null ? null : NOW + 7200,
    },
    series: [],
  };
}

describe('pool window visibility', () => {
  it('hides an absent window despite old history and restores it after recovery', () => {
    const windows = ['5h', '7d', '7d_fable'];
    const recorded = [
      { snapshot_at_unix_secs: NOW - 60, utilization_percent: 40 },
    ];
    const weekly = reading('7d', 1, 40);
    expect(
      poolQuotaWindowsPresent(
        [{ ...reading('5h', 0, null), series: recorded }, weekly],
        windows,
        false,
      ),
    ).toEqual(['7d']);
    expect(
      poolQuotaWindowsPresent(
        [{ ...reading('5h', 1, 42), series: recorded }, weekly],
        windows,
        false,
      ),
    ).toEqual(['5h', '7d']);
  });

  it('shows the first live reading and an all-stale eligible window before history exists', () => {
    const windows = [
      reading('gemini_5h', 1, 40),
      reading('third_party_7d', 1, null),
    ];
    expect(poolQuotaWindowsPresent(windows, GEMINI, false)).toEqual([
      'gemini_5h',
      'third_party_7d',
    ]);
  });

  it('keeps xAI stale historical evidence but hides an explicitly ineligible window', () => {
    const series = [
      { snapshot_at_unix_secs: NOW - 60, utilization_percent: 50 },
    ];
    const windows = [
      { ...reading('xai_weekly', 1, null), series },
      { ...reading('xai_monthly', 0, null), series },
    ];
    expect(
      poolQuotaWindowsPresent(windows, ['xai_weekly', 'xai_monthly'], false),
    ).toEqual(['xai_weekly']);
  });

  it('shows only reported xAI windows, rather than every eligible window', () => {
    expect(
      poolQuotaWindowsPresent(
        [reading('xai_weekly', 1, 73), reading('xai_monthly', 1, null)],
        ['xai_weekly', 'xai_monthly'],
        false,
      ),
    ).toEqual(['xai_weekly']);
  });
});

describe('provider pool quota legend', () => {
  it.each(['5h', 'gemini_5h'])(
    'uses weighted account pace and the next reset for %s',
    (window) => {
      const history = [reading(window, 1, 87.6)];
      render(
        <PoolQuotaLegend
          latest={{ [window]: 87.6 }}
          nowUnixSecs={NOW}
          paces={poolWindowPace(history)}
          resets={poolWindowResets(history)}
          windows={[window]}
        />,
      );
      const row = screen.getByTestId('pool-quota-legend-slot');
      const tick = row.querySelector('[data-slot="pace-marker"]');
      expect(tick?.getAttribute('data-pace-pct')).toBe('54');
      expect((tick as HTMLElement).style.left).toBe('54%');
      expect(
        row.querySelector('[role="meter"]')?.getAttribute('aria-valuetext'),
      ).toBe('88% used, even pace 54%');
      expect(
        row.querySelector('[data-slot="pool-quota-legend-used"]')?.className,
      ).toContain('text-danger-text');
      expect(
        row.querySelector('[data-slot="pool-quota-legend-reset"]')?.textContent,
      ).toBe('2h');
      expect(row.getAttribute('aria-label')).toContain('resets in 2h');
    },
  );

  it('draws no pace tick without a reported pace despite an upcoming reset', () => {
    const entry = reading('5h', 1, 87.6);
    if (!entry.current) throw new Error('Fixture must carry the live reading');
    entry.current.pool_pace_fraction = null;
    render(
      <PoolQuotaLegend
        latest={{ '5h': 87.6 }}
        nowUnixSecs={NOW}
        paces={poolWindowPace([entry])}
        resets={poolWindowResets([entry])}
        windows={['5h']}
      />,
    );
    const row = screen.getByTestId('pool-quota-legend-slot');
    expect(row.querySelector('[data-slot="pace-marker"]')).toBeNull();
    expect(
      row.querySelector('[data-slot="pool-quota-legend-used"]')?.className,
    ).toContain('text-text');
    expect(
      row.querySelector('[role="meter"]')?.getAttribute('aria-valuetext'),
    ).toBe('88% used');
  });

  it('keeps a zero pace tick without inventing an account reset', () => {
    const entry = reading('5h', 1, 40);
    if (!entry.current) throw new Error('Fixture must carry the live reading');
    entry.current.pool_pace_fraction = 0;
    entry.current.next_reset_unix_secs = null;
    render(
      <PoolQuotaLegend
        latest={{ '5h': 40 }}
        nowUnixSecs={NOW}
        paces={poolWindowPace([entry])}
        resets={poolWindowResets([entry])}
        windows={['5h']}
      />,
    );
    const row = screen.getByTestId('pool-quota-legend-slot');
    expect(
      row
        .querySelector('[data-slot="pace-marker"]')
        ?.getAttribute('data-pace-pct'),
    ).toBe('0');
    expect(
      row.querySelector('[data-slot="pool-quota-legend-reset"]')?.textContent,
    ).toBe('—');
  });

  it('shows integer credits and reports partial coverage', () => {
    const point = {
      at_unix_millis: NOW * 1000,
      balance: '1284.75',
      observed_at_unix_millis: NOW * 1000,
      contributing_upstreams: 1,
      eligible_upstreams: 2,
    };
    render(
      <PoolQuotaLegend
        credits={{ latest: point, series: [point] }}
        latest={{ '7d': 73 }}
        nowUnixSecs={NOW}
        windows={['7d']}
      />,
    );
    const row = screen.getByTestId('pool-quota-legend-credits');
    expect(
      row.querySelector('[data-slot="pool-quota-legend-credits-value"]')
        ?.textContent,
    ).toBe('1,284');
    expect(row.getAttribute('aria-label')).toBe(
      'Credits, 1,284, 1 of 2 accounts reported',
    );
    expect(row.querySelector('[data-slot="warn-hint"]')).not.toBeNull();
  });
});

describe('Gemini pool group placeholders', () => {
  it('keeps an absent 5h window beside a reported 100% weekly window without fabricating 5h usage', () => {
    const windows = [
      reading('gemini_5h', 0, null),
      reading('gemini_7d', 1, 100),
      reading('third_party_5h', 0, null),
      reading('third_party_7d', 0, null),
    ];
    const visible = poolQuotaWindowsPresent(windows, GEMINI, false);
    const placeholders = poolGroupPlaceholders(GEMINI, visible, windows, false);
    expect(visible).toEqual(['gemini_7d']);
    expect(placeholders).toEqual({ gemini_5h: 'not-reported' });
    render(
      <PoolQuotaLegend
        latest={{ gemini_7d: 100 }}
        nowUnixSecs={NOW}
        placeholders={placeholders}
        windows={['gemini_5h', 'gemini_7d']}
      />,
    );
    const [fiveHour, weekly] = screen.getAllByTestId('pool-quota-legend-slot');
    expect(fiveHour.dataset.window).toBe('gemini_5h');
    expect(fiveHour.dataset.placeholder).toBe('not-reported');
    expect(fiveHour.textContent).toBe('Gemini 5hNot reported');
    expect(fiveHour.getAttribute('aria-label')).toBe(
      'Gemini models · 5-hour limit window, Not reported',
    );
    expect(fiveHour.querySelector('[role="meter"]')).toBeNull();
    expect(
      fiveHour.querySelector('[data-slot="pool-quota-legend-used"]'),
    ).toBeNull();
    expect(
      fiveHour.querySelector('[data-slot="pool-quota-legend-reset"]'),
    ).toBeNull();
    expect(
      weekly.querySelector('[data-slot="pool-quota-legend-used"]')?.textContent,
    ).toBe('100%');
  });

  it('distinguishes no reading from confirmed absence', () => {
    const windows = [reading('third_party_5h', 1, 30)];
    expect(
      poolGroupPlaceholders(GEMINI, ['third_party_5h'], windows, false),
    ).toEqual({ third_party_7d: 'no-reading' });
  });

  it('does not create a placeholder when both or neither group window is visible, while loading, or for other providers', () => {
    const windows = [
      reading('gemini_5h', 1, 20),
      reading('gemini_7d', 1, 40),
      reading('third_party_5h', 0, null),
      reading('third_party_7d', 0, null),
    ];
    expect(
      poolGroupPlaceholders(GEMINI, ['gemini_5h', 'gemini_7d'], windows, false),
    ).toEqual({});
    expect(
      poolGroupPlaceholders(GEMINI, ['gemini_7d'], undefined, true),
    ).toEqual({});
    expect(
      poolGroupPlaceholders(['5h', '7d'], ['7d'], undefined, false),
    ).toEqual({});
  });
});
