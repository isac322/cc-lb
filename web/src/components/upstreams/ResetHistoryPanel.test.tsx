import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../lib/api';
import { deriveCouponNudge } from '../../lib/couponNudge';
import { couponInventory } from '../../lib/couponPresentation';
import {
  type LimitResetHistoryItem,
  type LimitResetHistoryResponse,
  type LimitResetsResponse,
  useClaimLimitReset,
  useLimitResetHistory,
} from '../../lib/limitResets';
import {
  failedQuery,
  idleMutation,
  pendingQuery,
  successQuery,
} from '../../lib/test-utils/hook-results';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import { makeOauthUpstream } from '../../lib/test-utils/warmup-fixtures';
import { type CouponNudgeState, useCouponNudge } from './CouponNudge';
import { LimitResetAction } from './LimitResetAction';
import { ResetHistoryPanel } from './ResetHistoryPanel';

vi.mock('../../lib/limitResets', async () => {
  const actual = await vi.importActual<Record<string, unknown>>(
    '../../lib/limitResets',
  );
  return {
    ...actual,
    useLimitResetHistory: vi.fn(),
    useClaimLimitReset: vi.fn(),
    loadPendingLimitResetOp: vi.fn(() => null),
  };
});
vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

vi.mock('./CouponNudge', async () => {
  const actual =
    await vi.importActual<Record<string, unknown>>('./CouponNudge');
  return { ...actual, useCouponNudge: vi.fn() };
});
vi.mock('../ui/RelativeTime', () => ({
  RelativeTime: ({ ts }: { ts: number }) => (
    <time>{new Date(ts).toISOString()}</time>
  ),
}));

function attempt(
  overrides: Partial<LimitResetHistoryItem> = {},
): LimitResetHistoryItem {
  return {
    id: 'audit-row',
    recorded_at_unix_millis: Date.parse('2026-11-12T12:00:00Z'),
    upstream_id: 'upstream-a',
    provider: 'anthropic',
    coupon_type: 'weekly',
    gives_back_weekly: false,
    result: 'reset',
    usage_refresh: 'refreshed',
    request_id: null,
    cleared: ['7d'],
    windows_reset: null,
    ...overrides,
  };
}

function setHistory(
  data: LimitResetHistoryResponse | undefined,
  error: Error | null = null,
) {
  vi.mocked(useLimitResetHistory).mockReturnValue(
    error
      ? failedQuery<LimitResetHistoryResponse>(error)
      : data
        ? successQuery(data)
        : pendingQuery<LimitResetHistoryResponse>(),
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  setHistory({ items: [], has_more: false, limit: 100 });
});
afterEach(cleanup);

describe('recorded reset activity', () => {
  it('shows an uncertain legacy attempt without claiming consumption or offering a retry', () => {
    setHistory({
      items: [
        attempt({
          result: 'unknown',
          provider: null,
          coupon_type: null,
          usage_refresh: null,
        }),
      ],
      has_more: false,
      limit: 100,
    });
    render(
      <ResetHistoryPanel provider="anthropic" upstreamId="upstream-a" open />,
    );
    expect(screen.getByText('Not confirmed')).toBeDefined();
    expect(screen.queryByText('Reset')).toBeNull();
    expect(
      screen.queryByRole('button', { name: /limit reset|Retry/ }),
    ).toBeNull();
    expect(screen.getByText('2026-11-12T12:00:00.000Z')).toBeDefined();
  });

  it('keeps consumption success distinct from a failed usage refresh', () => {
    setHistory({
      items: [attempt({ usage_refresh: 'failed' })],
      has_more: false,
      limit: 100,
    });
    render(
      <ResetHistoryPanel provider="anthropic" upstreamId="upstream-a" open />,
    );
    expect(screen.getByText('Reset')).toBeDefined();
    expect(screen.queryByText('Not confirmed')).toBeNull();
  });

  it('distinguishes already-applied and not-needed outcomes from a new consumption', () => {
    setHistory({
      items: [
        attempt({ id: 'already', result: 'already_used' }),
        attempt({ id: 'not-needed', result: 'not_limited' }),
      ],
      has_more: false,
      limit: 100,
    });
    render(
      <ResetHistoryPanel provider="anthropic" upstreamId="upstream-a" open />,
    );
    const rows = screen.getAllByRole('listitem');
    expect(
      within(rows[0]).getByText(/no other limit reset spent/),
    ).toBeDefined();
    expect(within(rows[1]).getByText(/no limit reset spent/)).toBeDefined();
    expect(screen.queryByText('Reset')).toBeNull();
  });

  it('shows the recorded-attempt empty state instead of inventory or granted credits', () => {
    render(
      <ResetHistoryPanel provider="anthropic" upstreamId="upstream-a" open />,
    );
    expect(screen.getByText('No reset recorded')).toBeDefined();
    expect(screen.queryByRole('list')).toBeNull();
  });

  it('does not enable the history query while closed', () => {
    render(
      <ResetHistoryPanel
        provider="anthropic"
        upstreamId="upstream-a"
        open={false}
      />,
    );
    expect(useLimitResetHistory).toHaveBeenCalledWith('upstream-a', false, 100);
  });

  it('reports loading and permission failure without presenting an empty ledger', () => {
    setHistory(undefined);
    const view = render(
      <ResetHistoryPanel provider="anthropic" upstreamId="upstream-a" open />,
    );
    expect(
      screen.getByRole('status', { name: 'Loading past limit resets' }),
    ).toBeDefined();
    expect(screen.queryByText('No reset recorded')).toBeNull();
    setHistory(undefined, new ApiError(403, 'forbidden', null, 'Forbidden'));
    view.rerender(
      <ResetHistoryPanel provider="anthropic" upstreamId="upstream-a" open />,
    );
    expect(screen.getByText('Permission required')).toBeDefined();
    expect(screen.queryByText('No reset recorded')).toBeNull();
  });

  it('expands the real recent-history bound up to 1000, then states the limit honestly', () => {
    vi.mocked(useLimitResetHistory).mockImplementation(
      (_upstreamId, _enabled, limit = 100) =>
        successQuery({ items: [attempt()], has_more: true, limit }),
    );
    render(
      <ResetHistoryPanel provider="anthropic" upstreamId="upstream-a" open />,
    );
    for (let limit = 200; limit <= 1000; limit += 100) {
      fireEvent.click(
        screen.getByRole('button', { name: 'Load older resets' }),
      );
      expect(useLimitResetHistory).toHaveBeenLastCalledWith(
        'upstream-a',
        true,
        limit,
      );
    }
    expect(
      screen.queryByRole('button', { name: 'Load older resets' }),
    ).toBeNull();
    expect(screen.getByText(/latest 1,000 attempts/)).toBeDefined();
  });
});

