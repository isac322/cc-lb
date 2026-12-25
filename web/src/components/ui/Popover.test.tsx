import {
  createMemoryHistory,
  createRootRoute,
  createRouter,
  RouterProvider,
} from '@tanstack/react-router';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { Popover, PopoverContent, PopoverTrigger } from './Popover';

afterEach(cleanup);

it('Back closes it through onOpenChange and hands focus to its trigger', async () => {
  const user = createSdkUser();
  const onOpenChange = vi.fn();
  const router = createRouter({
    routeTree: createRootRoute({
      component: () => (
        <Popover onOpenChange={onOpenChange}>
          <PopoverTrigger>Open</PopoverTrigger>
          <PopoverContent aria-label="Panel">
            <button type="button">Inside</button>
          </PopoverContent>
        </Popover>
      ),
    }),
    history: createMemoryHistory(),
  });
  const place = () => router.history.location.state.__TSR_index;
  render(<RouterProvider router={router as never} />);
  const trigger = await screen.findByRole('button', { name: 'Open' });
  await user.click(trigger);
  await screen.findByRole('dialog', { name: 'Panel' });
  await waitFor(() => expect(place()).toBe(1));
  router.history.back();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(onOpenChange).toHaveBeenLastCalledWith(
    false,
    expect.objectContaining({ reason: 'back' }),
  );
  await waitFor(() => expect(document.activeElement).toBe(trigger));
  expect(place()).toBe(0);
});
