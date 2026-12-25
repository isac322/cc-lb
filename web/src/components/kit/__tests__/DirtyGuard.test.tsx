import {
  createMemoryHistory,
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
import { afterEach, describe, expect, it } from 'vitest';
import { DirtyGuardDialog, useDirtyGuard } from '../DirtyGuard';

afterEach(cleanup);

function Editor({ name }: { name: string }) {
  const [text, setText] = useState('');
  const guard = useDirtyGuard({
    dirty: text !== '',
    onDiscard: () => setText(''),
  });
  return (
    <>
      <input
        aria-label={name}
        value={text}
        onChange={(event) => setText(event.target.value)}
      />
      <DirtyGuardDialog guard={guard} subject={name} />
    </>
  );
}

async function renderEditors() {
  const rootRoute = createRootRoute({ component: Outlet });
  const router = createRouter({
    routeTree: rootRoute.addChildren([
      createRoute({
        getParentRoute: () => rootRoute,
        path: '/',
        component: () => (
          <>
            <Editor name="Endpoint" />
            <Editor name="Workspace" />
            <button type="button">Other upstream</button>
          </>
        ),
      }),
      createRoute({
        getParentRoute: () => rootRoute,
        path: '/away',
        component: () => <p>away</p>,
      }),
    ]),
    history: createMemoryHistory({ initialEntries: ['/'] }),
  });
  render(<RouterProvider router={router as never} />);
  await screen.findByLabelText('Endpoint');
  const type = (name: string) => {
    const field = screen.getByLabelText(name);
    field.focus();
    fireEvent.change(field, { target: { value: 'x' } });
    return field;
  };
  const leave = () => act(() => void router.navigate({ to: '/away' as '/' }));
  return { type, leave };
}

describe('useDirtyGuard', () => {
  it('asks one question for every editor that is left', async () => {
    const { type, leave } = await renderEditors();
    type('Endpoint');
    type('Workspace');
    leave();
    await screen.findByRole('alertdialog', {
      name: 'Discard all unsaved changes?',
    });
    fireEvent.click(screen.getByRole('button', { name: 'Discard changes' }));
    await screen.findByText('away');
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('"Keep editing" returns to the field that was edited', async () => {
    const { type, leave } = await renderEditors();
    const field = type('Endpoint');
    screen.getByText('Other upstream').focus();
    leave();
    await screen.findByRole('alertdialog', {
      name: 'Discard changes to Endpoint?',
    });
    fireEvent.click(screen.getByRole('button', { name: 'Keep editing' }));
    await waitFor(() => expect(document.activeElement).toBe(field));
    expect((field as HTMLInputElement).value).toBe('x');
  });
});
