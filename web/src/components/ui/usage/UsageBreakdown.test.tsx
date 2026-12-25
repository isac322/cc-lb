import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { RequestEventWithPhase } from '../../../lib/RequestEventTypes';
import { CostBreakdown, TokenBreakdown } from './UsageBreakdown';

const event = {
  request_id: 'cost-test',
  ts: 1,
  status: 200,
  duration_ms: 1,
  _phase: 'final',
} satisfies RequestEventWithPhase;
afterEach(cleanup);

describe('CostBreakdown recorded amounts', () => {
  it.each([null, undefined])(
    'keeps missing cost %s unavailable',
    (cost_usd_micros) => {
      render(<CostBreakdown event={{ ...event, cost_usd_micros }} />);
      expect(screen.getByText('List price unavailable').className).toBe(
        'text-body-sm text-text-muted',
      );
      expect(screen.queryByText('No cost')).toBeNull();
      expect(screen.queryByText('Total')).toBeNull();
      expect(screen.queryByText('$0.0000')).toBeNull();
    },
  );
  it('reserves No cost for an explicit zero', () => {
    render(<CostBreakdown event={{ ...event, cost_usd_micros: 0 }} />);
    expect(screen.getByText('No cost')).toBeDefined();
  });
  it('shows a recorded total without inventing a category split', () => {
    render(<CostBreakdown event={{ ...event, cost_usd_micros: 2_500_000 }} />);
    expect(screen.getByText('Total')).toBeDefined();
    expect(screen.getByText('$2.5000')).toBeDefined();
    expect(screen.getByText('Per-category cost not recorded')).toBeDefined();
    expect(screen.queryByText('No cost')).toBeNull();
  });
  it('distinguishes provider-reported totals from legacy unsplit rows', () => {
    render(
      <CostBreakdown
        event={{
          ...event,
          cost_usd_micros: 2_500_000,
          cost_source: 'provider_total',
        }}
      />,
    );
    expect(screen.getByText('Total')).toBeDefined();
    expect(screen.getByText('$2.5000')).toBeDefined();
    expect(screen.getByText('Provider-reported total')).toBeDefined();
    expect(screen.queryByText('Per-category cost not recorded')).toBeNull();
  });
  it('splits unit-billed cost from token cost', () => {
    render(
      <CostBreakdown
        event={{
          ...event,
          cost_usd_micros: 35_000,
          cost_input_micros: 10_000,
          cost_output_micros: 15_000,
          cost_source: 'catalog',
          media_usage: { web_search_queries: 2 },
        }}
      />,
    );
    const row = screen.getByText('Media and tools').closest('tr');
    expect(row?.textContent).toContain('$0.0100');
    expect(screen.getByText('$0.0350')).toBeDefined();
  });
  it('preserves priced category and total rows', () => {
    render(
      <CostBreakdown
        event={{
          ...event,
          cost_usd_micros: 2_500_000,
          cost_input_micros: 1_000_000,
          cost_output_micros: 1_500_000,
        }}
      />,
    );
    expect(screen.getByText('$1.0000')).toBeDefined();
    expect(screen.getByText('$1.5000')).toBeDefined();
    expect(screen.getByText('$2.5000')).toBeDefined();
    expect(screen.queryByText('Per-category cost not recorded')).toBeNull();
  });

  it('shows <$0.0001 instead of $0.0000 for sub-0.0001 positive components', () => {
    render(
      <CostBreakdown
        event={{
          ...event,
          cost_usd_micros: 176_900,
          cost_cache_read_micros: 155_400,
          cost_cache_creation_5m_micros: 14_900,
          cost_input_micros: 6,
          cost_output_micros: 6_500,
        }}
      />,
    );
    expect(screen.getByText('<$0.0001')).toBeDefined();
    expect(screen.queryByText('$0.0000')).toBeNull();
  });
});

describe('CostBreakdown without a recorded total', () => {
  it('says an in-flight cost is not known yet', () => {
    render(
      <CostBreakdown
        event={{
          ...event,
          event_id: 'cost-test',
          ts_ms: 1_000,
          _phase: 'partial',
        }}
      />,
    );
    expect(screen.getByText('Cost not known yet')).toBeDefined();
  });

  it('marks known components as a lower bound', () => {
    render(
      <CostBreakdown event={{ ...event, cost_input_micros: 1_000_000 }} />,
    );
    expect(screen.getByText('Partly priced')).toBeDefined();
    expect(screen.getByText('+$1.0000')).toBeDefined();
  });
});

describe('TokenBreakdown audio subsets', () => {
  it('shows 107 audio tokens inside a 110-token input without adding them', () => {
    render(
      <TokenBreakdown
        event={{
          ...event,
          input_tokens: 110,
          input_audio_tokens: 107,
          output_tokens: 39,
          output_audio_tokens: 0,
        }}
      />,
    );
    const rows = screen
      .getAllByRole('row')
      .map((row) => [...row.querySelectorAll('td')].map((c) => c.textContent));
    expect(rows).toEqual([
      ['Uncached input', '110', '74%'],
      ['of which audio', '107', ''],
      ['Output', '39', '26%'],
      ['of which audio', '0', ''],
      ['Total', '149', ''],
    ]);
  });

  it('leaves unreported audio out', () => {
    render(
      <TokenBreakdown
        event={{ ...event, input_tokens: 110, input_audio_tokens: null }}
      />,
    );
    expect(screen.queryByText('of which audio')).toBeNull();
  });
});
