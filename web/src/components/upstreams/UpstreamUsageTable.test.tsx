import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
  LatestResponse,
  PeriodUnknownQuotaMeter,
  QuotaSnapshot,
  SubscriptionQuotaWindow,
  UsageSeries,
} from '../../lib/api';
import {
  type CouponInventory,
  type CouponInventoryResponse,
  couponInventoryForUpstream,
} from '../../lib/couponInventory';
import {
  clearPendingLimitResetOp,
  savePendingLimitResetOp,
} from '../../lib/limitResets';
import type { OAuthReconnectNudge } from '../../lib/oauthReconnect';
import type { Upstream } from '../../lib/queries';
import {
  aggregateUpstreamUsage7d,
  buildUpstreamUsageRows,
  countReconnectNudges,
  rowMaxUsedPct,
  sortUpstreamRowsByUsage,
  type UpstreamUsageData,
  UpstreamUsageTable,
} from './UpstreamUsageTable';

vi.mock('@tanstack/react-router', () => ({
  Link: ({
    to,
    search,
    children,
    ...rest
  }: {
    to: string;
    search?: Record<string, string>;
    children?: ReactNode;
  }) => (
    <a
      href={search ? `${to}?${new URLSearchParams(search).toString()}` : to}
      {...rest}
    >
      {children}
    </a>
  ),
}));

afterEach(() => {
  cleanup();
});

const NOW = Math.floor(Date.now() / 1000);

function upstream(
  id: string,
  kind: Upstream['kind'],
  enabled = true,
): Upstream {
  return {
    id,
    name: id,
    kind,
    enabled,
    spec_revision: 1,
    base_url: null,
    warmup_enabled: false,
    warmup_dialect_plugin: null,
    status: {
      last_apply_error: null,
      last_apply_at_unix_secs: null,
      last_warmup_at_unix_secs: null,
    },
  } as Upstream;
}

function snap(
  window: SubscriptionQuotaWindow,
  utilization: number | null,
  state: QuotaSnapshot['state'] = 'fresh',
): QuotaSnapshot {
  return {
    window,
    state,
    source: 'api',
    utilization,
    status: null,
    resets_at_unix_secs:
      state === 'absent' || state === 'unobserved'
        ? null
        : NOW + 3 * 3600 + 12 * 60 + 30,
    surpassed_threshold: false,
    representative_claim: null,
    disabled_reason: null,
    extra_usage_enabled: null,
    extra_usage_monthly_limit: null,
    extra_usage_used_credits: null,
    observed_at_unix_millis: NOW * 1000,
    age_secs: 0,
  };
}

/** `[id, kind, enabled, runtime status, 5h, 7d]` */
type Spec = [
  string,
  Upstream['kind'],
  boolean,
  string,
  number | null,
  number | null,
];

function data(
  specs: Spec[],
  nudges: ReadonlyMap<string, OAuthReconnectNudge> = new Map(),
): UpstreamUsageData {
  const upstreams = specs.map(([id, kind, enabled]) =>
    upstream(id, kind, enabled),
  );
  const latest: LatestResponse = {
    now_unix_secs: NOW,
    max_staleness_secs: 300,
    upstreams: specs.map(([id, , , , five, seven]) => ({
      upstream_id: id,
      upstream_name: id,
      windows: [
        ...(five == null ? [] : [snap('5h', five)]),
        ...(seven == null ? [] : [snap('7d', seven)]),
      ],
    })),
  };
  return {
    rows: buildUpstreamUsageRows({
      upstreams,
      latest,
      status: specs.map(([id, , , status]) => ({
        id,
        status,
        last_apply_error: null,
      })),
      nudges,
      usageByUpstreamId: new Map(),
    }),
    isLoading: false,
    quotaPending: false,
    statusPending: false,
    usagePending: false,
    quotaError: false,
    quotaDenied: false,
  };
}

const rowNames = () =>
  screen
    .getAllByTestId('upstream-usage-row')
    .map((row) => row.querySelector('[title]')?.getAttribute('title'));

