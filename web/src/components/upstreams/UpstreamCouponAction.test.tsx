import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  act,
  cleanup,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactNode } from 'react';
import { Toaster } from 'sonner';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { UpstreamOAuthStatusResponse } from '../../lib/api';
import { useUpstreamCouponInventory } from '../../lib/couponInventory';
import {
  clearPendingLimitResetOp,
  LIMIT_RESET_CLAIM_MUTATION_KEY,
  type LimitResetClaimResponse,
  type LimitResetsResponse,
  loadPendingLimitResetOp,
} from '../../lib/limitResets';
import type { Upstream } from '../../lib/queries';
import { upstreamStatesOf } from '../../lib/test-utils/upstream-states';
import { UpstreamLimits } from '../../overview/UpstreamLimits';

vi.mock('../../lib/hooks/useUpstreamStates', () => ({
  useUpstreamStates: () => upstreamStatesOf(),
}));

// Navigation is unrelated to action ownership; all query, action, modal and
// mutation lifecycle code stays real. Only HTTP responses are controlled below.
vi.mock('@tanstack/react-router', () => ({
  useRouter: () => undefined,
  Link: ({
    to,
    search,
    children,
    ...props
  }: {
    to: string;
    search?: Record<string, string>;
    children?: ReactNode;
  }) => (
    <a
      href={search ? `${to}?${new URLSearchParams(search).toString()}` : to}
      {...props}
    >
      {children}
    </a>
  ),
}));

const CONFIRM = 'Use 1 limit reset';
const TARGET = 'pending-reset-target';
const clients: QueryClient[] = [];

const resetInventory: LimitResetsResponse = {
  provider: 'anthropic',
  account_id: 'target-account',
  organization_id: 'target-organization',
  openai: null,
  cedar_ember: {
    eligible: true,
    ineligible_reason: null,
    at_limit: true,
    grants: [
      {
        id: 'one-reset',
        label: 'Weekly reset',
        type: 'weekly',
        gives_back_weekly: false,
        unavailable_reason: null,
        resets_total: 1,
        resets_left: 1,
        starts_at: null,
        ends_at: null,
        clears: ['7d'],
        paused: false,
        usable_now: true,
        use_requires_limit: true,
        percent_used: { '7d': 100 },
        blocking: [],
      },
    ],
    next_grant_id: 'one-reset',
    weekly_resets_at: null,
    cooldown_until: null,
  },
};

const credential: UpstreamOAuthStatusResponse = {
  upstream_id: TARGET,
  kind: 'anthropic_oauth',
  has_credentials: true,
  status: 'connected',
  expires_at_unix_secs: null,
  refresh_token_present: false,
  refresh_token_expires_at_unix_secs: null,
  mode: null,
  can_refresh: false,
  scopes: [],
};

const successfulReset: LimitResetClaimResponse = {
  result: 'reset',
  reason: null,
  cleared: ['7d'],
  resets_left: 0,
  weekly_resets_at: null,
  cooldown_until: null,
  windows_reset: 1,
  usage_refresh: 'refreshed',
};

function jsonResponse(value: unknown) {
  return new Response(JSON.stringify(value), {
    status: 200,
    headers: { 'content-type': 'application/json' },
  });
}

const target: Upstream = {
  id: TARGET,
  name: TARGET,
  kind: 'anthropic_oauth',
  enabled: true,
  base_url: null,
  spec_revision: 1,
  warmup_enabled: false,
  warmup_dialect_plugin: null,
  status: {
    last_apply_error: null,
    last_apply_at_unix_secs: null,
    last_warmup_at_unix_secs: null,
  },
};
const other: Upstream = { ...target, id: 'other', name: 'other' };

/** The table measures itself; jsdom has no layout. */
function layOut() {
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
    new DOMRect(0, 0, 1200, 600),
  );
}

