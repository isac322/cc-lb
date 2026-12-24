import { describe, expect, it } from 'vitest';
import type { PeriodUnknownQuotaMeter, QuotaSnapshot } from '../../lib/api';
import {
  geminiGroupPlaceholderState,
  geminiGroupSibling,
  geminiRetainedReading,
  selectQuotaCardSnapshots,
  selectQuotaDetailState,
} from './quotaWindowVisibility';

function snap(overrides: Partial<QuotaSnapshot>): QuotaSnapshot {
  return {
    window: '5h',
    state: 'fresh',
    source: 'api',
    utilization: 0.1,
    status: null,
    resets_at_unix_secs: null,
    surpassed_threshold: null,
    representative_claim: null,
    disabled_reason: null,
    extra_usage_enabled: null,
    extra_usage_monthly_limit: null,
    extra_usage_used_credits: null,
    observed_at_unix_millis: null,
    age_secs: null,
    ...overrides,
  };
}

describe('selectQuotaCardSnapshots', () => {
  const windowsOf = (latestWindows: QuotaSnapshot[]) =>
    selectQuotaCardSnapshots({ latestWindows }).map((s) => s.window);

  it('includes unobserved 5h and 7d placeholders', () => {
    expect(
      windowsOf([
        snap({ window: '5h', state: 'unobserved' }),
        snap({ window: '7d', state: 'unobserved' }),
      ]),
    ).toEqual(['5h', '7d']);
  });

  it('hides proven-absent windows', () => {
    expect(
      windowsOf([
        snap({ window: '5h' }),
        snap({ window: '7d', state: 'absent', utilization: null }),
        snap({ window: '7d_sonnet', state: 'absent', utilization: null }),
      ]),
    ).toEqual(['5h']);
  });
  it('hides an absent OpenAI 5h window while keeping its 7d window', () => {
    expect(
      windowsOf([
        snap({ window: '5h', state: 'absent', utilization: null }),
        snap({ window: '7d', utilization: 0.4 }),
      ]),
    ).toEqual(['7d']);
  });
  it('hides an absent Anthropic 5h card while keeping its weekly windows', () => {
    expect(
      selectQuotaCardSnapshots({
        latestWindows: [
          snap({ window: '5h', state: 'absent', utilization: null }),
          snap({ window: '7d', utilization: 0.4 }),
          snap({ window: '7d_fable', utilization: 0.2 }),
        ],
        provider: 'anthropic',
      }).map((window) => window.window),
    ).toEqual(['7d', '7d_fable']);
  });

  it('shows an Anthropic 5h card again after a sample returns', () => {
    expect(
      selectQuotaCardSnapshots({
        latestWindows: [
          snap({ window: '5h', state: 'fresh', utilization: 0.42 }),
          snap({ window: '7d', utilization: 0.4 }),
        ],
        provider: 'anthropic',
      }).map((window) => window.window),
    ).toEqual(['5h', '7d']);
  });

  it('keeps stale and unobserved Anthropic 5h cards visible', () => {
    expect(
      selectQuotaCardSnapshots({
        latestWindows: [
          snap({ window: '5h', state: 'stale', utilization: 0.42 }),
        ],
        provider: 'anthropic',
      }).map((window) => window.window),
    ).toEqual(['5h']);
    expect(
      selectQuotaCardSnapshots({
        latestWindows: [
          snap({ window: '5h', state: 'unobserved', utilization: null }),
        ],
        provider: 'anthropic',
      }).map((window) => window.window),
    ).toEqual(['5h']);
  });

  it('hides unobserved provider windows while preserving Anthropic placeholders', () => {
    const latestWindows = [
      snap({ window: '5h', state: 'unobserved' }),
      snap({ window: '7d', state: 'unobserved' }),
      snap({ window: 'gemini_5h', state: 'unobserved' }),
    ];
    expect(
      selectQuotaCardSnapshots({ latestWindows, provider: 'openai' }).map(
        (window) => window.window,
      ),
    ).toEqual([]);
    expect(
      selectQuotaCardSnapshots({ latestWindows, provider: 'gemini' }).map(
        (window) => window.window,
      ),
    ).toEqual([]);
    expect(
      selectQuotaCardSnapshots({
        latestWindows,
        provider: 'anthropic',
      }).map((window) => window.window),
    ).toEqual(['5h', '7d']);
  });

  it('omits an explicitly absent 5h window while retaining unobserved 5h', () => {
    expect(
      windowsOf([
        snap({ window: '5h', state: 'absent', utilization: null }),
        snap({ window: '7d', state: 'unobserved', utilization: null }),
      ]),
    ).toEqual(['7d']);
  });

  it('drops unobserved windows other than 5h and 7d', () => {
    expect(
      windowsOf([
        snap({ window: '7d_opus', state: 'unobserved' }),
        snap({ window: '7d_sonnet', state: 'unobserved' }),
        snap({
          window: 'overage',
          state: 'unobserved',
          extra_usage_enabled: true,
        }),
      ]),
    ).toEqual([]);
  });

  it('keeps a legacy model window however old its last reading is', () => {
    expect(
      windowsOf([
        snap({ window: '7d_sonnet', state: 'stale', age_secs: 30 * 86_400 }),
      ]),
    ).toEqual(['7d_sonnet']);
  });

  it('lists every reported window in canonical order', () => {
    expect(
      windowsOf([
        snap({
          window: 'overage',
          extra_usage_enabled: true,
          extra_usage_monthly_limit: 5000,
        }),
        snap({ window: '7d_opus' }),
        snap({ window: '7d_sonnet' }),
        snap({ window: '7d_fable' }),
        snap({ window: '7d' }),
        snap({ window: '5h' }),
      ]),
    ).toEqual(['5h', '7d', '7d_fable', '7d_sonnet', '7d_opus', 'overage']);
  });
  it('places Gemini model windows after the shared windows', () => {
    expect(
      windowsOf([
        snap({ window: 'third_party_7d' }),
        snap({ window: 'third_party_5h' }),
        snap({ window: 'gemini_7d' }),
        snap({ window: 'gemini_5h' }),
        snap({ window: '7d' }),
        snap({ window: '5h' }),
      ]),
    ).toEqual([
      '5h',
      '7d',
      'gemini_5h',
      'gemini_7d',
      'third_party_5h',
      'third_party_7d',
    ]);
  });
});

