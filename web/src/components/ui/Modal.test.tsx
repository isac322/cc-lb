import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { Button, ConfirmDialog, Modal } from './primitives';

afterEach(cleanup);

describe('Modal geometry and slots (D1-D6)', () => {
  it('centers auto modals via Base UI Viewport flex layout and renders D3 slots', () => {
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
});
