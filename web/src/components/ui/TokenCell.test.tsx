import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { TokenCell } from './TokenCell';

afterEach(cleanup);

const baseEvent = {
  ts: 1,
  request_id: 'req-token',
  status: 200,
  duration_ms: 100,
  _phase: 'final',
} satisfies RequestEventWithPhase;

function renderTokenCell(event: RequestEventWithPhase) {
  render(
    <table>
      <tbody>
        <tr>
          <TokenCell event={event} />
        </tr>
      </tbody>
    </table>,
  );

  return screen.getByRole('button', { name: /Tokens .*show breakdown/ });
}

function breakdownRow(label: string) {
  const row = screen.getByText(label).parentElement;
  if (!row) throw new Error(`Expected breakdown row for ${label}`);
  return row;
}

describe('TokenCell totals and cache hit', () => {
  it('counts tool-use prompt tokens once in the input total and cache-hit denominator', () => {
    const trigger = renderTokenCell({
      ...baseEvent,
      input_tokens: 100,
      output_tokens: 50,
      cache_read_input_tokens: 100,
      tool_use_prompt_tokens: 200,
    });

    expect(trigger.getAttribute('aria-label')).toBe(
      'Tokens 400 in, 50 out, cache hit 25%, show breakdown',
    );
    expect(trigger.textContent).toBe('400→50 25% hit');
    fireEvent.click(trigger);
    expect(breakdownRow('Tool-use prompt').textContent).toContain('200');
  });

  it.each([0, null, undefined])(
    'omits tool-use prompt tokens when %s',
    (value) => {
      const trigger = renderTokenCell({
        ...baseEvent,
        input_tokens: 100,
        tool_use_prompt_tokens: value,
      });

      expect(trigger.getAttribute('aria-label')).toMatch(/100 in/);
      fireEvent.click(trigger);
      expect(screen.queryByText('Tool-use prompt')).toBeNull();
    },
  );
  it('counts native cache writes once even when retention buckets are also present', () => {
    const trigger = renderTokenCell({
      ...baseEvent,
      input_tokens: 900,
      output_tokens: 50,
      cache_read_input_tokens: 200,
      cache_write_input_tokens: 300,
      cache_write_input_tokens_30m: 200,
      cache_write_input_tokens_12h: 100,
    });

    expect(trigger.getAttribute('aria-label')).toMatch(/1,400 in/);
    expect(trigger.getAttribute('aria-label')).toMatch(/50 out/);
    expect(trigger.getAttribute('aria-label')).toMatch(/cache hit 14%/);

    fireEvent.click(trigger);

    expect(breakdownRow('Cache read').textContent).toContain('200');
    expect(breakdownRow('Cache write 30m').textContent).toContain('200');
    expect(breakdownRow('Cache write 12h').textContent).toContain('100');
    expect(breakdownRow('Uncached input').textContent).toContain('900');
  });

  it('shows a zero cache hit and a composition bar for an aggregate-only write prompt', () => {
    const trigger = renderTokenCell({
      ...baseEvent,
      cache_write_input_tokens: 300,
    });

    expect(trigger.getAttribute('aria-label')).toMatch(/300 in/);
    expect(trigger.getAttribute('aria-label')).toMatch(/cache hit 0%/);
    const bar = trigger.querySelector('[data-cell-bar] > div');
    expect(bar?.children.length).toBe(1);

    fireEvent.click(trigger);
    expect(breakdownRow('Cache write').textContent).toContain('300');
  });

  it('includes the positive residual write segment in the bar and breakdown for partial-bucket payloads', () => {
    const trigger = renderTokenCell({
      ...baseEvent,
      cache_write_input_tokens: 30,
      cache_write_input_tokens_30m: 10,
    });

    expect(trigger.getAttribute('aria-label')).toMatch(/30 in/);
    expect(trigger.getAttribute('aria-label')).toMatch(/cache hit 0%/);
    const bar = trigger.querySelector('[data-cell-bar] > div');
    expect(bar?.children.length).toBe(2);

    fireEvent.click(trigger);
    expect(breakdownRow('Cache write').textContent).toContain('20');
    expect(breakdownRow('Cache write 30m').textContent).toContain('10');
  });

  it('does not add retention buckets to already normalized input tokens', () => {
    const trigger = renderTokenCell({
      ...baseEvent,
      input_tokens: 1_000,
      cache_read_input_tokens: 200,
      cache_write_input_tokens_30m: 200,
      cache_write_input_tokens_12h: 100,
    });

    expect(trigger.getAttribute('aria-label')).toMatch(/1,200 in/);
    expect(trigger.getAttribute('aria-label')).toMatch(/cache hit 17%/);
  });

  it('preserves Anthropic five-minute and one-hour cache creation counts', () => {
    const trigger = renderTokenCell({
      ...baseEvent,
      input_tokens: 900,
      output_tokens: 50,
      cache_read_input_tokens: 200,
      cache_creation_input_tokens_5m: 200,
      cache_creation_input_tokens_1h: 100,
    });

    expect(trigger.getAttribute('aria-label')).toMatch(/1,400 in/);
    expect(trigger.getAttribute('aria-label')).toMatch(/cache hit 14%/);

    fireEvent.click(trigger);

    expect(breakdownRow('Cache write 5m').textContent).toContain('200');
    expect(breakdownRow('Cache write 1h').textContent).toContain('100');
  });
});

describe('TokenCell empty and no-cache states', () => {
  it('names the gap when the request has no token observations', () => {
    render(
      <table>
        <tbody>
          <tr>
            <TokenCell event={baseEvent} />
          </tr>
        </tbody>
      </table>,
    );
    expect(screen.queryByRole('button')).toBeNull();
    expect(screen.getByRole('cell').textContent).toBe('—No tokens');
  });

  it('shows zero percent when prompt input is present without a cache read', () => {
    const trigger = renderTokenCell({
      ...baseEvent,
      input_tokens: 900,
      output_tokens: 0,
    });

    expect(trigger.getAttribute('aria-label')).toMatch(/900 in/);
    expect(trigger.getAttribute('aria-label')).toMatch(/cache hit 0%/);
  });
});
