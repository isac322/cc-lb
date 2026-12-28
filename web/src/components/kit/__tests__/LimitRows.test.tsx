import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { useState } from 'react';
import { afterEach, expect, it } from 'vitest';
import { type LimitRowData, LimitRows } from '../LimitRows';

afterEach(cleanup);

const limit = (window: string, name: string): LimitRowData => ({
  window,
  label: window,
  name,
  usedPct: 40,
  pacePct: null,
  severity: 'ok',
  resetsAt: Math.floor(Date.now() / 1000) + 3600,
});

function Rows() {
  const [isolated, setIsolated] = useState<string | null>(null);
  return (
    <LimitRows
      limits={[limit('5h', 'Session limit'), limit('7d', 'Weekly limit')]}
      isolated={isolated}
      onIsolate={setIsolated}
    />
  );
}

it('a press on a row marks its limit and shows when it resets', async () => {
  render(<Rows />);
  const weekly = screen.getByRole('button', { name: /Weekly limit/ });
  fireEvent.click(weekly);
  expect(weekly.getAttribute('aria-pressed')).toBe('true');
  expect(await screen.findByText(/^Resets .*\d/)).toBeDefined();
  fireEvent.click(weekly);
  await waitFor(() => expect(screen.queryByText(/^Resets .*\d/)).toBeNull());
});

it('Escape puts all limits back', () => {
  render(<Rows />);
  const weekly = screen.getByRole('button', { name: /Weekly limit/ });
  fireEvent.click(weekly);
  fireEvent.keyDown(weekly, { key: 'Escape' });
  expect(weekly.getAttribute('aria-pressed')).toBe('false');
});

it('rows without a chart still tell the reset moment without a mouse', async () => {
  render(<LimitRows limits={[limit('5h', 'Session limit')]} />);
  fireEvent.click(screen.getByRole('button', { name: /resets in/ }));
  expect(await screen.findByText(/^Resets .*\d/)).toBeDefined();
});
