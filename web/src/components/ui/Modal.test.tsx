import { act, cleanup, render, screen, waitFor } from '@testing-library/react';
import { checkPattern, settle } from '@ui-sdk/core/testing';
import { useState } from 'react';
import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { createSdkUser } from '../../lib/test-utils/ui-sdk';
import { OverflowMenu } from '../kit/OverflowMenu';
import { Button, ConfirmDialog, Modal } from './primitives';

afterEach(cleanup);

describe('Modal geometry and slots (D1-D6)', () => {
  it('centers auto modals via the SDK viewport and renders D3 slots', () => {
    render(
      <Modal
        open
        onOpenChange={() => {}}
        title="Auto modal"
        size="md"
        footer={<Button variant="primary">Save</Button>}
      >
        <div>Body content</div>
      </Modal>,
    );

    const dialog = screen.getByRole('dialog');
    const viewport = dialog.parentElement as HTMLElement;
    expect(viewport.getAttribute('data-slot')).toBe('dialog-viewport');
    expect(viewport.className).toContain('items-center');
    expect(viewport.className).toContain('justify-center');
    expect(dialog.getAttribute('data-dialog-layout')).toBe('auto');
    expect(dialog.getAttribute('data-dialog-size')).toBe('md');
    expect(dialog.className).not.toContain('-translate-y-1/2');
    expect(dialog.className).not.toContain('top-1/2');
    expect(dialog.className).toContain('max-w-[32rem]');
    expect(dialog.className).toContain('grid-rows-[auto_minmax(0,1fr)_auto]');

    expect(dialog.querySelector('[data-slot="dialog-header"]')).not.toBeNull();
    expect(dialog.querySelector('[data-slot="dialog-body"]')).not.toBeNull();
    expect(dialog.querySelector('[data-slot="dialog-footer"]')).not.toBeNull();
  });

  it('uses fixed-envelope centered wizard sizing and resets body scrollTop when scrollResetKey changes', () => {
    const { rerender } = render(
      <Modal
        open
        onOpenChange={() => {}}
        title="Wizard modal"
        size="lg"
        layout="wizard"
        scrollResetKey="step-1"
        footer={<Button>Cancel</Button>}
      >
        <div>Step 1</div>
      </Modal>,
    );

    const dialog = screen.getByRole('dialog');
    const viewport = dialog.parentElement as HTMLElement;
    expect(viewport.className).toContain('items-center');
    expect(viewport.className).toContain('justify-center');
    expect(dialog.getAttribute('data-dialog-layout')).toBe('wizard');
    expect(dialog.getAttribute('data-dialog-size')).toBe('lg');
    expect(dialog.className).toContain('md:max-w-[44rem]');
    expect(dialog.className).toContain('md:h-[min(38rem,calc(100dvh-3rem))]');

    const body = dialog.querySelector(
      '[data-slot="dialog-body"]',
    ) as HTMLElement;
    body.scrollTop = 180;
    expect(body.scrollTop).toBe(180);

    rerender(
      <Modal
        open
        onOpenChange={() => {}}
        title="Wizard modal"
        size="lg"
        layout="wizard"
        scrollResetKey="step-2"
        footer={<Button>Cancel</Button>}
      >
        <div>Step 2</div>
      </Modal>,
    );

    expect(body.scrollTop).toBe(0);
  });

  it('contains keyboard focus, dismisses on Escape, and returns focus to its opener', async () => {
    function Editor() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Edit settings
          </button>
          <Modal open={open} onOpenChange={setOpen} title="Edit settings">
            <input aria-label="Display name" />
          </Modal>
        </>
      );
    }

    const user = createSdkUser();
    render(<Editor />);
    const opener = screen.getByRole('button', { name: 'Edit settings' });
    await user.tab();
    expect(document.activeElement).toBe(opener);
    await user.keyboard('{Enter}');
    const dialog = await screen.findByRole('dialog', { name: 'Edit settings' });
    await act(settle);

    await checkPattern(dialog, 'dialog');
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
      expect(document.activeElement).toBe(opener);
    });
  });

  it('stays open through the second click of a double click', async () => {
    function Opener() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Add
          </button>
          <Modal open={open} onOpenChange={setOpen} title="Add upstream">
            <input aria-label="Name" />
          </Modal>
        </>
      );
    }
    const now = vi.spyOn(performance, 'now').mockReturnValue(1_000);
    onTestFinished(() => now.mockRestore());
    const user = createSdkUser();
    render(<Opener />);
    await user.click(screen.getByRole('button', { name: 'Add' }));
    const dialog = await screen.findByRole('dialog');
    await act(settle);
    const outside = dialog.parentElement as HTMLElement;
    now.mockReturnValue(1_250);
    await user.click(outside);
    expect(screen.getByRole('dialog')).toBe(dialog);

    now.mockReturnValue(2_000);
    await user.click(outside);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('a final-focus function that answers true returns to the opener', async () => {
    function Editor() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Review
          </button>
          <Modal
            open={open}
            onOpenChange={setOpen}
            title="Review changes"
            finalFocus={() => true}
          >
            Two changes
          </Modal>
        </>
      );
    }
    const user = createSdkUser();
    render(<Editor />);
    const opener = screen.getByRole('button', { name: 'Review' });
    await user.click(opener);
    await screen.findByRole('dialog');
    await act(settle);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(document.activeElement).toBe(opener));
  });

  it('opened from a menu item, it returns focus to the button of the menu', async () => {
    function Page() {
      const [open, setOpen] = useState(false);
      return (
        <main>
          <OverflowMenu
            label="More actions"
            items={[
              { id: 'x', label: 'Delete', onSelect: () => setOpen(true) },
            ]}
          />
          <ConfirmDialog
            open={open}
            onOpenChange={setOpen}
            title="Delete?"
            onConfirm={() => {}}
            finalFocus={() => true}
          />
        </main>
      );
    }
    const user = createSdkUser();
    render(<Page />);
    const button = screen.getByRole('button', { name: 'More actions' });
    await user.click(button);
    await user.click(await screen.findByRole('menuitem', { name: 'Delete' }));
    await screen.findByRole('alertdialog');
    await act(settle);
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(document.activeElement).toBe(button));
  });

  it('blocks Escape, outside press, and the close control until dismissal unlocks', async () => {
    const onOpenChange = vi.fn();
    const modal = (preventDismiss: boolean) => (
      <Modal
        open
        onOpenChange={onOpenChange}
        title="Saving settings"
        preventDismiss={preventDismiss}
      >
        <input aria-label="Display name" />
      </Modal>
    );

    const user = createSdkUser();
    const { rerender } = render(modal(true));
    const dialog = await screen.findByRole('dialog', {
      name: 'Saving settings',
    });
    await act(settle);
    expect(dialog.contains(document.activeElement)).toBe(true);
    const close = screen.getByRole('button', { name: 'Close dialog' });
    await user.keyboard('{Escape}');
    await user.click(dialog.parentElement as HTMLElement);
    await user.click(close);
    expect(onOpenChange).not.toHaveBeenCalled();
    expect(screen.getByRole('dialog', { name: 'Saving settings' })).toBe(
      dialog,
    );

    rerender(modal(false));
    await user.click(close);
    expect(onOpenChange).toHaveBeenCalledOnce();
    expect(onOpenChange).toHaveBeenCalledWith(false, expect.anything());
  });
});