describe('UpstreamUsageTable', () => {
  it('adds one compact coupon column to a provider-scoped upstream table', () => {
    const usageData = data([
      ['claude', 'anthropic_oauth', true, 'active', 0.1, 0.2],
    ]);
    const inventory: CouponInventory = {
      total: 4,
      complete: true,
      supported: true,
      groups: [],
      credentialsStored: true,
    };
    render(
      <UpstreamUsageTable
        data={{ ...usageData, coupons: new Map([['claude', inventory]]) }}
      />,
    );
    expect(screen.getAllByText('Coupons')).toHaveLength(1);
    const button = screen.getByRole('button', {
      name: 'Coupons for claude: 4',
    });
    expect(button.textContent).toBe('×4');
    expect(button.closest('a')).toBeNull();
    expect(button.getAttribute('aria-haspopup')).toBe('dialog');
    expect(
      screen.getByRole('link', { name: /claude/ }).getAttribute('href'),
    ).toBe('/upstreams?selectedId=claude');
  });

  it('aligns mixed provider rows to the union of their observed windows', () => {
    const usageData = data([
      ['claude', 'anthropic_oauth', true, 'active', 0.1, 0.2],
      ['gemini', 'gemini_oauth', true, 'active', null, null],
    ]);
    usageData.rows[1]!.windows = [
      snap('gemini_5h', 0.3),
      snap('gemini_7d', 0.4),
    ];
    render(<UpstreamUsageTable data={usageData} />);
    const claude = screen.getByRole('link', { name: /claude/ });
    const gemini = screen.getByRole('link', { name: /gemini/ });
    expect(claude.querySelectorAll('[data-window]')).toHaveLength(4);
    expect(gemini.querySelectorAll('[data-window]')).toHaveLength(4);
    expect(
      claude
        .querySelector('[data-window="gemini_5h"]')
        ?.getAttribute('aria-hidden'),
    ).toBe('true');
    expect(
      gemini.querySelector('[data-window="5h"]')?.getAttribute('aria-hidden'),
    ).toBe('true');
    expect(screen.getAllByText('Coupons')).toHaveLength(1);
  });

  it('counts reconnect nudges only from the provider-scoped rows', () => {
    const usageData = data(
      [
        ['anthropic', 'anthropic_oauth', true, 'active', null, null],
        ['openai', 'openai_oauth', true, 'active', null, null],
      ],
      new Map<string, OAuthReconnectNudge>([
        [
          'openai',
          {
            tone: 'danger',
            reason: 'renewal_rejected',
            label: 'Reconnect required',
            description: 'Reconnect',
            actionLabel: 'Reconnect',
            expiresAt: null,
          },
        ],
      ]),
    );
    expect(
      countReconnectNudges(
        usageData.rows.filter((row) =>
          row.upstream.kind.startsWith('anthropic'),
        ),
      ),
    ).toBe(0);
    expect(
      countReconnectNudges(
        usageData.rows.filter((row) => row.upstream.kind.startsWith('openai')),
      ),
    ).toBe(1);
  });
  it('orders problems first, then quota by most-used window, API keys, disabled last', () => {
    const usageData = data([
      ['key-a', 'anthropic_api_key', true, 'active', null, null],
      ['calm', 'anthropic_oauth', true, 'active', 0.1, 0.2],
      ['off', 'anthropic_oauth', false, 'active', 0.99, 0.99],
      ['busy', 'anthropic_oauth', true, 'active', 0.3, 0.9],
      ['broken', 'anthropic_api_key', true, 'error', null, null],
    ]);
    usageData.rows
      .find((row) => row.upstream.id === 'busy')!
      .windows.push(snap('7d_fable', null, 'unobserved'));
    render(<UpstreamUsageTable data={usageData} />);

    expect(rowNames()).toEqual(['broken', 'busy', 'calm', 'key-a', 'off']);
    const rows = screen.getAllByTestId('upstream-usage-row');
    expect(rows[1]?.querySelector('a')?.getAttribute('href')).toBe(
      '/upstreams?selectedId=busy',
    );
    // Only problems speak: a healthy row has no status line.
    expect(within(rows[0]!).getByTestId('usage-row-status').textContent).toBe(
      'Error',
    );
    expect(within(rows[1]!).queryByTestId('usage-row-status')).toBeNull();

    // API-key upstreams say so instead of drawing empty meters.
    expect(within(rows[3]!).getByTestId('usage-no-quota').textContent).toBe(
      'No subscription quota',
    );
    expect(within(rows[3]!).queryAllByRole('meter')).toHaveLength(0);

    const busy7d = rows[1]!.querySelector('[data-window="7d"]')!;
    expect(busy7d.textContent).toContain('90%used');
    expect(busy7d.textContent).toContain('resets in 3h 12m');
    // Resets in 3h 12m 30s of a 7d window: 98% of it has elapsed.
    expect(
      within(busy7d as HTMLElement)
        .getByRole('meter')
        .getAttribute('aria-valuetext'),
    ).toBe('90% used, even pace 98%');
    expect(
      rows[1]!.querySelector('[data-window="7d_fable"]')?.textContent,
    ).toContain('No reading');
    // A window without a reading draws no pace tick.
    expect(
      rows[1]!.querySelector(
        '[data-window="7d_fable"] [data-slot="pace-marker"]',
      ),
    ).toBeNull();
  });

  it('omits the 5h header and cells for an all-weekly OAuth fleet', () => {
    const usageData = data([
      ['weekly-a', 'anthropic_oauth', true, 'active', null, 0.2],
      ['weekly-b', 'anthropic_oauth', true, 'active', null, 0.6],
      ['key', 'anthropic_api_key', true, 'active', 0.99, null],
    ]);
    for (const row of usageData.rows) {
      if (row.upstream.kind === 'anthropic_oauth') {
        row.windows.push(snap('5h', null, 'absent'));
      }
    }
    const { container } = render(<UpstreamUsageTable data={usageData} />);

    expect(screen.queryByText('5h')).toBeNull();
    expect(container.querySelectorAll('[data-window="5h"]')).toHaveLength(0);
    expect(screen.getAllByRole('meter')).toHaveLength(2);
    expect(screen.queryAllByText('No reading')).toHaveLength(0);
    expect(screen.queryByText('0%')).toBeNull();
    expect(screen.getByTestId('usage-no-quota').textContent).toBe(
      'No subscription quota',
    );
  });

  it('keeps an inert desktop cell for absent 5h in a mixed fleet and hides it when stacked', () => {
    const usageData = data([
      ['weekly', 'anthropic_oauth', true, 'active', null, 0.2],
      ['normal', 'anthropic_oauth', true, 'active', 0.4, 0.3],
      ['key', 'anthropic_api_key', true, 'active', null, null],
    ]);
    usageData.rows[0]!.windows.push(snap('5h', null, 'absent'));
    render(<UpstreamUsageTable data={usageData} />);

    expect(screen.getAllByText('5h')).toHaveLength(2);
    const weekly = screen.getByRole('link', { name: /weekly/ });
    const normal = screen.getByRole('link', { name: /normal/ });
    const absent = within(weekly).getByTestId('usage-absent-cell');
    expect(absent.getAttribute('data-window')).toBe('5h');
    expect(absent.getAttribute('aria-hidden')).toBe('true');
    expect(absent.textContent).toBe('');
    expect(within(absent).queryByRole('meter')).toBeNull();
    expect(within(weekly).queryAllByText('No reading')).toHaveLength(0);
    expect(within(weekly).queryByText('0%')).toBeNull();
    expect(within(weekly).getAllByTestId('usage-cell')).toHaveLength(1);
    expect(within(normal).getAllByTestId('usage-cell')).toHaveLength(2);
    const apiKeyRow = screen.getByTestId('usage-no-quota').closest('li');
    expect(apiKeyRow).not.toBeNull();
    expect(within(apiKeyRow!).queryByRole('meter')).toBeNull();
    expect(screen.getByTestId('usage-no-quota').textContent).toBe(
      'No subscription quota',
    );
  });

  it('ignores absent readings when computing max usage and ordering rows', () => {
    const usageData = data([
      ['weekly', 'anthropic_oauth', true, 'active', null, 0.2],
      ['normal', 'anthropic_oauth', true, 'active', 0.4, 0.3],
      ['absent-only', 'anthropic_oauth', true, 'active', null, null],
    ]);
    usageData.rows[0]!.windows.push(snap('5h', 0.99, 'absent'));
    usageData.rows[2]!.windows.push(snap('5h', 1, 'absent'));

    expect(rowMaxUsedPct(usageData.rows[0]!)).toBe(20);
    expect(rowMaxUsedPct(usageData.rows[2]!)).toBeNull();
    expect(
      sortUpstreamRowsByUsage(usageData.rows).map((row) => row.upstream.id),
    ).toEqual(['normal', 'weekly', 'absent-only']);
  });

  it('preserves fresh and unobserved 5h cells for normal subscription plans', () => {
    const usageData = data([
      ['normal', 'anthropic_oauth', true, 'active', 0.4, 0.3],
      ['unknown', 'anthropic_oauth', true, 'active', null, 0.2],
    ]);
    usageData.rows[1]!.windows.push(snap('5h', null, 'unobserved'));
    render(<UpstreamUsageTable data={usageData} />);

    expect(screen.getAllByText('5h')).toHaveLength(3);
    const normal = screen.getByRole('link', { name: /normal/ });
    const unknown = screen.getByRole('link', { name: /unknown/ });
    expect(
      within(normal)
        .getByRole('meter', { name: '5h window used' })
        .getAttribute('aria-valuenow'),
    ).toBe('40');
    expect(
      within(unknown)
        .getByRole('meter', { name: '5h window used' })
        .getAttribute('aria-valuetext'),
    ).toBe('No reading');
    expect(screen.queryByTestId('usage-absent-cell')).toBeNull();
  });

  it('retains all existing columns and skeleton cells while quota is pending', () => {
    const usageData = data([
      ['pending', 'anthropic_oauth', true, 'active', null, null],
    ]);
    const { container } = render(
      <UpstreamUsageTable data={{ ...usageData, quotaPending: true }} />,
    );

    expect(screen.getAllByText('5h')).toHaveLength(2);
    expect(screen.getAllByText('7d')).toHaveLength(2);
    expect(screen.getAllByText('7d (Fable)')).toHaveLength(2);
    expect(screen.getAllByTestId('usage-cell')).toHaveLength(3);
    expect(screen.queryAllByRole('meter')).toHaveLength(0);
    expect(screen.queryAllByText('No reading')).toHaveLength(0);
    expect(container.querySelectorAll('.skeleton')).toHaveLength(9);
  });

  it('removes and restores the 5h column as the reported plan changes', () => {
    const usageData = data([
      ['changing', 'anthropic_oauth', true, 'active', 0.4, 0.3],
    ]);
    const { rerender } = render(<UpstreamUsageTable data={usageData} />);
    expect(screen.getByRole('meter', { name: '5h window used' })).toBeTruthy();

    const weeklyData = {
      ...usageData,
      rows: usageData.rows.map((row) => ({
        ...row,
        windows: [snap('5h', null, 'absent'), snap('7d', 0.3)],
      })),
    };
    rerender(<UpstreamUsageTable data={weeklyData} />);
    expect(screen.queryByText('5h')).toBeNull();
    expect(screen.queryByRole('meter', { name: '5h window used' })).toBeNull();

    rerender(<UpstreamUsageTable data={usageData} />);
    expect(screen.getByRole('meter', { name: '5h window used' })).toBeTruthy();
  });
  it('renders only reported OpenAI subscription windows', () => {
    render(
      <UpstreamUsageTable
        data={data([['pro', 'openai_oauth', true, 'active', null, 0.4]])}
      />,
    );
    const row = screen.getByTestId('upstream-usage-row');
    expect(row.querySelector('[data-window="5h"]')).toBeNull();
    expect(row.querySelector('[data-window="7d"]')?.textContent).toContain(
      '40%used',
    );
    expect(row.textContent).toContain('7d');
    expect(row.textContent).not.toContain('No subscription quota');
  });

  it.each([
    ['xai_weekly', '7d'],
    ['xai_monthly', '1mo'],
  ] as const)('renders only the reported %s', (window, label) => {
    const providerData = data([
      ['grok', 'xai_oauth', true, 'active', null, null],
    ]);
    providerData.rows[0]!.windows = [snap(window, 0.14)];
    render(<UpstreamUsageTable data={providerData} />);
    const row = screen.getByTestId('upstream-usage-row');
    const cells = [...row.querySelectorAll('[data-window]')];
    expect(cells.map((cell) => cell.getAttribute('data-window'))).toEqual([
      window,
    ]);
    expect(cells[0]?.textContent).toContain('14%used');
    expect(row.textContent).toContain(label);
    expect(row.textContent).not.toContain('No subscription quota');
  });
  it('shows both Muse Code windows with compact labels', () => {
    const providerData = data([
      ['muse', 'muse_oauth', true, 'active', null, null],
    ]);
    providerData.rows[0]!.windows = [
      snap('muse_5h', 0.14),
      snap('muse_7d', 0.32),
    ];
    render(<UpstreamUsageTable data={providerData} />);
    const row = screen.getByTestId('upstream-usage-row');
    const cells = [...row.querySelectorAll('[data-window]')];
    expect(cells.map((cell) => cell.getAttribute('data-window'))).toEqual([
      'muse_5h',
      'muse_7d',
    ]);
    expect(cells[0]?.textContent).toContain('14%used');
    expect(cells[0]?.textContent).toContain('5h');
    expect(cells[1]?.textContent).toContain('32%used');
    expect(cells[1]?.textContent).toContain('7d');
  });

  it('omits an OpenAI window with no reported utilization', () => {
    const providerData = data([
      ['pro', 'openai_oauth', true, 'active', 0.0, 0.18],
    ]);
    providerData.rows[0]!.windows[0]!.utilization = null;
    render(<UpstreamUsageTable data={providerData} />);
    const row = screen.getByTestId('upstream-usage-row');
    expect(row.querySelector('[data-window="5h"]')).toBeNull();
    expect(row.querySelector('[data-window="7d"]')?.textContent).toContain(
      '18%used',
    );
  });

  it.each([['openai_oauth', '5h', '7d']] as const)(
    'omits absent windows across a weekly-only %s fleet and preserves mixed-row alignment',
    (kind, shortWindow, weeklyWindow) => {
      const weekly = {
        ...data([['weekly', kind, true, 'active', null, null]]).rows[0]!,
        windows: [snap(shortWindow, null, 'absent'), snap(weeklyWindow, 0.2)],
      };
      const usageData = {
        ...data([]),
        rows: [weekly],
      };
      const { rerender } = render(<UpstreamUsageTable data={usageData} />);
      expect(
        screen
          .getByTestId('upstream-usage-row')
          .querySelector(`[data-window="${shortWindow}"]`),
      ).toBeNull();

      rerender(
        <UpstreamUsageTable
          data={{
            ...usageData,
            rows: [
              weekly,
              {
                ...weekly,
                upstream: { ...weekly.upstream, id: 'normal', name: 'normal' },
                windows: [snap(shortWindow, 0.4), snap(weeklyWindow, 0.3)],
              },
            ],
          }}
        />,
      );
      const absent = within(
        screen.getByRole('link', { name: /weekly/ }),
      ).getByTestId('usage-absent-cell');
      expect(absent.getAttribute('data-window')).toBe(shortWindow);
      expect(absent.className).toBe('hidden @4xl:block');
      expect(absent.textContent).toBe('');
    },
  );

  it.each([
    ['absent', 'not-reported', 'Not reported'],
    ['unobserved', 'no-reading', 'No reading'],
  ] as const)(
    'keeps a %s Gemini 5h beside a weekly reading as a placeholder cell on provider pages',
    (state, placeholder, text) => {
      const usageData = data([
        ['gemini', 'gemini_oauth', true, 'active', null, null],
      ]);
      usageData.rows[0]!.windows = [
        snap('gemini_5h', null, state),
        snap('gemini_7d', 1),
        snap('third_party_5h', null, 'absent'),
        snap('third_party_7d', null, 'absent'),
      ];
      const { container } = render(<UpstreamUsageTable data={usageData} />);
      // Provider columns: the placeholder keeps Gemini 5h; the wholly absent
      // Claude·OSS group stays hidden, and Gemini omits the Coupons column.
      expect(
        Array.from(
          container.querySelectorAll('[aria-hidden="true"].border-b > span'),
          (span) => span.textContent,
        ),
      ).toEqual(['Upstream', 'Gemini 5h', 'Gemini 7d']);
      const cell = screen.getByTestId('usage-slot-placeholder');
      expect(cell.getAttribute('data-window')).toBe('gemini_5h');
      expect(cell.getAttribute('data-state')).toBe(placeholder);
      expect(cell.getAttribute('aria-hidden')).toBeNull();
      expect(cell.textContent).toContain(text);
      expect(cell.textContent).not.toMatch(/%|used|resets|Reset/);
      expect(within(cell).queryByRole('meter')).toBeNull();
      expect(screen.queryByTestId('usage-absent-cell')).toBeNull();
      expect(screen.queryByTestId('usage-cell-empty')).toBeNull();
      expect(
        screen.getByRole('meter', {
          name: 'Gemini models · weekly limit window used',
        }),
      ).toBeTruthy();
    },
  );

  it.each([
    ['stale', 0.42, '42%used'],
    ['unobserved', null, 'No reading'],
  ] as const)(
    'keeps an Anthropic %s 5h slot visible',
    (state, utilization, text) => {
      const providerData = data([
        ['claude', 'anthropic_oauth', true, 'active', 0.42, 0.18],
      ]);
      const row = providerData.rows[0];
      const fiveHour = row?.windows.find((window) => window.window === '5h');
      if (!fiveHour) throw new Error('Missing Anthropic 5h fixture');
      fiveHour.state = state;
      fiveHour.utilization = utilization;

      render(<UpstreamUsageTable data={providerData} />);

      const usageRow = screen.getByTestId('upstream-usage-row');
      const fiveHourCell = usageRow.querySelector('[data-window="5h"]');
      expect(fiveHourCell).not.toBeNull();
      expect(
        fiveHourCell?.querySelector('[data-testid="usage-cell-empty"]'),
      ).toBeNull();
      expect(fiveHourCell?.textContent).toContain(text);
    },
  );

  it('renders Gemini quota windows with their labels', () => {
    const providerData = data([
      ['antigravity', 'gemini_oauth', true, 'active', null, null],
    ]);
    const rowData = providerData.rows.at(0);
    if (!rowData) throw new Error('Missing Gemini upstream fixture');
    rowData.windows = [
      snap('third_party_7d', 0.5),
      snap('gemini_5h', 0.75),
      snap('third_party_5h', 0.5),
      snap('gemini_7d', 0.25),
    ];
    render(<UpstreamUsageTable data={providerData} />);
    const row = screen.getByTestId('upstream-usage-row');
    expect(
      Array.from(row.querySelectorAll('[data-window]'), (cell) =>
        cell.getAttribute('data-window'),
      ),
    ).toEqual(['gemini_5h', 'gemini_7d', 'third_party_5h', 'third_party_7d']);
    expect(within(row).getByText('Gemini 5h')).toBeDefined();
    expect(within(row).getByText('Gemini 7d')).toBeDefined();
    expect(within(row).getByText('Claude·OSS 5h')).toBeDefined();
    expect(within(row).getByText('Claude·OSS 7d')).toBeDefined();
  });

  it('keeps a disabled expired OAuth warning above quota danger and disabled healthy rows', () => {
    const nudge: OAuthReconnectNudge = {
      reason: 'refresh_token_expired',
      tone: 'danger',
      label: 'Refresh token expired',
      description: 'Reconnect the account.',
      actionLabel: 'Reconnect',
      expiresAt: NOW - 1,
    };
    const rows = buildUpstreamUsageRows({
      upstreams: [
        upstream('disabled-expired', 'anthropic_oauth', false),
        upstream('quota-danger', 'anthropic_oauth', true),
        upstream('disabled-healthy', 'anthropic_oauth', false),
      ],
      latest: {
        now_unix_secs: NOW,
        max_staleness_secs: 300,
        upstreams: [
          {
            upstream_id: 'quota-danger',
            upstream_name: 'quota-danger',
            windows: [snap('5h', 0.99)],
          },
          {
            upstream_id: 'disabled-healthy',
            upstream_name: 'disabled-healthy',
            windows: [snap('5h', 0.99)],
          },
        ],
      },
      status: [
        { id: 'disabled-expired', status: 'active', last_apply_error: null },
        { id: 'quota-danger', status: 'active', last_apply_error: null },
        { id: 'disabled-healthy', status: 'active', last_apply_error: null },
      ],
      nudges: new Map([['disabled-expired', nudge]]),
      usageByUpstreamId: new Map(),
    });

    expect(sortUpstreamRowsByUsage(rows).map((row) => row.upstream.id)).toEqual(
      ['disabled-expired', 'quota-danger', 'disabled-healthy'],
    );

    render(<UpstreamUsageTable data={{ ...data([]), rows }} />);
    const firstRow = screen.getAllByTestId('upstream-usage-row')[0]!;
    expect(
      within(firstRow).getByTestId('usage-row-status').textContent,
    ).toContain('Refresh token expired');
    expect(
      within(firstRow).getByTestId('usage-row-status').textContent,
    ).toContain('Disabled');
  });
  it('keeps a disabled rejected credential above a healthy enabled 96% quota row', () => {
    const nudge: OAuthReconnectNudge = {
      reason: 'renewal_rejected',
      tone: 'danger',
      label: 'Token renewal failed',
      description: 'Reconnect the account.',
      actionLabel: 'Reconnect',
      expiresAt: null,
    };
    const rows = data(
      [
        ['disabled-rejected', 'anthropic_oauth', false, 'active', null, null],
        ['enabled-quota', 'anthropic_oauth', true, 'active', 0.96, null],
      ],
      new Map([['disabled-rejected', nudge]]),
    ).rows;

    expect(sortUpstreamRowsByUsage(rows).map((row) => row.upstream.id)).toEqual(
      ['disabled-rejected', 'enabled-quota'],
    );
  });

  it('shows every row up to the limit, then the rest behind Show all N', () => {
    const specs: Spec[] = Array.from({ length: 11 }, (_, index) => [
      `q${String(index).padStart(2, '0')}`,
      'anthropic_oauth',
      true,
      'active',
      index / 100,
      null,
    ]);
    const { rerender } = render(
      <UpstreamUsageTable collapsedRows={8} data={data(specs.slice(0, 8))} />,
    );
    expect(screen.getAllByTestId('upstream-usage-row')).toHaveLength(8);
    expect(screen.queryByTestId('upstream-usage-toggle')).toBeNull();

    rerender(<UpstreamUsageTable collapsedRows={8} data={data(specs)} />);
    expect(screen.getAllByTestId('upstream-usage-row')).toHaveLength(8);
    // Most used first, so the hidden rows are the calmest.
    expect(rowNames()[0]).toBe('q10');
    const toggle = screen.getByTestId('upstream-usage-toggle');
    expect(toggle.textContent).toBe('Show all 11');
    expect(toggle.getAttribute('aria-expanded')).toBe('false');

    fireEvent.click(toggle);
    expect(screen.getAllByTestId('upstream-usage-row')).toHaveLength(11);
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(toggle.textContent).toBe('Show fewer');
  });

  it('keeps each provider page layout columns by default', () => {
    const headerLabels = (container: HTMLElement) =>
      Array.from(
        container.querySelectorAll('[aria-hidden="true"].border-b > span'),
        (span) => span.textContent,
      ).filter((text) => text !== 'Upstream' && text !== 'Coupons');

    const geminiOnly = data([
      ['gemini', 'gemini_oauth', true, 'active', null, null],
    ]);
    geminiOnly.rows[0]!.windows = [
      snap('gemini_5h', 0.3),
      snap('gemini_7d', 0.35),
      snap('third_party_5h', 0.9),
      snap('third_party_7d', 0.7),
    ];
    const { container, unmount } = render(
      <UpstreamUsageTable data={geminiOnly} />,
    );
    expect(headerLabels(container)).toEqual([
      'Gemini 5h',
      'Gemini 7d',
      'Claude·OSS 5h',
      'Claude·OSS 7d',
    ]);
    expect(container.querySelector('[data-column]')).toBeNull();
    unmount();

    const anthropicOnly = data([
      ['claude', 'anthropic_oauth', true, 'active', 0.1, 0.2],
    ]);
    anthropicOnly.rows[0]!.windows.push(snap('7d_fable', 0.6));
    const provider = render(<UpstreamUsageTable data={anthropicOnly} />);
    expect(headerLabels(provider.container)).toEqual([
      '5h',
      '7d',
      '7d (Fable)',
    ]);
  });
});

