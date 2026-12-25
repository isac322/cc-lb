import {
  createBrowserHistory,
  createRootRoute,
  createRoute,
  createRouter,
  RouterProvider,
  useNavigate,
  useSearch,
} from '@tanstack/react-router';
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { StrictMode, useEffect, useState } from 'react';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { skipClosedOverlays, useOverlayHistory } from '../useOverlayHistory';

let refuse = false;

function Inner({ onClose }: { onClose: () => void }) {
  useOverlayHistory(true, onClose);
  return <div role="alertdialog" />;
}

function Page() {
  const [inner, setInner] = useState(false);
  const [open, setOpen] = useState(false);
  const [asked, setAsked] = useState(0);
  useOverlayHistory(open, () => {
    if (refuse) setAsked((count) => count + 1);
    else setOpen(false);
  });
  return (
    <>
      <button type="button" onClick={() => setOpen(true)}>
        Open
      </button>
      <output>{asked}</output>
      {open ? (
        <div role="dialog">
          <button type="button" onClick={() => setOpen(false)}>
            Close
          </button>
          <button type="button" onClick={() => setInner(true)}>
            Open inner
          </button>
          {inner ? <Inner onClose={() => setInner(false)} /> : null}
        </div>
      ) : null}
    </>
  );
}

/** Opens from a link and takes the request out of the address. */
function LinkedPage() {
  const navigate = useNavigate();
  const search = useSearch({ strict: false }) as { action?: string };
  const [open, setOpen] = useState(false);
  useOverlayHistory(open, () => setOpen(false));
  useEffect(() => {
    if (search.action !== 'new') return;
    setOpen(true);
    void navigate({ to: '.', search: {} as never, replace: true });
  }, [search.action, navigate]);
  return open ? <div role="dialog" /> : <p>closed</p>;
}

let stop = () => {};

async function start() {
  const rootRoute = createRootRoute();
  const router = createRouter({
    routeTree: rootRoute.addChildren([
      createRoute({
        getParentRoute: () => rootRoute,
        path: '/before',
        component: () => <p>before</p>,
      }),
      createRoute({
        getParentRoute: () => rootRoute,
        path: '/page',
        component: Page,
      }),
      createRoute({
        getParentRoute: () => rootRoute,
        path: '/linked',
        component: LinkedPage,
      }),
    ]),
    history: createBrowserHistory(),
  });
  stop = skipClosedOverlays(router);
  render(
    <StrictMode>
      <RouterProvider router={router as never} />
    </StrictMode>,
  );
  await screen.findByText('before');
  await act(() => router.navigate({ to: '/page' as '/' }));
  await screen.findByText('Open');
  return { router, base: router.history.location.state.__TSR_index };
}

const settle = () =>
  act(() => new Promise<void>((resolve) => setTimeout(resolve, 30)));

beforeEach(() => {
  refuse = false;
  window.history.pushState(null, '', '/before');
});
afterEach(() => {
  cleanup();
  stop();
});

describe('useOverlayHistory', () => {
  it('Back closes the overlay and stays on the page', async () => {
    const { router, base } = await start();
    fireEvent.click(screen.getByText('Open'));
    await waitFor(() =>
      expect(router.history.location.state.__TSR_index).toBe(base + 1),
    );
    act(() => window.history.back());
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await settle();
    expect(router.history.location.pathname).toBe('/page');
    expect(router.history.location.state.__TSR_index).toBe(base);
  });

  it('closing any other way leaves no entry behind', async () => {
    const { router, base } = await start();
    fireEvent.click(screen.getByText('Open'));
    await settle();
    fireEvent.click(screen.getByText('Close'));
    await waitFor(() =>
      expect(router.history.location.state.__TSR_index).toBe(base),
    );
    act(() => window.history.back());
    await screen.findByText('before');
  });

  it('an overlay that refuses Back stays open and is asked again', async () => {
    const { router, base } = await start();
    fireEvent.click(screen.getByText('Open'));
    await settle();
    refuse = true;
    for (const times of ['1', '2']) {
      act(() => window.history.back());
      await waitFor(() =>
        expect(screen.getByRole('status').textContent).toBe(times),
      );
      await settle();
      expect(screen.getByRole('dialog')).toBeDefined();
      await waitFor(() =>
        expect(router.history.location.state.__TSR_index).toBe(base + 1),
      );
    }
  });

  it('Back from a page opened inside the overlay skips its entry', async () => {
    const { router, base } = await start();
    fireEvent.click(screen.getByText('Open'));
    await settle();
    await act(() => router.navigate({ to: '/before' as '/' }));
    await screen.findByText('before');
    await settle();
    act(() => window.history.back());
    await screen.findByText('Open');
    await waitFor(() =>
      expect(router.history.location.state.__TSR_index).toBe(base),
    );
  });

  it('Back does not reopen what a link opened', async () => {
    const { router } = await start();
    await act(() =>
      router.navigate({
        to: '/linked' as '/',
        search: { action: 'new' } as never,
      }),
    );
    await screen.findByRole('dialog');
    await settle();
    act(() => window.history.back());
    await screen.findByText('closed');
    await settle();
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(window.location.pathname + window.location.search).toBe('/linked');
  });

  it('Back closes one overlay at a time', async () => {
    const { router, base } = await start();
    fireEvent.click(screen.getByText('Open'));
    await settle();
    fireEvent.click(screen.getByText('Open inner'));
    await waitFor(() =>
      expect(router.history.location.state.__TSR_index).toBe(base + 2),
    );
    act(() => window.history.back());
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    await settle();
    expect(screen.getByRole('dialog')).toBeDefined();
    act(() => window.history.back());
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await settle();
    expect(router.history.location.state.__TSR_index).toBe(base);
  });

  it('keeps a replace that comes with the closing, and adds no duplicate', async () => {
    const { router, base } = await start();
    await act(() =>
      router.navigate({ to: '.', search: { id: 'a' } as never, replace: true }),
    );
    fireEvent.click(screen.getByText('Open'));
    await settle();
    act(() => {
      screen.getByText('Close').click();
      void router.navigate({
        to: '.',
        search: { id: 'b' } as never,
        replace: true,
      });
    });
    await settle();
    await waitFor(() => expect(window.location.search).toBe('?id=b'));
    expect(router.history.location.state.__TSR_index).toBe(base);
    act(() => window.history.back());
    await screen.findByText('before');
  });

  it('leaves a replace that goes to another page alone', async () => {
    const { router } = await start();
    fireEvent.click(screen.getByText('Open'));
    await settle();
    await act(() => router.navigate({ to: '/before' as '/', replace: true }));
    await settle();
    expect(window.location.pathname).toBe('/before');
  });
});
