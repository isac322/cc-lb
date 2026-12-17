import { describe, expect, it } from 'vitest';
import type { PoolHistoryCurrent, PoolHistoryWindowResponse } from '../lib/api';
import {
  buildPoolQuotaChartData,
  formatResetIn,
  missingCapacityUpstreams,
  POOL_QUOTA_HEARTBEAT_CARRY_SECS,
  poolQuotaPointAt,
  poolQuotaResponseLatest,
  poolWindowPace,
  poolWindowResets,
  poolWindowStaleNotes,
} from './-overviewPoolQuota';

const START = 1_800_000_000;
function historyWindow(
  window: string,
  values: Array<[number, number | null]>,
  live: Partial<PoolHistoryCurrent> = {},
): PoolHistoryWindowResponse {
  return {
    window,
    latest: null,
    current: {
      snapshot_at_unix_secs: START,
      contributing_upstreams: 1,
      eligible_upstreams: 1,
      stale_upstreams: 0,
      utilization: 0.23,
      utilization_percent: 23,
      pool_pace_fraction: null,
      next_reset_unix_secs: null,
      max_observed_at_unix_millis: START * 1000,
      ...live,
    },
    series: values.map(([offset, utilization_percent]) => ({
      snapshot_at_unix_secs: START + offset,
      utilization_percent,
    })),
  };
}