describe('Gemini group placeholder (rule A)', () => {
  const weeklyExhausted = snap({
    window: 'gemini_7d',
    utilization: 1,
    resets_at_unix_secs: 2_000_000_000,
  });
  const absent = (window: QuotaSnapshot['window']) =>
    snap({ window, state: 'absent', utilization: null });
  const unobserved = (window: QuotaSnapshot['window']) =>
    snap({ window, state: 'unobserved', utilization: null });

  it('pairs each Gemini window with its same-group sibling only', () => {
    expect(geminiGroupSibling('gemini_5h')).toBe('gemini_7d');
    expect(geminiGroupSibling('gemini_7d')).toBe('gemini_5h');
    expect(geminiGroupSibling('third_party_5h')).toBe('third_party_7d');
    expect(geminiGroupSibling('third_party_7d')).toBe('third_party_5h');
    expect(geminiGroupSibling('5h')).toBeNull();
    expect(geminiGroupSibling('7d_fable')).toBeNull();
  });

  it('QA-2: both windows with readings render normally', () => {
    const windows = [snap({ window: 'gemini_5h' }), weeklyExhausted];
    expect(geminiGroupPlaceholderState(windows, 'gemini_5h')).toBeNull();
    expect(geminiGroupPlaceholderState(windows, 'gemini_7d')).toBeNull();
  });

  it('QA-3: an unobserved or missing sibling has no reading', () => {
    expect(
      geminiGroupPlaceholderState(
        [unobserved('gemini_5h'), weeklyExhausted],
        'gemini_5h',
      ),
    ).toBe('no-reading');
    expect(geminiGroupPlaceholderState([weeklyExhausted], 'gemini_5h')).toBe(
      'no-reading',
    );
    expect(
      selectQuotaCardSnapshots({
        latestWindows: [weeklyExhausted],
        provider: 'gemini',
      }).map((card) => [card.window, card.state, card.utilization]),
    ).toEqual([
      ['gemini_5h', 'unobserved', null],
      ['gemini_7d', 'fresh', 1],
    ]);
  });

  it('keeps a weekly placeholder beside a stale 5h reading, per group', () => {
    const windows = [
      snap({ window: 'third_party_5h', state: 'stale', utilization: 0.9 }),
      absent('third_party_7d'),
      absent('gemini_5h'),
      absent('gemini_7d'),
    ];
    expect(geminiGroupPlaceholderState(windows, 'third_party_7d')).toBe(
      'not-reported',
    );
    expect(geminiGroupPlaceholderState(windows, 'gemini_5h')).toBeNull();
    expect(
      selectQuotaCardSnapshots({
        latestWindows: windows,
        provider: 'gemini',
      }).map((card) => card.window),
    ).toEqual(['third_party_5h', 'third_party_7d']);
  });

  it('QA-4: a group without any reading stays hidden; all absent is not offered', () => {
    const groupAbsent = [
      absent('gemini_5h'),
      absent('gemini_7d'),
      snap({ window: 'third_party_5h', utilization: 0.3 }),
      snap({ window: 'third_party_7d', utilization: 0.5 }),
    ];
    expect(
      selectQuotaCardSnapshots({
        latestWindows: groupAbsent,
        provider: 'gemini',
      }).map((card) => card.window),
    ).toEqual(['third_party_5h', 'third_party_7d']);
    for (const sibling of [
      absent('gemini_7d'),
      unobserved('gemini_7d'),
      snap({ window: 'gemini_7d', utilization: null }),
      snap({ window: 'gemini_7d', utilization: Number.NaN }),
    ]) {
      expect(
        geminiGroupPlaceholderState(
          [absent('gemini_5h'), sibling],
          'gemini_5h',
        ),
      ).toBeNull();
    }
    const allAbsent = [
      absent('gemini_5h'),
      absent('gemini_7d'),
      absent('third_party_5h'),
      absent('third_party_7d'),
    ];
    const cards = selectQuotaCardSnapshots({
      latestWindows: allAbsent,
      provider: 'gemini',
    });
    expect(cards).toEqual([]);
    expect(
      selectQuotaDetailState({
        latestWindows: allAbsent,
        cards,
        rawMeters: [],
        provider: 'gemini',
      }),
    ).toBe('not-offered');
  });

  it('never applies to Anthropic or OpenAI windows', () => {
    const windows = [absent('5h'), snap({ window: '7d', utilization: 1 })];
    expect(geminiGroupPlaceholderState(windows, '5h')).toBeNull();
    expect(
      selectQuotaCardSnapshots({
        latestWindows: windows,
        provider: 'openai',
      }).map((card) => card.window),
    ).toEqual(['7d']);
  });
});

