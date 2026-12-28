import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { LoadFailure } from './LoadFailure';

afterEach(cleanup);

it('says what is missing, keeps the server text closed and retries', () => {
  const onRetry = vi.fn();
  render(
    <LoadFailure
      what="upstreams"
      error={new Error('database is locked')}
      onRetry={onRetry}
    />,
  );
  expect(screen.getByRole('alert').textContent).toContain(
    'Could not load upstreams',
  );
  const details = screen.getByText('database is locked').closest('details');
  expect(details?.open).toBe(false);
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
  expect(onRetry).toHaveBeenCalledOnce();
});
