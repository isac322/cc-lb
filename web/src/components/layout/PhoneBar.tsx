import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  Dialog,
  DialogBackdrop,
  DialogClose,
  DialogContent,
  DialogTitle,
} from '@ui-sdk/react/dialog';
import { ChevronRight, HelpCircle, MoreHorizontal, X } from 'lucide-react';
import { type RefObject, useCallback, useId, useState } from 'react';
import { useDesignNavigation, usePageAccess } from '../../designs/registry';
import type { NavItem } from '../../designs/types';
import { PreviewControls } from '../../lib/previewControls';
import { PROVIDER_LABELS } from '../../lib/providers';
import { useElementWidth } from '../kit/useElementWidth';
import { ProviderLogo } from '../ui/ProviderLogo';
import { cx } from '../ui/primitives';
import { useConnection } from './connection';
import { HelpContent } from './HelpMenu';
import { NavMark } from './NavMark';
import { StarOnGitHub, VersionLine } from './ProjectLinks';
import { PAGE_TITLE_SELECTOR } from './pageTitle';
import { SettingsBadge } from './SettingsBadge';

const TAB =
  'gate gate-across relative flex min-h-[48px] min-w-0 flex-col items-center justify-center gap-[4px] rounded-sm px-[3px] py-[4px] font-medium transition-colors hover:text-text ' +
  'focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2';

const SHEET_ROW =
  'gate relative flex min-h-12 items-center gap-3 rounded-sm px-3 text-body font-medium text-text transition-colors hover:bg-overlay-5 ' +
  'focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2';

/**
 * Pages that leave the bar, for its More sheet, when enlarged text needs the
 * room: labels grow in full and stay on one row. `width` is in unscaled pixels.
 */
function crowdedOut(width: number): readonly NavItem['path'][] {
  if (width >= 244) return [];
  return width >= 184 ? ['/principals'] : ['/principals', '/logs'];
}

/**
 * Navigation below `lg`: the four busiest pages, then More with all of them,
 * grouped like the rail.
 * It comes before the page in the document, like the rail, so it is one step
 * from the top on every width.
 */
