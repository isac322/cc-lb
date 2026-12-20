import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as queries from '../../../../lib/queries';
import { createSdkTestAgent } from '../../../../lib/test-utils/ui-sdk';
import { cacheKeepaliveAnimationContract } from '../__fixtures__/cacheKeepaliveContract';
import { CacheKeepaliveCard } from '../CacheKeepaliveCard';

const mockPrincipal: queries.Principal = {
  id: 'p-123',
  name: 'Test Principal',
  kind: 'machine',
  enabled: true,
  revision: 42,
  allowed_models: [],
  allowed_upstreams: [],
  default_limits: [],
  cache_keepalive: {
    enabled: true,
    refresh_lead_time_5m_secs: 45,
    refresh_lead_time_1h_secs: 400,
    max_refreshes_per_session: 10,
    max_total_duration_secs: 7200,
    snapshot_max_bytes: 256000,
    min_cache_tokens: 10000,
    classifier: {
      extra_wait_for_user_tools: [],
      treat_end_turn_as_ambiguous: true,
    },
  },
};

function renderWithProviders(ui: React.ReactElement) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>{ui}</QueryClientProvider>,
  );
}

describe('CacheKeepaliveCard', () => {
  afterEach(() => {
    cleanup();
    document.body.innerHTML = '';
    window.PAUSE_ANIMATIONS = false;
  });

  beforeEach(() => {
    vi.spyOn(queries, 'useUpdatePrincipalCacheKeepalive').mockReturnValue({
      mutate: vi.fn(),
      isPending: false,
    } as unknown as ReturnType<
      typeof queries.useUpdatePrincipalCacheKeepalive
    >);
    vi.spyOn(queries, 'usePrincipalWritePending').mockReturnValue(0);
    vi.spyOn(queries, 'useCacheKeepaliveSummary').mockReturnValue({
      data: {
        renewing_now: 1,
        sessions_last_5m: 2,
        retained_successful_hits: 3,
        cost_saved: 4.56,
      },
    } as unknown as ReturnType<typeof queries.useCacheKeepaliveSummary>);
  });

  it('renders four stable metric skeletons while the summary is loading', () => {
    vi.spyOn(queries, 'useCacheKeepaliveSummary').mockReturnValue({
      data: undefined,
      isLoading: true,
    } as never);

    renderWithProviders(<CacheKeepaliveCard principal={mockPrincipal} />);

    const card = screen.getByTestId('cache-keepalive-card');
    const valueLines = card.querySelectorAll(
      '[data-testid="cache-keepalive-metric-value"]',
    );

    expect(valueLines).toHaveLength(4);
    expect(card.querySelectorAll('.skeleton')).toHaveLength(4);
    valueLines.forEach((line) => {
      expect(line.className).toContain('h-9');
      expect(line.querySelectorAll('.skeleton')).toHaveLength(1);
    });
    expect(screen.queryAllByText('0')).toHaveLength(0);
    expect(screen.queryByText('$0.00')).toBeNull();
  });

  it('renders exact card labels, subcaptions, caption, and tooltip text', async () => {
    vi.spyOn(queries, 'useCacheKeepaliveSummary').mockReturnValue({
      data: {
        renewing_now: 1000,
        sessions_last_5m: 2000,
        retained_successful_hits: 3182,
        cost_saved: 4.56,
      },
    } as unknown as ReturnType<typeof queries.useCacheKeepaliveSummary>);

    renderWithProviders(<CacheKeepaliveCard principal={mockPrincipal} />);

    expect(screen.getByText('Cache keepalive')).toBeDefined();

    expect(screen.getByText('Renewing now')).toBeDefined();
    expect(screen.getByLabelText('Renewing now info')).toBeDefined();
    expect(screen.getByText('1,000')).toBeDefined();

    expect(screen.getByText('Sessions (last 5m)')).toBeDefined();
    expect(screen.getByText('2,000')).toBeDefined();

    expect(screen.getByText('Successful renewals · 24h')).toBeDefined();
    expect(
      screen.getByLabelText('Successful renewals · 24h info'),
    ).toBeDefined();
    expect(screen.getByText('3,182')).toBeDefined();

    expect(screen.getByText('Cost saved · 24h')).toBeDefined();
    expect(screen.getByLabelText('Cost saved · 24h info')).toBeDefined();

    expect(screen.getByText('$4.56')).toBeDefined();

    const help = screen.getByLabelText('Cache keepalive help');
    expect(help).toBeDefined();
    expect(screen.queryByText(/OpenAI Responses keepalive is for/)).toBeNull();
    fireEvent.focus(help);

    await waitFor(() => {
      expect(
        screen.getByText(
          'Keeps prompt caches warm during idle gaps. OpenAI Responses keepalive is for GPT-5.6+ models: 30m sessions may renew during idle gaps, while 12h retention is recorded without read re-anchoring.',
        ),
      ).toBeDefined();
    });
  });

  it('switch has role switch and reflects active state without redundant label text', () => {
    renderWithProviders(<CacheKeepaliveCard principal={mockPrincipal} />);

    const toggle = screen.getByRole('switch', {
      name: 'Toggle cache keepalive',
    }) as HTMLInputElement;
    expect(toggle.checked).toBe(true);
    expect(screen.queryByText('Off')).toBeNull();
  });

  it('replaces the metric row with Off badge when keepalive is off', () => {
    renderWithProviders(
      <CacheKeepaliveCard
        principal={{
          ...mockPrincipal,
          cache_keepalive: mockPrincipal.cache_keepalive && {
            ...mockPrincipal.cache_keepalive,
            enabled: false,
          },
        }}
      />,
    );

    const toggle = screen.getByRole('switch', {
      name: 'Toggle cache keepalive',
    }) as HTMLInputElement;
    expect(toggle.checked).toBe(false);
    expect(screen.getByText('Off')).toBeDefined();
    expect(screen.queryByText('Renewing now')).toBeNull();
    expect(screen.queryByText('$4.56')).toBeNull();
    expect(screen.getByRole('button', { name: 'Sessions' })).toBeDefined();
    expect(screen.getByRole('button', { name: 'Settings' })).toBeDefined();
  });

  it('uses the current defaults when enabling keepalive for the first time', () => {
    const mutate = vi.fn();
    vi.mocked(queries.useUpdatePrincipalCacheKeepalive).mockReturnValue({
      mutate,
      isPending: false,
    } as never);

    renderWithProviders(
      <CacheKeepaliveCard
        principal={{ ...mockPrincipal, cache_keepalive: null }}
      />,
    );

    fireEvent.click(
      screen.getByRole('switch', { name: 'Toggle cache keepalive' }),
    );

    expect(mutate).toHaveBeenCalledWith(
      expect.objectContaining({
        cache_keepalive: expect.objectContaining({
          max_refreshes_per_session: 4,
          snapshot_max_bytes: 8_388_608,
          min_cache_tokens: 10_000,
          classifier: expect.objectContaining({
            openai_responses_enabled: false,
          }),
        }),
      }),
      expect.any(Object),
    );
  });

  it('locks the toggle during another write to the same principal', async () => {
    const sdk = createSdkTestAgent();
    const mutate = vi.fn();
    vi.mocked(queries.usePrincipalWritePending).mockReturnValue(1);
    vi.mocked(queries.useUpdatePrincipalCacheKeepalive).mockReturnValue({
      mutate,
      isPending: false,
    } as never);

    renderWithProviders(<CacheKeepaliveCard principal={mockPrincipal} />);

    expect(queries.usePrincipalWritePending).toHaveBeenCalledWith('p-123');

    const toggle = screen.getByTestId('cache-keepalive-switch');
    expect(toggle.hasAttribute('disabled')).toBe(true);
    expect(toggle.getAttribute('aria-busy')).toBeNull();
    fireEvent.click(toggle);
    const [locked] = await sdk.query({
      kind: 'switch',
      text: 'Toggle cache keepalive',
    });
    expect(locked).toMatchObject({
      checked: true,
      disabled: true,
      actions: [],
    });
    await expect(
      sdk.act([{ ref: locked!.ref, action: 'setChecked', args: [false] }]),
    ).rejects.toThrow(/disabled|takes no setChecked/i);
    expect(mutate).not.toHaveBeenCalled();
  });

  it('has no Active badge and no live dot text/element', () => {
    const { container } = renderWithProviders(
      <CacheKeepaliveCard principal={mockPrincipal} />,
    );
    expect(screen.queryByText('Active')).toBeNull();
    expect(container.querySelector('.status-dot')).toBeNull();
  });

  it('Sessions and Settings buttons open separate drawers', () => {
    renderWithProviders(<CacheKeepaliveCard principal={mockPrincipal} />);

    const sessionsBtn = screen.getByRole('button', { name: 'Sessions' });
    expect(sessionsBtn.querySelector('.lucide-history')).not.toBeNull();

    const settingsBtn = screen.getByRole('button', { name: 'Settings' });
    expect(
      settingsBtn.querySelector('.lucide-sliders-horizontal'),
    ).not.toBeNull();

    fireEvent.click(sessionsBtn);
    expect(
      screen.getByRole('dialog', { name: 'Cache keepalive sessions' }),
    ).toBeDefined();

    fireEvent.click(settingsBtn);
    expect(
      screen.getByRole('dialog', { name: 'Cache keepalive settings' }),
    ).toBeDefined();
  });

  it('Given metric change, When rendered, Then flashes ONLY when value changes', () => {
    const { rerender } = renderWithProviders(
      <CacheKeepaliveCard principal={mockPrincipal} />,
    );

    let renewingNow = screen.getByText('1');
    expect(renewingNow.className).not.toContain('flash-text-active');

    vi.spyOn(queries, 'useCacheKeepaliveSummary').mockReturnValue({
      data: {
        renewing_now: 99,
        sessions_last_5m: 2,
        retained_successful_hits: 3,
        cost_saved: 4.56,
      },
    } as unknown as ReturnType<typeof queries.useCacheKeepaliveSummary>);

    rerender(
      <QueryClientProvider
        client={
          new QueryClient({ defaultOptions: { queries: { retry: false } } })
        }
      >
        <CacheKeepaliveCard principal={mockPrincipal} />
      </QueryClientProvider>,
    );

    renewingNow = screen.getByText('99');
    expect(renewingNow.className).toContain('flash-text-active');
    // Compare longhands: shorthand serialization order is engine-defined.
    const [flashDuration, flashTiming] =
      cacheKeepaliveAnimationContract.metricFlash.split(' ');
    expect(renewingNow.style.animationName).toBe('flash-text');
    expect(renewingNow.style.animationDuration).toBe(flashDuration);
    expect(renewingNow.style.animationTimingFunction).toBe(flashTiming);

    const sessions = screen.getByText('2', {
      selector: '[data-testid="cache-keepalive-metric-value"]',
    });
    expect(sessions.className).not.toContain('flash-text-active');
  });

  it('Given PAUSE_ANIMATIONS=true, When metric changes, Then no flash animation is applied', () => {
    window.PAUSE_ANIMATIONS = true;
    const { rerender } = renderWithProviders(
      <CacheKeepaliveCard principal={mockPrincipal} />,
    );

    vi.spyOn(queries, 'useCacheKeepaliveSummary').mockReturnValue({
      data: {
        renewing_now: 99,
        sessions_last_5m: 2,
        retained_successful_hits: 3,
        cost_saved: 4.56,
      },
    } as unknown as ReturnType<typeof queries.useCacheKeepaliveSummary>);

    rerender(
      <QueryClientProvider
        client={
          new QueryClient({ defaultOptions: { queries: { retry: false } } })
        }
      >
        <CacheKeepaliveCard principal={mockPrincipal} />
      </QueryClientProvider>,
    );

    const renewingNow = screen.getByText('99');
    expect(renewingNow.className).not.toContain('flash-text-active');
    expect(renewingNow.style.animation).toBe('');
  });
  it('shows an inline retry surface when the summary cannot be loaded', () => {
    const refetch = vi.fn();
    vi.mocked(queries.useCacheKeepaliveSummary).mockReturnValue({
      data: undefined,
      isLoading: false,
      isError: true,
      error: new Error('summary unavailable'),
      refetch,
    } as unknown as ReturnType<typeof queries.useCacheKeepaliveSummary>);

    renderWithProviders(<CacheKeepaliveCard principal={mockPrincipal} />);
    expect(screen.getByRole('alert').textContent).toContain(
      'Unable to load cache keepalive summary.',
    );
    const retry = screen.getByRole('button', { name: 'Retry summary' });
    fireEvent.click(retry);
    expect(refetch).toHaveBeenCalledTimes(1);
  });

  it('formats negative retained savings with a typographic minus', () => {
    vi.mocked(queries.useCacheKeepaliveSummary).mockReturnValue({
      data: {
        renewing_now: 1,
        sessions_last_5m: 2,
        retained_successful_hits: 0,
        cost_saved: -4.04,
        total_spent: 4.04,
        total_avoided: 0,
        evidence_status: 'observed',
        unknown_cycles: 0,
        not_needed_cycles: 0,
        retained_from_ms: null,
      },
      isLoading: false,
      isError: false,
    } as never);

    renderWithProviders(<CacheKeepaliveCard principal={mockPrincipal} />);

    expect(screen.getByText('−$4.04')).toBeDefined();
    expect(screen.queryByText('$-4.04')).toBeNull();
  });

  it('keeps the last summary visible with an inline stale refresh error', () => {
    const refetch = vi.fn();
    vi.mocked(queries.useCacheKeepaliveSummary).mockReturnValue({
      data: {
        renewing_now: 7,
        sessions_last_5m: 1,
        retained_successful_hits: 9,
        cost_saved: 2.5,
        total_spent: 1,
        total_avoided: 3.5,
        evidence_status: 'observed',
        unknown_cycles: 0,
        not_needed_cycles: 0,
        retained_from_ms: null,
      },
      isLoading: false,
      isError: true,
      refetch,
    } as never);

    renderWithProviders(<CacheKeepaliveCard principal={mockPrincipal} />);

    expect(
      screen.getByText('Refresh failed. Showing the last successful summary.'),
    ).toBeDefined();
    expect(screen.getByText('7')).toBeDefined();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(refetch).toHaveBeenCalledTimes(1);
  });
});