describe('Overview pooled quota history', () => {
  it('holds sibling windows independently and breaks the timeline across outages', () => {
    const windows = [
      historyWindow('5h', [
        [0, 30],
        [3900, 35],
        [8100, 88],
      ]),
      historyWindow('7d', [
        [60, 10],
        [3900, null],
        [8100, 50],
      ]),
    ];
    const rows = buildPoolQuotaChartData(windows, {
      windows: ['5h', '7d'],
      rangeStartUnix: START,
      rangeEndUnix: START + 604800,
    });
    expect(poolQuotaPointAt(rows, START + 60)).toMatchObject({
      '5h': 30,
      '7d': 10,
    });
    expect(poolQuotaPointAt(rows, START + 3900)).toMatchObject({
      '5h': 35,
      '7d': null,
    });
    expect(poolQuotaPointAt(rows, START + 7800)).toMatchObject({
      '5h': 35,
      '7d': null,
    });
    expect(poolQuotaPointAt(rows, START + 7860)).toMatchObject({
      '5h': null,
      '7d': null,
    });
    expect(poolQuotaPointAt(rows, START + 8100)).toMatchObject({
      '5h': 88,
      '7d': 50,
    });
    expect(rows.length).toBeLessThan(10);
  });

  it('clamps only the plot to 100% and keeps live usage independent of the plot', () => {
    const entry = historyWindow('7d_fable', [[120, 130]], {
      utilization_percent: 110,
    });
    const options = {
      windows: ['7d_fable'],
      rangeStartUnix: START,
      rangeEndUnix: START + 3600,
    };
    const rows = buildPoolQuotaChartData([entry], options);
    expect(poolQuotaPointAt(rows, START + 60)).toBeUndefined();
    expect(poolQuotaPointAt(rows, START + 120)).toEqual({
      unix: START + 120,
      '7d_fable': 100,
    });
    expect(poolQuotaResponseLatest([entry])).toEqual({ '7d_fable': 110 });
    expect(poolQuotaResponseLatest([{ ...entry, series: [] }])).toEqual({
      '7d_fable': 110,
    });
    expect(
      poolQuotaResponseLatest([
        { ...entry, latest: entry.current ?? null, current: null },
      ]),
    ).toEqual({ '7d_fable': null });
  });

  it.each([
    { offset: -1500, first: 21, expected: 21 },
    { offset: -1500, first: null, expected: null },
    {
      offset: 2400 - POOL_QUOTA_HEARTBEAT_CARRY_SECS - 1,
      first: 21,
      expected: undefined,
    },
  ])(
    'anchors only a confirmed predecessor: $offset / $first',
    ({ offset, first, expected }) => {
      const rows = buildPoolQuotaChartData(
        [
          historyWindow('5h', [
            [offset, first],
            [2400, 40],
          ]),
        ],
        {
          windows: ['5h'],
          rangeStartUnix: START,
          rangeEndUnix: START + 3600,
        },
      );
      expect(poolQuotaPointAt(rows, START)?.['5h']).toBe(expected);
      expect(poolQuotaPointAt(rows, START + 2400)?.['5h']).toBe(40);
    },
  );

  it('clips an exact boundary once, keeps sparse keys, and ignores later or reversed ranges', () => {
    const windows = [
      historyWindow('7d', [
        [-60, 12],
        [0, 40],
        [60, 55],
      ]),
      historyWindow('7d_fable', [[0, 80]]),
    ];
    const options = {
      windows: ['7d', '7d_fable'],
      rangeStartUnix: START,
      rangeEndUnix: START,
    };
    expect(buildPoolQuotaChartData(windows, options)).toEqual([
      { unix: START, '7d': 40, '7d_fable': 80 },
    ]);
    expect(
      buildPoolQuotaChartData(windows, {
        ...options,
        rangeStartUnix: START + 1,
      }),
    ).toEqual([]);
    expect(
      buildPoolQuotaChartData(windows, {
        ...options,
        rangeStartUnix: START - 120,
        rangeEndUnix: START - 90,
      }),
    ).toEqual([]);
  });

  it('clips the nearest predecessor and does not mutate persisted rows', () => {
    const windows = [
      historyWindow('5h', [
        [-90, 10],
        [-30, 20],
        [60, 55],
      ]),
      historyWindow('7d', [
        [-180, 31],
        [-30, null],
        [120, 59],
      ]),
    ];
    const recorded = structuredClone(windows);
    const options = {
      windows: ['5h', '7d'],
      rangeStartUnix: START,
      rangeEndUnix: START + 3600,
    };
    const rows = buildPoolQuotaChartData(windows, options);
    expect(rows[0]).toEqual({ unix: START, '5h': 20, '7d': null });
    expect(poolQuotaPointAt(rows, START + 60)).toMatchObject({
      '5h': 55,
      '7d': null,
    });
    expect(windows).toEqual(recorded);
  });

  it('carries a live corroborated idle predecessor to the edge only within the heartbeat', () => {
    const end = START + 3600;
    const options = {
      windows: ['5h'],
      rangeStartUnix: START,
      rangeEndUnix: end,
    };
    const live = {
      utilization_percent: 40,
      oldest_observed_at_unix_millis: end * 1000,
      max_staleness_secs: 0,
    };
    const inside = historyWindow('5h', [[-300, 40]], live);
    const outside = historyWindow('5h', [[-301, 40]], live);
    expect(buildPoolQuotaChartData([inside], options)).toEqual([
      { unix: START, '5h': 40 },
      { unix: end, '5h': 40 },
    ]);
    expect(buildPoolQuotaChartData([outside], options)).toEqual([]);
  });

  it('does not replace a real boundary null with a predecessor or live reading', () => {
    const entry = historyWindow('5h', [
      [-60, 30],
      [0, null],
      [120, 40],
    ]);
    const rows = buildPoolQuotaChartData([entry], {
      windows: ['5h'],
      rangeStartUnix: START,
      rangeEndUnix: START + 3600,
    });
    expect(poolQuotaPointAt(rows, START + 60)?.['5h']).toBeNull();
    expect(poolQuotaPointAt(rows, START + 120)?.['5h']).toBe(40);
    expect(poolQuotaPointAt(rows, START + 3600)?.['5h']).toBeNull();
  });

  it.each([
    { offset: 300, age: 300, maxAge: 300, live: 40, stale: 0, tail: 40 },
    { offset: 300, age: 301, maxAge: 300, live: 40, stale: 0, tail: null },
    { offset: 300, age: -1, maxAge: 300, live: 40, stale: 0, tail: null },
    { offset: 300, age: 0, maxAge: 0, live: 40, stale: 0, tail: 40 },
    { offset: 300, age: 30, maxAge: 300, live: 40, stale: 1, tail: null },
    { offset: 300, age: 30, maxAge: 300, live: 40.08, stale: 0, tail: 40 },
    { offset: 300, age: 30, maxAge: 300, live: 40.11, stale: 0, tail: null },
    { offset: 300, age: 30, maxAge: 300, live: null, stale: 0, tail: null },
    { offset: 0, age: 30, maxAge: 300, live: 40, stale: 0, tail: null },
  ])(
    'bounds a recorded tail by snapshot age, reading age, and match: $offset / $age / $live / $stale',
    ({ offset, age, maxAge, live, stale, tail }) => {
      const end = START + POOL_QUOTA_HEARTBEAT_CARRY_SECS + 1;
      const entry = historyWindow('5h', [[offset, 40]], {
        utilization_percent: live,
        oldest_observed_at_unix_millis: (end - age) * 1000,
        max_staleness_secs: maxAge,
        stale_upstreams: stale,
      });
      const rows = buildPoolQuotaChartData([entry], {
        windows: ['5h'],
        rangeStartUnix: START,
        rangeEndUnix: end,
      });
      expect(poolQuotaPointAt(rows, end)?.['5h']).toBe(tail);
    },
  );

  const invalidTailEvidence: [string, Partial<PoolHistoryCurrent>][] = [
    [
      'observation just beyond the exact age limit',
      { oldest_observed_at_unix_millis: (START + 60) * 1000 - 1 },
    ],
    ['absent observation', { oldest_observed_at_unix_millis: null }],
    ['missing observation', { oldest_observed_at_unix_millis: undefined }],
    ['NaN observation', { oldest_observed_at_unix_millis: Number.NaN }],
    ['infinite observation', { oldest_observed_at_unix_millis: Infinity }],
    [
      'future observation',
      { oldest_observed_at_unix_millis: (START + 3600) * 1000 + 1 },
    ],
    ['missing age limit', { max_staleness_secs: undefined }],
    ['NaN age limit', { max_staleness_secs: Number.NaN }],
    ['infinite age limit', { max_staleness_secs: Infinity }],
    ['negative age limit', { max_staleness_secs: -1 }],
    ['stale member', { stale_upstreams: 1 }],
    ['missing utilization', { utilization_percent: null }],
    ['NaN utilization', { utilization_percent: Number.NaN }],
    ['infinite utilization', { utilization_percent: Infinity }],
    ['strict 0.001 utilization deadband edge', { utilization_percent: 0.1 }],
  ];
  it.each(invalidTailEvidence)(
    'does not carry without valid live evidence: %s',
    (_label, live) => {
      const end = START + 3600;
      const entry = historyWindow(
        '5h',
        [
          [120, 0],
          [360, 0],
        ],
        {
          utilization_percent: 0,
          oldest_observed_at_unix_millis: (START + 60) * 1000,
          max_staleness_secs: 3540,
          ...live,
        },
      );
      const rows = buildPoolQuotaChartData([entry], {
        windows: ['5h'],
        rangeStartUnix: START,
        rangeEndUnix: end,
      });
      expect(poolQuotaPointAt(rows, START + 360)?.['5h']).toBe(0);
      expect(poolQuotaPointAt(rows, end)?.['5h']).toBeNull();
    },
  );

  it('matches unclamped observations even above 100%, independently per window', () => {
    const end = START + 3600;
    const matching = {
      oldest_observed_at_unix_millis: (end - 300) * 1000,
      max_staleness_secs: 300,
    };
    const entries = [
      historyWindow(
        'gemini_5h',
        [
          [120, 25],
          [300, null],
          [360, 120],
        ],
        { ...matching, utilization_percent: 120 },
      ),
      historyWindow('third_party_7d', [[360, 40]], {
        ...matching,
        utilization_percent: 40,
        oldest_observed_at_unix_millis: (end - 300) * 1000 - 1,
      }),
    ];
    const rows = buildPoolQuotaChartData(entries, {
      windows: ['gemini_5h', 'third_party_7d'],
      rangeStartUnix: START,
      rangeEndUnix: end,
    });
    expect(poolQuotaPointAt(rows, START + 300)).toMatchObject({
      gemini_5h: null,
      third_party_7d: null,
    });
    expect(poolQuotaPointAt(rows, START + 360)).toMatchObject({
      gemini_5h: 100,
      third_party_7d: 40,
    });
    expect(poolQuotaPointAt(rows, end)).toMatchObject({
      gemini_5h: 100,
      third_party_7d: null,
    });
  });

  it('does not invent numeric history after a null tail or when no samples exist', () => {
    const entry = historyWindow('5h', [[120, null]], {
      utilization_percent: 80,
    });
    const options = {
      windows: ['5h'],
      rangeStartUnix: START,
      rangeEndUnix: START + 3600,
    };
    expect(buildPoolQuotaChartData([entry], options)).toEqual([]);
    const recorded = historyWindow('5h', [
      [120, 80],
      [180, null],
    ]);
    expect(
      poolQuotaPointAt(
        buildPoolQuotaChartData([recorded], options),
        START + 3600,
      )?.['5h'],
    ).toBeNull();
    expect(
      poolQuotaPointAt(
        buildPoolQuotaChartData([{ ...recorded, current: null }], options),
        START + 3600,
      )?.['5h'],
    ).toBeNull();
    expect(
      buildPoolQuotaChartData([{ ...entry, series: [] }], options),
    ).toEqual([]);
  });
});

