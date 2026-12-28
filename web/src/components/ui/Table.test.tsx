import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  RouterProvider,
} from '@tanstack/react-router';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { MetricCell } from './MetricCell';
import { Table, TableCell, TableRow, TableRowLink } from './Table';

afterEach(() => {
  cleanup();
  window.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
});

async function renderRow(props: Partial<Parameters<typeof TableRow>[0]> = {}) {
  const onOpen = vi.fn();
  const rootRoute = createRootRoute({
    component: () => (
      <Table>
        <tbody>
          <TableRow
            data-testid="row"
            link={{ to: '/plugins', search: { q: 'a' } as never }}
            onOpen={onOpen}
            {...props}
          >
            <TableCell>
              <TableRowLink>first</TableRowLink>
            </TableCell>
            <TableCell>long description</TableCell>
            <MetricCell
              label="Cost $1, show breakdown"
              popover="Input $1"
              segments={[]}
            >
              $1
            </MetricCell>
          </TableRow>
        </tbody>
      </Table>
    ),
  });
  const router = createRouter({
    routeTree: rootRoute.addChildren([
      createRoute({ getParentRoute: () => rootRoute, path: '/' }),
      createRoute({ getParentRoute: () => rootRoute, path: '/plugins' }),
    ]),
    history: createMemoryHistory({ initialEntries: ['/'] }),
  });
  render(<RouterProvider router={router as never} />);
  await screen.findByTestId('row');
  return onOpen;
}

describe('TableRow', () => {
  it('is a real link by name, and Cmd-click or middle click open a tab', async () => {
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    const onOpen = await renderRow();
    expect(
      screen.getByRole('link', { name: 'first' }).getAttribute('href'),
    ).toBe('/plugins?q=a');

    const text = screen.getByText('long description');
    fireEvent.click(text, { metaKey: true, detail: 1 });
    fireEvent(
      text,
      new MouseEvent('auxclick', { bubbles: true, button: 1, detail: 1 }),
    );
    expect(open.mock.calls.map(([href]) => href)).toEqual([
      '/plugins?q=a',
      '/plugins?q=a',
    ]);
    expect(onOpen).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole('link', { name: 'first' }));
    fireEvent.click(text);
    expect(onOpen).toHaveBeenCalledTimes(2);
  });

  it('stays closed while its text is selected', async () => {
    const onOpen = await renderRow();
    const text = screen.getByText('long description');
    window.getSelection()?.selectAllChildren(text);
    fireEvent.click(text, { detail: 1 });
    expect(onOpen).not.toHaveBeenCalled();
    window.getSelection()?.removeAllRanges();
    fireEvent.click(text, { detail: 1 });
    expect(onOpen).toHaveBeenCalledOnce();
  });

  it('opens from a mouse click on a breakdown cell; Enter shows the breakdown', async () => {
    const user = createSdkUser();
    const onOpen = await renderRow();
    const cell = screen.getByRole('button', { name: /show breakdown/ });
    await user.click(cell);
    expect(onOpen).toHaveBeenCalledOnce();
    cell.focus();
    await user.keyboard('{Enter}');
    expect(await screen.findByText('Input $1')).toBeDefined();
    expect(onOpen).toHaveBeenCalledOnce();
  });

  it('comes into view when it was selected elsewhere, not when clicked', async () => {
    const scroll = vi.fn();
    Element.prototype.scrollIntoView = scroll;
    const row = (selected: boolean) => (
      <table>
        <tbody>
          <TableRow selected={selected} onOpen={() => {}}>
            <TableCell>first</TableCell>
          </TableRow>
        </tbody>
      </table>
    );
    const { rerender } = render(row(false));
    rerender(row(true));
    expect(scroll).toHaveBeenCalledExactlyOnceWith({ block: 'nearest' });
    rerender(row(false));
    fireEvent.click(screen.getByText('first'));
    rerender(row(true));
    expect(scroll).toHaveBeenCalledOnce();
  });
});
