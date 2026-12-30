// Cost at list price on the Upstreams page: unknown and partial are never $0.
import { cleanup, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { UsageBucket } from '../lib/api';
import {
  fakeServer,
  nowSecs,
  renderUpstreams,
  upstreamOf,
} from '../lib/test-utils/upstreamsPage';

let width = 1200;
beforeEach(() => {
  width = 1200;
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.scrollTo = vi.fn();
  Element.prototype.scrollIntoView = vi.fn();
  vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(
    () => new DOMRect(0, 0, width, 40),
  );
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const bucket = (
  micros: number,
  [priced, unpriced, unmetered, legacy]: readonly number[],
  tokens: Partial<UsageBucket> = {},
): UsageBucket => ({
  bucket_start_unix_secs: nowSecs() - 3600,
  request_count: priced + unpriced + unmetered + legacy,
  input_tokens: 10,
  output_tokens: 10,
  cache_creation_input_tokens: 0,
  cache_read_input_tokens: 0,
  error_count: 0,
  virtual_cost_micros: micros,
  latency_ms_sum: 0,
  latency_count: 0,
  priced_request_count: priced,
  unpriced_request_count: unpriced,
  unmetered_request_count: unmetered,
  ...tokens,
});

// name, bucket, list figure, facts line, wide cell, stacked line
const STATES = [
  [
    'known',
    bucket(1_000_000, [2, 0, 0, 0]),
    '$1.00',
    '',
    '$1.00',
    '$1.00 at list price',
  ],
  [
    'part',
    bucket(500_000, [1, 12, 0, 0]),
    '$0.50 (12 unpriced)',
    ', 12 unpriced',
    '$0.50 (12 unpriced)',
    '$0.50 at list price (12 unpriced)',
  ],
  [
    'mixed',
    bucket(400_000, [1, 0, 0, 3]),
    '$0.40 (Partly priced)',
    ', partly priced',
    '$0.40 (Partly priced)',
    '$0.40 at list price (partly priced)',
  ],
  [
    'free',
    bucket(0, [2, 0, 0, 0]),
    '$0.00',
    '',
    '$0.00',
    '$0.00 at list price',
  ],
  [
    'unmet',
    bucket(0, [0, 0, 2, 0]),
    '$0.00 (No billable usage)',
    '',
    '$0.00 (No billable usage)',
    '$0.00 at list price',
  ],
  ['idle', null, '$0.00', '', '$0.00', '$0.00 at list price'],
  [
    'legacy',
    bucket(0, [0, 0, 0, 2]),
    '— (Price unknown)',
    '',
    '— (Price unknown)',
    'Price unknown',
  ],
  [
    'none',
    bucket(0, [0, 2, 0, 0]),
    '— (List price unavailable)',
    '',
    '— (List price unavailable)',
    'List price unavailable',
  ],
] as const;

const serve = (
  states: readonly (readonly [string, UsageBucket | null, ...unknown[]])[],
) =>
  fakeServer({
    upstreams: states.map(([name]) => upstreamOf('openai_api_key', name)),
    replies: {
      'dashboard/usage': {
        range: '7d',
        step: 'hour',
        group_by: 'upstream',
        series: states.flatMap(([name, use]) =>
          use ? [{ key: `id-${name}`, buckets: [use] }] : [],
        ),
      },
    },
  });

const row = (name: string) =>
  document.querySelector<HTMLElement>(
    `[data-upstream-row="id-${name}"]`,
  ) as HTMLElement;
const order = () =>
  [...document.querySelectorAll('[data-upstream-row]')].map((el) =>
    el.getAttribute('data-upstream-row')?.replace('id-', ''),
  );

describe('Cost at list price', () => {
  test('the list tells unknown, partial and zero apart, unknown last', async () => {
    serve(STATES);
    await renderUpstreams('?sort=usage');
    await screen.findByText('$1.00');
    const links = screen
      .getAllByRole('link')
      .map((link) => link.textContent ?? '')
      .filter((text) => text.includes('7 days'));
    expect(links).toEqual(
      ['known', 'part', 'mixed', 'free', 'idle', 'unmet', 'legacy', 'none'].map(
        (name) => {
          const [, , figure, facts] = STATES.find(
            ([id]) => id === name,
          ) as (typeof STATES)[number];
          return `${name}${figure} 7 daysAPI key${facts}`;
        },
      ),
    );
  });

  test.each(['cost', '-cost'])(
    'Compare by %s keeps unknown last',
    async (column) => {
      serve(STATES);
      await renderUpstreams(`?compare=true&column=${column}`);
      await screen.findByText('$1.00');
      for (const [name, , , , cell] of STATES) {
        expect(within(row(name)).getAllByRole('cell').at(-1)?.textContent).toBe(
          cell,
        );
      }
      expect(order().slice(-2)).toEqual(['legacy', 'none']);
    },
  );

  test('stacked Compare says why there is no cost', async () => {
    width = 390;
    serve(STATES);
    await renderUpstreams('?compare=true');
    await screen.findByText(/^\$1\.00 at list price/);
    for (const [name, , , , , line] of STATES) {
      const tokens = name === 'idle' ? 0 : 20;
      expect(row(name).closest('li')?.textContent).toContain(
        `${line}, ${tokens} tokens in 7 days`,
      );
    }
  });

  test('tokens include the cache writes OpenAI reports apart', async () => {
    serve([
      [
        'openai',
        bucket(1_000_000, [1, 0, 0, 0], { cache_write_input_tokens: 300 }),
      ],
    ]);
    await renderUpstreams('?compare=true');
    await screen.findByText('$1.00');
    expect(within(row('openai')).getAllByRole('cell')[1]?.textContent).toBe(
      '320',
    );
  });
});
