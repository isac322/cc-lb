import { useState } from 'react';
import { useSheetHistory } from './useSheetHistory';

interface PopupProps<Details extends { readonly canceled: boolean }> {
  open?: boolean | undefined;
  defaultOpen?: boolean | undefined;
  onOpenChange?: ((open: boolean, details: Details) => void) | undefined;
}

/**
 * Back closes what a press on its trigger opened, and keeps what was chosen in
 * it (`useSheetHistory`). The one place for the popovers, menus and selects of
 * the SDK: give the returned props to its root. The SDK itself answers only the
 * back gesture of Android, which leaves the history alone; the popup's entry
 * then goes as with Escape.
 */
export function usePopupHistory<
  Details extends { readonly canceled: boolean },
  Controller extends { close: (options: { reason: 'back' }) => unknown },
>(
  createController: () => Controller,
  {
    open: controlled,
    defaultOpen = false,
    onOpenChange,
  }: PopupProps<Details> = {},
) {
  const [controller] = useState(createController);
  const [own, setOwn] = useState(defaultOpen);
  const open = controlled ?? own;
  useSheetHistory(open, () => {
    controller.close({ reason: 'back' });
  });
  return {
    controller,
    open,
    onOpenChange: (next: boolean, details: Details) => {
      onOpenChange?.(next, details);
      if (!details.canceled) setOwn(next);
    },
  };
}
