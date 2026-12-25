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
import { useOverlayHistory } from '../useOverlayHistory';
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

/** A sheet that may open in place of a plain overlay, and one over it. */
function Layers() {
  const navigate = useNavigate();
  const [shown, setShown] = useState<'plain' | 'sheet' | null>(null);
  const [inner, setInner] = useState(false);
  useOverlayHistory(shown === 'plain', () => setShown(null));
  useSheetHistory(shown === 'sheet', () => setShown(null));
  useOverlayHistory(inner, () => setInner(false));
  return (
    <>
      <button type="button" onClick={() => setShown('plain')}>
        Plain
      </button>
      <button type="button" onClick={() => setShown('sheet')}>
        Sheet
      </button>
      <button type="button" onClick={() => setInner(true)}>
        Inner
      </button>
      <button type="button" onClick={() => setInner(false)}>
        Close inner
      </button>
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
      <output>{shown}</output>
    </>
  );
}

it.each([
  ['took the entry of another overlay', ['Plain', 'Sheet']],
  ['had another overlay over it', ['Sheet', 'Inner', 'Close inner']],
])('keeps the choice of a sheet that %s', async (_, presses) => {
  window.history.pushState(null, '', '/layers');
  const rootRoute = createRootRoute();
  const router = createRouter({
    routeTree: rootRoute.addChildren([
      createRoute({
        getParentRoute: () => rootRoute,
        path: '/layers',
        component: Layers,
      }),
    ]),
    history: createBrowserHistory(),
  });
  render(<RouterProvider router={router as never} />);
  await screen.findByText('Sheet');
  const index = router.history.location.state.__TSR_index;
  for (const name of [...presses, 'Choose']) {
    fireEvent.click(screen.getByText(name));
    await settle();
  }
  act(() => window.history.back());
  await waitFor(() => expect(screen.getByRole('status').textContent).toBe(''));
  await settle();
  expect(router.history.location.href).toBe('/layers?model=sonnet');
  expect(router.history.location.state.__TSR_index).toBe(index);
});