describe('Gemini retained reading', () => {
  const T1 = 1_000_000_000_000;
  const T2 = T1 + 3_600_000;
  const meter = (
    group: PeriodUnknownQuotaMeter['group'],
    observedAt: number,
  ): PeriodUnknownQuotaMeter => ({
    group,
    model_id: `${group}-unlabeled`,
    remaining_fraction: 0.5,
    utilization: 0.5,
    reset_time_unix_secs: null,
    origin: 'retrieve_user_quota_summary',
    source: 'api',
    state: 'fresh',
    observed_at_unix_millis: observedAt,
    age_secs: 0,
  });
  // t1: 5h 20%; t2: weekly 100% plus an unlabeled bucket, 5h omitted.
  const t2Windows = [
    snap({
      window: 'gemini_5h',
      utilization: 0.2,
      observed_at_unix_millis: T1,
    }),
    snap({ window: 'gemini_7d', utilization: 1, observed_at_unix_millis: T2 }),
    snap({
      window: 'third_party_5h',
      utilization: 0.2,
      observed_at_unix_millis: T1,
    }),
    snap({
      window: 'third_party_7d',
      utilization: 1,
      observed_at_unix_millis: T2,
    }),
  ];
  const t2Meters = [meter('gemini', T2), meter('third_party', T2)];

  it('marks the omitted 5h of both groups as retained, never the newer weekly', () => {
    for (const window of ['gemini_5h', 'third_party_5h']) {
      expect(geminiRetainedReading(t2Windows, t2Meters, window)).toBe(true);
    }
    for (const window of ['gemini_7d', 'third_party_7d']) {
      expect(geminiRetainedReading(t2Windows, t2Meters, window)).toBe(false);
    }
  });

  it('counts a newer same-group period-unknown meter alone', () => {
    const sameAsSibling = t2Windows.map((s) => ({
      ...s,
      observed_at_unix_millis: T1,
    }));
    expect(
      geminiRetainedReading(sameAsSibling, [meter('gemini', T2)], 'gemini_5h'),
    ).toBe(true);
    // Another group's meter never ages this group.
    expect(
      geminiRetainedReading(
        sameAsSibling,
        [meter('third_party', T2)],
        'gemini_5h',
      ),
    ).toBe(false);
  });

  it('healthy control: one poll observed together is current', () => {
    const healthy = t2Windows.map((s) => ({
      ...s,
      observed_at_unix_millis: T2,
    }));
    for (const window of ['gemini_5h', 'gemini_7d', 'third_party_5h']) {
      expect(geminiRetainedReading(healthy, t2Meters, window)).toBe(false);
    }
  });

  it('ignores readingless, non-Gemini and unobserved-time windows', () => {
    expect(
      geminiRetainedReading(
        [
          snap({
            window: 'gemini_5h',
            state: 'absent',
            utilization: null,
            observed_at_unix_millis: T1,
          }),
          snap({ window: 'gemini_7d', observed_at_unix_millis: T2 }),
        ],
        [],
        'gemini_5h',
      ),
    ).toBe(false);
    expect(
      geminiRetainedReading(
        [
          snap({ window: '5h', observed_at_unix_millis: T1 }),
          snap({ window: '7d', observed_at_unix_millis: T2 }),
        ],
        [],
        '5h',
      ),
    ).toBe(false);
    expect(
      geminiRetainedReading(
        [snap({ window: 'gemini_5h', observed_at_unix_millis: null })],
        t2Meters,
        'gemini_5h',
      ),
    ).toBe(false);
  });
});

