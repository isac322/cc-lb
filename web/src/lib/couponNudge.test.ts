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

  it('recommends a reset only when a cleared window is full with a long wait', () => {
    const coupons = ember([grant({})]);
    const limited = deriveCouponNudge(coupons, [window({})], NOW);
    expect(limited.kind).toBe('limit');
    // A natural reset inside the hour is left to happen on its own.
    const soon = deriveCouponNudge(
      coupons,
      [window({ resets_at_unix_secs: (NOW + 30 * 60_000) / 1000 })],
      NOW,
    );
    expect(soon.kind).not.toBe('limit');
    // Stale or partial utilization never produces usage advice.
    const stale = deriveCouponNudge(coupons, [window({ state: 'stale' })], NOW);
    expect(stale.kind).not.toBe('limit');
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

  it('nudges limit for Fable grants when Weekly is full and Weekly (Fable) has usage', () => {
    const fableGrant = grant({
      id: 'fable',
      type: 'full',
      gives_back_weekly: true,
      clears: ['7d_overage_included'],
    });
    const weeklyWindows = [
      window({ window: '7d', utilization: 1 }),
      window({ window: '7d_fable', utilization: 0.41 }),
    ];
    const limitNudge = deriveCouponNudge(
      ember([fableGrant]),
      weeklyWindows,
      NOW,
    );
    expect(limitNudge.kind).toBe('limit');
    expect(limitNudge.detail).toContain(
      'Fable reset restores its Fable portion',
    );

    const zeroBucket = deriveCouponNudge(
      ember([fableGrant]),
      [
        window({ window: '7d', utilization: 1 }),
        window({ window: '7d_fable', utilization: 0 }),
      ],
      NOW,
    );
    expect(zeroBucket.kind).toBe('quiet');

    const fiveHourFull = deriveCouponNudge(
      ember([fableGrant]),
      [window({ window: '5h', utilization: 1 })],
      NOW,
    );
    expect(fiveHourFull.kind).toBe('limit');
    expect(fiveHourFull.detail).toContain('5-hour');

    // Direct weekly reset wording wins when both Fable and Weekly grants exist.
    const weeklyGrant = grant({
      id: 'weekly',
      type: 'weekly',
      clears: ['7d', '7d_overage_included'],
    });
    const bothNudge = deriveCouponNudge(
      ember([fableGrant, weeklyGrant]),
      weeklyWindows,
      NOW,
    );
    expect(bothNudge.kind).toBe('limit');
    expect(bothNudge.detail).toContain('a reset clears it now.');
  });

  it('does not nudge limit for Fable when Weekly is below 100% even if Weekly (Fable) is 100%', () => {
    const fableGrant = grant({
      id: 'fable',
      type: 'full',
      gives_back_weekly: true,
      clears: ['7d_overage_included'],
    });
    const partialWeekly = deriveCouponNudge(
      ember([fableGrant]),
      [
        window({ window: '7d', utilization: 0.2 }),
        window({ window: '7d_fable', utilization: 1 }),
      ],
      NOW,
    );
    expect(partialWeekly.kind).toBe('quiet');

    const fullWeeklyAndBucket = deriveCouponNudge(
      ember([fableGrant]),
      [
        window({ window: '7d', utilization: 1 }),
        window({ window: '7d_fable', utilization: 1 }),
      ],
      NOW,
    );
    expect(fullWeeklyAndBucket.kind).toBe('limit');
    expect(fullWeeklyAndBucket.detail).toContain(
      'Fable reset restores its Fable portion',
    );
  });

  it('derives limit and expiry nudges for OpenAI codex_rate_limits coupons', () => {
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
      eligible = true,
      reason = null as string | null,
    } = {}): CedarEmberLimitResets => {
      const response: LimitResetsResponse = {
        provider: 'openai',
        account_id: 'acc-1',
        organization_id: null,
        cedar_ember: null,
        openai: {
          available_count: 1,
          manual_redemption: {
            eligible,
            reason,
            windows,
          },
          credits: [
            {
              id: 'credit-1',
              reset_type: 'codex_rate_limits',
              status: 'available',
              is_supported_by_plan: true,
              granted_at: '2026-09-01T00:00:00Z',
              expires_at: expiresAt,
              title: 'Full reset',
              description: null,
            },
          ],
        },
      };
      return couponInventory(response)!;
    };

    const fullWeekly = deriveCouponNudge(makeOpenAI(), [], NOW);
    expect(fullWeekly.kind).toBe('limit');
    expect(fullWeekly.detail).toContain('Weekly');

    // Natural reset inside 1 hour suppresses the limit nudge.
    const resetsSoon = deriveCouponNudge(
      makeOpenAI({
        windows: [
          {
            window: '5h',
            used_percent: 100,
            resets_at_unix_secs: nowSecs + 1800,
            duration_seconds: 18000,
          },
        ],
      }),
      [],
      NOW,
    );
    expect(resetsSoon.kind).toBe('quiet');

    // Fresh /latest windows take precedence over manual_redemption snapshots.
    const freshOverride = deriveCouponNudge(
      makeOpenAI({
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
          utilization: 1,
          resets_at_unix_secs: nowSecs + 5 * 3600,
        }),
      ],
      NOW,
    );
    expect(freshOverride.kind).toBe('limit');

    const freshReset = deriveCouponNudge(
      makeOpenAI(),
      [
        window({
          window: '7d',
          utilization: 0,
          resets_at_unix_secs: nowSecs + 5 * 3600,
        }),
      ],
      NOW,
    );
    expect(freshReset.kind).toBe('quiet');

    const staleLatest = deriveCouponNudge(
      makeOpenAI(),
      [window({ window: '7d', state: 'stale', utilization: 1 })],
      NOW,
    );
    expect(staleLatest.kind).toBe('quiet');

    // Monthly windows absent from /latest still nudge when manual_redemption reports 100%.
    const monthlyFull = deriveCouponNudge(
      makeOpenAI({
        windows: [
          {
            window: 'monthly',
            used_percent: 100,
            resets_at_unix_secs: nowSecs + 5 * 3600,
            duration_seconds: 2592000,
          },
        ],
      }),
      [],
      NOW,
    );
    expect(monthlyFull.kind).toBe('limit');
    expect(monthlyFull.detail).toContain('Monthly');

    // Expiry inside 24h surfaces as 'expiry' alone, or orthogonal expiresSoonAt on 'limit'.
    const soonIso = new Date(NOW + 6 * HOUR).toISOString();
    const expiryOnly = deriveCouponNudge(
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
    expect(expiryOnly.kind).toBe('expiry');
    expect(expiryOnly.expiresSoonAt).toBe(Date.parse(soonIso));

    const limitAndExpiry = deriveCouponNudge(
      makeOpenAI({ expiresAt: soonIso }),
      [],
      NOW,
    );
    expect(limitAndExpiry.kind).toBe('limit');
    expect(limitAndExpiry.expiresSoonAt).toBe(Date.parse(soonIso));

    // Below 20% usage is blocked by manual_usage_not_needed -> usableCount 0, quiet.
    const lowUsage = deriveCouponNudge(
      makeOpenAI({
        eligible: false,
        reason: 'below_redemption_threshold',
        windows: [
          {
            window: '7d',
            used_percent: 10,
            resets_at_unix_secs: nowSecs + 4 * 3600,
            duration_seconds: 604800,
          },
        ],
      }),
      [],
      NOW,
    );
    expect(lowUsage.usableCount).toBe(0);
    expect(lowUsage.kind).toBe('quiet');
  });
});
