import { Link } from '@tanstack/react-router';
import type { ReactNode } from 'react';
import { useOrdinaryPermission } from '../../lib/authSession';
import { Button, buttonClassName, Notice, Skeleton } from '../ui/primitives';
import { connectClient } from './clients';
import { CopyRequest } from './KeyStep';
import type { ConnectSetup } from './useConnectSetup';

function Step({
  title,
  children,
  actions,
}: {
  title: string;
  children: ReactNode;
  actions: ReactNode;
}) {
  return (
    <section
      role="status"
      className="surface-raise flex flex-col items-start gap-4 rounded-md px-4 py-4 md:px-5"
    >
      <div className="flex flex-col gap-1">
        <h2 className="text-title-section text-text">{title}</h2>
        <p className="max-w-[65ch] text-body text-text-muted">{children}</p>
      </div>
      <div className="flex flex-wrap items-center gap-2">{actions}</div>
    </section>
  );
}

/** Replaces the setup text with the one step that has to happen first. */
export function MissingStep({
  setup,
  onFixInput,
  onAskAccessApp,
  onUseKey,
}: {
  setup: ConnectSetup;
  onFixInput: () => void;
  onAskAccessApp: () => void;
  onUseKey: () => void;
}) {
  const can = useOrdinaryPermission();
  const tool = connectClient(setup.client).label;
  const at = `${tool} to cc-lb at ${setup.shownOrigin}`;
  const useKey = setup.keysDisabled ? null : (
    <Button variant="ghost" onClick={onUseKey}>
      Use a proxy key instead
    </Button>
  );

  switch (setup.gate) {
    case 'ready':
      return null;

    case 'loading':
      return (
        <div aria-busy="true" className="flex flex-col gap-3.5">
          <span className="sr-only">Loading sign-in settings</span>
          <Skeleton className="h-11 w-60 max-w-full" />
          <Skeleton className="h-4 w-96 max-w-full" />
        </div>
      );

    case 'invalid':
      return (
        <Notice
          tone="danger"
          title="Fix invalid input before copying"
          action={<Button onClick={onFixInput}>Go to the field</Button>}
        >
          {setup.error}
        </Notice>
      );

    case 'federation-error':
      return (
        <Notice
          tone="danger"
          title="Sign-in settings could not be loaded"
          action={
            <div className="flex flex-wrap items-center gap-2">
              <Button onClick={setup.retryFederation}>Retry</Button>
              {useKey}
            </div>
          }
        >
          The setup depends on the identity providers and rules on this server,
          and they could not be read.
        </Notice>
      );

    case 'federation-denied':
      return (
        <Step
          title="Ask your cc-lb admin for the sign-in details"
          actions={
            <>
              <CopyRequest
                text={`Could you send me the cc-lb setup text for ${tool}? I want to connect ${at}. In the console: Connect, choose ${tool}, turn on "For someone else", then copy.`}
              />
              {useKey}
            </>
          }
        >
          Your role cannot see the identity providers and rules on this server,
          so this page cannot write the setup for federated sign-in.
        </Step>
      );

    case 'federation-missing': {
      const canSetUp = can('federation_issuers:write');
      return (
        <Step
          title="Federated sign-in is not set up yet"
          actions={
            <>
              {canSetUp ? (
                <Link to="/federation" className={buttonClassName('primary')}>
                  Set up federated sign-in
                </Link>
              ) : (
                <CopyRequest
                  text={`Could you set up federated sign-in on cc-lb? It needs an identity provider with a rule. I want to connect ${at}.`}
                />
              )}
              {useKey}
            </>
          }
        >
          People and workloads can sign in without a saved key once the server
          has an identity provider with a rule, both turned on.
          {canSetUp ? null : ' Ask your cc-lb admin to add them.'}
        </Step>
      );
    }

    case 'access-app-missing':
      return (
        <div className="flex flex-col items-start gap-3">
          <Button
            aria-disabled
            aria-describedby="connect-access-app-reason"
            className="control-disabled h-auto! min-h-11 whitespace-normal! px-5 py-2 max-sm:w-full"
            onClick={onAskAccessApp}
          >
            {setup.client === 'sdk'
              ? 'Copy example code'
              : `Copy setup for ${tool}`}
          </Button>
          <p
            id="connect-access-app-reason"
            className="text-body text-text-muted"
          >
            Enter the address of your Access application first.
          </p>
        </div>
      );

    case 'people-missing':
      return (
        <Step
          title={
            setup.keysDisabled
              ? 'No sign-in for people is set up'
              : 'Use a proxy key'
          }
          actions={
            <>
              {setup.keysDisabled ? null : (
                <Button variant="primary" onClick={onUseKey}>
                  Continue with a proxy key
                </Button>
              )}
              {can('federation_issuers:write') ? (
                <Link
                  to="/federation"
                  className={buttonClassName(
                    setup.keysDisabled ? 'primary' : 'ghost',
                  )}
                >
                  Set up sign-in for people
                </Link>
              ) : setup.keysDisabled ? (
                <CopyRequest
                  text={`Could you set up sign-in for people on cc-lb? I want to connect ${at}, and only workloads can sign in so far.`}
                />
              ) : null}
            </>
          }
        >
          Federated sign-in on this server only covers workloads such as CI jobs
          and clusters. To set one of those up, choose it under Sign-in and
          address in the options.
        </Step>
      );

    case 'rule-missing': {
      const name = setup.issuer?.name ?? 'this identity provider';
      return (
        <Step
          title={`${name} has no rule turned on`}
          actions={
            <>
              {setup.issuer && can('federation_rules:write') ? (
                <Link
                  to="/federation"
                  search={{
                    selectedId: setup.issuer.id,
                    dialog: 'add-rule',
                  }}
                  className={buttonClassName('primary')}
                >
                  Add a rule for {name}
                </Link>
              ) : (
                <CopyRequest
                  text={`Could you add a rule for ${name} on cc-lb? I want to connect ${at}, and sign-ins are refused without one.`}
                />
              )}
              {useKey}
            </>
          }
        >
          Without a rule, cc-lb refuses its sign-ins with a 403. Add or turn on
          one, or choose another identity provider in the options below.
        </Step>
      );
    }

    case 'keys-off':
      return (
        <Step
          title="Proxy keys are turned off"
          actions={
            <>
              <Button
                variant="primary"
                onClick={() => setup.selectAuth('federation')}
              >
                Use federated sign-in
              </Button>
              <Link
                to="/settings"
                search={{
                  category: 'identity',
                  field: 'proxy_keys.disabled',
                  q: undefined,
                }}
                className={buttonClassName('ghost')}
              >
                Open settings
              </Link>
            </>
          }
        >
          This server refuses proxy keys and issues no new ones (
          <code className="font-mono text-[0.78125rem]">
            proxy_keys.disabled = true
          </code>
          ). Existing keys are kept, not revoked.
        </Step>
      );

    case 'principal-missing': {
      const allOff = setup.principals.length > 0;
      const allowed = can(allOff ? 'principals:update' : 'principals:create');
      return (
        <Step
          title={
            allOff ? 'Every principal is turned off' : 'Add a principal first'
          }
          actions={
            allowed ? (
              <Link
                to="/principals"
                search={allOff ? {} : { action: 'new' }}
                className={buttonClassName('primary')}
              >
                {allOff ? 'Open principals' : 'Add a principal'}
              </Link>
            ) : (
              <CopyRequest
                text={`Could you set me up as a principal on cc-lb and issue me a proxy key? I want to connect ${at}.`}
              />
            )
          }
        >
          A proxy key belongs to a principal: the person or service that sends
          the requests.{' '}
          {allowed
            ? allOff
              ? 'Turn one on, then issue its key here.'
              : 'Add the first one, then issue its key here.'
            : 'Ask your cc-lb admin to do this for you.'}
        </Step>
      );
    }
  }
}
