import { Lock } from 'lucide-react';
import type { NavItem } from '../../designs/types';
import { cx } from '../ui/primitives';
import { NeedsActionBadge } from './NeedsActionBadge';
import { SettingsBadge } from './SettingsBadge';

/**
 * What a navigation item says after its name: that the role cannot open the
 * page, or what waits on it. `corner` puts it on the icon where the name has
 * no room beside it.
 */
export function NavMark({
  item,
  locked,
  corner = false,
}: {
  item: NavItem;
  locked: boolean;
  corner?: boolean;
}) {
  if (locked) {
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
        <span className="sr-only">, this role cannot open it</span>
      </span>
    );
  }
  if (item.path === '/upstreams') return <NeedsActionBadge compact={corner} />;
  if (item.path === '/settings') {
    return <SettingsBadge form={corner ? 'corner' : 'words'} />;
  }
  return null;
}
