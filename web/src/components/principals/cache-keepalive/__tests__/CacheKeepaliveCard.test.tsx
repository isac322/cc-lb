import { cleanup, fireEvent, screen, waitFor } from '@testing-library/react';
import { Toaster } from 'sonner';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../../../../lib/api';
import * as authSession from '../../../../lib/authSession';
import * as queries from '../../../../lib/queries';
import { cacheKeepaliveSummaryFixture } from '../../../../lib/test-utils/cacheKeepalive-fixtures';
import {
  failedQuery,
  pendingQuery,
  successQuery,
} from '../../../../lib/test-utils/hook-results';
import { renderRouted } from '../../../../lib/test-utils/routed';
import { createSdkTestAgent } from '../../../../lib/test-utils/ui-sdk';
import {
  CacheKeepaliveCard,
  CacheKeepaliveUnavailable,
} from '../CacheKeepaliveCard';
import { DEFAULT_KEEPALIVE_CONFIG } from '../settingsDraft';

const principal: queries.Principal = {
  id: 'p-123',
  name: 'Test Principal',
  kind: 'machine',
  enabled: true,
  revision: 42,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
  cache_keepalive: {
    ...DEFAULT_KEEPALIVE_CONFIG,
    enabled: true,
    max_refreshes_per_session: 10,
  },
};
const off: queries.Principal = {
  ...principal,
  cache_keepalive: { ...principal.cache_keepalive!, enabled: false },
};

const mutate = vi.fn();
const mockSummary = (query: unknown) =>
  vi.mocked(queries.useCacheKeepaliveSummary).mockReturnValue(query as never);
const toggle = () =>
  screen.getByRole('switch', { name: 'Cache keepalive' }) as HTMLInputElement;
const lastWrite = () => mutate.mock.lastCall?.[0];

function denyPermissions(...denied: string[]) {
  vi.spyOn(authSession, 'useOrdinaryPermission').mockReturnValue(
    (permission) => !denied.includes(permission),
  );
}

