import { cleanup, fireEvent, render, screen } from '@testing-library/react';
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

it('Escape puts all limits back, and the reset moment opens without a mouse', async () => {
  render(<Rows />);
  const weekly = screen.getByRole('button', { name: /Weekly limit/ });
  fireEvent.click(weekly);
  expect(weekly.getAttribute('aria-pressed')).toBe('true');
  fireEvent.keyDown(weekly, { key: 'Escape' });
  expect(weekly.getAttribute('aria-pressed')).toBe('false');

  const [reset] = screen.getAllByRole('button', { name: /resets in/ });
  fireEvent.click(reset as HTMLElement);
  expect(await screen.findByText(/^Resets .*\d/)).toBeDefined();
});