describe('UpstreamUsageTable retained Gemini readings', () => {
  const T1 = NOW - 3600;

  function observedAt(
    snapshot: QuotaSnapshot,
    observedUnixSecs: number,
  ): QuotaSnapshot {
    return {
      ...snapshot,
      observed_at_unix_millis: observedUnixSecs * 1000,
      age_secs: NOW - observedUnixSecs,
    };
  }

  function rawMeter(
    group: PeriodUnknownQuotaMeter['group'],
    observedUnixSecs: number,
  ): PeriodUnknownQuotaMeter {
    return {
      group,
      model_id: `${group}-unlabeled`,
      known_period: null,
      remaining_fraction: 0.5,
      utilization: 0.5,
      reset_time_unix_secs: null,
      origin: 'retrieve_user_quota_summary',
      source: 'api',
      state: 'fresh',
      observed_at_unix_millis: observedUnixSecs * 1000,
      age_secs: NOW - observedUnixSecs,
    };
  }

  /** t1: both 5h at 20%. t2: both weeklies at 100% plus unlabeled raw meters. */
  function retainedFleet(fiveHourObserved: number) {
    const usageData = data([
      ['gemini', 'gemini_oauth', true, 'active', null, null],
    ]);
    usageData.rows[0] = {
      ...usageData.rows[0]!,
      windows: [
        observedAt(snap('gemini_5h', 0.2), fiveHourObserved),
        observedAt(snap('gemini_7d', 1), NOW),
        observedAt(snap('third_party_5h', 0.2), fiveHourObserved),
        observedAt(snap('third_party_7d', 1), NOW),
      ],
      periodUnknownMeters: [
        rawMeter('gemini', NOW),
        rawMeter('third_party', NOW),
      ],
    };
    return usageData;
  }

  const cell = (container: HTMLElement, window: string) =>
    container.querySelector(
      `[data-testid="usage-cell"][data-window="${window}"]`,
    ) as HTMLElement;

  it('marks retained 5h readings in both Gemini groups as stale', () => {
    const { container } = render(
      <UpstreamUsageTable data={retainedFleet(T1)} />,
    );
    for (const [window, name] of [
      ['gemini_5h', 'Gemini models · 5-hour limit'],
      ['third_party_5h', 'Claude and GPT-OSS models · 5-hour limit'],
    ] as const) {
      const retained = cell(container, window);
      expect(retained.dataset.state).toBe('stale');
      expect(retained.textContent).toContain('20%used');
      expect(within(retained).getByText('Stale · 1h ago')).toBeTruthy();
      expect(retained.textContent).not.toContain('resets in');
      const meter = within(retained).getByRole('meter', {
        name: `${name} window used, stale reading`,
      });
      expect(meter.querySelector('[data-slot="pace-marker"]')).toBeNull();
    }
    for (const window of ['gemini_7d', 'third_party_7d']) {
      const current = cell(container, window);
      expect(current.dataset.state).toBeUndefined();
      expect(current.textContent).toContain('100%used');
      expect(current.textContent).toContain('resets in');
    }
  });

  it('marks a 5h reading retained behind a newer raw meter alone', () => {
    const usageData = data([
      ['gemini', 'gemini_oauth', true, 'active', null, null],
    ]);
    usageData.rows[0] = {
      ...usageData.rows[0]!,
      windows: [
        observedAt(snap('gemini_5h', 0.2), T1),
        observedAt(snap('gemini_7d', 0.4), T1),
      ],
      periodUnknownMeters: [rawMeter('gemini', NOW)],
    };
    const { container } = render(<UpstreamUsageTable data={usageData} />);
    expect(cell(container, 'gemini_5h').dataset.state).toBe('stale');
    expect(cell(container, 'gemini_7d').dataset.state).toBe('stale');
  });

  it('keeps same-observation readings current', () => {
    const { container } = render(
      <UpstreamUsageTable data={retainedFleet(NOW)} />,
    );
    for (const window of [
      'gemini_5h',
      'gemini_7d',
      'third_party_5h',
      'third_party_7d',
    ]) {
      const current = cell(container, window);
      expect(current.dataset.state).toBeUndefined();
      expect(current.textContent).not.toContain('Stale');
      expect(current.textContent).toContain('resets in');
    }
    expect(screen.queryByRole('meter', { name: /stale reading/ })).toBeNull();
  });
});

