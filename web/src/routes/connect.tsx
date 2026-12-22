import { createFileRoute, useNavigate } from '@tanstack/react-router';
import { useEffect, useRef, useState } from 'react';
import { ConnectionCheck } from '../components/connect/ConnectionCheck';
import { isConnectClientId } from '../components/connect/clients';
import type {
  ConnectAuthKind,
  ConnectClientId,
} from '../components/connect/connectGenerators';
import { KeyStep } from '../components/connect/KeyStep';
import { MissingStep } from '../components/connect/MissingStep';
import { ProviderAddresses } from '../components/connect/ProviderAddresses';
import { SetupOutput } from '../components/connect/SetupOutput';
import {
  focusSignInForm,
  SignInPanel,
} from '../components/connect/SignInPanel';
import { ToolPicker } from '../components/connect/ToolPicker';
import { useConnectSetup } from '../components/connect/useConnectSetup';
import { DocumentFrame } from '../components/ui/PageFrame';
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
  const [signInOpen, setSignInOpen] = useState(false);
  const formRef = useRef<HTMLDivElement>(null);
  const [fixing, setFixing] = useState(false);
  useEffect(() => {
    if (!fixing) return;
    setFixing(false);
    focusSignInForm(formRef.current);
  }, [fixing]);

  const signIn = (
    <SignInPanel
      setup={setup}
      open={signInOpen}
      onOpenChange={setSignInOpen}
      alwaysOpen={workbench}
      formRef={formRef}
    />
  );
  const showsSetup = setup.gate === 'ready';
  const keyStep =
    showsSetup && setup.authKind === 'static' ? (
      <KeyStep setup={setup} />
    ) : null;
  const output = showsSetup ? (
    <SetupOutput setup={setup} showText={workbench} />
  ) : (
    <MissingStep
      setup={setup}
      onFixInput={() => {
        setSignInOpen(true);
        setFixing(true);
      }}
    />
  );
  const reference = (
    <>
      {showsSetup ? <ConnectionCheck input={setup.input} /> : null}
      <ProviderAddresses
        origin={setup.shownOrigin}
        client={setup.client}
        loading={setup.statusPending}
      />
    </>
  );

  return (
    <DocumentFrame
      title="Connect"
      width={workbench ? 'wide' : 'reading'}
      subtitle={
        setup.client === 'sdk'
          ? 'Pick your tool, copy the example code and add it to your project. It gets a current key for every request.'
          : 'Pick your tool, copy the setup and paste it into the tool. It configures itself and checks the connection.'
      }
    >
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
              {keyStep}
            </div>
            <div className="flex min-w-0 flex-col gap-10">
              {output}
              {reference}
            </div>
          </div>
        </div>
      ) : (
        <div className="space-y-10 [overflow-wrap:break-word]">
          <div className="flex flex-col gap-6">
            <ToolPicker value={setup.client} onChange={setup.selectClient} />
            {signIn}
            {keyStep}
            {output}
          </div>
          {reference}
        </div>
      )}
    </DocumentFrame>
  );
}
