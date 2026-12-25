import { cleanup, fireEvent, screen } from '@testing-library/react';
import { afterEach, expect, test } from 'vitest';
import type { DashboardUsageResponse, UsageBucket } from '../../lib/api';
import { renderRouted } from '../../lib/test-utils/routed';
import { KeyUsageChart } from './KeyUsageChart';

afterEach(cleanup);

const HOUR = 3_600;
const END = Math.floor(Date.now() / 1000 / HOUR) * HOUR;

function bucket(at: number, tokens: number): UsageBucket {
  return {
    bucket_start_unix_secs: at,
    request_count: 1,
    input_tokens: tokens,
    output_tokens: 0,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
    error_count: 0,
    virtual_cost_micros: 0,
    latency_ms_sum: 0,
    latency_count: 0,
  };
}

function show(hours: number, models: Record<string, number[]>) {
  const start = END - hours * HOUR;
  const data: DashboardUsageResponse = {
    range: '24h',
    step: 'hour',
    group_by: 'model',
    window_start_unix_secs: start,
    window_end_unix_secs: END,
    series: Object.entries(models).map(([key, tokens]) => ({
      key,
      buckets: tokens.map((value, index) =>
        bucket(start + index * HOUR, value),
      ),
    })),
    observed: true,
  };
  renderRouted(
    <KeyUsageChart
      data={data}
      loading={false}
      failed={false}
      onRetry={() => {}}
      estimated={false}
      range="24h"
      onRangeChange={() => {}}
      metric="tokens"
      onMetricChange={() => {}}
    />,
  );
}

const colorOf = (model: string) =>
  screen
    .getByRole('button', { name: model })
    .querySelector<HTMLElement>('span')
    ?.getAttribute('style');

test('a model keeps its colour whichever others are on the chart', () => {
  show(2, { 'gpt-6.1-sol': [5, 5], 'gpt-6.1-sol-mini': [9, 9], other: [1, 1] });
  const color = colorOf('gpt-6.1-sol');
  expect(color).toBeTruthy();
  expect(colorOf('gpt-6.1-sol-mini')).not.toBe(color);
  cleanup();
  show(1, { 'gpt-6.1-sol': [5] });
  expect(colorOf('gpt-6.1-sol')).toBe(color);
});

test('arrow keys read the figures of each hour', () => {
  show(3, { 'gpt-6.1-sol': [1_111, 2_222, 3_333] });
  const slider = screen.getByRole('slider', {
    name: 'Usage by model, time cursor',
  });
  const spoken = () => slider.getAttribute('aria-valuetext');
  expect(spoken()).toContain('gpt-6.1-sol 3,333');
  fireEvent.keyDown(slider, { key: 'ArrowLeft' });
  expect(spoken()).toContain('gpt-6.1-sol 2,222');
  expect(screen.getByTestId('usage-chart-tooltip').textContent).toContain(
    '2,222',
  );
  fireEvent.keyDown(slider, { key: 'Home' });
  expect(spoken()).toContain('gpt-6.1-sol 1,111');
  fireEvent.keyDown(slider, { key: 'Escape' });
  expect(screen.queryByTestId('usage-chart-tooltip')).toBeNull();
});
