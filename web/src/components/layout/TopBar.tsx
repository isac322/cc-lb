import { Button as SdkButton } from '@ui-sdk/react/button';
import { Search } from 'lucide-react';
import type { Ref } from 'react';
import { cx } from '../ui/primitives';
import { AccountMenu } from './AccountMenu';
import { CONNECTION_COPY, useConnection } from './connection';
import { HelpMenu } from './HelpMenu';
import { PageHeading } from './PageHeading';
import { PAGE_TITLE_ID } from './pageTitle';
import { modShortcut } from './shortcuts';

const FOCUS =
  'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** The page's only h1. It wraps when it must; a title is never cut short. */
function PageTitle({ title }: { title: string }) {
  return (
    <PageHeading
      id={PAGE_TITLE_ID}
      tabIndex={-1}
      className={cx(
        'wrap-break-word min-w-0 flex-[1_1_min-content] rounded-xs',
        FOCUS,
      )}
    >
      {title}
    </PageHeading>
  );
}

/** Says so only when the admin API is in trouble; healthy needs no words. */
function ConnectionStatus() {
  const { connection, settling } = useConnection();
  const { status, dot } = CONNECTION_COPY[connection];
  const quiet = connection === 'live' || settling;
  return (
    <div role="status" className="shrink-0">
      {quiet ? null : (
        <span
          className={cx(
            'inline-flex items-center gap-2 whitespace-nowrap text-body-sm',
            connection === 'down' ? 'text-danger-text' : 'text-text-muted',
          )}
        >
          <span aria-hidden="true" className={cx('status-dot', dot)} />
          {status}
        </span>
      )}
    </div>
  );
}

function Tools({
  desktop,
  onCommandPalette,
}: {
  desktop: boolean;
  onCommandPalette: () => void;
}) {
  const { connection, version } = useConnection();
  return (
    <div className="ml-auto flex max-w-full flex-wrap items-center justify-end gap-1 lg:gap-2">
      <ConnectionStatus />
      {desktop ? (
        <>
          <SdkButton
            type="button"
            aria-haspopup="dialog"
            onClick={onCommandPalette}
            className={cx(
              'shell-search press flex h-8 w-80 items-center gap-2 rounded-md bg-raise px-2.5 text-body text-text-faint transition-colors hover:bg-raise-2 hover:text-text-muted',
              FOCUS,
            )}
          >
            <span className="truncate">Search or jump to</span>
            <kbd className="ml-auto font-sans text-caption font-medium">
              {modShortcut('K')}
            </kbd>
          </SdkButton>
          <HelpMenu />
        </>
      ) : (
        <SdkButton
          type="button"
          aria-label="Open command palette"
          onClick={onCommandPalette}
          className={cx(
            'press inline-flex size-[44px] items-center justify-center rounded-md text-text-muted transition-colors hover:bg-raise hover:text-text',
            FOCUS,
          )}
        >
          <Search
            className="size-[min(1.25rem,24px)]"
            strokeWidth={1.75}
            aria-hidden="true"
          />
        </SdkButton>
      )}
      <AccountMenu connection={connection} version={version} />
    </div>
  );
}

/** Top bar of the sheet: beside the rail, and the whole header on phones. */
export function TitleBar({
  title,
  desktop,
  onCommandPalette,
  ref,
}: {
  title: string;
  desktop: boolean;
  onCommandPalette: () => void;
  ref: Ref<HTMLDivElement>;
}) {
  return (
    <div
      ref={ref}
      className="shell-sticky sticky top-[var(--shell-role,0px)] z-30 bg-ground pt-[var(--shell-inset)] pr-[var(--shell-inset)]"
    >
      <header className="@container/shell page-title-row flex min-h-13 flex-wrap items-center gap-x-3 border-b border-subtle bg-bg py-1 pr-2 md:pr-6 lg:rounded-t-[10px] lg:pr-7">
        <PageTitle title={title} />
        <Tools desktop={desktop} onCommandPalette={onCommandPalette} />
      </header>
    </div>
  );
}
