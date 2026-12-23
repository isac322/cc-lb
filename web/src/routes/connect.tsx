import { createFileRoute, useNavigate } from '@tanstack/react-router';
import { ChevronDown } from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import { AccessAppField } from '../components/connect/AccessAppField';
import {
  type ConnectOption,
  ConnectOptions,
} from '../components/connect/ConnectOptions';
import { CopySetup } from '../components/connect/CopySetup';
import { isConnectClientId } from '../components/connect/clients';
import type {
  ConnectAuthKind,
  ConnectClientId,
} from '../components/connect/connectGenerators';
import { KeyStep } from '../components/connect/KeyStep';
import { MissingStep } from '../components/connect/MissingStep';
import {
  focusSignInForm,
  SignInFields,
} from '../components/connect/SignInFields';
import { ToolPicker } from '../components/connect/ToolPicker';
import {
  accessAppError,
  useConnectSetup,
} from '../components/connect/useConnectSetup';
import { useSetupText } from '../components/connect/useSetupText';
import { DocumentFrame } from '../components/ui/PageFrame';
import { Button, cx } from '../components/ui/primitives';
import { usePreviewVariant } from '../lib/previewVariants';

export const Route = createFileRoute('/connect')({
  validateSearch: (
    search: Record<string, unknown>,
  ): {
    auth?: ConnectAuthKind;
    tool?: ConnectClientId;
    issuer?: string;
    accessApp?: string;
  } => ({
    auth:
      search.auth === 'federation' || search.auth === 'static'
        ? search.auth
        : undefined,
    tool: isConnectClientId(search.tool) ? search.tool : undefined,
    issuer: typeof search.issuer === 'string' ? search.issuer : undefined,
    accessApp:
      typeof search.accessApp === 'string' && !accessAppError(search.accessApp)
        ? search.accessApp
        : undefined,
  }),
  component: ConnectPage,
});

