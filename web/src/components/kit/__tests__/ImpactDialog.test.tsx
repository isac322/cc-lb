import {
  createBrowserHistory,
  createRootRoute,
  createRouter,
  RouterProvider,
} from '@tanstack/react-router';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { useState } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import { Drawer } from '../../ui/primitives';
import { ImpactDialog } from '../ImpactDialog';
import { manageOverlayEntries, useOverlayHistory } from '../useOverlayHistory';

let stop = () => {};
afterEach(() => {
  cleanup();
  stop();
});

const settle = () =>
  act(() => new Promise<void>((resolve) => setTimeout(resolve, 40)));

it('Back closes the confirmation only, and does not ask the drawer under it', async () => {
  const drawerBack = vi.fn();
  function Page() {
    const [asking, setAsking] = useState(false);
    useOverlayHistory(true, drawerBack);
    return (
      <Drawer open onOpenChange={() => {}} title="Edit" width="md">
        <button type="button" onClick={() => setAsking(true)}>
          Save
        </button>
        <ImpactDialog
          open={asking}
          title="Change the issuer?"
          stops={['Sign-ins stop']}
          confirmLabel="Change"
          onConfirm={() => {}}
          onCancel={() => setAsking(false)}
        />
      </Drawer>
    );
  }
  const router = createRouter({
    routeTree: createRootRoute({ component: Page }),
    history: createBrowserHistory(),
  });
  stop = manageOverlayEntries(router);
  render(<RouterProvider router={router as never} />);
  await screen.findByText('Save');
  await settle();
  fireEvent.click(screen.getByText('Save'));
  await screen.findByRole('alertdialog');
  await settle();
  act(() => window.history.back());
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  await settle();
  expect(screen.getByText('Save')).toBeDefined();
  expect(drawerBack).not.toHaveBeenCalled();
});
