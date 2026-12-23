import { describe, expect, it } from 'vitest';
import {
  closestLimit,
  type LimitReading,
  type LimitReadingHistory,
  limitVerdict,
  rankLimits,
  secondLimit,
} from './limitVerdict';

const NOW = 1_800_000_000;
const H = 3_600;
const WINDOW = 5 * H;

/** A fresh 5-hour reading taken now, `elapsed` seconds after it opened. */
function reading(
  usedPct: number | null,
  elapsed: number,
  over: Partial<LimitReading> = {},
): LimitReading {
  return {
    state: 'fresh',
    usedPct,
    observedAt: NOW,
    resetsAt: NOW - elapsed + WINDOW,
    durationSecs: WINDOW,
    ...over,
  };
}

function verdict(
  input: LimitReading,
  history?: LimitReadingHistory,
  nowUnixSecs = NOW,
) {
  return limitVerdict(input, {
    nowUnixSecs,
    history,
    formatMoment: () => '14:20',
  });
}

describe('limitVerdict precedence', () => {
  it('names a missing, withdrawn, stale, unopened or expired reading before anything else', () => {
    expect(verdict(reading(null, H)).title).toBe('No reading');
    expect(verdict(reading(100, H, { state: 'absent' })).title).toBe(
      'Not reported',
    );
    const stale = verdict(
      reading(100, H, { state: 'stale', observedAt: NOW - 30 * H }),
    );
    expect(stale).toMatchObject({
      title: 'Last read 1d ago',
      nearLimit: false,
      fullAtUnixSecs: null,
    });
    expect(verdict(reading(0, H, { resetsAt: null })).title).toBe(
      'Not started',
    );
    expect(verdict(reading(0, -H)).title).toBe('Not started');
    expect(verdict(reading(100, WINDOW + 60)).title).toBe(
      'Waiting for a new reading',
    );
  });

  it('reports a full limit even when a forecast is impossible', () => {
    expect(verdict(reading(100, H))).toMatchObject({
      title: 'Full until 14:20',
      tone: 'bad',
      nearLimit: true,
    });
    expect(
      verdict(reading(100, H, { resetsAt: null, durationSecs: null })).title,
    ).toBe('Full, reset unknown');
  });

  it('gives the reason when there is no forecast', () => {
    const noReset = verdict(reading(95, H, { resetsAt: null }));
    const noLength = verdict(reading(95, H, { durationSecs: null }));
    const notCumulative = verdict(reading(95, H, { cumulative: false }));
    for (const result of [noReset, noLength, notCumulative]) {
      expect(result).toMatchObject({ title: 'No forecast', nearLimit: false });
      expect(result.caption).not.toBe('');
    }
    expect(noReset.caption).not.toBe(noLength.caption);
  });

  it('does not extrapolate the first 5 % of a window', () => {
    const early = 0.04 * WINDOW;
    expect(verdict(reading(49, early)).title).toBe('Too early to tell');
    expect(verdict(reading(0, early)).title).toBe('Too early to tell');
    expect(verdict(reading(50, early))).toMatchObject({
      title: 'Filling fast',
      tone: 'warn',
      nearLimit: true,
    });
    expect(verdict(reading(50, 0.05 * WINDOW)).kind).toBe('projected');
  });

  it('says when an open window has no use', () => {
    expect(verdict(reading(0, 2 * H)).title).toBe('No use recorded');
  });

  it('projects from the average and colours by urgency, never by membership', () => {
    // 60 % after 2.5 h: full in 1h 40m, 50 min before reset.
    expect(verdict(reading(60, 2.5 * H))).toMatchObject({
      kind: 'projected',
      title: 'Full in 1h\u00a040m',
      caption: '50\u00a0min before it resets',
      tone: 'warn',
      pacePct: 50,
      nearLimit: true,
    });
    expect(verdict(reading(55, 2.5 * H))).toMatchObject({
      tone: 'neutral',
      nearLimit: true,
    });
    expect(verdict(reading(90, 4.4 * H)).tone).toBe('bad');
    // 80 % after 1 h: 15 min to full, 4 h to reset.
    expect(verdict(reading(80, H)).tone).toBe('bad');
  });

  it('shows the age of the reading once the estimated moment has passed', () => {
    expect(verdict(reading(80, H), undefined, NOW + 0.5 * H)).toMatchObject({
      kind: 'projected',
      title: 'Last read 30 min ago',
      nearLimit: true,
    });
  });

  it('otherwise lasts to reset and compares with even pace', () => {
    expect(verdict(reading(28, 2.5 * H))).toMatchObject({
      title: 'Lasts to reset',
      caption: '22 points below even pace',
      nearLimit: false,
    });
    expect(verdict(reading(45, 2.5 * H)).caption).toBe('Close to even pace');
  });
});

