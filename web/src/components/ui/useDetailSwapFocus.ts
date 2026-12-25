import {
  type AnyRouter,
  type RouterHistory,
  useRouter,
} from '@tanstack/react-router';
import { useEffect, useRef } from 'react';
import { focusDetailTitle } from './DetailPane';

/**
 * Back and Forward swap the open detail, or open one in place of a list, and
 * with it goes whatever held focus: focus then goes to the new detail's title.
 * It stays where it is as long as something outside the detail holds it.
 */
export function useDetailSwapFocus(openId: string | undefined): void {
  const router: AnyRouter | undefined = useRouter({ warn: false });
  const traveled = useRef(false);
  useEffect(() => {
    const history: RouterHistory | undefined = router?.history;
    return history?.subscribe(({ action: { type } }) => {
      // The page picking a first detail by itself is no such move.
      traveled.current = type !== 'PUSH' && type !== 'REPLACE';
    });
  }, [router]);
  const lastOpenId = useRef(openId);
  useEffect(() => {
    const before = lastOpenId.current;
    lastOpenId.current = openId;
    if (
      (before !== undefined || traveled.current) &&
      openId !== undefined &&
      before !== openId &&
      (document.activeElement ?? document.body) === document.body
    ) {
      focusDetailTitle(openId);
    }
  }, [openId]);
}
