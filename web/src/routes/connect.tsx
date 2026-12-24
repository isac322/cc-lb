import { createFileRoute, useNavigate } from '@tanstack/react-router';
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
import { Button, cx, Skeleton } from '../components/ui/primitives';
import { usePreviewVariant } from '../lib/previewVariants';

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
  const workbench = usePreviewVariant('connect') === 'workbench';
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

  const fields = (
    <SignInFields setup={setup} format={format} onFormatChange={setFormat} />
  );
  const endpoints = (
    <ProviderEndpoints origin={setup.errors.origin ? '' : setup.origin} />
  );
  const output = setup.loading ? (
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
  );

  if (workbench) {
    return (
      <DocumentFrame title="Connect" width="wide">
        <div className="@container">
          <div className="grid grid-cols-1 gap-10 @4xl:grid-cols-[21rem_minmax(0,1fr)] @4xl:gap-12">
            <div className="flex min-w-0 flex-col gap-7">
              <ToolPicker
                compact
                value={setup.client}
                onChange={setup.selectClient}
              />
              <div ref={optionsRef}>{fields}</div>
            </div>
            <div className="flex min-w-0 flex-col gap-5">
              {output}
              <div className="mt-5">{endpoints}</div>
            </div>
          </div>
        </div>
      </DocumentFrame>
    );
  }

  return (
    <DocumentFrame title="Connect" width="narrow">
      <div>
        <ToolPicker value={setup.client} onChange={setup.selectClient} />
        <div className="mt-5 flex items-center justify-between gap-x-2">
          {setup.loading ? (
            <Skeleton className="h-4 w-48" />
          ) : (
            <span className="min-w-0 text-body text-text-muted [overflow-wrap:anywhere]">
              {signInSummary(setup)}
            </span>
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
            {fields}
          </div>
        ) : null}
        <div className={cx('flex flex-col gap-5', shown ? 'mt-5' : 'mt-2')}>
          {output}
        </div>
        {/* Below the text, so that the open options keep it in view. */}
        {shown ? (
          <div id={`${optionsId}-endpoints`} className="mt-10">
            {endpoints}
          </div>
        ) : null}
      </div>
    </DocumentFrame>
  );
}
