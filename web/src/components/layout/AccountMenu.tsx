import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  Popover,
  PopoverContent,
  PopoverTitle,
  PopoverTrigger,
} from '@ui-sdk/react/popover';
import { ChevronRight, KeyRound, LogOut } from 'lucide-react';
import { type ReactNode, useState } from 'react';
import {
  type AdminSession,
  useAuthSessionContext,
} from '../../lib/authSession';
import { useLocale, useTimezone } from '../../lib/locale';
import { ThemeToggle } from '../ThemeToggle';
import { cx } from '../ui/primitives';
import { CONNECTION_COPY, type Connection } from './connection';
import { PAGE_TITLE_SELECTOR } from './pageTitle';
import { useSignOut } from './signOut';

const SESSION_KIND: Record<
  Exclude<AdminSession['kind'], 'break_glass'>,
  string
> = {
  human: 'Personal sign-in',
  service: 'Service sign-in',
};

function localeName(tag: string): string {
  try {
    return new Intl.DisplayNames([tag], { type: 'language' }).of(tag) ?? tag;
  } catch {
    return tag;
  }
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-9 flex-wrap items-center justify-between gap-x-4 gap-y-1 px-2.5 py-1">
      <span className="text-body-sm text-text-faint">{label}</span>
      {children}
    </div>
  );
}

/** Who is signed in, and what belongs to this browser rather than the server. */
export function AccountMenu({
  connection,
  version,
}: {
  connection: Connection;
  version: string | null;
}) {
  const session = useAuthSessionContext();
  const signOut = useSignOut();
  const { effective: locale } = useLocale();
  const { effective: timezone } = useTimezone();
  const [open, setOpen] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const shared = session?.kind === 'break_glass';
  const identity =
    session?.email ??
    session?.display_name ??
    session?.subject ??
    'Unknown administrator';
  return (
    <Popover
      open={open}
      onOpenChange={(next) => {
        if (next) setLeaving(false);
        setOpen(next);
      }}
    >
      <PopoverTrigger
        aria-label={`${shared ? 'Shared token. ' : ''}Signed in as ${identity}`}
        className={cx(
          'group press inline-flex h-[44px] min-w-[44px] shrink-0 items-center justify-center gap-2 rounded-md text-body-sm text-text-muted transition-colors hover:text-text lg:h-8 lg:min-w-8',
          'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
        )}
      >
        {shared ? (
          <span className="hidden whitespace-nowrap @min-[22rem]/shell:inline">
            Shared token
          </span>
        ) : null}
        <span className="grid size-[min(1.75rem,36px)] place-items-center rounded-full bg-raise-2 text-caption font-semibold text-text group-data-[open]:outline-2 group-data-[open]:outline-border-strong">
          {shared ? (
            <KeyRound
              className="size-3.5"
              strokeWidth={1.75}
              aria-hidden="true"
            />
          ) : (
            identity.charAt(0).toUpperCase()
          )}
        </span>
      </PopoverTrigger>
      <PopoverContent
        side="bottom"
        align="end"
        sideOffset={6}
        collisionPadding={8}
        finalFocus={leaving ? PAGE_TITLE_SELECTOR : 'trigger'}
        className="surface-overlay z-50 max-h-[var(--available-height)] w-88 max-w-[calc(100vw-1rem)] overflow-y-auto overscroll-contain rounded-[10px] p-1.5 outline-none"
      >
        <PopoverTitle className="sr-only">Account</PopoverTitle>
        <div className="px-2.5 pb-3 pt-2" data-testid="admin-identity">
          <p className="wrap-anywhere text-body font-medium text-text">
            {identity}
          </p>
          {session?.kind === 'break_glass' ? null : (
            <p className="text-body-sm text-text-muted">
              {session ? SESSION_KIND[session.kind] : 'Unknown sign-in'}
            </p>
          )}
        </div>
        <div className="border-t border-subtle py-1.5">
          <Row label="Theme">
            <ThemeToggle />
          </Row>
          <Link
            to="/settings"
            search={{ category: 'display', field: undefined, q: undefined }}
            onClick={() => {
              setLeaving(true);
              setOpen(false);
            }}
            className="press flex min-h-11 items-center gap-2 rounded-sm px-2.5 py-1.5 text-body-sm transition-colors hover:bg-overlay-5 focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
          >
            <span className="shrink-0 text-text-faint">Dates and times</span>
            <span className="wrap-anywhere ml-auto text-right text-text">
              {localeName(locale)}, {timezone.replaceAll('_', ' ')}
            </span>
            <ChevronRight
              className="size-3.5 shrink-0 text-text-faint"
              strokeWidth={1.75}
              aria-hidden="true"
            />
          </Link>
        </div>
        <div className="border-t border-subtle pt-1.5">
          <Row label="Admin API">
            <span className="inline-flex items-center gap-2 text-body-sm text-text">
              <span
                aria-hidden="true"
                className={cx('status-dot', CONNECTION_COPY[connection].dot)}
              />
              {CONNECTION_COPY[connection].label}
            </span>
          </Row>
          {version ? (
            <Row label="Version">
              <span className="text-body-sm text-text">{version}</span>
            </Row>
          ) : null}
        </div>
        {signOut ? (
          <div className="mt-1.5 border-t border-subtle pt-1.5">
            <SdkButton
              type="button"
              onClick={signOut}
              className="press flex min-h-11 w-full items-center gap-2 rounded-sm px-2.5 py-1.5 text-left text-body-sm text-text transition-colors hover:bg-overlay-5 focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2 lg:min-h-9"
            >
              <LogOut
                className="size-4 shrink-0 text-text-faint"
                strokeWidth={1.75}
                aria-hidden="true"
              />
              Sign out
            </SdkButton>
          </div>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}
