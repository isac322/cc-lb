import { Lock } from 'lucide-react';
import type { PageAccess } from '../../designs/registry';
import type { NavItem } from '../../designs/types';
import { cx } from '../ui/primitives';
import { NeedsActionBadge } from './NeedsActionBadge';
import { SettingsBadge } from './SettingsBadge';

export const ACCESS_WORDS: Record<Exclude<PageAccess, 'open'>, string> = {
  limited: 'limited for this role',
  locked: 'this role cannot open it',
};

/**
 * What a navigation item says after its name: that the role sees
 * nothing or only part of the page, or what waits on it. `corner` puts it on the icon where the name has
 * no room beside it.
 */
export function NavMark({
  item,
  access,
  corner = false,
}: {
  item: NavItem;
  access: PageAccess;
  corner?: boolean;
}) {
  if (access === 'locked') {
    return (
      <span
        className={cx(
          'text-text-faint',
          corner ? 'shell-corner pt-px' : 'ml-auto shrink-0',
        )}
      >
        <Lock
          className={corner ? 'size-[12px]' : 'size-3.5'}
          strokeWidth={corner ? 2.25 : 1.75}
          aria-hidden="true"
        />
        <span className="sr-only">, {ACCESS_WORDS.locked}</span>
      </span>
    );
  }
  if (access === 'limited') {
    return (
      <>
        {corner ? null : (
          <span
            aria-hidden="true"
            className="ml-auto text-caption text-text-faint"
          >
            Limited
          </span>
        )}
        <span className="sr-only">, {ACCESS_WORDS.limited}</span>
      </>
    );
  }
  if (item.path === '/upstreams') return <NeedsActionBadge compact={corner} />;
  if (item.path === '/settings') {
    return <SettingsBadge form={corner ? 'corner' : 'words'} />;
  }
  return null;
}
