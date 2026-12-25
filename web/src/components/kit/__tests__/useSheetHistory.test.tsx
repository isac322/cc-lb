import {
  createBrowserHistory,
  createRootRoute,
  createRoute,
  createRouter,
  RouterProvider,
  useNavigate,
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
import { afterEach, expect, it } from 'vitest';
import { useSheetHistory } from '../useSheetHistory';

function Page() {
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  useSheetHistory(open, () => setOpen(false));
  return open ? (
    <div role="dialog">
      <button
        type="button"
        onClick={() =>
          void navigate({
            to: '.',
            search: { model: 'sonnet' } as never,
            replace: true,
          })
        }
      >
        Choose
      </button>
      <button type="button" onClick={() => setOpen(false)}>
        Show results
      </button>
    </div>
  ) : (
    <button type="button" onClick={() => setOpen(true)}>
      Open
    </button>
  );
}

const settle = () =>
  act(() => new Promise<void>((resolve) => setTimeout(resolve, 40)));

afterEach(cleanup);

it.each(['Show results', 'Back'])(
  'keeps what was chosen in the sheet when it closes by %s',
  async (way) => {
    window.history.pushState(null, '', '/list?old=1');
    const rootRoute = createRootRoute();
    const router = createRouter({
      routeTree: rootRoute.addChildren([
        createRoute({
          getParentRoute: () => rootRoute,
          path: '/list',
          component: Page,
        }),
      ]),
      history: createBrowserHistory(),
    });
    render(<RouterProvider router={router as never} />);
    fireEvent.click(await screen.findByText('Open'));
    const index = router.history.location.state.__TSR_index;
    await settle();
    fireEvent.click(screen.getByText('Choose'));
    await settle();
    if (way === 'Back') act(() => window.history.back());
    else fireEvent.click(screen.getByText(way));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await settle();
    expect(router.history.location.href).toBe('/list?model=sonnet');
    // No second entry of the page stays behind.
    expect(router.history.location.state.__TSR_index).toBe(index);
  },
);
