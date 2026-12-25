import {
  createFileRoute,
  Link,
  stripSearchParams,
  useNavigate,
  useRouter,
} from '@tanstack/react-router';
import { ChevronDown } from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import {
  type ConnectAddress,
  parseConnectSearch,
} from '../components/connect/connectSearch';
import { ProviderEndpoints } from '../components/connect/ProviderEndpoints';
import { LinkNotices, SetupProblem } from '../components/connect/SetupProblem';
import { SetupText } from '../components/connect/SetupText';
import {
  SignInFields,
  signInSummary,
} from '../components/connect/SignInFields';
import { ToolPicker } from '../components/connect/ToolPicker';
import { useConnectSetup } from '../components/connect/useConnectSetup';
import { DocumentFrame } from '../components/ui/PageFrame';
import {
  Button,
  cx,
  SECTION_LINK_CLASS,
  Skeleton,
} from '../components/ui/primitives';
import { useOrdinaryPermission } from '../lib/authSession';
import type { PreviewSearch } from '../lib/previewControls';

export const Route = createFileRoute('/connect')({
  validateSearch: parseConnectSearch,
  // Filters of other pages have no meaning in a link that is handed on.
  search: {
    middlewares: [
      stripSearchParams<ConnectAddress & PreviewSearch>(['range', 'provider']),
    ],
  },
  component: ConnectPage,
});

function ConnectPage() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const router = useRouter({ warn: false });
  const setup = useConnectSetup(search, (change) => {
    // The reader may be on the way to another page already.
    const { pathname } = router?.latestLocation ?? {};
    if (pathname && !/^\/connect\/?$/.test(pathname)) return;
    void navigate({
      search: (prev) => ({ ...prev, ...change }),
      replace: true,
      resetScroll: false,
    });
  });
  const optionsId = useId();
  const optionsRef = useRef<HTMLDivElement>(null);
  const textRef = useRef<HTMLDivElement>(null);
  const canIssue = useOrdinaryPermission()('principal_keys:issue');
  const [open, setOpen] = useState(false);
  // A wrong value opens the options, and fixing it does not close them.
  const invalid = setup.invalidField !== null;
  useEffect(() => {
    if (invalid) setOpen(true);
  }, [invalid]);
  const shown = open || invalid;

  // The button goes away with its notice, so the focus moves on.
  const leaveNotice = (change: () => void) => {
    flushSync(change);
    textRef.current?.querySelector('button')?.focus();
  };
  const focusOption = (selector: string) =>
    optionsRef.current?.querySelector<HTMLElement>(selector)?.focus();

  return (
    <DocumentFrame title="Connect" width="narrow">
      <div>
        <ToolPicker value={setup.client} onChange={setup.selectClient} />
        <div className="mt-5 flex items-center justify-between gap-x-2">
          {setup.loading ? (
            <Skeleton className="h-4 w-48" />
          ) : (
            <div className="flex min-w-0 flex-wrap items-center gap-x-4 gap-y-1 text-body text-text-muted [overflow-wrap:anywhere]">
              <span>{signInSummary(setup)}</span>
              {canIssue &&
              setup.authKind === 'static' &&
              !setup.undecided &&
              setup.problem !== 'keys-off' &&
              setup.problem !== 'principal-missing' ? (
                <Link
                  to="/principals"
                  search={{ action: 'issue-key' }}
                  className={SECTION_LINK_CLASS}
                >
                  Issue key in Principals
                </Link>
              ) : null}
            </div>
          )}
          <Button
            variant="ghost"
            className="-mr-3"
            aria-expanded={shown}
            aria-controls={shown ? optionsId : undefined}
            // A wrong value keeps the options open; it is where to go.
            onClick={() => {
              if (invalid) focusOption('[aria-invalid=true]');
              else setOpen(!shown);
            }}
            iconRight={
              <ChevronDown
                aria-hidden="true"
                strokeWidth={1.75}
                className={cx(
                  'transition-transform motion-reduce:transition-none',
                  shown && 'rotate-180',
                )}
              />
            }
          >
            Options
          </Button>
        </div>
        {shown ? (
          <div
            id={optionsId}
            ref={optionsRef}
            className="mt-2 border-t border-subtle pt-5"
          >
            <SignInFields setup={setup} />
          </div>
        ) : null}
        <div className={cx('flex flex-col gap-5', shown ? 'mt-5' : 'mt-2')}>
          {setup.loading ? (
            <div aria-busy="true">
              <span className="sr-only">Loading sign-in settings</span>
              <Skeleton className="h-96 w-full" />
            </div>
          ) : (
            <>
              <SetupProblem
                setup={setup}
                // The button goes away with its notice, so the focus moves on.
                onUseFederation={() => {
                  flushSync(() => {
                    setup.selectAuth('federation');
                    setOpen(true);
                  });
                  focusOption('[role=radio][aria-checked=true]');
                }}
                onEnterOrigin={() => {
                  flushSync(() => setOpen(true));
                  focusOption('input[type=url]');
                }}
              />
              <LinkNotices
                setup={setup}
                onDropValues={() => leaveNotice(setup.dropLinkValues)}
                onDropUnusable={() => leaveNotice(setup.dropUnusable)}
              />
              {setup.input ? (
                <div ref={textRef}>
                  <SetupText
                    input={setup.input}
                    format={setup.format}
                    invalidField={setup.invalidField}
                    onInvalid={() => focusOption('[aria-invalid=true]')}
                  />
                </div>
              ) : null}
            </>
          )}
        </div>
        {/* Below the text, so that the open options keep it in view. */}
        {shown && setup.origin.trim() && !setup.errors.origin ? (
          <div className="mt-10">
            <ProviderEndpoints origin={setup.origin} />
          </div>
        ) : null}
      </div>
    </DocumentFrame>
  );
}