function ConnectPage() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const setup = useConnectSetup({
    auth: search.auth,
    tool: search.tool,
    issuer: search.issuer,
    accessApp: search.accessApp,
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
    onIssuerChange: (issuer) =>
      void navigate({
        search: (prev) => ({ ...prev, issuer, accessApp: undefined }),
        replace: true,
        resetScroll: false,
      }),
  });
  const setupText = useSetupText(setup);
  const accessAppRef = useRef<HTMLDivElement>(null);
  const workbench = usePreviewVariant('connect') === 'workbench';
  const [optionsShown, setOptionsShown] = useState(false);
  // Null until the reader opens or closes something. The workbench starts with
  // the text in view.
  const [chosenOptions, setChosenOptions] =
    useState<ReadonlySet<ConnectOption> | null>(null);
  const openOptions: ReadonlySet<ConnectOption> =
    chosenOptions ?? new Set(workbench ? ['steps', 'text'] : []);
  const signInRef = useRef<HTMLDivElement>(null);
  const optionsRef = useRef<HTMLDivElement>(null);
  const optionsId = useId();
  const actionRef = useRef<HTMLDivElement>(null);
  const [focusAction, setFocusAction] = useState(false);
  const { gate } = setup;
  // The button that switched to a proxy key is gone with its notice, so the
  // focus goes on to Copy, or to the step that is missing instead.
  useEffect(() => {
    if (!focusAction || gate === 'loading') return;
    setFocusAction(false);
    const root = actionRef.current;
    (
      root?.querySelector<HTMLElement>('[data-copy-setup]') ??
      root?.querySelector<HTMLElement>('button, a[href]')
    )?.focus();
  }, [focusAction, gate]);
  const [reveal, setReveal] = useState<'sign-in' | 'steps' | null>(null);

  const show = (...options: ConnectOption[]) => {
    setOptionsShown(true);
    setChosenOptions(new Set([...openOptions, ...options]));
  };
  // Moves to what a button elsewhere on the page has just opened.
  useEffect(() => {
    if (!reveal) return;
    setReveal(null);
    if (reveal === 'sign-in') {
      focusSignInForm(signInRef.current);
    } else {
      optionsRef.current
        ?.querySelector<HTMLElement>('[aria-expanded=true]')
        ?.focus();
    }
  }, [reveal]);

  const signIn = (
    <div ref={signInRef} data-testid="connect-proxy-origin-inline">
      <SignInFields setup={setup} />
    </div>
  );
  const action = setupText ? (
    <CopySetup
      setup={setup}
      setupText={setupText}
      onShowText={() => {
        show('steps', 'text');
        setReveal('steps');
      }}
      onShowSteps={() => {
        show('steps');
        setReveal('steps');
      }}
    />
  ) : (
    <MissingStep
      setup={setup}
      onFixInput={() => {
        if (!workbench) show('sign-in');
        setReveal('sign-in');
      }}
      onUseKey={() => {
        setup.selectAuth('static');
        setFocusAction(true);
      }}
      onAskAccessApp={() =>
        accessAppRef.current?.querySelector('input')?.focus()
      }
    />
  );
  const accessApp =
    setup.cfAppUrl !== null &&
    (setup.gate === 'ready' || setup.gate === 'access-app-missing') ? (
      <AccessAppField
        key={setup.issuer?.id}
        setup={setup}
        fieldRef={accessAppRef}
      />
    ) : null;
  const options = (
    <div ref={optionsRef}>
      <ConnectOptions
        setup={setup}
        setupText={setupText}
        openOptions={openOptions}
        onToggle={(option) => {
          const next = new Set(openOptions);
          if (!next.delete(option)) next.add(option);
          setChosenOptions(next);
        }}
        signInRef={signInRef}
        signInElsewhere={workbench}
      />
    </div>
  );
  // Never copied unseen: what differs from the server's own choice.
  const changed = [
    ...(setup.audience === 'other' ? ['for someone else'] : []),
    ...(setup.shownOrigin !== setup.defaultOrigin ? [setup.shownOrigin] : []),
    ...setup.changes,
  ];

  return (
    <DocumentFrame title="Connect" width={workbench ? 'wide' : 'reading'}>
      {workbench ? (
        <div className="@container [overflow-wrap:break-word]">
          <div className="grid grid-cols-1 gap-10 @4xl:grid-cols-[21rem_minmax(0,1fr)] @4xl:gap-12">
            <div className="flex min-w-0 flex-col gap-7">
              <ToolPicker
                compact
                value={setup.client}
                onChange={setup.selectClient}
              />
              {signIn}
              {setupText && setup.authKind === 'static' ? (
                <KeyStep setup={setup} />
              ) : null}
            </div>
            <div className="flex min-w-0 flex-col gap-10">
              <div ref={actionRef} className="flex flex-col gap-5">
                {accessApp}
                {action}
              </div>
              {options}
            </div>
          </div>
        </div>
      ) : (
        <div className="[overflow-wrap:break-word]">
          <ToolPicker value={setup.client} onChange={setup.selectClient} />
          <div ref={actionRef} className="mt-7 flex flex-col gap-5">
            {accessApp}
            {action}
          </div>
          <div className="mt-12">
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <Button
                variant="ghost"
                className="-ml-3"
                aria-expanded={optionsShown}
                aria-controls={optionsShown ? optionsId : undefined}
                onClick={() => setOptionsShown((shown) => !shown)}
                iconRight={
                  <ChevronDown
                    aria-hidden="true"
                    strokeWidth={1.75}
                    className={cx(
                      'transition-transform motion-reduce:transition-none',
                      optionsShown && 'rotate-180',
                    )}
                  />
                }
              >
                Options and details
              </Button>
              {!optionsShown && changed.length > 0 ? (
                <p className="min-w-0 text-body-sm text-text-faint [overflow-wrap:anywhere]">
                  Changed: {changed.join(', ')}
                </p>
              ) : null}
            </div>
            {optionsShown ? (
              <div id={optionsId} className="mt-2">
                {options}
              </div>
            ) : null}
          </div>
        </div>
      )}
    </DocumentFrame>
  );
}
