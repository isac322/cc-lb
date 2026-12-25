import {
  createMenuController,
  type MenuProps,
  Menu as SdkMenu,
} from '@ui-sdk/react/menu';
import { usePopupHistory } from '../kit/usePopupHistory';

export {
  MenuContent,
  MenuItem,
  MenuItemIcon,
  MenuTrigger,
} from '@ui-sdk/react/menu';

/** A list of actions that a press on its trigger opens; Back closes it. */
export function Menu({
  open,
  defaultOpen,
  onOpenChange,
  ...props
}: Omit<MenuProps, 'controller'>) {
  const popup = usePopupHistory(createMenuController, {
    open,
    defaultOpen,
    onOpenChange,
  });
  return <SdkMenu {...props} {...popup} />;
}
