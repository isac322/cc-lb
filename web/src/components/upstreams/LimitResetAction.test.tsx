import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../lib/api';
import { deriveCouponNudge } from '../../lib/couponNudge';
import {
  type CouponQuotaWindow,
  couponInventory,
} from '../../lib/couponPresentation';
import {
  type LimitResetGrant,
  type LimitResetsResponse,
  loadPendingLimitResetOp,
  useClaimLimitReset,
  useLimitResetHistory,
} from '../../lib/limitResets';
import {
  failedQuery,
  idleMutation,
  pendingQuery,
  successQuery,
} from '../../lib/test-utils/hook-results';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import { makeOauthUpstream } from '../../lib/test-utils/warmup-fixtures';
import { type CouponNudgeState, useCouponNudge } from './CouponNudge';
import { LimitResetAction } from './LimitResetAction';

vi.mock('../../lib/limitResets', async () => ({
  ...(await vi.importActual<Record<string, unknown>>('../../lib/limitResets')),
  useClaimLimitReset: vi.fn(),
  useLimitResetHistory: vi.fn(),
  loadPendingLimitResetOp: vi.fn(),
  savePendingLimitResetOp: vi.fn(),
}));
vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

vi.mock('./CouponNudge', async () => ({
  ...(await vi.importActual<Record<string, unknown>>('./CouponNudge')),
  useCouponNudge: vi.fn(),
}));
vi.mock('../ui/RelativeTime', () => ({
  RelativeTime: ({ ts }: { ts: number | Date }) => (
    <time>{(ts instanceof Date ? ts : new Date(ts)).toISOString()}</time>
  ),
  ResetCountdown: () => <span>Natural reset</span>,
}));
const NOW = Date.parse('2026-11-20T12:00:00Z');
const HOUR = 3600;
const mutate = vi.fn();
function grant(overrides: Partial<LimitResetGrant> = {}): LimitResetGrant {
  return {
    id: 'credit',
    label: 'Reset',
    type: null,
    gives_back_weekly: false,
    unavailable_reason: null,
    resets_total: 1,
    resets_left: 1,
    starts_at: null,
    ends_at: new Date(NOW + 7 * 86400000).toISOString(),
    clears: ['5h'],
    paused: false,
    usable_now: true,
    use_requires_limit: false,
    percent_used: {},
    blocking: [],
    ...overrides,
  };
}
function inventory(
  provider: 'anthropic' | 'openai',
  grants: LimitResetGrant[] = [grant()],
): LimitResetsResponse {
  return {
    provider,
    account_id: 'account',
    organization_id: provider === 'anthropic' ? 'org' : null,
    cedar_ember:
      provider === 'anthropic'
        ? {
            eligible: true,
            ineligible_reason: null,
            at_limit: null,
            grants,
            next_grant_id: null,
            weekly_resets_at: null,
            cooldown_until: null,
          }
        : null,
    openai:
      provider === 'openai'
        ? {
            available_count: grants.reduce(
              (sum, item) => sum + item.resets_left,
              0,
            ),
            manual_redemption: {
              windows: [
                {
                  window: '7d',
                  used_percent: 80,
                  resets_at_unix_secs: NOW / 1000 + 86400,
                  duration_seconds: 604800,
                },
              ],
            },
            credits: grants.map((item) => ({
              id: item.id,
              reset_type: 'codex_rate_limits',
              status: item.resets_left > 0 ? 'available' : 'redeemed',
              is_supported_by_plan: item.usable_now,
              granted_at: null,
              expires_at: item.ends_at,
              title: null,
              description: null,
            })),
          }
        : null,
  };
}
function quota(used = 25, resetIn = 2 * HOUR): CouponQuotaWindow[] {
  return [
    {
      window: '5h',
      utilization: used / 100,
      state: 'fresh',
      resets_at_unix_secs: NOW / 1000 + resetIn,
    },
  ];
}
function observe(
  data: LimitResetsResponse | undefined,
  windows: CouponQuotaWindow[] = [],
  options: {
    pending?: boolean;
    error?: boolean;
    inFlight?: boolean;
    suppressed?: boolean;
    nowMs?: number;
  } = {},
) {
  let resetsQ =
    data === undefined || options.pending
      ? pendingQuery<LimitResetsResponse>()
      : successQuery(data);
  if (options.error) {
    const failed = failedQuery<LimitResetsResponse>(
      new ApiError(503, null, null, 'Inventory unavailable'),
    );
    if (!failed.isError) throw new Error('Expected a failed query fixture');
    resetsQ =
      data === undefined
        ? failed
        : {
            ...failed,
            data,
            isLoadingError: false,
            isRefetchError: true,
          };
  }
  const nowMs = options.nowMs ?? NOW;
  const derived = deriveCouponNudge(
    couponInventory(data) ?? undefined,
    windows,
    nowMs,
  );
  const suppressed = options.suppressed ?? true;
  const state: CouponNudgeState = {
    resetsQ,
    nowMs,
    suppressed,
    nudge: suppressed ? null : derived,
    derived,
    claimInFlight: options.inFlight ?? false,
  };
  vi.mocked(useCouponNudge).mockReturnValue(state);
}
/** The history drawer or the confirmation, whichever is open. */
const openDialog = () =>
  screen.queryByRole('dialog') ?? screen.queryByRole('alertdialog');

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(loadPendingLimitResetOp).mockReturnValue(null);
  vi.mocked(useClaimLimitReset).mockReturnValue(idleMutation({ mutate }));
  vi.mocked(useLimitResetHistory).mockReturnValue(
    successQuery({ items: [], has_more: false, limit: 100 }),
  );
});
afterEach(cleanup);