describe('reset activity entry availability', () => {
  it('opens recorded history without credentials and never dispatches a coupon claim', async () => {
    const mutate = vi.fn();
    vi.mocked(useClaimLimitReset).mockReturnValue(idleMutation({ mutate }));
    const state: CouponNudgeState = {
      resetsQ: pendingQuery<LimitResetsResponse>(),
      nowMs: Date.now(),
      suppressed: true,
      nudge: null,
      derived: null,
      claimInFlight: false,
    };
    vi.mocked(useCouponNudge).mockReturnValue(state);
    render(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored={false}
      />,
    );
    const entry = screen.getByRole('button', { name: 'Past limit resets' });
    expect((entry as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(entry);
    expect(
      await screen.findByRole('dialog', { name: 'Past limit resets' }),
    ).toBeDefined();
    expect(useLimitResetHistory).toHaveBeenLastCalledWith('oauth-1', true, 100);
    expect(screen.getByText('No reset recorded')).toBeDefined();
    expect(mutate).not.toHaveBeenCalled();
  });

  it('keeps recorded history reachable while the provider inventory is loading', async () => {
    const mutate = vi.fn();
    vi.mocked(useClaimLimitReset).mockReturnValue(idleMutation({ mutate }));
    const state: CouponNudgeState = {
      resetsQ: pendingQuery<LimitResetsResponse>(),
      nowMs: Date.now(),
      suppressed: true,
      nudge: null,
      derived: null,
      claimInFlight: false,
    };
    vi.mocked(useCouponNudge).mockReturnValue(state);
    render(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        renderTrigger={({ onClick, disabled, loading }) => (
          <button
            type="button"
            disabled={disabled || loading}
            onClick={onClick}
          >
            Coupons
          </button>
        )}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Coupons' }));
    expect(
      await screen.findByRole('dialog', { name: 'Past limit resets' }),
    ).toBeDefined();
    expect(
      screen.queryByRole('button', { name: 'Use a limit reset' }),
    ).toBeNull();
    expect(
      screen.queryByRole('alertdialog', {
        name: 'Use a limit reset on my-prod-oauth?',
      }),
    ).toBeNull();
    expect(mutate).not.toHaveBeenCalled();
  });
});

describe('manual native coupon availability', () => {
  it.each([
    {
      used: 10,
      failedRefresh: false,
      observed: true,
      coverageUnreported: false,
      sibling: 'none',
    },
    {
      used: 20,
      failedRefresh: false,
      observed: true,
      coverageUnreported: false,
      sibling: 'none',
    },
    {
      used: 20.001,
      failedRefresh: false,
      observed: true,
      coverageUnreported: false,
      sibling: 'none',
    },
    {
      used: 21,
      failedRefresh: true,
      observed: true,
      coverageUnreported: false,
      sibling: 'none',
    },
    {
      used: 21,
      failedRefresh: true,
      observed: true,
      coverageUnreported: false,
      sibling: 'positive-entry',
    },
    {
      used: 21,
      failedRefresh: false,
      observed: false,
      coverageUnreported: false,
      sibling: 'none',
    },
    {
      used: 21,
      failedRefresh: false,
      observed: true,
      coverageUnreported: true,
      sibling: 'none',
    },
    {
      used: 21,
      failedRefresh: false,
      observed: true,
      coverageUnreported: false,
      sibling: 'missing',
    },
    {
      used: 21,
      failedRefresh: false,
      observed: true,
      coverageUnreported: false,
      sibling: 'stale',
    },
  ])(
    'uses inventory availability for $used used, failed refresh $failedRefresh, observed $observed, unknown coverage $coverageUnreported, sibling $sibling',
    ({ used, failedRefresh, observed, coverageUnreported, sibling }) => {
      const mutate = vi.fn();
      vi.mocked(useClaimLimitReset).mockReturnValue(idleMutation({ mutate }));
      const data: LimitResetsResponse = {
        provider: 'openai',
        account_id: 'native-account',
        organization_id: null,
        cedar_ember: null,
        openai: {
          available_count: 1,
          credits: [
            {
              id: 'native-credit',
              reset_type: 'codex_rate_limits',
              status: 'available',
              is_supported_by_plan: true,
              granted_at: null,
              expires_at: null,
              title: null,
              description: null,
            },
          ],
          manual_redemption: observed
            ? {
                eligible: used > 20 && !coverageUnreported,
                reason: coverageUnreported
                  ? 'coverage_unreported'
                  : used > 20
                    ? null
                    : 'below_redemption_threshold',
                windows: coverageUnreported
                  ? []
                  : [
                      {
                        window: '7d',
                        used_percent: used,
                        resets_at_unix_secs: null,
                        duration_seconds: 604800,
                      },
                      ...(sibling === 'stale'
                        ? [
                            {
                              window: '5h' as const,
                              used_percent: null,
                              resets_at_unix_secs: null,
                              duration_seconds: 18000,
                            },
                          ]
                        : []),
                    ],
              }
            : null,
        },
      };
      const inventory = couponInventory(data);
      const failure = failedQuery<LimitResetsResponse>(
        new ApiError(503, null, null, 'Usage refresh unavailable'),
      );
      if (!failure.isError) throw new Error('Expected a failed query fixture');
      const state: CouponNudgeState = {
        resetsQ: failedRefresh
          ? { ...failure, data, isLoadingError: false, isRefetchError: true }
          : successQuery(data),
        nowMs: Date.now(),
        suppressed: true,
        nudge: null,
        derived: deriveCouponNudge(inventory ?? undefined, [], Date.now()),
        claimInFlight: false,
      };
      vi.mocked(useCouponNudge).mockReturnValue(state);
      render(
        <LimitResetAction
          upstream={makeOauthUpstream({ kind: 'openai_oauth' })}
          credentialsStored
          defaultOpen
          initialOwnedCount={sibling === 'positive-entry' ? 1 : undefined}
        />,
      );
      if (failedRefresh && sibling !== 'positive-entry') {
        expect(
          screen.getByRole('dialog', { name: 'Past limit resets' }),
        ).toBeDefined();
        expect(
          screen.getByText('Could not check whether limit resets are left.'),
        ).toBeDefined();
        expect(
          screen.queryByRole('button', { name: 'Use 1 limit reset' }),
        ).toBeNull();
        expect(
          screen.queryByRole('button', { name: 'Use a limit reset' }),
        ).toBeNull();
        expect(mutate).not.toHaveBeenCalled();
        return;
      }
      const useCoupon = screen.getByRole('button', {
        name: 'Use 1 limit reset',
      });
      const enabled = !failedRefresh;
      expect((useCoupon as HTMLButtonElement).disabled).toBe(!enabled);
      if (!enabled) fireEvent.click(useCoupon);
      expect(mutate).not.toHaveBeenCalled();
      if (failedRefresh) {
        expect(
          screen.getByRole('alertdialog', {
            name: 'Use a limit reset on my-prod-oauth?',
          }),
        ).toBeDefined();
        expect(
          screen.getByText('Could not load the limit resets'),
        ).toBeDefined();
        expect(screen.queryByText(/21% used/)).toBeNull();
      }
      if (coverageUnreported) {
        expect(screen.queryByText('Weekly limit')).toBeNull();
        expect(
          screen.queryByText(/not supported by the current plan/),
        ).toBeNull();
      }
      if (sibling === 'stale') {
        expect((useCoupon as HTMLButtonElement).disabled).toBe(false);
        expect(screen.getByText('No reading')).toBeDefined();
        expect(screen.getByText('5-hour limit')).toBeDefined();
      }
      if (sibling === 'missing') {
        expect((useCoupon as HTMLButtonElement).disabled).toBe(false);
        expect(screen.queryByText('5-hour limit')).toBeNull();
      }
    },
  );
});