beforeEach(() => {
  mutate.mockReset().mockResolvedValue({ ...off, revision: 43 });
  vi.spyOn(queries, 'useUpdatePrincipalCacheKeepalive').mockReturnValue({
    mutateAsync: mutate,
    isPending: false,
  } as never);
  vi.spyOn(queries, 'usePrincipalWritePending').mockReturnValue(0);
  vi.spyOn(queries, 'useCacheKeepaliveSummary').mockReturnValue(
    successQuery(cacheKeepaliveSummaryFixture) as never,
  );
  vi.spyOn(queries, 'useCacheKeepaliveSessions').mockReturnValue({
    data: undefined,
    isLoading: true,
  } as never);
  vi.spyOn(queries, 'usePrincipals').mockReturnValue(pendingQuery() as never);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('CacheKeepaliveCard', () => {
  it('shows the figures of the range the page is on', () => {
    mockSummary(
      successQuery({
        ...cacheKeepaliveSummaryFixture,
        renewing_now: 1000,
        sessions_last_5m: 2000,
        retained_successful_hits: 3182,
        cost_saved: 4.56,
        total_avoided: 8.74,
        total_spent: 4.18,
      }),
    );
    renderRouted(<CacheKeepaliveCard principal={principal} range="7d" />);
    expect(queries.useCacheKeepaliveSummary).toHaveBeenLastCalledWith(
      'p-123',
      true,
      '7d',
    );
    expect(screen.getByTestId('cache-keepalive-metric-value').textContent).toBe(
      'Saved $4.56 in 7d',
    );
    expect(
      screen.getByText('$8.74 avoided, $4.18 spent on renewals'),
    ).toBeDefined();
    const figure = (label: string) =>
      screen.getByText(label).nextElementSibling?.textContent;
    expect(figure('Kept warm now')).toBe('1,000');
    expect(figure('Active in 5 min')).toBe('2,000');
    expect(figure('Renewals that hit in 7d')).toBe('3,182');
  });

  it('claims no figures before the first summary', () => {
    mockSummary(pendingQuery());
    renderRouted(<CacheKeepaliveCard principal={principal} />);
    expect(screen.getByRole('status').textContent).toBe(
      'Loading cache keepalive',
    );
    expect(screen.queryByTestId('cache-keepalive-metric-value')).toBeNull();
  });

  it('retries a summary that could not be read', () => {
    const refetch = vi.fn();
    mockSummary(failedQuery(new Error('unavailable'), { refetch }));
    renderRouted(<CacheKeepaliveCard principal={principal} />);
    expect(screen.queryByTestId('cache-keepalive-metric-value')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(refetch).toHaveBeenCalledOnce();
  });

  it('keeps the last figures and says so when a refresh fails', () => {
    const refetch = vi.fn();
    mockSummary({
      ...successQuery(
        { ...cacheKeepaliveSummaryFixture, cost_saved: 2.5 },
        { refetch },
      ),
      isError: true,
      error: new Error('offline'),
    });
    renderRouted(<CacheKeepaliveCard principal={principal} />);
    expect(screen.getByText('Saved $2.50')).toBeDefined();
    expect(
      screen.getByText('Could not refresh the keepalive summary'),
    ).toBeDefined();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(refetch).toHaveBeenCalledOnce();
  });

  it('keeps past sessions and settings reachable while it is off', () => {
    renderRouted(<CacheKeepaliveCard principal={off} />);
    expect(toggle().checked).toBe(false);
    expect(queries.useCacheKeepaliveSummary).toHaveBeenLastCalledWith(
      'p-123',
      false,
      '24h',
    );
    expect(screen.queryByTestId('cache-keepalive-metric-value')).toBeNull();
    expect(screen.getByRole('button', { name: 'Settings' })).toBeDefined();
    expect(
      screen.getByRole('button', { name: 'View past sessions' }),
    ).toBeDefined();
  });

  it('sends the defaults when turned on for the first time', () => {
    mutate.mockReturnValue(Promise.withResolvers().promise);
    renderRouted(
      <CacheKeepaliveCard
        principal={{ ...principal, cache_keepalive: null }}
      />,
    );
    fireEvent.click(toggle());
    expect(lastWrite()).toEqual({
      id: 'p-123',
      expected_revision: 42,
      cache_keepalive: {
        enabled: true,
        refresh_lead_time_5m_secs: 10,
        refresh_lead_time_1h_secs: 300,
        max_refreshes_per_session: 4,
        max_total_duration_secs: 14_400,
        snapshot_max_bytes: 8_388_608,
        min_cache_tokens: 10_000,
        classifier: {
          extra_wait_for_user_tools: [],
          treat_end_turn_as_ambiguous: false,
          openai_responses_enabled: false,
        },
      },
    });
  });

  it('turns off at once and undoes against the saved revision', async () => {
    renderRouted(
      <>
        <CacheKeepaliveCard principal={principal} />
        <Toaster />
      </>,
    );
    fireEvent.click(toggle());
    expect(lastWrite()).toMatchObject({
      expected_revision: 42,
      cache_keepalive: { ...principal.cache_keepalive, enabled: false },
    });
    fireEvent.click(
      await screen.findByRole('button', {
        name: 'Undo: Cache keepalive for Test Principal is off',
      }),
    );
    await waitFor(() => expect(mutate).toHaveBeenCalledTimes(2));
    expect(lastWrite()).toMatchObject({
      expected_revision: 43,
      cache_keepalive: principal.cache_keepalive,
    });
  });

  it.each([
    [
      new ApiError(409, 'storage_conflict', null, 'revision changed'),
      /Cache keepalive for Test Principal was not turned off/,
    ],
    [new Error('database is busy'), /database is busy/],
  ])('says why the switch did not change (%s)', async (error, message) => {
    renderRouted(
      <>
        <CacheKeepaliveCard principal={principal} />
        <Toaster />
      </>,
    );
    mutate.mockRejectedValue(error);
    fireEvent.click(toggle());
    expect(await screen.findByText(message)).toBeDefined();
    expect(toggle().checked).toBe(true);
  });

  it('locks the switch during another write to the same principal', async () => {
    const sdk = createSdkTestAgent();
    vi.mocked(queries.usePrincipalWritePending).mockReturnValue(1);
    renderRouted(<CacheKeepaliveCard principal={principal} />);
    expect(queries.usePrincipalWritePending).toHaveBeenCalledWith('p-123');
    // Not `disabled`: that would drop the focus of whoever pressed it.
    expect(toggle().disabled).toBe(false);
    expect(toggle().getAttribute('aria-disabled')).toBe('true');
    const [locked] = await sdk.query({
      kind: 'switch',
      text: 'Cache keepalive',
    });
    await expect(
      sdk.act([{ ref: locked!.ref, action: 'setChecked', args: [false] }]),
    ).rejects.toThrow();
    expect(mutate).not.toHaveBeenCalled();
  });

  it('opens settings and sessions, and stops its own polling meanwhile', async () => {
    renderRouted(<CacheKeepaliveCard principal={principal} range="7d" />);
    fireEvent.click(screen.getByRole('button', { name: 'Settings' }));
    const settings = screen.getByRole('dialog', {
      name: 'Cache keepalive settings',
    });
    fireEvent.keyDown(settings, { key: 'Escape' });
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    fireEvent.click(screen.getByRole('button', { name: 'View sessions' }));
    expect(
      screen.getByRole('dialog', { name: 'Cache keepalive sessions' }),
    ).toBeDefined();
    expect(
      screen.getByRole('radio', { name: '7d', checked: true }),
    ).toBeDefined();
    expect(queries.useCacheKeepaliveSummary).toHaveBeenLastCalledWith(
      'p-123',
      false,
      '7d',
    );
  });

  it('is read-only without cache_keepalive:update', () => {
    denyPermissions('cache_keepalive:update');
    renderRouted(<CacheKeepaliveCard principal={principal} />);
    expect(toggle().disabled).toBe(true);
    fireEvent.click(toggle());
    expect(mutate).not.toHaveBeenCalled();
    expect(screen.queryByRole('button', { name: 'Settings' })).toBeNull();
    expect(screen.getByRole('button', { name: 'View sessions' })).toBeDefined();
    expect(screen.getByText(/your role cannot change this/)).toBeDefined();
  });

  it('shows no figures or sessions without cache_keepalive:read', () => {
    denyPermissions('cache_keepalive:read');
    renderRouted(<CacheKeepaliveCard principal={principal} />);
    expect(screen.queryByTestId('cache-keepalive-metric-value')).toBeNull();
    expect(screen.queryByRole('button', { name: /sessions/ })).toBeNull();
    expect(toggle().disabled).toBe(false);
  });

  it.each([
    [true, true, /is on but has no effect/],
    [false, true, /does not apply/],
    [true, false, /could not be read/],
  ])(
    'explains why there is no block (on: %s, upstreams read: %s)',
    (enabled, upstreamsKnown, text) => {
      renderRouted(
        <CacheKeepaliveUnavailable
          enabled={enabled}
          upstreamsKnown={upstreamsKnown}
        />,
      );
      expect(screen.getByTestId('keepalive-none').textContent).toMatch(text);
    },
  );
});