for (const provider of ['anthropic', 'openai'] as const) {
  const upstream = makeOauthUpstream({
    kind: provider === 'openai' ? 'openai_oauth' : 'anthropic_oauth',
  });
  describe(`${provider} coupon entry`, () => {
    it.each([
      'zero',
      'expired',
      'depleted',
      'missing',
      'error',
      'disconnected',
    ] as const)('opens History for %s without a POST', async (state) => {
      const data =
        state === 'missing'
          ? { ...inventory(provider), cedar_ember: null, openai: null }
          : inventory(
              provider,
              state === 'zero'
                ? []
                : [
                    grant(
                      state === 'expired'
                        ? { ends_at: new Date(NOW - 1000).toISOString() }
                        : state === 'depleted'
                          ? { resets_left: 0 }
                          : {},
                    ),
                  ],
            );
      if (provider === 'openai' && state === 'expired' && data.openai)
        data.openai.available_count = 0;
      observe(data, [], { error: state === 'error' });
      render(
        <LimitResetAction
          upstream={upstream}
          credentialsStored={state !== 'disconnected'}
          defaultOpen
        />,
      );
      expect(
        await screen.findByRole('dialog', { name: 'Past limit resets' }),
      ).toBeDefined();
      expect(
        screen.queryByRole('button', {
          name: /limit reset$/,
        }),
      ).toBeNull();
      expect(useLimitResetHistory).toHaveBeenCalledWith(upstream.id, true, 100);
      expect(mutate).not.toHaveBeenCalled();
    });

    it('keeps positive but blocked inventory in the confirmation', async () => {
      observe(
        inventory(provider, [
          grant({ usable_now: false, blocking: ['requires_limit'] }),
        ]),
      );
      render(
        <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
      );
      expect(
        await screen.findByRole('alertdialog', {
          name: 'Use a limit reset on my-prod-oauth?',
        }),
      ).toBeDefined();
      expect(
        (
          screen.getByRole('button', {
            name: 'Use 1 limit reset',
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
    });

    it('keeps late credential and inventory discovery on History until explicitly opened', async () => {
      const user = createSdkUser();
      observe(undefined, [], { pending: true });
      const view = render(
        <LimitResetAction
          upstream={upstream}
          credentialsStored={undefined}
          defaultOpen
        />,
      );
      expect(
        screen.getByRole('dialog', { name: 'Past limit resets' }),
      ).toBeDefined();
      expect(
        screen.getByText('Checking whether limit resets are left…'),
      ).toBeDefined();
      expect(
        screen.queryByRole('button', { name: 'Use 1 limit reset' }),
      ).toBeNull();
      observe(inventory(provider, []));
      view.rerender(
        <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
      );
      expect(
        await screen.findByRole('dialog', { name: 'Past limit resets' }),
      ).toBeDefined();
      observe(inventory(provider));
      view.rerender(
        <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
      );
      expect(
        screen.getByRole('dialog', { name: 'Past limit resets' }),
      ).toBeDefined();
      await user.click(
        screen.getByRole('button', { name: 'Use a limit reset' }),
      );
      expect(
        await screen.findByRole('alertdialog', {
          name: 'Use a limit reset on my-prod-oauth?',
        }),
      ).toBeDefined();
      observe(inventory(provider, []));
      view.rerender(
        <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
      );
      expect(
        screen.getByRole('alertdialog', {
          name: 'Use a limit reset on my-prod-oauth?',
        }),
      ).toBeDefined();
      expect(mutate).not.toHaveBeenCalled();
    });

    it.each([1, 0, null])(
      'uses the clicked table inventory %s before asynchronous queries arrive',
      async (count) => {
        observe(undefined, [], { pending: true });
        render(
          <LimitResetAction
            upstream={upstream}
            credentialsStored={undefined}
            initialOwnedCount={count}
            defaultOpen
          />,
        );
        expect(
          count != null && count > 0
            ? await screen.findByRole('alertdialog', {
                name: 'Use a limit reset on my-prod-oauth?',
              })
            : await screen.findByRole('dialog', { name: 'Past limit resets' }),
        ).toBeDefined();
        expect(mutate).not.toHaveBeenCalled();
      },
    );

    it('prioritizes an unresolved operation over empty or disconnected inventory', async () => {
      const user = createSdkUser();
      vi.mocked(loadPendingLimitResetOp).mockReturnValue({
        upstream_id: upstream.id,
        account_id: 'account',
        organization_id: provider === 'anthropic' ? 'org' : null,
        grant_id: 'credit',
        request_id: 'pending-request',
        started_at_unix_secs: NOW / 1000,
      });
      observe(inventory(provider, []));
      render(
        <LimitResetAction
          upstream={upstream}
          credentialsStored={false}
          initialOwnedCount={0}
          defaultOpen
        />,
      );
      expect(
        await screen.findByRole('alertdialog', {
          name: 'Was a limit reset used on my-prod-oauth?',
        }),
      ).toBeDefined();
      expect(
        screen.queryByRole('button', { name: 'Use 1 limit reset' }),
      ).toBeNull();
      await user.click(
        screen.getByRole('button', { name: 'Past limit resets' }),
      );
      expect(
        await screen.findByRole('dialog', { name: 'Past limit resets' }),
      ).toBeDefined();
      await user.click(
        screen.getByRole('button', { name: 'Review the unconfirmed reset' }),
      );
      expect(
        await screen.findByRole('alertdialog', {
          name: 'Was a limit reset used on my-prod-oauth?',
        }),
      ).toBeDefined();
      expect(mutate).not.toHaveBeenCalled();
    });
  });
}

describe('approved nonblocking guidance', () => {
  it('keeps caution guidance enabled and frozen during a claim', async () => {
    const user = createSdkUser();
    const data = inventory('anthropic');
    const windows = quota(100, 8 * 60);
    observe(data, windows);
    const surface = (observations: CouponQuotaWindow[]) => (
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        defaultOpen
        quotaWindows={observations}
      />
    );
    const view = render(surface(windows));
    const group = await screen.findByRole('status');
    expect(group.getAttribute('data-tone')).toBe('warning');
    const guidance = group.textContent;
    const confirm = screen.getByRole('button', { name: 'Use 1 limit reset' });
    expect((confirm as HTMLButtonElement).disabled).toBe(false);
    await user.click(confirm);
    expect(mutate).toHaveBeenCalledTimes(1);
    observe(inventory('anthropic', []), quota(0), { inFlight: true });
    view.rerender(surface(quota(0)));
    expect(screen.getByRole('status').textContent).toBe(guidance);
    expect(
      screen.getByRole('alertdialog', {
        name: 'Use a limit reset on my-prod-oauth?',
      }),
    ).toBeDefined();
    await user.click(screen.getByRole('button', { name: 'Use 1 limit reset' }));
    expect(mutate).toHaveBeenCalledTimes(1);
  });

  it('updates advice and exact expiry when selecting another type', async () => {
    const user = createSdkUser();
    const { sdk: agent } = user;
    const expiry = new Date(NOW + 10 * 86400000).toISOString();
    const data = inventory('anthropic', [
      grant(),
      grant({ id: 'weekly', type: 'weekly', clears: ['7d'], ends_at: expiry }),
    ]);
    const windows = [
      ...quota(),
      {
        window: '7d',
        utilization: 0,
        state: 'fresh' as const,
        resets_at_unix_secs: NOW / 1000 + 4 * 86400,
      },
    ];
    observe(data, windows);
    render(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        defaultOpen
        quotaWindows={windows}
      />,
    );
    const before = (await screen.findByRole('status')).textContent;
    const trigger = screen.getByRole('combobox', { name: 'What it resets' });
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
    const [couponType] = await agent.query({ kind: 'select' });
    if (!couponType) throw new Error('Expected the SDK coupon selector');
    await agent.act([{ ref: couponType.ref, action: 'setOpen', args: [true] }]);
    expect(trigger.getAttribute('aria-expanded')).toBe('true');
    await user.click(await screen.findByRole('option', { name: /Weekly/ }));
    expect(trigger.textContent).toContain('Weekly');
    expect(screen.getByRole('status').textContent).not.toBe(before);
    expect(screen.getByText(expiry)).toBeDefined();
    expect(
      (
        screen.getByRole('button', {
          name: 'Use 1 limit reset',
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false);
  });

  it('omits redundant guidance on full limits unless the coupon expires before reset', async () => {
    observe(inventory('anthropic'), quota(100, 3 * HOUR));
    const view = render(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        defaultOpen
        quotaWindows={quota(100, 3 * HOUR)}
      />,
    );
    await screen.findByRole('alertdialog', {
      name: 'Use a limit reset on my-prod-oauth?',
    });
    expect(screen.queryByRole('status')).toBeNull();
    expect(
      (
        screen.getByRole('button', {
          name: 'Use 1 limit reset',
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false);

    const expiringGrant = grant({
      ends_at: new Date(NOW + 2 * HOUR).toISOString(),
    });
    observe(inventory('anthropic', [expiringGrant]), quota(100, 48 * HOUR));
    view.rerender(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        defaultOpen
        quotaWindows={quota(100, 48 * HOUR)}
      />,
    );
    const group = await screen.findByRole('status');
    expect(group.getAttribute('data-tone')).toBe('warning');
    expect(group.textContent).toContain('It expires soon');
  });

  it('shows warning expiry guidance when Fable unblocks an expiring full 7d and hides redundant banners otherwise', async () => {
    const fableGrant = grant({
      id: 'fable',
      label: 'Fable launch reset',
      type: 'full',
      gives_back_weekly: true,
      clears: ['7d_overage_included'],
    });
    const fullWeekly: CouponQuotaWindow[] = [
      {
        window: '7d',
        utilization: 1,
        state: 'fresh',
        resets_at_unix_secs: NOW / 1000 + 4 * 86400,
      },
      {
        window: '7d_fable',
        utilization: 0.41,
        state: 'fresh',
        resets_at_unix_secs: NOW / 1000 + 4 * 86400,
      },
    ];
    observe(inventory('anthropic', [fableGrant]), fullWeekly);
    const view = render(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        defaultOpen
        quotaWindows={fullWeekly}
      />,
    );
    await screen.findByRole('alertdialog', {
      name: 'Use a limit reset on my-prod-oauth?',
    });
    expect(screen.queryByRole('status')).toBeNull();

    const expiringFable = grant({
      ...fableGrant,
      ends_at: new Date(NOW + 2 * 86400000).toISOString(),
    });
    observe(inventory('anthropic', [expiringFable]), fullWeekly);
    view.rerender(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        defaultOpen
        quotaWindows={fullWeekly}
      />,
    );
    const group = await screen.findByRole('status');
    expect(group.getAttribute('data-tone')).toBe('warning');
    expect(group.textContent).toContain('It expires soon');
    expect(group.textContent).not.toContain('Not enough information');
    expect(group.textContent).not.toContain('cannot be estimated');

    const intermediate: CouponQuotaWindow[] = [
      { ...fullWeekly[0]!, utilization: 0.8 },
      { ...fullWeekly[1]!, utilization: 0.56 },
    ];
    observe(inventory('anthropic', [fableGrant]), intermediate);
    view.rerender(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        defaultOpen
        quotaWindows={intermediate}
      />,
    );
    expect(screen.queryByRole('status')).toBeNull();
  });
});

describe('coupon workflow focus ownership', () => {
  it.each([true, false])(
    'returns detail focus after closing History with positive inventory %s',
    async (positive) => {
      const user = createSdkUser();
      observe(inventory('anthropic', positive ? [grant()] : []), quota());
      render(
        <LimitResetAction
          upstream={makeOauthUpstream()}
          credentialsStored
          quotaWindows={quota()}
        />,
      );
      const opener = screen.getByRole('button', {
        name: /^(Use a limit reset|Past limit resets)/,
      });
      await user.click(opener);
      if (positive) {
        await screen.findByRole('alertdialog', {
          name: 'Use a limit reset on my-prod-oauth?',
        });
        await user.click(
          screen.getByRole('button', { name: 'Past limit resets' }),
        );
      }
      const history = await screen.findByRole('dialog', {
        name: 'Past limit resets',
      });
      await waitFor(() =>
        expect(history.contains(document.activeElement)).toBe(true),
      );
      expect(document.activeElement).not.toBe(opener);
      await user.tab();
      // A single-control drawer wraps focus back inside the dialog.
      await waitFor(() =>
        expect(history.contains(document.activeElement)).toBe(true),
      );
      await user.keyboard('{Escape}');
      await waitFor(() => expect(openDialog()).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(opener));
      expect(mutate).not.toHaveBeenCalled();
    },
  );

  it('keeps focus in the workflow when returning from History to confirmation', async () => {
    const user = createSdkUser();
    observe(inventory('anthropic'), quota());
    render(
      <LimitResetAction
        upstream={makeOauthUpstream()}
        credentialsStored
        quotaWindows={quota()}
      />,
    );
    const opener = screen.getByRole('button', {
      name: /^(Use a limit reset|Past limit resets)/,
    });
    await user.click(opener);
    await user.click(screen.getByRole('button', { name: 'Past limit resets' }));
    await screen.findByRole('dialog', { name: 'Past limit resets' });
    await user.click(screen.getByRole('button', { name: 'Use a limit reset' }));
    const confirmation = await screen.findByRole('alertdialog', {
      name: 'Use a limit reset on my-prod-oauth?',
    });
    await waitFor(() =>
      expect(confirmation.contains(document.activeElement)).toBe(true),
    );
    expect(document.activeElement).not.toBe(opener);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(openDialog()).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(opener));
    expect(mutate).not.toHaveBeenCalled();
  });
});

describe('OpenAI coupon submission', () => {
  const upstream = makeOauthUpstream({ kind: 'openai_oauth' });

  it.each([0, 10, 20, null])(
    'submits with %s percent reported usage',
    async (used) => {
      const user = createSdkUser();
      const data = inventory('openai');
      if (!data.openai) throw new Error('Missing native fixture');
      data.openai.manual_redemption =
        used === null
          ? null
          : {
              windows: [
                {
                  window: '7d',
                  used_percent: used,
                  resets_at_unix_secs: NOW / 1000 + 86400,
                  duration_seconds: 604800,
                },
              ],
            };
      const stale = quota(0).map((window) => ({
        ...window,
        state: 'stale' as const,
      }));
      observe(data, stale);
      render(
        <LimitResetAction
          upstream={upstream}
          credentialsStored
          defaultOpen
          quotaWindows={stale}
        />,
      );
      const confirm = await screen.findByRole('button', {
        name: 'Use 1 limit reset',
      });
      await user.click(confirm);
      expect(mutate).toHaveBeenCalledTimes(1);
      expect(mutate).toHaveBeenCalledWith(
        {
          upstreamId: upstream.id,
          body: expect.objectContaining({
            account_id: 'account',
            grant_id: 'credit',
          }),
        },
        expect.anything(),
      );
    },
  );

  it.each([
    [
      'Quota must reach the provider limit first.',
      'Quota must reach the provider limit first.',
    ],
    [undefined, 'Provider status: HTTP 400.'],
  ])(
    'keeps definite provider rejection in the confirmation (%s)',
    async (reason, text) => {
      const user = createSdkUser();
      observe(inventory('openai'));
      mutate.mockImplementationOnce((_request, callbacks) => {
        callbacks.onError(
          new ApiError(
            422,
            'provider_rejected',
            { error: 'provider_rejected', provider_status: 400, reason },
            'Raw HTTP error',
          ),
        );
        callbacks.onSettled();
      });
      const view = (
        <LimitResetAction upstream={upstream} credentialsStored defaultOpen />
      );
      const { rerender } = render(view);
      await user.click(
        await screen.findByRole('button', { name: 'Use 1 limit reset' }),
      );
      const dialog = screen.getByRole('alertdialog', {
        name: 'Use a limit reset on my-prod-oauth?',
      });
      expect(
        within(dialog).getByText('OpenAI rejected the reset'),
      ).toBeDefined();
      expect(within(dialog).getByText(text)).toBeDefined();
      expect(within(dialog).queryByText('Raw HTTP error')).toBeNull();

      observe(inventory('openai', []));
      rerender(
        <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
      );
      expect(within(dialog).getByText(text)).toBeDefined();
      expect(
        within(dialog).getByRole<HTMLButtonElement>('button', {
          name: 'Use 1 limit reset',
        }).disabled,
      ).toBe(true);
      expect(mutate).toHaveBeenCalledTimes(1);

      observe(inventory('openai'));
      rerender(
        <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
      );
      expect(within(dialog).getByText(text)).toBeDefined();
      await user.click(
        within(dialog).getByRole('button', { name: 'Use 1 limit reset' }),
      );
      expect(screen.queryByText(text)).toBeNull();
      expect(mutate).toHaveBeenCalledTimes(2);
      expect(mutate.mock.calls[1]?.[0].body.request_id).not.toBe(
        mutate.mock.calls[0]?.[0].body.request_id,
      );
    },
  );

  it.each([
    ['not_limited', 'No reset was needed'],
    ['unavailable', 'Reset not applied'],
  ])('reports a definite %s result without closing', async (result, title) => {
    const user = createSdkUser();
    observe(inventory('openai'));
    mutate.mockImplementationOnce((_request, callbacks) => {
      callbacks.onSuccess({ result, reason: 'Provider confirmed no use.' });
      callbacks.onSettled();
    });
    render(
      <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
    );
    await user.click(
      await screen.findByRole('button', { name: 'Use 1 limit reset' }),
    );
    const dialog = screen.getByRole('alertdialog', {
      name: 'Use a limit reset on my-prod-oauth?',
    });
    expect(within(dialog).getByText(title)).toBeDefined();
    expect(
      within(dialog).getByText(/Provider confirmed no use\./),
    ).toBeDefined();
    expect(mutate).toHaveBeenCalledTimes(1);
  });

  it('highlights and submits only the earliest selected credit at zero usage', async () => {
    const user = createSdkUser();
    const soon = new Date(NOW + 4 * HOUR * 1000).toISOString();
    const later = new Date(NOW + 3 * 86400000).toISOString();
    const data = inventory('openai', [
      grant({ id: 'later', ends_at: later }),
      grant({ id: 'earliest', ends_at: soon }),
    ]);
    const windows = quota(0);
    observe(data, windows, { suppressed: false });
    render(
      <LimitResetAction
        upstream={upstream}
        credentialsStored
        defaultOpen
        quotaWindows={windows}
      />,
    );
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Use a limit reset on my-prod-oauth?',
    });
    expect(screen.getByText(/expires in ~4h/)).toBeDefined();
    expect(within(dialog).getByText(soon)).toBeDefined();
    expect(within(dialog).queryByText(later)).toBeNull();
    await user.click(
      within(dialog).getByRole('button', { name: 'Use 1 limit reset' }),
    );
    expect(mutate).toHaveBeenCalledWith(
      expect.objectContaining({
        body: expect.objectContaining({ grant_id: 'earliest' }),
      }),
      expect.anything(),
    );
  });
});

describe('OpenAI inventory aging between polls', () => {
  const upstream = makeOauthUpstream({ kind: 'openai_oauth' });
  it('opens History when the complete cached credit list has expired without another provider poll', async () => {
    const expiresAt = NOW + 1000;
    const cached = inventory('openai', [
      grant({ ends_at: new Date(expiresAt).toISOString() }),
    ]);
    observe(cached, [], { nowMs: expiresAt + 1 });
    render(
      <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
    );
    expect(
      await screen.findByRole('dialog', { name: 'Past limit resets' }),
    ).toBeDefined();
    expect(
      screen.getByText('This account has no limit resets left.'),
    ).toBeDefined();
    expect(
      screen.queryByRole('button', { name: 'Use 1 limit reset' }),
    ).toBeNull();
    expect(mutate).not.toHaveBeenCalled();
  });

  it('keeps a confirmation already being read open when its last credit expires', async () => {
    const expiresAt = NOW + 1000;
    const cached = inventory('openai', [
      grant({ ends_at: new Date(expiresAt).toISOString() }),
    ]);
    observe(cached);
    const view = render(
      <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
    );
    expect(
      await screen.findByRole('alertdialog', {
        name: 'Use a limit reset on my-prod-oauth?',
      }),
    ).toBeDefined();
    observe(cached, [], { nowMs: expiresAt + 1 });
    view.rerender(
      <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
    );
    expect(
      screen.getByRole('alertdialog', {
        name: 'Use a limit reset on my-prod-oauth?',
      }),
    ).toBeDefined();
    expect(
      (
        screen.getByRole('button', {
          name: 'Use 1 limit reset',
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
    expect(mutate).not.toHaveBeenCalled();
  });

  it('retains the native summary for a capped credit list instead of inventing zero inventory', async () => {
    const expiresAt = NOW + 1000;
    const cached = inventory('openai', [
      grant({ ends_at: new Date(expiresAt).toISOString() }),
    ]);
    if (!cached.openai) throw new Error('Missing native fixture');
    cached.openai.available_count = 2;
    observe(cached, [], { nowMs: expiresAt + 1 });
    render(
      <LimitResetAction upstream={upstream} credentialsStored defaultOpen />,
    );
    expect(
      await screen.findByRole('alertdialog', {
        name: 'Use a limit reset on my-prod-oauth?',
      }),
    ).toBeDefined();
    expect(
      (
        screen.getByRole('button', {
          name: 'Use 1 limit reset',
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
    expect(mutate).not.toHaveBeenCalled();
  });

  it('nudges the detail header button for OpenAI only when the coupon expires before reset or within 24h', () => {
    const data = inventory('openai', [
      grant({ ends_at: new Date(NOW + 2 * 86400000).toISOString() }),
    ]);
    if (data.openai?.manual_redemption?.windows[0]) {
      data.openai.manual_redemption.windows[0].resets_at_unix_secs =
        NOW / 1000 + 5 * 86400;
    }
    const fullWeekly: CouponQuotaWindow[] = [
      {
        window: '7d',
        utilization: 1,
        state: 'fresh',
        resets_at_unix_secs: NOW / 1000 + 5 * 86400,
      },
    ];
    observe(data, fullWeekly, { suppressed: false });
    render(
      <LimitResetAction
        upstream={upstream}
        credentialsStored
        quotaWindows={fullWeekly}
      />,
    );
    expect(screen.getByText(/^expires in ~2d/)).toBeDefined();
  });
});
