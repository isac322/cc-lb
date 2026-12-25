import { describe, expect, it } from 'vitest';
import { deriveCouponNudge, type NudgeQuotaWindow } from './couponNudge';
import { couponInventory } from './couponPresentation';
import type {
  CedarEmberLimitResets,
  LimitResetGrant,
  LimitResetsResponse,
  OpenAIManualResetWindow,
} from './limitResets';

const NOW = Date.parse('2026-09-24T12:00:00Z');
const HOUR = 3_600_000;

function grant(overrides: Partial<LimitResetGrant>): LimitResetGrant {
  return {
    id: 'g1',
    label: 'Coupon',
    type: null,
    gives_back_weekly: null,
    unavailable_reason: null,
    resets_total: 1,
    resets_left: 1,
    starts_at: '2026-09-01T00:00:00Z',
    ends_at: '2026-10-01T00:00:00Z',
    clears: ['5h'],
    paused: false,
    usable_now: true,
    use_requires_limit: false,
    percent_used: {},
    blocking: [],
    ...overrides,
  };
}

function ember(
  grants: LimitResetGrant[],
  overrides: Partial<CedarEmberLimitResets> = {},
): CedarEmberLimitResets {
  return {
    eligible: true,
    ineligible_reason: null,
    at_limit: false,
    grants,
    next_grant_id: null,
    weekly_resets_at: null,
    cooldown_until: null,
    ...overrides,
  };
}

function window(overrides: Partial<NudgeQuotaWindow>): NudgeQuotaWindow {
  return {
    window: '5h',
    utilization: 1,
    state: 'fresh',
    resets_at_unix_secs: (NOW + 4 * HOUR) / 1000,
    ...overrides,
  };
}