describe('recent rate', () => {
  // 40 % after 2.5 h lasts on average; +20 points in 30 min fills in 1.5 h.
  const input = reading(40, 2.5 * H);
  const points = [
    { at: NOW - 0.5 * H, usedPct: 20 },
    { at: NOW - 0.25 * H, usedPct: 30 },
    { at: NOW, usedPct: 40 },
  ];

  it('decides when it is faster than the average', () => {
    expect(verdict(input, { points, resets: [] })).toMatchObject({
      title: 'Full in 1h\u00a030m',
      caption: '1h before it resets, at the recent rate',
      tone: 'warn',
    });
  });

  it.each<[string, LimitReadingHistory]>([
    ['a run too short', { points: points.slice(1), resets: [] }],
    ['a reset', { points, resets: [NOW - 0.3 * H] }],
    [
      'a gap',
      {
        points: [
          points[0] as (typeof points)[0],
          { at: NOW - 0.4 * H, usedPct: null },
          ...points.slice(1),
        ],
        resets: [],
      },
    ],
    [
      'a drop',
      {
        points: [{ at: NOW - 0.5 * H, usedPct: 60 }, ...points.slice(1)],
        resets: [],
      },
    ],
  ])('is ignored across %s', (_, history) => {
    expect(verdict(input, history).title).toBe('Lasts to reset');
  });

  it('never slows the average down', () => {
    const flat = points.map((point) => ({ ...point, usedPct: 60 }));
    expect(
      verdict(reading(60, 2.5 * H), { points: flat, resets: [] }).title,
    ).toBe('Full in 1h\u00a040m');
  });
});

it('ranks full, projected by time, incomplete, then pace pressure', () => {
  const limit = (id: string, input: LimitReading) => ({
    id,
    usedPct: input.usedPct,
    verdict: verdict(input),
  });
  const limits = [
    limit('close', reading(45, 2.5 * H)),
    limit('not reported', reading(null, H, { state: 'absent' })),
    limit('stale', reading(99, H, { state: 'stale' })),
    limit('far', reading(48, 4 * H)),
    limit('later', reading(60, 2.5 * H)),
    limit('soon', reading(80, H)),
    limit('full', reading(100, 4 * H)),
  ];
  expect(rankLimits(limits).map(({ id }) => id)).toEqual([
    'full',
    'soon',
    'later',
    'stale',
    'close',
    'far',
    'not reported',
  ]);
  expect(closestLimit(limits)?.id).toBe('full');
  expect(closestLimit([])).toBeNull();
});

describe('which limit speaks for an upstream', () => {
  const WEEK = 7 * 24 * H;
  const limit = (id: string, input: LimitReading) => ({
    id,
    usedPct: input.usedPct,
    verdict: verdict(input),
  });
  const weekly = (usedPct: number, elapsed: number) =>
    reading(usedPct, elapsed, {
      resetsAt: NOW - elapsed + WEEK,
      durationSecs: WEEK,
    });
  const calm5h = limit('calm 5h', reading(25, 1.1 * H));
  const red5h = limit('red 5h', reading(80, H));
  const redWeekly = limit('red weekly', weekly(92, 0.68 * WEEK));
  const amberWeekly = limit('amber weekly', weekly(73, 0.6 * WEEK));

  it('uses the tones these cases are about', () => {
    expect(
      [calm5h, red5h, redWeekly, amberWeekly].map(({ verdict: v }) => [
        v.kind,
        v.tone,
      ]),
    ).toEqual([
      ['projected', 'neutral'],
      ['projected', 'bad'],
      ['projected', 'bad'],
      ['projected', 'warn'],
    ]);
  });

  it('puts the worst tone before the earliest time and names the sooner one', () => {
    const limits = [calm5h, amberWeekly, redWeekly];
    expect(rankLimits(limits).map(({ id }) => id)).toEqual([
      'red weekly',
      'amber weekly',
      'calm 5h',
    ]);
    const second = secondLimit(limits, closestLimit(limits));
    expect(second?.limit.id).toBe('calm 5h');
    expect(second?.words).toBe('full in\u00a03h\u00a018m');
  });

  it('orders one tone by time and names the one that stops longer', () => {
    const limits = [redWeekly, red5h];
    expect(closestLimit(limits)?.id).toBe('red 5h');
    expect(secondLimit(limits, red5h)).toEqual({
      limit: redWeekly,
      words: 'also full in\u00a09h\u00a056m',
    });
    expect(closestLimit([amberWeekly, red5h])?.id).toBe('red 5h');
  });

  it('shows the full limit that stops longest', () => {
    const full5h = limit('full 5h', reading(100, 3.5 * H));
    const fullWeekly = limit('full weekly', weekly(100, 5 * 24 * H));
    const unknown = limit('unknown', reading(100, H, { resetsAt: null }));
    const ids = (limits: (typeof full5h)[]) =>
      rankLimits(limits).map(({ id }) => id);
    expect(ids([full5h, fullWeekly])).toEqual(['full weekly', 'full 5h']);
    expect(ids([full5h, fullWeekly, unknown])[0]).toBe('unknown');
    expect(secondLimit([full5h, fullWeekly], fullWeekly)).toBeNull();
  });

  it('names a longer stop beside a full limit, and no calm one', () => {
    const full5h = limit('full 5h', reading(100, 3.5 * H));
    expect(closestLimit([redWeekly, full5h])?.id).toBe('full 5h');
    expect(secondLimit([full5h, redWeekly], full5h)).toEqual({
      limit: redWeekly,
      words: 'also full in\u00a09h\u00a056m',
    });
    const calmWeekly = limit('calm weekly', weekly(20, 0.6 * WEEK));
    expect(secondLimit([full5h, calmWeekly], full5h)).toBeNull();
  });

  it('names nothing beside a limit that does not fill', () => {
    const lasts = limit('lasts', reading(10, 4 * H));
    const stale = limit('stale', reading(99, H, { state: 'stale' }));
    const limits = [lasts, stale];
    expect(secondLimit(limits, closestLimit(limits))).toBeNull();
    expect(secondLimit([lasts], null)).toBeNull();
  });
});
