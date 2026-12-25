import { useEffect, useRef } from 'react';
import { focusDetailTitle } from './DetailPane';

/**
 * Back and Forward swap the open detail, and with it whatever held focus:
 * focus then goes to the new detail's title. It stays where it is as long as
 * something outside the detail holds it.
 */
export function useDetailSwapFocus(openId: string | undefined): void {
  const lastOpenId = useRef(openId);
  useEffect(() => {
    const before = lastOpenId.current;
    lastOpenId.current = openId;
    if (
      before !== undefined &&
      openId !== undefined &&
      before !== openId &&
      (document.activeElement ?? document.body) === document.body
    ) {
      focusDetailTitle(openId);
    }
  }, [openId]);
}
