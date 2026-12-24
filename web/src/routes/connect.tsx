import { createFileRoute, Link, useNavigate } from '@tanstack/react-router';
import { ChevronDown } from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { isConnectClientId } from '../components/connect/clients';
import type {
  ConnectAuthKind,
  ConnectClientId,
} from '../components/connect/connectGenerators';
import { ProviderEndpoints } from '../components/connect/ProviderEndpoints';
import { SetupProblem } from '../components/connect/SetupProblem';
import { type SetupFormat, SetupText } from '../components/connect/SetupText';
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

export const Route = createFileRoute('/connect')({
  validateSearch: (
    search: Record<string, unknown>,
  ): {
    auth?: ConnectAuthKind;
    tool?: ConnectClientId;
  } => ({
    auth:
      search.auth === 'federation' || search.auth === 'static'
        ? search.auth
        : undefined,
    tool: isConnectClientId(search.tool) ? search.tool : undefined,
  }),
  component: ConnectPage,
});

function ConnectPage() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const setup = useConnectSetup({
    auth: search.auth,
    tool: search.tool,
    onAuthChange: (auth) =>
      void navigate({
        search: (prev) => ({ ...prev, auth }),
        replace: true,
        resetScroll: false,
      }),
    onToolChange: (tool) =>
      void navigate({
        search: (prev) => ({ ...prev, tool }),
        replace: true,
        resetScroll: false,
      }),
  });
  const [format, setFormat] = useState<SetupFormat>('prompt');
  const optionsId = useId();
  const optionsRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  // A wrong value opens the options, and fixing it does not close them.
  const invalid = setup.invalidField !== null;
  useEffect(() => {
    if (invalid) setOpen(true);
  }, [invalid]);
  const shown = open || invalid;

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
              {setup.authKind === 'static' &&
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
            aria-controls={
              shown ? `${optionsId} ${optionsId}-endpoints` : undefined
            }
            // A wrong value keeps its field in view.
            onClick={() => setOpen(!shown || invalid)}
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
            <SignInFields
              setup={setup}
              format={format}
              onFormatChange={setFormat}
            />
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
              />
              {setup.input ? (
                <SetupText
                  input={setup.input}
                  format={format}
                  invalidField={setup.invalidField}
                  onInvalid={() => focusOption('[aria-invalid=true]')}
                />
              ) : null}
            </>
          )}
        </div>
        {/* Below the text, so that the open options keep it in view. */}
        {shown ? (
          <div id={`${optionsId}-endpoints`} className="mt-10">
            <ProviderEndpoints
              origin={setup.errors.origin ? '' : setup.origin}
            />
          </div>
        ) : null}
      </div>
    </DocumentFrame>
  );
}
