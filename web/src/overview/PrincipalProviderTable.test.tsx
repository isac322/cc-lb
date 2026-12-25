import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import { type ComponentProps, type ReactNode, useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
  DashboardUsageResponse,
  PricingCompleteness,
  UsageBucket,
} from '../lib/api';
import { PROVIDER_FAMILIES, PROVIDER_LABELS } from '../lib/providers';
import { PrincipalProviderTable as Table } from './PrincipalProviderTable';
import {
  type MergedPrincipalUsage,
  mergePrincipalProviderUsage,
} from './principalMerge';

vi.mock('@tanstack/react-router', () => ({
  Link: ({ children, to }: { children: ReactNode; to: string }) => (
    <a href={to}>{children}</a>
  ),
  useRouter: () => ({
    navigate: vi.fn(),
    buildLocation: ({ to }: { to: string }) => ({ publicHref: to }),
    history: { createHref: (href: string) => href },
  }),
}));
afterEach(cleanup);

/** The table with the order that its section keeps in the address. */
function PrincipalProviderTable(
  props: Omit<ComponentProps<typeof Table>, 'ascending' | 'onSort'>,
) {
  const [ascending, setAscending] = useState(false);
  return (
    <Table
      {...props}
      ascending={ascending}
      onSort={() => setAscending(!ascending)}
    />
  );
}

function row(
  name: string,
  state: PricingCompleteness,
  cost = 0,
): MergedPrincipalUsage {
  const pricing = {
    pricing_completeness: state,
    request_count: state === 'partial' ? 2 : 1,
    priced_request_count:
      state === 'priced' || state === 'known_zero' || state === 'partial'
        ? 1
        : 0,
    unpriced_request_count: state === 'unpriced' || state === 'partial' ? 1 : 0,
    unmetered_request_count: state === 'unmetered' ? 1 : 0,
  };
  return {
    ...pricing,
    id: name,
    name,
    totalCostMicros: cost,
    totalRequests: pricing.request_count,
    totalTokens: 100,
    totalCacheHitRatio: null,
    sharePct: state === 'unknown' || state === 'unpriced' ? null : 100,
    providers: {
      anthropic: {
        ...pricing,
        costMicros: cost,
        cacheHitRatio: null,
        requests: pricing.request_count,
        tokens: 100,
        promptTokens: 100,
        costComponents: null,
      },
    },
  };
}
function show(rows: MergedPrincipalUsage[]) {
  return render(
    <PrincipalProviderTable
      rows={rows}
      providers={['anthropic']}
      loading={false}
    />,
  );
}

describe('PrincipalProviderTable pricing truth', () => {
  it('qualifies shares only when the cost denominator is incomplete', () => {
    const view = show([row('Priced', 'priced', 2_500_000)]);
    expect(
      screen.getByRole('columnheader', { name: 'Share of cost' }),
    ).toBeDefined();
    view.unmount();
    show([row('Priced', 'priced', 2_500_000), row('Legacy', 'unknown')]);
    expect(
      screen.getByRole('columnheader', { name: 'Share of known cost' }),
    ).toBeDefined();
  });

  it.each(['priced', 'unknown'] as const)(
    'shows an absent provider as a plain dash beside a %s provider',
    (state) => {
      render(
        <PrincipalProviderTable
          rows={[
            row('One provider', state, state === 'priced' ? 2_500_000 : 0),
          ]}
          providers={['anthropic', 'openai']}
          loading={false}
        />,
      );
      const principal = screen.getByTestId('multi-provider-principal-row');
      const cells = within(principal).getAllByRole('cell');
      const absent = cells[cells.length - 1];
      expect(absent.textContent).toBe('—');
      expect(absent.querySelector('[title]')).toBeNull();
      expect(absent.querySelector('[aria-label]')).toBeNull();
      expect(absent.textContent).not.toContain('Price unknown');
      expect(absent.textContent).not.toContain('$0.00');
      if (state === 'unknown') {
        expect(
          principal.querySelectorAll('[title="Price unknown"]'),
        ).toHaveLength(2);
      }
    },
  );

  it('keeps unclassified zero rows and both footer totals unknown', () => {
    const bucket: UsageBucket = {
      bucket_start_unix_secs: 0,
      request_count: 1,
      input_tokens: 0,
      output_tokens: 0,
      cache_creation_input_tokens: 0,
      cache_read_input_tokens: 0,
      error_count: 0,
      virtual_cost_micros: 0,
      latency_ms_sum: 0,
      latency_count: 0,
      priced_request_count: 0,
      unpriced_request_count: 0,
      unmetered_request_count: 0,
    };
    const usage: DashboardUsageResponse = {
      range: '24h',
      step: 'hour',
      group_by: 'principal',
      window_start_unix_secs: 0,
      window_end_unix_secs: 3600,
      observed: true,
      series: [{ key: 'Legacy principal', buckets: [bucket] }],
    };
    const { container } = show(
      mergePrincipalProviderUsage({ anthropic: usage }, new Map()),
    );
    const principal = screen.getByTestId('multi-provider-principal-row');
    const footer = container.querySelector('tfoot');
    expect(principal.querySelectorAll('[title="Price unknown"]')).toHaveLength(
      2,
    );
    expect(footer?.querySelectorAll('[title="Price unknown"]')).toHaveLength(2);
    expect(principal.textContent).not.toContain('$0.00');
    expect(footer?.textContent).not.toContain('$0.00');
    expect(footer?.textContent).not.toContain('100%');
  });

  it('puts indeterminate costs last in either sort direction', () => {
    show([
      row('Unpriced', 'unpriced'),
      row('Priced', 'priced', 2_000_000),
      row('Unknown', 'unknown'),
      row('Zero', 'known_zero'),
    ]);
    const names = () =>
      screen
        .getAllByTestId('multi-provider-principal-row')
        .map((element) => within(element).getByRole('link').textContent);
    expect(names()).toEqual(['Priced', 'Zero', 'Unknown', 'Unpriced']);
    fireEvent.click(screen.getByRole('button', { name: 'Total cost' }));
    expect(names()).toEqual(['Zero', 'Priced', 'Unknown', 'Unpriced']);
    const unknown = screen.getAllByTestId('multi-provider-principal-row')[2];
    expect(unknown.textContent).toContain('Price unknown');
    expect(unknown.textContent).not.toContain('$0.00');
    expect(unknown.querySelectorAll('[title="Price unknown"]').length).toBe(2);
  });
  it('qualifies known subtotals and preserves known zeros', () => {
    show([
      row('Partial', 'partial', 2_500_000),
      row('Zero', 'known_zero'),
      row('No usage', 'unmetered'),
    ]);
    const partial = screen.getAllByTestId('multi-provider-principal-row')[0];
    expect(partial.textContent).toContain('$2.50');
    expect(partial.textContent).not.toContain('$2.50+');
    expect(partial.textContent).toContain('1 unpriced');

    expect(
      screen.getAllByTestId('multi-provider-principal-row')[1].textContent,
    ).toContain('$0.00');
    expect(screen.queryByText('No list price for this model')).toBeNull();
  });
  it('has no numeric share footer when all costs are unavailable', () => {
    const { container } = show([row('Unpriced', 'unpriced')]);
    expect(container.querySelector('tfoot')?.textContent).toContain(
      'List price unavailable',
    );
    expect(container.querySelector('tfoot')?.textContent).not.toContain('100%');
    expect(container.querySelector('tfoot')?.textContent).not.toContain(
      '$0.00',
    );
  });
});