describe('Gemini and API-key coupon column removal', () => {
  it('omits Coupons header, pr-20, and coupon triggers for Gemini-only fleet', () => {
    const usageData = data([
      ['gemini-1', 'gemini_oauth', true, 'active', null, null],
      ['gemini-key', 'gemini_api_key', true, 'active', null, null],
    ]);
    usageData.rows[0]!.windows = [
      snap('gemini_5h', 0.2),
      snap('gemini_7d', 0.3),
    ];
    const { container } = render(<UpstreamUsageTable data={usageData} />);
    expect(screen.queryByText('Coupons')).toBeNull();
    expect(screen.queryAllByTestId('upstream-coupons')).toHaveLength(0);
    const header = screen.getByTestId('upstream-usage-header');
    expect(header.className).toContain('pr-3');
    expect(header.className).not.toContain('pr-20');
    for (const link of container.querySelectorAll('a')) {
      expect(link.className).not.toContain('pr-20');
    }
    expect(container.querySelector('.pr-20')).toBeNull();
  });

  it('shows Coupons header in mixed fleets while omitting triggers and mobile pr-20 on Gemini and API-key rows', () => {
    const usageData = data([
      ['claude', 'anthropic_oauth', true, 'active', 0.1, 0.2],
      ['gemini', 'gemini_oauth', true, 'active', null, null],
      ['key', 'anthropic_api_key', true, 'active', null, null],
    ]);
    usageData.rows[1]!.windows = [
      snap('gemini_5h', 0.2),
      snap('gemini_7d', 0.3),
    ];
    render(<UpstreamUsageTable data={usageData} />);
    expect(screen.getAllByText('Coupons')).toHaveLength(1);
    const triggers = screen.getAllByTestId('upstream-coupons');
    expect(triggers).toHaveLength(1);
    expect(triggers[0]!.getAttribute('aria-label')).toContain('claude');
    const claudeLi = screen
      .getByRole('link', { name: /claude/ })
      .closest('li')!;
    const geminiLi = screen
      .getByRole('link', { name: /gemini/ })
      .closest('li')!;
    const keyLi = screen.getByRole('link', { name: /key/ }).closest('li')!;
    expect(claudeLi.querySelector('.pr-20')).not.toBeNull();
    expect(geminiLi.querySelector('.pr-20')).toBeNull();
    expect(keyLi.querySelector('.pr-20')).toBeNull();
  });

  it('hides the Coupons column when all coupon-capable upstreams sit behind the collapsed list', () => {
    const specs: Spec[] = Array.from({ length: 8 }, (_, index) => [
      `gemini-${index + 1}`,
      'gemini_oauth',
      true,
      'active',
      null,
      null,
    ]);
    specs.push(['claude-hidden', 'anthropic_oauth', true, 'active', 0.1, 0.2]);
    const usageData = data(specs);
    for (let i = 0; i < 8; i += 1) {
      usageData.rows[i]!.windows = [
        snap('gemini_5h', 0.9),
        snap('gemini_7d', 0.8),
      ];
    }

    render(<UpstreamUsageTable data={usageData} />);
    expect(screen.queryByText('Coupons')).toBeNull();
    expect(screen.queryAllByTestId('upstream-coupons')).toHaveLength(0);
    const header = screen.getByTestId('upstream-usage-header');
    expect(header.className).toContain('pr-3');
    expect(header.className).not.toContain('pr-20');

    fireEvent.click(screen.getByTestId('upstream-usage-toggle'));
    expect(screen.getAllByText('Coupons')).toHaveLength(1);
    expect(screen.getAllByTestId('upstream-coupons')).toHaveLength(1);
    expect(screen.getByTestId('upstream-usage-header').className).toContain(
      'pr-20',
    );
  });
});