it('keeps pace, reset, sizing and stale information scoped to the live window', () => {
  const entries = [
    historyWindow('5h', [], {
      pool_pace_fraction: 0.538,
      next_reset_unix_secs: 5000,
      stale_upstreams: 1,
      missing_metadata_upstreams: 1,
    }),
    historyWindow('7d', [], {
      pool_pace_fraction: 0,
      stale_upstreams: 2,
      missing_metadata_upstreams: 2,
    }),
    historyWindow('7d_fable', [], { pool_pace_fraction: Number.NaN }),
    historyWindow('gemini_5h', [], {
      pool_pace_fraction: Infinity,
      next_reset_unix_secs: 7000,
    }),
    historyWindow('xai_monthly', []),
  ];
  entries.push(
    historyWindow('third_party_5h', [], {
      pool_pace_fraction: -Infinity,
      next_reset_unix_secs: Infinity,
    }),
  );
  entries.push({ ...historyWindow('third_party_7d', []), current: null });
  const paces = poolWindowPace(entries);
  expect(paces['5h']).toBeCloseTo(53.8);
  expect(paces['7d']).toBe(0);
  expect(paces['7d_fable']).toBeNull();
  expect(paces.gemini_5h).toBeNull();
  expect(paces.xai_monthly).toBeNull();
  expect(paces.third_party_5h).toBeNull();
  expect(paces.third_party_7d).toBeNull();
  expect(poolWindowPace(undefined)).toEqual({});
  expect(poolWindowResets(undefined)).toEqual({});
  expect(poolWindowStaleNotes(undefined)).toEqual({});
  expect(missingCapacityUpstreams(undefined)).toBe(0);
  expect(poolWindowResets(entries)).toEqual({
    '5h': 5000,
    '7d': null,
    '7d_fable': null,
    gemini_5h: 7000,
    xai_monthly: null,
    third_party_5h: null,
    third_party_7d: null,
  });
  expect(poolWindowStaleNotes(entries)).toEqual({
    '5h': "1 account's reading is stale",
    '7d': "2 accounts' readings are stale",
  });
  expect(missingCapacityUpstreams(entries)).toBe(2);
});

describe('formatResetIn', () => {
  it('rounds down to the two largest units and reports past resets', () => {
    expect(formatResetIn(null, 0)).toBeNull();
    expect(formatResetIn(100, 100)).toBe('reset time passed');
    expect(formatResetIn(30, 0)).toBe('resets in 1m');
    expect(formatResetIn(3 * 3600 + 12 * 60 + 59, 0)).toBe('resets in 3h 12m');
    expect(formatResetIn(2 * 3600, 0)).toBe('resets in 2h');
    expect(formatResetIn(2 * 86400 + 4 * 3600 + 59 * 60, 0)).toBe(
      'resets in 2d 4h',
    );
  });

  it('omits the repeated sentence prefix in an aligned countdown column', () => {
    const compact = { compact: true };
    expect(formatResetIn(null, 0, compact)).toBeNull();
    expect(formatResetIn(100, 100, compact)).toBe('Passed');
    expect(formatResetIn(99, 100, compact)).toBe('Passed');
    expect(formatResetIn(30, 0, compact)).toBe('1m');
    expect(formatResetIn(4 * 3600 + 17 * 60, 0, compact)).toBe('4h 17m');
    expect(formatResetIn(2 * 3600, 0, compact)).toBe('2h');
  });
});
