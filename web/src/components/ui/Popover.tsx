import {
  createPopoverController,
  type PopoverProps,
  Popover as SdkPopover,
} from '@ui-sdk/react/popover';
import { usePopupHistory } from '../kit/usePopupHistory';

export {
  PopoverContent,
  PopoverTitle,
  PopoverTrigger,
} from '@ui-sdk/react/popover';

/**
 * A panel that a press on its trigger opens; Back closes it. What opens on
 * hover stays out of history: it is a tooltip or `MetricCell`, not this.
 */
export function Popover({
  open,
  defaultOpen,
  onOpenChange,
  ...props
}: Omit<PopoverProps, 'controller' | 'openOnHover' | 'delay' | 'closeDelay'>) {
  const popup = usePopupHistory(createPopoverController, {
    open,
    defaultOpen,
    onOpenChange,
  });
  return <SdkPopover {...props} {...popup} />;
}
