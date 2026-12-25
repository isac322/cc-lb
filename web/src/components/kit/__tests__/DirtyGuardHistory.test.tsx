import {
  createBrowserHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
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
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { DirtyGuardDialog, useDirtyGuard } from '../DirtyGuard';
import { manageOverlayEntries, useOverlayHistory } from '../useOverlayHistory';

function Page({ drawer = false }: { drawer?: boolean }) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState('');
  const guard = useDirtyGuard({
    dirty: text !== '',
    onDiscard: () => setText(''),
  });
  useOverlayHistory(open, () => guard.guardClose(() => setOpen(false)));
  return (
    <>
      <button type="button" onClick={() => setOpen(true)}>
        Open
      </button>
      {open || !drawer ? (
        <input
          aria-label="Name"
          value={text}
          onChange={(event) => setText(event.target.value)}
        />
      ) : null}
      <DirtyGuardDialog guard={guard} />
    </>
  );
}

const settle = () =>
  act(() => new Promise<void>((resolve) => setTimeout(resolve, 60)));
const back = async () => {
  act(() => window.history.back());
  await settle();
};
const question = () => screen.queryByRole('alertdialog');
const answer = async (name: string) => {
  fireEvent.click(screen.getByRole('button', { name }));
  await settle();
};

let stop = () => {};

async function start(path: '/page' | '/drawer') {
  const rootRoute = createRootRoute({ component: Outlet });
  const at = (path: string, component: () => React.ReactNode) =>
    createRoute({ getParentRoute: () => rootRoute, path, component });
  const router = createRouter({
    routeTree: rootRoute.addChildren([
      at('/before', () => <p>before</p>),
      at('/after', () => <p>after</p>),
      at('/page', () => <Page />),
      at('/drawer', () => <Page drawer />),
    ]),
    history: createBrowserHistory(),
  });
  stop = manageOverlayEntries(router);
  render(<RouterProvider router={router as never} />);
  await screen.findByText('before');
  await act(() => router.navigate({ to: path as '/' }));
  await screen.findByText('Open');
  return {
    router,
    index: () => router.history.location.state.__TSR_index,
    go: async (to: string, replace = false) => {
      act(() => void router.navigate({ to: to as '/', replace }));
      await settle();
    },
  };
}

const edit = () => {
  const field = screen.getByLabelText<HTMLInputElement>('Name');
  field.focus();
  fireEvent.change(field, { target: { value: 'x' } });
  return field;
};

beforeEach(() => window.history.pushState(null, '', '/before'));
afterEach(() => {
  cleanup();
  stop();
});

describe('Back on the question about unsaved changes', () => {
  it('keeps editing in a drawer, as often as it is pressed', async () => {
    const { index } = await start('/drawer');
    const base = index();
    fireEvent.click(screen.getByText('Open'));
    await settle();
    const field = edit();
    for (const _round of [1, 2]) {
      await back();
      expect(question()).not.toBeNull();
      await back();
      expect(question()).toBeNull();
      expect(document.activeElement).toBe(field);
      expect(field.value).toBe('x');
    }
    await back();
    await answer('Discard changes');
    await waitFor(() => expect(screen.queryByLabelText('Name')).toBeNull());
    await settle();
    expect(window.location.pathname).toBe('/drawer');
    expect(index()).toBe(base);
  });

  it('keeps editing on a page that a link or Back would leave', async () => {
    const { go, index } = await start('/page');
    const base = index();
    const field = edit();
    for (const leave of [() => go('/after'), back]) {
      await leave();
      expect(question()).not.toBeNull();
      await back();
      expect(question()).toBeNull();
      expect(window.location.pathname).toBe('/page');
      expect(index()).toBe(base);
      expect(field.value).toBe('x');
    }
  });

  it('after Discard a link leads on, and Back returns to the page', async () => {
    const { go, index } = await start('/page');
    const base = index();
    edit();
    await go('/after');
    await answer('Discard changes');
    await screen.findByText('after');
    expect(index()).toBe(base + 1);
    await back();
    expect(window.location.pathname).toBe('/page');
    await back();
    expect(window.location.pathname).toBe('/before');
  });

  it('after Discard, Back and a replace go where they were going', async () => {
    const { go, index } = await start('/page');
    const base = index();
    edit();
    await go('/after', true);
    await answer('Discard changes');
    await screen.findByText('after');
    expect(index()).toBe(base);

    await go('/page');
    edit();
    await back();
    await answer('Discard changes');
    await screen.findByText('after');
    expect(index()).toBe(base);
  });
});