describe('Extra usage budget visibility', () => {
  it.each([
    { enabled: false, budget: 5000, visible: false },
    { enabled: null, budget: 5000, visible: false },
    { enabled: true, budget: null, visible: false },
    { enabled: true, budget: 0, visible: false },
    { enabled: true, budget: -1, visible: false },
    { enabled: true, budget: Number.NaN, visible: false },
    { enabled: true, budget: Number.POSITIVE_INFINITY, visible: false },
    { enabled: true, budget: 1, visible: true },
    { enabled: true, budget: 5000, visible: true },
  ])(
    'shows extra usage only with a positive budget: $enabled / $budget',
    ({ enabled, budget, visible }) => {
      const latestWindows = [
        snap({
          window: 'overage',
          extra_usage_enabled: enabled,
          extra_usage_monthly_limit: budget,
          observed_at_unix_millis: 1_500_000,
        }),
      ];
      const expected = visible ? ['overage'] : [];
      expect(
        selectQuotaCardSnapshots({ latestWindows }).map((s) => s.window),
      ).toEqual(expected);
    },
  );
});

describe('QA-15: settled quota detail state', () => {
  const canonical = {
    anthropic: ['5h', '7d'],
    openai: ['5h', '7d'],
    gemini: ['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d'],
    muse: ['muse_5h', 'muse_7d'],
  } as const;
  const raw: PeriodUnknownQuotaMeter = {
    group: 'gemini',
    model_id: 'gemini-pro',
    remaining_fraction: 0.4,
    utilization: 0.6,
    reset_time_unix_secs: null,
    origin: 'retrieve_user_quota',
    source: 'api',
    state: 'fresh',
    observed_at_unix_millis: 1_000_000,
    age_secs: 0,
  };

  it.each(['anthropic', 'openai', 'gemini', 'muse'] as const)(
    'requires every %s canonical window to prove not offered',
    (provider) => {
      const latestWindows = canonical[provider].map((window) =>
        snap({ window, state: 'absent' }),
      );
      const input = { latestWindows, cards: [], rawMeters: [], provider };
      expect(selectQuotaDetailState(input)).toBe('not-offered');
      expect(
        selectQuotaDetailState({
          ...input,
          latestWindows: latestWindows.slice(1),
        }),
      ).toBe('no-reading');
      expect(
        selectQuotaDetailState({
          ...input,
          latestWindows: [
            snap({ ...latestWindows[0], state: 'unobserved' }),
            ...latestWindows.slice(1),
          ],
        }),
      ).toBe('no-reading');
      expect(selectQuotaDetailState({ ...input, rawMeters: [raw] })).toBe(
        'rows',
      );
      expect(
        selectQuotaDetailState({
          ...input,
          latestWindows: [],
          rawMeters: [raw],
        }),
      ).toBe('rows');
      expect(selectQuotaDetailState({ ...input, cards: [snap({})] })).toBe(
        'rows',
      );
      expect(selectQuotaDetailState({ ...input, latestWindows: [] })).toBe(
        'no-data',
      );
      expect(
        selectQuotaDetailState({
          ...input,
          latestWindows: undefined,
          rawMeters: [raw],
        }),
      ).toBe('no-data');
    },
  );

  it('preserves Anthropic placeholders but gives OpenAI and Gemini a no-reading state', () => {
    for (const provider of ['anthropic', 'openai', 'gemini'] as const) {
      const latestWindows = canonical[provider].map((window) =>
        snap({ window, state: 'unobserved' }),
      );
      const cards = selectQuotaCardSnapshots({ latestWindows, provider });
      expect(
        selectQuotaDetailState({
          latestWindows,
          cards,
          rawMeters: [],
          provider,
        }),
      ).toBe(provider === 'anthropic' ? 'rows' : 'no-reading');
    }
  });
});
