import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from '@testing-library/react';
import { Toaster, toast } from 'sonner';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { toastLift } from '../toastClearance';
import { undoToast } from '../undoToast';

afterEach(() => {
  toast.dismiss();
  cleanup();
});

describe('undoToast', () => {
  it('replaces the older toast of the same object and setting', async () => {
    render(<Toaster />);
    const first = vi.fn();
    const second = vi.fn();
    act(() => {
      undoToast({ key: 'a:enabled', message: 'a is off', onUndo: first });
      undoToast({ key: 'b:enabled', message: 'b is off', onUndo: vi.fn() });
    });
    await screen.findByText('a is off');
    act(() => {
      undoToast({ key: 'a:enabled', message: 'a is on', onUndo: second });
    });
    await screen.findByText('a is on');
    await waitFor(() => expect(screen.queryByText('a is off')).toBeNull());
    expect(screen.getByText('b is off')).toBeDefined();
    fireEvent.click(screen.getByRole('button', { name: 'Undo: a is on' }));
    expect(second).toHaveBeenCalledOnce();
    expect(first).not.toHaveBeenCalled();
  });

  it('Alt+T then Undo returns to the element in use, not to a closed dialog', async () => {
    const view = (dialog: boolean) => (
      <>
        <Toaster />
        <button type="button">Switch</button>
        {dialog ? <button type="button">Turn off</button> : null}
      </>
    );
    const { rerender } = render(view(true));
    screen.getByText('Turn off').focus();
    act(() => {
      undoToast({ key: 'a:enabled', message: 'a is off', onUndo: vi.fn() });
    });
    const undo = await screen.findByRole('button', { name: 'Undo: a is off' });
    rerender(view(false));
    const control = screen.getByText('Switch');
    control.focus();
    fireEvent.keyDown(control, { altKey: true, code: 'KeyT', key: 't' });
    await waitFor(() => expect(document.activeElement).toBe(undo));
    fireEvent.click(undo);
    expect(document.activeElement).toBe(control);
  });
});

describe('toastLift', () => {
  const toastBox = { left: 1060, right: 1416, top: 780, bottom: 876 };
  const drawerFooter = { left: 990, right: 1440, top: 840, bottom: 900 };

  it('rises above a footer, and above what it then would cover', () => {
    expect(toastLift(toastBox, [])).toBe(0);
    expect(toastLift(toastBox, [drawerFooter])).toBe(48);
    const paging = { left: 0, right: 1440, top: 760, bottom: 800 };
    expect(toastLift(toastBox, [paging, drawerFooter])).toBe(128);
  });

  it('ignores what is beside or well above it', () => {
    const rail = { left: 0, right: 240, top: 0, bottom: 900 };
    const dialog = { left: 500, right: 1200, top: 500, bottom: 560 };
    expect(toastLift(toastBox, [rail, dialog])).toBe(0);
  });
});
