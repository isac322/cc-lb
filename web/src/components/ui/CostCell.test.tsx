import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { BreakdownPopover } from './BreakdownPopover';
import { CostCell } from './CostCell';

afterEach(cleanup);

const baseEvent = {
  ts: 1,
  request_id: 'req-cost',
  status: 200,
  duration_ms: 100,
  _phase: 'final',
} satisfies RequestEventWithPhase;

function renderCostCell(event: RequestEventWithPhase) {
  return render(
    <table>
      <tbody>
        <tr>
          <CostCell event={event} />
        </tr>
      </tbody>
    </table>,
  );
}

function renderCost(event: RequestEventWithPhase) {
  renderCostCell(event);
  const trigger = screen.getByRole('button', {
    name: /Cost .* show breakdown/,
  });
  fireEvent.click(trigger);
}

describe('CostCell breakdown', () => {
  it('hides zero categories and unavailable categories', () => {
    renderCost({
      ...baseEvent,
      cost_usd_micros: 6_000,
      cost_input_micros: 1_000,
      cost_output_micros: 2_000,
      cost_cache_creation_5m_micros: 0,
      cost_cache_read_micros: 3_000,
    });

    expect(screen.getByText('Input')).toBeDefined();
    expect(screen.getByText('Output')).toBeDefined();
    expect(screen.getByText('Cache read')).toBeDefined();
    expect(screen.queryByText('Cache create 5m')).toBeNull();
    expect(screen.queryByText('Cache create 1h')).toBeNull();
  });

  it('hides zero-cost cache write rows for OpenAI when only input/output/read are nonzero', () => {
    renderCost({
      ...baseEvent,
      cost_usd_micros: 3_500,
      cost_input_micros: 1_000,
      cost_output_micros: 2_000,
      cost_cache_read_micros: 500,
      cost_cache_write_micros: 0,
      cost_cache_write_30m_micros: 0,
      cost_cache_write_12h_micros: 0,
    });

    expect(screen.getByText('Cache read')).toBeDefined();
    expect(screen.getByText('Input')).toBeDefined();
    expect(screen.getByText('Output')).toBeDefined();
    expect(screen.queryByText('Cache write')).toBeNull();
    expect(screen.queryByText('Cache write 30m')).toBeNull();
    expect(screen.queryByText('Cache write 12h')).toBeNull();
  });

  it('shows no billable cost note when total is zero', () => {
    renderCost({
      ...baseEvent,
      cost_usd_micros: 0,
      cost_input_micros: 0,
      cost_output_micros: 0,
    });

    expect(screen.getByText('No billable cost')).toBeDefined();
    expect(screen.queryByText('Input')).toBeNull();
    expect(screen.getByText('Total')).toBeDefined();
  });

  it('labels OpenAI cache writes by their reported lifetime', () => {
    renderCost({
      ...baseEvent,
      cost_usd_micros: 9_000,
      cost_cache_write_micros: 8_000,
      cost_cache_write_30m_micros: 2_000,
      cost_cache_write_12h_micros: 6_000,
    });

    expect(screen.getByText('Cache write 30m')).toBeDefined();
    expect(screen.getByText('Cache write 12h')).toBeDefined();
    expect(screen.getByText('$0.0020')).toBeDefined();
    expect(screen.getByText('$0.0060')).toBeDefined();
  });

  it('shows residual Cache write and keeps it in the authoritative total', () => {
    renderCost({
      ...baseEvent,
      cost_usd_micros: 4_000,
      cost_cache_write_micros: 4_000,
    });

    expect(
      screen.getByRole('button', {
        name: 'Cost $0.0040, show breakdown',
      }),
    ).toBeDefined();
    expect(screen.getByText('Cache write')).toBeDefined();
    expect(screen.queryByText('Cache write 30m')).toBeNull();
    expect(screen.queryByText('Cache write 12h')).toBeNull();
    expect(screen.getByText('Total')).toBeDefined();
    expect(screen.getAllByText('$0.0040').length).toBeGreaterThanOrEqual(2);
  });

  it('labels Gemini cached-content usage as a cache read', () => {
    renderCost({
      ...baseEvent,
      model: 'gemini-2.5-pro',
      cost_usd_micros: 2_000,
      cost_cache_read_micros: 2_000,
    });

    expect(screen.getByText('Cache read')).toBeDefined();
    expect(screen.queryByText('Cache create 5m')).toBeNull();
    expect(screen.queryByText('Cache write 30m')).toBeNull();
  });

  it('shows a positive one-hour cache cost with its authoritative amount', () => {
    renderCost({
      ...baseEvent,
      cost_usd_micros: 4_000,
      cost_input_micros: 1_000,
      cost_cache_creation_1h_micros: 3_000,
    });

    expect(screen.getByText('Cache create 1h')).toBeDefined();
    expect(screen.getByText('$0.0030')).toBeDefined();
    expect(screen.queryByText('Cache create 5m')).toBeNull();
  });

  it('distinguishes provider_total from unrecorded legacy costs in the popover', () => {
    renderCost({
      ...baseEvent,
      cost_usd_micros: 120_000,
      cost_source: 'provider_total',
    });

    expect(screen.getByText('Provider-reported total')).toBeDefined();
    expect(screen.queryByText('Per-category cost not recorded')).toBeNull();

    cleanup();

    renderCost({
      ...baseEvent,
      cost_usd_micros: 120_000,
    });

    expect(screen.getByText('Per-category cost not recorded')).toBeDefined();
    expect(screen.queryByText('Provider-reported total')).toBeNull();
  });
});