export function PhoneBar({ ref }: { ref: RefObject<HTMLElement | null> }) {
  const { groups, items, current, providers, provider } = useDesignNavigation();
  const accessOf = usePageAccess();
  const { version } = useConnection();
  const headingId = useId();
  const [open, setOpen] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [measureRef, width, scale] = useElementWidth<HTMLElement>();
  const navRef = useCallback(
    (nav: HTMLElement | null) => {
      ref.current = nav;
      const stop = measureRef(nav);
      return () => {
        ref.current = null;
        stop?.();
      };
    },
    [ref, measureRef],
  );
  const hidden = width > 0 ? crowdedOut(width / scale) : [];
  const tabs = items.filter(
    (item) => item.phoneTab && !hidden.includes(item.path),
  );
  const inMore = current !== undefined && !tabs.includes(current);
  const leave = () => {
    setLeaving(true);
    setOpen(false);
  };
  return (
    <>
      <nav ref={navRef} aria-label="Main" className="shell-tabs bg-ground">
        {tabs.map((item) => {
          const { path, label, Icon, search } = item;
          const isCurrent = item === current;
          return (
            <Link
              key={path}
              to={path}
              search={search}
              aria-current={isCurrent ? (provider ? true : 'page') : undefined}
              className={cx(TAB, isCurrent ? 'text-text' : 'text-text-muted')}
            >
              <Icon
                className="shell-tab-icon"
                strokeWidth={1.75}
                aria-hidden="true"
              />
              <span>{label}</span>
              <NavMark item={item} access={accessOf(item)} corner />
            </Link>
          );
        })}
        <SdkButton
          type="button"
          aria-haspopup="dialog"
          aria-expanded={open}
          aria-current={inMore ? 'true' : undefined}
          onClick={() => {
            setLeaving(false);
            setOpen(true);
          }}
          className={cx(TAB, inMore ? 'text-text' : 'text-text-muted')}
        >
          <MoreHorizontal
            className="shell-tab-icon"
            strokeWidth={1.75}
            aria-hidden="true"
          />
          <span>More</span>
          <SettingsBadge form="corner" />
        </SdkButton>
      </nav>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogBackdrop className="fixed inset-0 z-40 bg-modal-backdrop transition-opacity duration-150 ease-out data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
        <DialogContent
          finalFocus={leaving ? PAGE_TITLE_SELECTOR : 'trigger'}
          className="surface-overlay fixed inset-x-0 bottom-0 z-50 mx-auto flex max-h-[calc(100dvh-1rem)] w-full max-w-2xl flex-col rounded-t-[10px] outline-none transition-transform duration-200 ease-out data-[ending-style]:translate-y-full data-[starting-style]:translate-y-full motion-reduce:transition-none"
        >
          <div className="flex shrink-0 items-center justify-between pb-1 pl-5 pr-2 pt-2">
            <DialogTitle className="text-title-section text-text">
              Navigation
            </DialogTitle>
            <DialogClose
              aria-label="Close menu"
              className="inline-flex size-11 items-center justify-center rounded-md text-text-muted transition-colors hover:bg-overlay-5 hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
            >
              <X className="size-5" strokeWidth={1.75} aria-hidden="true" />
            </DialogClose>
          </div>
          <div className="min-h-0 overflow-y-auto overscroll-contain px-2 pb-[calc(0.75rem+env(safe-area-inset-bottom,0px))]">
            <nav aria-label="All pages">
              {groups.map((group, index) => (
                <div
                  key={group.id}
                  className={cx(
                    index > 0 && 'mt-1.5 border-t border-subtle pt-1.5',
                  )}
                >
                  {group.label !== null ? (
                    <p
                      id={`${headingId}-${group.id}`}
                      className="px-3 pb-1 pt-2 text-caption text-text-faint"
                    >
                      {group.label}
                    </p>
                  ) : null}
                  <ul
                    aria-labelledby={
                      group.label === null
                        ? undefined
                        : `${headingId}-${group.id}`
                    }
                    className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,16rem),1fr))] gap-x-3"
                  >
                    {group.items.map((item) => {
                      const nested = item.path === '/' ? providers : [];
                      return (
                        <li
                          key={item.path}
                          className={cx(nested.length > 0 && 'col-span-full')}
                        >
                          <Link
                            to={item.path}
                            search={item.search}
                            aria-current={
                              item === current && !provider ? 'page' : undefined
                            }
                            onClick={leave}
                            className={SHEET_ROW}
                          >
                            <item.Icon
                              className="size-5 shrink-0 text-text-muted"
                              strokeWidth={1.75}
                              aria-hidden="true"
                            />
                            {item.label}
                            <NavMark item={item} access={accessOf(item)} />
                          </Link>
                          {nested.length > 0 ? (
                            <ul
                              aria-label="Providers"
                              className="ml-8 grid grid-cols-[repeat(auto-fill,minmax(min(100%,8rem),1fr))] gap-x-3"
                            >
                              {nested.map((id) => (
                                <li key={id}>
                                  <Link
                                    to="/providers/$provider"
                                    params={{ provider: id }}
                                    aria-current={
                                      id === provider ? 'page' : undefined
                                    }
                                    onClick={leave}
                                    className={SHEET_ROW}
                                  >
                                    <ProviderLogo provider={id} size={16} />
                                    {PROVIDER_LABELS[id]}
                                  </Link>
                                </li>
                              ))}
                            </ul>
                          ) : null}
                        </li>
                      );
                    })}
                  </ul>
                </div>
              ))}
            </nav>
            <div className="mt-2 border-t border-subtle pt-2">
              <details className="shell-term">
                <summary className={cx(SHEET_ROW, 'cursor-pointer')}>
                  <HelpCircle
                    className="size-5 shrink-0 rotate-0! text-text-muted"
                    strokeWidth={1.75}
                    aria-hidden="true"
                  />
                  Help and glossary
                  <ChevronRight
                    className="ml-auto size-4 shrink-0 text-text-faint"
                    strokeWidth={1.75}
                    aria-hidden="true"
                  />
                </summary>
                <div className="pb-2 pl-1">
                  <HelpContent shortcuts={false} />
                </div>
              </details>
              <div className="flex flex-wrap items-center justify-between">
                <StarOnGitHub />
                <VersionLine version={version} />
              </div>
              <div className="px-3 empty:hidden">
                <PreviewControls embedded />
              </div>
            </div>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}