describe('deriveCouponNudge', () => {
  it('counts a grant with no provider start date as active', () => {
    const nudge = deriveCouponNudge(
      ember([grant({ starts_at: null })]),
      [],
      NOW,
    );
    expect(nudge.activeCount).toBe(1);
    expect(nudge.usableCount).toBe(1);
  });

  it('treats a grant with no expiry as active but never expiring soon', () => {
    const nudge = deriveCouponNudge(ember([grant({ ends_at: null })]), [], NOW);
    expect(nudge.activeCount).toBe(1);
    expect(nudge.earliestExpiry).toBeNull();
    expect(nudge.expiresSoonAt).toBeNull();
    expect(nudge.kind).toBe('quiet');
  });

  it('excludes expired and depleted grants from the active count', () => {
    const nudge = deriveCouponNudge(
      ember([
        grant({ id: 'gone', ends_at: '2026-09-20T00:00:00Z' }),
        grant({ id: 'spent', resets_left: 0 }),
        grant({ id: 'live' }),
      ]),
      [],
      NOW,
    );
    expect(nudge.activeGrants.map((g) => g.id)).toEqual(['live']);
  });

  it('picks the soonest-expiring usable grant for the expiry hint', () => {
    const soon = '2026-09-24T20:00:00Z';
    const nudge = deriveCouponNudge(
      ember([
        grant({ id: 'later', ends_at: '2026-09-26T00:00:00Z' }),
        grant({ id: 'sooner', ends_at: soon }),
      ]),
      [],
      NOW,
    );
    expect(nudge.earliestExpiry).toBe(soon);
    expect(nudge.expiresSoonAt).toBe(Date.parse(soon));
    expect(nudge.kind).toBe('expiry');
  });

  it('keeps 100% windows quiet when the coupon outlives the natural reset by more than 24h', () => {
    const coupons = ember([grant({})]);
    const comfortable = deriveCouponNudge(coupons, [window({})], NOW);
    expect(comfortable.kind).toBe('quiet');
    expect(comfortable.expiresSoonAt).toBeNull();
  });

  it('nudges expiry when ends_at is on or before the natural reset of a covered window', () => {
    const resetUnix = (NOW + 5 * 24 * HOUR) / 1000;
    const beforeResetIso = new Date(NOW + 48 * HOUR).toISOString();
    const coupons = ember([grant({ ends_at: beforeResetIso })]);

    const nudge = deriveCouponNudge(
      coupons,
      [window({ window: '5h', resets_at_unix_secs: resetUnix })],
      NOW,
    );
    expect(nudge.kind).toBe('expiry');
    expect(nudge.label).toBe('Expires before the limits reset');
    expect(nudge.detail).toContain('before the limits reset by themselves');
    expect(nudge.expiresSoonAt).toBe(Date.parse(beforeResetIso));

    // Stale reset observations must not trigger a before-reset nudge.
    const stale = deriveCouponNudge(
      coupons,
      [window({ state: 'stale', resets_at_unix_secs: resetUnix })],
      NOW,
    );
    expect(stale.kind).toBe('quiet');

    // Weekly grants fall back to cedar_ember.weekly_resets_at unless 7d is absent.
    const weeklyFallback = deriveCouponNudge(
      ember([grant({ clears: ['7d'], ends_at: beforeResetIso })], {
        weekly_resets_at: new Date(NOW + 5 * 24 * HOUR).toISOString(),
      }),
      [],
      NOW,
    );
    expect(weeklyFallback.kind).toBe('expiry');
    expect(weeklyFallback.label).toBe('Expires before the limits reset');

    const absentWeekly = deriveCouponNudge(
      ember([grant({ clears: ['7d'], ends_at: beforeResetIso })], {
        weekly_resets_at: new Date(NOW + 5 * 24 * HOUR).toISOString(),
      }),
      [window({ window: '7d', state: 'absent', resets_at_unix_secs: null })],
      NOW,
    );
    expect(absentWeekly.kind).toBe('quiet');
  });

  it('suppresses usability while the account is on cooldown', () => {
    const nudge = deriveCouponNudge(
      ember([grant({})], {
        cooldown_until: '2026-09-24T13:00:00Z',
      }),
      [window({})],
      NOW,
    );
    expect(nudge.usableCount).toBe(0);
    expect(nudge.kind).toBe('quiet');
  });

  it('nudges expiry before weekly reset for Fable grants regardless of usage', () => {
    const beforeResetIso = new Date(NOW + 48 * HOUR).toISOString();
    const fableGrant = grant({
      id: 'fable',
      type: 'full',
      gives_back_weekly: true,
      clears: ['7d_overage_included'],
      ends_at: beforeResetIso,
    });
    const weeklyWindows = [
      window({
        window: '7d',
        utilization: 0.2,
        resets_at_unix_secs: (NOW + 5 * 24 * HOUR) / 1000,
      }),
      window({
        window: '7d_fable',
        utilization: 0.1,
        resets_at_unix_secs: (NOW + 5 * 24 * HOUR) / 1000,
      }),
    ];
    const nudge = deriveCouponNudge(ember([fableGrant]), weeklyWindows, NOW);
    expect(nudge.kind).toBe('expiry');
    expect(nudge.label).toBe('Expires before the limits reset');

    const comfortableFable = grant({
      ...fableGrant,
      ends_at: '2026-10-05T00:00:00Z',
    });
    expect(
      deriveCouponNudge(ember([comfortableFable]), weeklyWindows, NOW).kind,
    ).toBe('quiet');
  });

  it('does not count or highlight an OpenAI credit until its grant time', () => {
    const grantedAt = NOW + HOUR;
    const expiresAt = NOW + 2 * HOUR;
    const inventory = couponInventory({
      provider: 'openai',
      account_id: 'acc-1',
      organization_id: null,
      cedar_ember: null,
      openai: {
        available_count: 1,
        credits: [
          {
            id: 'credit-1',
            reset_type: 'codex_rate_limits',
            status: 'available',
            is_supported_by_plan: true,
            granted_at: new Date(grantedAt).toISOString(),
            expires_at: new Date(expiresAt).toISOString(),
            title: null,
            description: null,
          },
        ],
      },
    });
    expect(deriveCouponNudge(inventory ?? undefined, [], NOW)).toMatchObject({
      activeCount: 0,
      usableCount: 0,
      kind: 'quiet',
      expiresSoonAt: null,
    });
    expect(
      deriveCouponNudge(inventory ?? undefined, [], grantedAt),
    ).toMatchObject({
      activeCount: 1,
      usableCount: 1,
      kind: 'expiry',
      expiresSoonAt: expiresAt,
    });
  });

  it('derives 24h and before-reset expiry nudges for OpenAI codex_rate_limits coupons', () => {
    const nowSecs = NOW / 1000;
    const makeOpenAI = ({
      expiresAt = new Date(NOW + 7 * 24 * HOUR).toISOString(),
      windows = [
        {
          window: '7d',
          used_percent: 100,
          resets_at_unix_secs: nowSecs + 4 * 3600,
          duration_seconds: 604800,
        },
      ] as OpenAIManualResetWindow[],
      otherExpiries = [] as string[],
    } = {}): CedarEmberLimitResets => {
      const response: LimitResetsResponse = {
        provider: 'openai',
        account_id: 'acc-1',
        organization_id: null,
        cedar_ember: null,
        openai: {
          available_count: 1 + otherExpiries.length,
          manual_redemption: { windows },
          credits: [expiresAt, ...otherExpiries].map((expiry, index) => ({
            id: `credit-${index}`,
            reset_type: 'codex_rate_limits',
            status: 'available',
            is_supported_by_plan: true,
            granted_at: '2026-09-01T00:00:00Z',
            expires_at: expiry,
            title: 'Full reset',
            description: null,
          })),
        },
      };
      return couponInventory(response)!;
    };

    // Full 7d window with comfortable coupon expiry stays quiet (no waste risk).
    expect(deriveCouponNudge(makeOpenAI(), [], NOW).kind).toBe('quiet');

    // An at-risk credit expiring exactly at a covered reset (>24h away) is
    // highlighted without implying that its longer-lived sibling also expires.
    const beforeResetIso = new Date(NOW + 48 * HOUR).toISOString();
    const beforeReset = deriveCouponNudge(
      makeOpenAI({
        expiresAt: beforeResetIso,
        otherExpiries: [new Date(NOW + 7 * 24 * HOUR).toISOString()],
        windows: [
          {
            window: '7d',
            used_percent: 0,
            resets_at_unix_secs: Date.parse(beforeResetIso) / 1000,
            duration_seconds: 604800,
          },
        ],
      }),
      [],
      NOW,
    );
    expect(beforeReset.kind).toBe('expiry');
    expect(beforeReset.label).toBe('Expires before the limits reset');
    expect(beforeReset.usableCount).toBe(2);
    expect(beforeReset.expiresSoonAt).toBe(Date.parse(beforeResetIso));
    expect(beforeReset.detail).toContain('earliest limit reset');

    // Fresh /latest reset time takes precedence over manual_redemption snapshots.
    const freshOverride = deriveCouponNudge(
      makeOpenAI({
        expiresAt: beforeResetIso,
        windows: [
          {
            window: '7d',
            used_percent: 80,
            resets_at_unix_secs: nowSecs + 4 * 3600,
            duration_seconds: 604800,
          },
        ],
      }),
      [
        window({
          window: '7d',
          utilization: 0.4,
          resets_at_unix_secs: nowSecs + 5 * 24 * 3600,
        }),
      ],
      NOW,
    );
    expect(freshOverride.kind).toBe('expiry');

    const staleLatest = deriveCouponNudge(
      makeOpenAI({ expiresAt: beforeResetIso }),
      [
        window({
          window: '7d',
          state: 'stale',
          utilization: 1,
          resets_at_unix_secs: nowSecs + 5 * 24 * 3600,
        }),
      ],
      NOW,
    );
    expect(staleLatest.kind).toBe('quiet');

    // Monthly windows absent from /latest use manual_redemption reset time.
    const monthlyBeforeReset = deriveCouponNudge(
      makeOpenAI({
        expiresAt: beforeResetIso,
        windows: [
          {
            window: 'monthly',
            used_percent: 40,
            resets_at_unix_secs: nowSecs + 10 * 24 * 3600,
            duration_seconds: 2592000,
          },
        ],
      }),
      [],
      NOW,
    );
    expect(monthlyBeforeReset.kind).toBe('expiry');

    // Expiry inside 24h surfaces as 'expiry' with 'Limit reset expires soon'.
    const soonIso = new Date(NOW + 6 * HOUR).toISOString();
    const expiry24h = deriveCouponNudge(
      makeOpenAI({
        expiresAt: soonIso,
        windows: [
          {
            window: '7d',
            used_percent: 45,
            resets_at_unix_secs: nowSecs + 4 * 3600,
            duration_seconds: 604800,
          },
        ],
      }),
      [],
      NOW,
    );
    expect(expiry24h.kind).toBe('expiry');
    expect(expiry24h.label).toBe('Limit reset expires soon');
    expect(expiry24h.expiresSoonAt).toBe(Date.parse(soonIso));

    for (const usage of [10, 20, null]) {
      const lowOrUnknownUsage = deriveCouponNudge(
        makeOpenAI({
          expiresAt: soonIso,
          windows: [
            {
              window: '7d',
              used_percent: usage,
              resets_at_unix_secs: null,
              duration_seconds: 604800,
            },
          ],
        }),
        [window({ state: 'stale', utilization: 0 })],
        NOW,
      );
      expect(lowOrUnknownUsage.usableCount).toBe(1);
      expect(lowOrUnknownUsage.expiresSoonAt).toBe(Date.parse(soonIso));
    }
    expect(
      deriveCouponNudge(
        makeOpenAI({ expiresAt: soonIso, windows: [] }),
        [],
        NOW,
      ).kind,
    ).toBe('expiry');
  });
});