describe('CostCell without a recorded total', () => {
  function renderPartial(event: Partial<RequestEventWithPhase> = {}) {
    render(
      <table>
        <tbody>
          <tr>
            <CostCell
              event={{ ...baseEvent, ...event } as RequestEventWithPhase}
              isPartial
            />
          </tr>
        </tbody>
      </table>,
    );
    fireEvent.click(screen.getByRole('button', { name: /show breakdown/ }));
  }

  it('does not call a pending cost free', () => {
    renderPartial();
    expect(screen.getByText('Cost not known yet')).toBeDefined();
    expect(screen.queryByText('No billable cost')).toBeNull();
  });

  it('does not show unpriced usage as a zero cost', () => {
    const { container } = renderCostCell({
      ...baseEvent,
      cost_usd_micros: null,
      cost_input_micros: 0,
      cost_output_micros: 0,
    });
    expect(container.querySelector('td')?.textContent).toBe('—');
  });

  it('marks a known component as a lower bound', () => {
    renderCost({ ...baseEvent, cost_input_micros: 4_000 });
    expect(
      screen.getByRole('button', { name: 'Cost +$0.0040, show breakdown' }),
    ).toBeDefined();
    expect(screen.getByText('Partly priced')).toBeDefined();
  });
});

describe('CostCell alignment', () => {
  it('forwards caller padding classes without forcing *:pr-0!', () => {
    const { container } = renderCostCell({
      ...baseEvent,
      cost_usd_micros: 4_000,
    });

    const cell = container.querySelector('td');
    const classes = cell?.className.split(/\s+/) ?? [];
    expect(classes).toContain('text-right');
    expect(classes).not.toContain('*:pr-0!');

    const trigger = within(cell as HTMLElement).getByRole('button', {
      name: 'Cost $0.0040, show breakdown',
    });
    expect(trigger.parentElement).toBe(cell);
    expect(trigger.getAttribute('type')).toBe('button');
  });

  it('keeps the empty placeholder without forcing *:pr-0!', () => {
    const { container } = renderCostCell(baseEvent);

    const cell = container.querySelector('td');
    expect(cell?.className.split(/\s+/)).not.toContain('*:pr-0!');
    expect(cell?.textContent).toBe('—');
    expect(screen.queryByRole('button')).toBeNull();
  });
});

describe('CostCell breakdown layout', () => {
  it.each([
    ['zero', 0, '$0.0000'],
    ['small', 1, '<$0.0001'],
    ['large', 123_456_789_012, '$123,456.7890'],
  ])('shows a %s total unclipped', (_size, micros, expected) => {
    renderCost({ ...baseEvent, cost_usd_micros: micros });

    const value = screen
      .getAllByText(expected)
      .find((element) => element.className.includes('min-w-14'));
    expect(value).toBeDefined();
    const className = value?.className ?? '';
    // `min-w-14` is a floor; a fixed `w-14` would clip long amounts.
    expect(className.split(/\s+/)).not.toContain('w-14');
    expect(className).toContain('shrink-0');
    expect(className).toContain('whitespace-nowrap');
    expect(className).toContain('text-right');
  });

  it('puts long micro-dollar values in the same decimal column', () => {
    render(
      <BreakdownPopover
        title="Cost"
        rows={[
          { label: 'Input', value: 1_500_000, color: 'red', fmt: () => '$1.5' },
          {
            label: 'Output',
            value: 5,
            color: 'blue',
            fmt: () => '$0.000005',
          },
        ]}
        footer={{ label: 'Total', value: 1_500_005, fmt: () => '$1.500005' }}
      />,
    );

    const short = screen.getByText('$1.5');
    const long = screen.getByText('$0.000005');
    const total = screen.getByText('$1.500005');

    // The short figure is padded with five invisible digits to the shared
    // six-digit fraction, so all three decimal points share one column.
    const pad = short.querySelector('[data-slot="decimal-pad"]');
    expect(pad?.textContent).toBe('00000');
    expect(pad?.className).toContain('invisible');
    expect(pad?.getAttribute('aria-hidden')).toBe('true');
    expect(long.querySelector('[data-slot="decimal-pad"]')).toBeNull();
    expect(total.querySelector('[data-slot="decimal-pad"]')).toBeNull();

    for (const value of [short, long, total]) {
      expect(value.className.split(/\s+/)).not.toContain('w-14');
      expect(value.className).toContain('text-right');
      expect(value.className).toContain('tabular-nums');
    }
  });

  it('leaves figures without a decimal point unpadded', () => {
    render(
      <BreakdownPopover
        title="Tokens"
        rows={[
          { label: 'Input', value: 2_800, color: 'red', fmt: () => '2.8k' },
          { label: 'Output', value: 812, color: 'blue', fmt: () => '812' },
        ]}
      />,
    );

    expect(
      screen.getByText('812').querySelector('[data-slot="decimal-pad"]'),
    ).toBeNull();
  });
});
