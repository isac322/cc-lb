import { Check, Copy, TriangleAlert } from 'lucide-react';
import { type ReactNode, useId, useState } from 'react';
import { useCopyButton } from '../../lib/useCopyButton';
import { isLoopbackHostname } from '../federation/setupGenerators';
import { Button, SegmentedControl } from '../ui/primitives';
import { connectClient } from './clients';
import { authHelperInstallMethod } from './connectGenerators';
import type { ConnectSetup } from './useConnectSetup';
import type { SetupText } from './useSetupText';

function Warning({ id, children }: { id?: string; children: ReactNode }) {
  return (
    <div
      id={id}
      className="flex max-w-full items-start gap-2 text-body text-text"
    >
      <TriangleAlert
        aria-hidden="true"
        strokeWidth={1.75}
        className="mt-0.5 size-4 shrink-0 text-warn-text"
      />
      <p className="min-w-0 text-balance">{children}</p>
    </div>
  );
}

/** The one thing to do on this page, and one line on what to do with it. */
export function CopySetup({
  setup,
  setupText,
  onShowText,
  onShowSteps,
}: {
  setup: ConnectSetup;
  setupText: SetupText;
  /** Copying is not possible here, so the text has to be on the page. */
  onShowText: () => void;
  onShowSteps: () => void;
}) {
  const { copied, copy } = useCopyButton();
  const [copiedText, setCopiedText] = useState<string | null>(null);
  const replacesId = useId();
  const { text, plan, examples } = setupText;
  const tool = connectClient(setup.client).label;
  const { proxyOrigin } = setup.input;
  const replaces = plan.flatMap((step) => step.replaces ?? []);
  const justCopied = copied && copiedText === text;

  let hint: ReactNode;
  if (setup.audience === 'other') {
    hint =
      setup.authKind === 'static'
        ? 'For someone else: send them this text, and their key separately.'
        : 'For someone else: send them this text. It contains no secrets.';
  } else if (setup.client === 'sdk') {
    const use =
      setupText.exampleId === 'curl'
        ? 'Run it in a terminal.'
        : 'Add it to your project.';
    const signsInByItself =
      setup.authKind === 'federation' && setup.authMode === 'proxy_header';
    hint = signsInByItself ? (
      use
    ) : (
      <>
        {use} On a new machine,{' '}
        <button
          type="button"
          className="touch-target rounded-xs text-accent-text underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
          onClick={onShowSteps}
        >
          set up sign-in
        </button>{' '}
        first.
      </>
    );
  } else if (setup.authKind === 'static') {
    hint = `Paste it into ${tool}. If no proxy key is saved yet, it shows you how to add one.`;
  } else {
    // What will be asked of the reader before it is done.
    const signIn =
      setup.authMode === 'oidc'
        ? ' You sign in once in the browser.'
        : setup.authMode === 'cloudflare_access'
          ? ' You may have to sign in to Cloudflare in the browser.'
          : '';
    const rust =
      setup.authMode !== 'proxy_header' &&
      authHelperInstallMethod(setup.input.serverVersion) === 'cargo'
        ? ' It needs Rust, and asks before installing it.'
        : '';
    hint =
      signIn || rust
        ? `Paste it into ${tool}.${signIn}${rust}`
        : `Paste it into ${tool}. It sets itself up and checks the connection.`;
  }

  return (
    <div className="flex flex-col items-start gap-3">
      {examples.length > 1 ? (
        <SegmentedControl
          ariaLabel="Example language"
          value={setupText.exampleId}
          onChange={setupText.selectExample}
          options={examples.map(({ id, label }) => ({ value: id, label }))}
        />
      ) : null}
      {replaces.length > 0 ? (
        <Warning id={replacesId}>{replaces.join(' ')}</Warning>
      ) : null}
      {setup.audience === 'other' &&
      URL.canParse(proxyOrigin) &&
      isLoopbackHostname(new URL(proxyOrigin).hostname) ? (
        <Warning>{proxyOrigin} only works on this machine.</Warning>
      ) : null}
      {setup.defaultOriginSource === 'unread' &&
      proxyOrigin === setup.defaultOrigin ? (
        <Warning>
          You cannot read the proxy address, so this uses {proxyOrigin}. Check
          it with your cc-lb admin.
        </Warning>
      ) : null}
      <Button
        variant="primary"
        aria-describedby={replaces.length > 0 ? replacesId : undefined}
        className="h-auto! min-h-11 whitespace-normal! px-5 py-2 max-sm:w-full"
        iconLeft={
          justCopied ? (
            <Check aria-hidden="true" strokeWidth={1.75} />
          ) : (
            <Copy aria-hidden="true" strokeWidth={1.75} />
          )
        }
        onClick={() => {
          void copy(text, setupText.noun).then((ok) => {
            if (ok) setCopiedText(text);
            else onShowText();
          });
        }}
      >
        {justCopied ? 'Copied' : setupText.action}
      </Button>
      <p className="max-w-[90ch] text-body text-text-muted">{hint}</p>
    </div>
  );
}