function surface(client: QueryClient, upstreams: readonly Upstream[]) {
  return (
    <QueryClientProvider client={client}>
      <UpstreamLimits
        states={[...upstreamStatesOf(upstreams).byId.values()]}
        provider="anthropic"
        range="24h"
      />
      <Toaster />
    </QueryClientProvider>
  );
}

function newClient() {
  const client = new QueryClient({
    defaultOptions: {
      queries: { retry: false, gcTime: Infinity },
      mutations: { retry: false, gcTime: Infinity },
    },
  });
  clients.push(client);
  return client;
}

function answer(path: string, left: number): Response | null {
  if (path === '/admin/v1/upstreams/limit-resets')
    return jsonResponse({
      upstreams: [target, other].map(({ id }) => ({
        ...resetInventory,
        upstream_id: id,
        cedar_ember: {
          ...resetInventory.cedar_ember,
          grants: left > 0 ? resetInventory.cedar_ember?.grants : [],
        },
      })),
    });
  const [, id, what] =
    /^\/admin\/v1\/upstreams\/([^/]+)\/(oauth\/status|limit-resets)$/.exec(
      path,
    ) ?? [];
  if (what === 'oauth/status')
    return jsonResponse({ ...credential, upstream_id: id });
  if (what === 'limit-resets') return jsonResponse(resetInventory);
  if (path.endsWith('/limit-resets/history?limit=100'))
    return jsonResponse({ items: [], has_more: false, limit: 100 });
  // Spend and credits are not what these tests are about.
  if (path.startsWith('/admin/v1/dashboard/'))
    return new Response('{}', { status: 503 });
  return null;
}

const opener = (name: string) =>
  screen.findByRole('button', {
    name: `1 limit reset left for ${name}, use one`,
  });

