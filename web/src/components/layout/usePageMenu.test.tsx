// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, it } from 'vitest';
import { AccountMenu } from './AccountMenu';
import { HelpMenu } from './HelpMenu';
import { PAGE_TITLE_ID } from './pageTitle';

afterEach(cleanup);

it.each([
  ['Help', /^Help$/],
  ['Account', /^Signed in as/],
])(
  '%s: Back closes only it, another page closes it too',
  async (name, trigger) => {
    const root = createRootRoute({
      component: () => (
        <>
          <h1 id={PAGE_TITLE_ID} tabIndex={-1}>
            Page
          </h1>
          <HelpMenu />
          <AccountMenu connection="live" version={null} />
          <Outlet />
        </>
      ),
    });
    const router = createRouter({
      routeTree: root.addChildren(
        ['/logs', '/plugins', '/settings'].map((path) =>
          createRoute({ getParentRoute: () => root, path }),
        ),
      ),
      history: createMemoryHistory({ initialEntries: ['/logs', '/plugins'] }),
    });
    await router.load();
    render(
      <QueryClientProvider client={new QueryClient()}>
        <RouterProvider router={router as never} />
      </QueryClientProvider>,
    );
    const user = userEvent.setup();
    const button = await screen.findByRole('button', { name: trigger });
    const closed = () =>
      waitFor(() => expect(screen.queryByRole('dialog', { name })).toBeNull());
    await user.click(button);
    await screen.findByRole('dialog', { name });
    await waitFor(() => expect(router.history.length).toBe(3));
    router.history.back();
    await closed();
    expect(router.history.location.pathname).toBe('/plugins');
    await waitFor(() => expect(document.activeElement).toBe(button));

    await user.click(button);
    await screen.findByRole('dialog', { name });
    await router.navigate({ to: '/logs' as '/' });
    await closed();
    await waitFor(() => expect(document.activeElement?.id).toBe(PAGE_TITLE_ID));
  },
);