describe('UpstreamUsageTable coupon urgency nudges', () => {
  const NOW = Date.now();

  function makeCouponFleet(
    entries: CouponInventoryResponse['upstreams'],
    upstreams: readonly Upstream[],
  ) {
    const fleet: CouponInventoryResponse = { upstreams: entries };
    return new Map(
      upstreams.map((upstream) => [
        upstream.id,
        couponInventoryForUpstream({ upstream, fleet, nowMs: NOW }),
      ]),
    );
  }

  function anthropicEntry(
    id: string,
    {
      endsAt = new Date(NOW + 7 * 86_400_000).toISOString(),
      clears = ['7d'],
      usableNow = true,
      blocking = [] as string[],
    } = {},
  ): CouponInventoryResponse['upstreams'][number] {
    return {
      upstream_id: id,
      provider: 'anthropic',
      account_id: `${id}-acc`,
      organization_id: `${id}-org`,
      openai: null,
      cedar_ember: {
        eligible: true,
        ineligible_reason: null,
        at_limit: null,
        grants: [
          {
            id: `${id}-grant`,
            label: 'Weekly reset',
            type: 'weekly',
            gives_back_weekly: false,
            unavailable_reason: null,
            resets_total: 1,
            resets_left: 1,
            starts_at: null,
            ends_at: endsAt,
            clears,
            paused: false,
            usable_now: usableNow,
            use_requires_limit: false,
            percent_used: {},
            blocking,
          },
        ],
        next_grant_id: null,
        weekly_resets_at: null,
        cooldown_until: null,
      },
    };
  }

  function openaiEntry(
    id: string,
    {
      expiresAt = new Date(NOW + 7 * 86_400_000).toISOString(),
      usedPercent = 50,
      resetInSecs = 4 * 3600,
    } = {},
  ): CouponInventoryResponse['upstreams'][number] {
    return {
      upstream_id: id,
      provider: 'openai',
      account_id: `${id}-acc`,
      organization_id: null,
      cedar_ember: null,
      openai: {
        available_count: 1,
        manual_redemption: {
          windows: [
            {
              window: '7d',
              used_percent: usedPercent,
              resets_at_unix_secs: Math.floor(NOW / 1000) + resetInSecs,
              duration_seconds: 604800,
            },
          ],
        },
        credits: [
          {
            id: `${id}-credit`,
            reset_type: 'codex_rate_limits',
            status: 'available',
            is_supported_by_plan: true,
            granted_at: null,
            expires_at: expiresAt,
            title: 'Full reset',
            description: null,
          },
        ],
      },
    };
  }

  it('highlights quiet, <=24h expiry, and before-reset expiry states across Anthropic and OpenAI', () => {
    const usageData = data([
      ['anthropic-quiet-full', 'anthropic_oauth', true, 'active', 0.1, 1.0],
      ['anthropic-before-reset', 'anthropic_oauth', true, 'active', 0.1, 0.45],
      ['anthropic-expiry-24h', 'anthropic_oauth', true, 'active', 0.1, 0.2],
      ['openai-quiet-full', 'openai_oauth', true, 'active', 0.1, 1.0],
      ['openai-before-reset', 'openai_oauth', true, 'active', 0.1, 0.29],
      ['openai-expiry-24h', 'openai_oauth', true, 'active', 0.1, 0.42],
    ]);
    // Set 7d reset to 5 days ahead so a 2-day coupon expires before reset.
    const fiveDaysResetSecs = Math.floor(NOW / 1000) + 5 * 86_400;
    for (const row of usageData.rows) {
      row.windows = row.windows.map((w) =>
        w.window === '7d'
          ? { ...w, resets_at_unix_secs: fiveDaysResetSecs }
          : w,
      );
    }

    const soonIso = new Date(NOW + 4 * 3_600_000).toISOString();
    const beforeResetIso = new Date(NOW + 2 * 86_400_000).toISOString();
    const coupons = makeCouponFleet(
      [
        anthropicEntry('anthropic-quiet-full'),
        anthropicEntry('anthropic-before-reset', { endsAt: beforeResetIso }),
        anthropicEntry('anthropic-expiry-24h', { endsAt: soonIso }),
        openaiEntry('openai-quiet-full', {
          usedPercent: 100,
          resetInSecs: 5 * 86_400,
        }),
        openaiEntry('openai-before-reset', {
          expiresAt: beforeResetIso,
          usedPercent: 0,
          resetInSecs: 5 * 86_400,
        }),
        openaiEntry('openai-expiry-24h', {
          expiresAt: soonIso,
          usedPercent: 20,
          resetInSecs: 5 * 86_400,
        }),
      ],
      usageData.rows.map((row) => row.upstream),
    );

    render(<UpstreamUsageTable data={{ ...usageData, coupons }} />);

    const trigger = (id: string) =>
      screen.getByRole('button', {
        name: new RegExp(`^Coupons for ${id}:`),
      });

    // 100% full windows with comfortable coupon expiry remain quiet (option 2).
    expect(trigger('anthropic-quiet-full').dataset.nudge).toBe('quiet');
    expect(trigger('anthropic-quiet-full').dataset.expiresSoon).toBeUndefined();
    expect(trigger('anthropic-quiet-full').className).toContain(
      'text-text-muted',
    );

    expect(trigger('anthropic-before-reset').dataset.nudge).toBe('expiry');
    expect(trigger('anthropic-before-reset').dataset.expiresSoon).toBe('true');
    expect(trigger('anthropic-before-reset').className).toContain(
      'text-warn-text',
    );
    expect(trigger('anthropic-before-reset').getAttribute('title')).toContain(
      'before natural reset',
    );

    expect(trigger('anthropic-expiry-24h').dataset.nudge).toBe('expiry');
    expect(trigger('anthropic-expiry-24h').dataset.expiresSoon).toBe('true');
    expect(trigger('anthropic-expiry-24h').className).toContain(
      'text-warn-text',
    );
    expect(trigger('anthropic-expiry-24h').className).toContain('bg-warn/12');

    expect(trigger('openai-quiet-full').dataset.nudge).toBe('quiet');
    expect(trigger('openai-before-reset').dataset.nudge).toBe('expiry');
    expect(trigger('openai-before-reset').dataset.expiresSoon).toBe('true');
    expect(trigger('openai-before-reset').className).toContain(
      'text-warn-text',
    );
    expect(trigger('openai-expiry-24h').dataset.nudge).toBe('expiry');
    expect(trigger('openai-expiry-24h').dataset.expiresSoon).toBe('true');
    expect(trigger('openai-expiry-24h').className).toContain('text-warn-text');
  });

  it('warns about a known OpenAI credit expiry while quota is unavailable', () => {
    const usageData = data([
      ['openai', 'openai_oauth', true, 'active', null, null],
    ]);
    const soon = new Date(NOW + 4 * 3_600_000).toISOString();
    const entry = openaiEntry('openai', { expiresAt: soon });
    const later = openaiEntry('later');
    if (!entry.openai || !later.openai)
      throw new Error('Missing native fixture');
    entry.openai.manual_redemption = null;
    entry.openai.available_count = 2;
    entry.openai.credits.push(...later.openai.credits);
    const coupons = makeCouponFleet(
      [entry],
      usageData.rows.map((row) => row.upstream),
    );
    render(
      <UpstreamUsageTable
        data={{ ...usageData, coupons, quotaPending: true }}
      />,
    );
    const trigger = screen.getByRole('button', {
      name: /^Coupons for openai: 2/,
    });
    expect(trigger.className).toContain('text-warn-text');
    expect(trigger.dataset.expiresSoon).toBe('true');
    expect(trigger.getAttribute('title')).toContain('Earliest');
  });

  it('suppresses nudges while quota is pending, errored, claiming, or awaiting pendingOp confirmation', () => {
    const usageData = data([
      ['claude-a', 'anthropic_oauth', true, 'active', 0.1, 1.0],
      ['claude-b', 'anthropic_oauth', true, 'active', 0.1, 1.0],
    ]);
    const soonIso = new Date(NOW + 4 * 3_600_000).toISOString();
    const coupons = makeCouponFleet(
      [
        anthropicEntry('claude-a', { endsAt: soonIso }),
        anthropicEntry('claude-b', { endsAt: soonIso }),
      ],
      usageData.rows.map((row) => row.upstream),
    );
    savePendingLimitResetOp({
      upstream_id: 'claude-b',
      account_id: 'claude-b-acc',
      organization_id: 'claude-b-org',
      grant_id: 'claude-b-grant',
      request_id: 'req-1',
      started_at_unix_secs: Math.floor(NOW / 1000),
    });

    try {
      const { rerender } = render(
        <UpstreamUsageTable
          data={{
            ...usageData,
            coupons,
            claimingUpstreamIds: new Set(['claude-a']),
          }}
        />,
      );
      expect(
        screen.getByRole('button', { name: /^Coupons for claude-a:/ }).dataset
          .nudge,
      ).toBe('quiet');
      expect(
        screen.getByRole('button', { name: /^Coupons for claude-b:/ }).dataset
          .nudge,
      ).toBe('quiet');

      clearPendingLimitResetOp('claude-b');
      rerender(
        <UpstreamUsageTable
          data={{ ...usageData, coupons, quotaError: true }}
        />,
      );
      expect(
        screen.getByRole('button', { name: /^Coupons for claude-a:/ }).dataset
          .nudge,
      ).toBe('quiet');
    } finally {
      clearPendingLimitResetOp('claude-b');
    }
  });

  it('formats 7d cost from virtual_cost_micros without double division', () => {
    const usageSeries: UsageSeries[] = [
      {
        key: 'openai-wif',
        buckets: [
          {
            bucket_start_unix_secs: NOW - 3600,
            request_count: 10,
            input_tokens: 1_000,
            output_tokens: 500,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
            error_count: 0,
            virtual_cost_micros: 61_740_000,
            latency_ms_sum: 1000,
            latency_count: 10,
          },
        ],
      },
      {
        key: 'anthropic-tiny',
        buckets: [
          {
            bucket_start_unix_secs: NOW - 3600,
            request_count: 1,
            input_tokens: 100,
            output_tokens: 50,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
            error_count: 0,
            virtual_cost_micros: 4_000,
            latency_ms_sum: 100,
            latency_count: 1,
          },
        ],
      },
    ];
    const upstreams: Upstream[] = [
      {
        ...upstream('openai-wif', 'openai_api_key', true),
        credential_mode: 'wif',
      } as Upstream,
      upstream('anthropic-tiny', 'anthropic_api_key', true),
    ];
    const usageByUpstreamId = aggregateUpstreamUsage7d(usageSeries);
    const rows = buildUpstreamUsageRows({
      upstreams,
      latest: undefined,
      status: upstreams.map((u) => ({
        id: u.id,
        status: 'active',
        last_apply_error: null,
      })),
      nudges: new Map(),
      usageByUpstreamId,
    });

    render(
      <UpstreamUsageTable
        data={{
          rows,
          isLoading: false,
          quotaPending: false,
          statusPending: false,
          usagePending: false,
          quotaError: false,
          quotaDenied: false,
        }}
      />,
    );

    const wifRow = screen.getByRole('link', { name: /openai-wif/ });
    expect(wifRow.textContent).toContain('$61.74 / 7d');
    expect(wifRow.textContent).not.toContain('$0.0001 / 7d');

    const tinyRow = screen.getByRole('link', { name: /anthropic-tiny/ });
    expect(tinyRow.textContent).toContain('<$0.01 / 7d');
  });
});