describe('ConfirmDialog sizing and slots (D1-D3)', () => {
  it('supports sm (default) and md tiers centered via Viewport with D3 grid slots', () => {
    const { rerender } = render(
      <ConfirmDialog
        open
        onOpenChange={() => {}}
        title="Confirm action"
        description="Static confirm"
        onConfirm={() => {}}
      />,
    );

    const smDialog = screen.getByRole('alertdialog');
    const viewport = smDialog.parentElement as HTMLElement;
    expect(viewport.getAttribute('data-slot')).toBe('dialog-viewport');
    expect(viewport.className).toContain('items-center');
    expect(viewport.className).toContain('justify-center');
    expect(smDialog.getAttribute('data-dialog-size')).toBe('sm');
    expect(smDialog.className).toContain('max-w-[25rem]');
    expect(smDialog.className).not.toContain('-translate-y-1/2');
    expect(
      smDialog.querySelector('[data-slot="dialog-header"]'),
    ).not.toBeNull();
    expect(smDialog.querySelector('[data-slot="dialog-body"]')).not.toBeNull();
    expect(
      smDialog.querySelector('[data-slot="dialog-footer"]'),
    ).not.toBeNull();

    rerender(
      <ConfirmDialog
        open
        size="md"
        onOpenChange={() => {}}
        title="Confirm wider review"
        description="Wide confirm"
        onConfirm={() => {}}
      />,
    );

    const mdDialog = screen.getByRole('alertdialog');
    expect(mdDialog.getAttribute('data-dialog-size')).toBe('md');
    expect(mdDialog.className).toContain('max-w-[32rem]');
  });

  it('puts focus on Cancel so pressing Enter does not confirm a destructive action', async () => {
    const onConfirm = vi.fn();
    function DeleteSettings() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button type="button" onClick={() => setOpen(true)}>
            Remove settings
          </button>
          <ConfirmDialog
            open={open}
            onOpenChange={setOpen}
            title="Remove settings?"
            description="This cannot be undone."
            confirmLabel="Remove"
            onConfirm={onConfirm}
            destructive
          />
        </>
      );
    }

    const user = createSdkUser();
    render(<DeleteSettings />);
    const opener = screen.getByRole('button', { name: 'Remove settings' });
    await user.click(opener);

    expect(
      await screen.findByRole('alertdialog', {
        name: 'Remove settings?',
        description: 'This cannot be undone.',
      }),
    ).toBeDefined();
    const cancel = screen.getByRole('button', { name: 'Cancel' });
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    await user.keyboard('{Enter}');
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
      expect(document.activeElement).toBe(opener);
    });
    expect(onConfirm).not.toHaveBeenCalled();

    await user.click(opener);
    const alert = await screen.findByRole('alertdialog', {
      name: 'Remove settings?',
      description: 'This cannot be undone.',
    });
    await waitFor(() =>
      expect(document.activeElement).toBe(
        screen.getByRole('button', { name: 'Cancel' }),
      ),
    );
    await checkPattern(alert, 'alertdialog');
    await waitFor(() => {
      expect(screen.queryByRole('alertdialog')).toBeNull();
      expect(document.activeElement).toBe(opener);
    });
    expect(onConfirm).not.toHaveBeenCalled();
  });
});