describe('PrincipalProviderTable with every provider', () => {
  afterEach(() => vi.restoreAllMocks());

  it.each([
    { width: 744, count: 4, columns: true },
    { width: 744, count: 5, columns: false },
    { width: 1160, count: 5, columns: true },
  ])(
    'keeps the figures of $count providers in $width px',
    ({ width, count, columns }) => {
      vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(
        new DOMRect(0, 0, width, 0),
      );
      const providers = PROVIDER_FAMILIES.slice(0, count);
      const last = providers[count - 1]!;
      const base = row('Ada', 'priced', 2_500_000);
      render(
        <PrincipalProviderTable
          rows={[{ ...base, providers: { [last]: base.providers.anthropic } }]}
          providers={providers}
          loading={false}
        />,
      );
      const label = PROVIDER_LABELS[last];
      expect(
        screen.queryAllByRole('columnheader', { name: label }),
      ).toHaveLength(columns ? 1 : 0);
      // Without a column the row and the total name the provider themselves.
      expect(screen.getAllByText(label)).toHaveLength(columns ? 1 : 2);
    },
  );

  it('stacks cost and share under the name where no column fits', () => {
    // 326 px at 200% text.
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(0, 0, 326, 0),
    );
    document.documentElement.style.fontSize = '32px';
    try {
      show([row('Ada', 'priced', 2_500_000), row('Bob', 'priced', 7_500_000)]);
      expect(screen.queryByRole('table')).toBeNull();
      const names = () =>
        screen
          .getAllByTestId('multi-provider-principal-row')
          .map((item) => within(item).getByRole('link').textContent);
      expect(names()).toEqual(['Bob', 'Ada']);
      expect(
        screen.getAllByTestId('multi-provider-principal-row')[0]?.textContent,
      ).toContain('$7.50');
      fireEvent.click(screen.getByRole('button', { name: 'Total cost' }));
      expect(names()).toEqual(['Ada', 'Bob']);
    } finally {
      document.documentElement.style.fontSize = '';
    }
  });

  it.each([1200, 326])(
    'blames the filter, without a total, at %d px',
    (width) => {
      vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue(
        new DOMRect(0, 0, width, 0),
      );
      const clear = vi.fn();
      render(
        <PrincipalProviderTable
          rows={[row('Ada', 'priced', 2_500_000)]}
          providers={['anthropic']}
          loading={false}
          filter="zzzz"
          onClearFilter={clear}
        />,
      );
      expect(
        screen.getByRole('heading', { name: /^No principals match .zzzz.$/ }),
      ).toBeDefined();
      expect(screen.queryByText('Total')).toBeNull();
      fireEvent.click(screen.getByRole('button', { name: 'Clear search' }));
      expect(clear).toHaveBeenCalledOnce();
    },
  );
});