afterEach(() => {
  cleanup();
  for (const client of clients.splice(0)) client.clear();
  clearPendingLimitResetOp(TARGET);
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('limit reset opened from the provider page', () => {
  it.each(['reset', 'unknown'] as const)(
    'keeps a running reset and its %s outcome when polls drop its row',
    async (result) => {
      layOut();
      const user = userEvent.setup();
      const client = newClient();
      const { promise: pendingClaim, resolve: resolveClaim } =
        Promise.withResolvers<Response>();
      const claims: RequestInit[] = [];
      let left = 1;
      vi.stubGlobal(
        'fetch',
        vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
          const path = String(input);
          if (path.endsWith('/claim') && init?.method === 'POST') {
            claims.push(init);
            return pendingClaim;
          }
          const response = answer(path, left);
          if (!response) throw new Error(`Unexpected HTTP request: ${path}`);
          return response;
        }),
      );
      const view = render(surface(client, [target, other]));
      try {
        await user.click(await opener(TARGET));
        const dialog = await screen.findByRole('alertdialog');
        const confirm = within(dialog).getByRole<HTMLButtonElement>('button', {
          name: CONFIRM,
        });
        await waitFor(() => expect(confirm.disabled).toBe(false));
        await user.click(confirm);
        await waitFor(() => expect(claims).toHaveLength(1));
        expect(loadPendingLimitResetOp(TARGET)?.grant_id).toBe('one-reset');

        // Neither Escape nor another row may take a running reset off screen.
        await user.keyboard('{Escape}');
        act(() =>
          screen
            .getByLabelText('1 limit reset left for other, use one')
            .click(),
        );
        const title = `Use a limit reset on ${TARGET}?`;
        expect(screen.getByRole('alertdialog', { name: title })).toBe(dialog);

        // The count polls to zero, then the row itself goes.
        left = 0;
        await act(() =>
          client.invalidateQueries({ queryKey: ['limit-resets'] }),
        );
        await waitFor(() =>
          expect(
            screen.queryByLabelText(/^1 limit reset left for other/),
          ).toBeNull(),
        );
        view.rerender(surface(client, [other]));
        expect(screen.getByRole('alertdialog', { name: title })).toBe(dialog);
        expect(
          client.isMutating({ mutationKey: LIMIT_RESET_CLAIM_MUTATION_KEY }),
        ).toBe(1);

        await act(async () => {
          resolveClaim(jsonResponse({ ...successfulReset, result }));
        });
        await waitFor(() =>
          expect(
            client.isMutating({ mutationKey: LIMIT_RESET_CLAIM_MUTATION_KEY }),
          ).toBe(0),
        );
        if (result === 'reset') {
          expect(
            await screen.findByText('The limits were reset.'),
          ).toBeTruthy();
          expect(loadPendingLimitResetOp(TARGET)).toBeNull();
          await waitFor(() =>
            expect(screen.queryByRole('alertdialog')).toBeNull(),
          );
        } else {
          expect(loadPendingLimitResetOp(TARGET)).not.toBeNull();
          const unresolved = await screen.findByRole('alertdialog', {
            name: `Was a limit reset used on ${TARGET}?`,
          });
          expect(
            within(unresolved).queryByRole('button', { name: CONFIRM }),
          ).toBeNull();
        }
        expect(claims).toHaveLength(1);
      } finally {
        await act(async () => {
          resolveClaim(jsonResponse(successfulReset));
        });
      }
    },
  );

  it('closes, reopens and switches upstreams without using a reset', async () => {
    layOut();
    const user = userEvent.setup();
    const requests: string[] = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const path = String(input);
        requests.push(path);
        const response = init?.method === 'POST' ? null : answer(path, 1);
        if (!response) throw new Error(`Unexpected HTTP request: ${path}`);
        return response;
      }),
    );
    render(surface(newClient(), [target, other]));
    for (const name of [TARGET, TARGET, 'other']) {
      const trigger = await opener(name);
      await user.click(trigger);
      const dialog = await screen.findByRole('alertdialog', {
        name: `Use a limit reset on ${name}?`,
      });
      await user.click(
        within(dialog).getByRole('button', { name: 'Past limit resets' }),
      );
      const history = await screen.findByRole('dialog', {
        name: 'Past limit resets',
      });
      await waitFor(() =>
        expect(history.contains(document.activeElement)).toBe(true),
      );
      await user.keyboard('{Escape}');
      await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger));
    }
    expect(requests.some((path) => path.endsWith('/claim'))).toBe(false);
    expect(loadPendingLimitResetOp(TARGET)).toBeNull();
  });

  it('skips polling fleet coupon inventory when only Gemini or API-key upstreams exist', async () => {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false, gcTime: Infinity } },
    });
    clients.push(client);
    const fetched: string[] = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (input: RequestInfo | URL) => {
        fetched.push(String(input));
        return jsonResponse({ upstreams: [] });
      }),
    );
    const geminiUpstreams: Upstream[] = [
      {
        id: 'gemini-oauth-1',
        name: 'gemini-oauth-1',
        kind: 'gemini_oauth',
        enabled: true,
        base_url: null,
        spec_revision: 1,
        warmup_enabled: false,
        warmup_dialect_plugin: null,
        status: {
          last_apply_error: null,
          last_apply_at_unix_secs: null,
          last_warmup_at_unix_secs: null,
        },
      },
      {
        id: 'gemini-key-1',
        name: 'gemini-key-1',
        kind: 'gemini_api_key',
        enabled: true,
        base_url: null,
        spec_revision: 1,
        warmup_enabled: false,
        warmup_dialect_plugin: null,
        status: {
          last_apply_error: null,
          last_apply_at_unix_secs: null,
          last_warmup_at_unix_secs: null,
        },
      },
    ];
    const { result } = renderHook(
      () => useUpstreamCouponInventory(geminiUpstreams),
      {
        wrapper: ({ children }: { children: ReactNode }) => (
          <QueryClientProvider client={client}>{children}</QueryClientProvider>
        ),
      },
    );
    expect(result.current.loading).toBe(false);
    expect(result.current.error).toBe(false);
    expect(result.current.inventories.get('gemini-oauth-1')?.supported).toBe(
      false,
    );
    expect(fetched).toEqual([]);
  });
});
