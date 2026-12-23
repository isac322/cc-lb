import { ChevronDown } from 'lucide-react';
import { type ReactNode, type RefObject, useId } from 'react';
import { cx, ToggleSwitch } from '../ui/primitives';
import { ConnectionCheck } from './ConnectionCheck';
import { KeyStep } from './KeyStep';
import { ProviderAddresses } from './ProviderAddresses';
import { ManualSteps, SetupSteps } from './SetupDetails';
import { SignInFields, SignInSentence } from './SignInFields';
import type { ConnectSetup } from './useConnectSetup';
import type { SetupText } from './useSetupText';

export type ConnectOption =
  | 'steps'
  | 'text'
  | 'manual'
  | 'sign-in'
  | 'key'
  | 'other'
  | 'check'
  | 'addresses';

function Row({
  label,
  summary,
  open,
  onToggle,
  children,
  'data-testid': testId,
}: {
  label: string;
  summary?: ReactNode;
  open: boolean;
  onToggle: () => void;
  children: ReactNode;
  'data-testid'?: string;
}) {
  const labelId = useId();
  const summaryId = useId();
  const contentId = useId();
  return (
    <section
      aria-labelledby={labelId}
      data-testid={testId}
      className="border-b border-subtle"
    >
      <h2>
        <button
          type="button"
          aria-expanded={open}
          aria-controls={open ? contentId : undefined}
          aria-labelledby={labelId}
          aria-describedby={summary ? summaryId : undefined}
          onClick={onToggle}
          className="group flex min-h-11 w-full items-center gap-4 rounded-xs py-2 text-left text-body focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        >
          <span className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3">
            <span
              id={labelId}
              className={cx(
                'font-medium',
                open ? 'text-text' : 'text-text-muted group-hover:text-text',
              )}
            >
              {label}
            </span>
            {summary ? (
              <span
                id={summaryId}
                className="min-w-0 text-body-sm text-text-faint [overflow-wrap:anywhere]"
              >
                {summary}
              </span>
            ) : null}
          </span>
          <ChevronDown
            aria-hidden="true"
            strokeWidth={1.75}
            className={cx(
              'size-4 shrink-0 text-text-faint transition-transform group-hover:text-text motion-reduce:transition-none',
              open && 'rotate-180',
            )}
          />
        </button>
      </h2>
      {open ? (
        <div id={contentId} className="min-w-0 pt-2 pb-7">
          {children}
        </div>
      ) : null}
    </section>
  );
}

/** Everything a first setup does not need, one closed row each. */
export function ConnectOptions({
  setup,
  setupText,
  openOptions,
  onToggle,
  signInRef,
  signInElsewhere = false,
}: {
  setup: ConnectSetup;
  setupText: SetupText | null;
  openOptions: ReadonlySet<ConnectOption>;
  onToggle: (option: ConnectOption) => void;
  signInRef: RefObject<HTMLDivElement | null>;
  /** The workbench shows the sign-in fields and the key beside this list. */
  signInElsewhere?: boolean;
}) {
  const row = (option: ConnectOption) => ({
    open: openOptions.has(option),
    onToggle: () => onToggle(option),
  });
  const { input } = setup;
  const other = setup.audience === 'other';
  return (
    <div className="border-t border-subtle">
      {setupText ? (
        <>
          <Row
            label={
              setup.client === 'sdk'
                ? 'Before you run it'
                : 'What the setup does'
            }
            summary={`${setupText.plan.length} ${setupText.plan.length === 1 ? 'step' : 'steps'}`}
            {...row('steps')}
          >
            <SetupSteps
              input={input}
              setupText={setupText}
              textOpen={openOptions.has('text')}
              onTextOpenChange={(open) => {
                if (open !== openOptions.has('text')) onToggle('text');
              }}
            />
          </Row>
          <Row label="Set it up by hand" {...row('manual')}>
            <ManualSteps input={input} />
          </Row>
        </>
      ) : null}
      {signInElsewhere ? null : (
        <Row
          label="Sign-in and address"
          summary={
            setup.gate === 'loading' ? undefined : (
              <SignInSentence setup={setup} />
            )
          }
          data-testid="connect-proxy-origin-inline"
          {...row('sign-in')}
        >
          <div ref={signInRef}>
            <SignInFields setup={setup} />
          </div>
        </Row>
      )}
      {setupText ? (
        <>
          {setup.authKind === 'static' && !signInElsewhere ? (
            <Row
              label="Proxy key"
              summary="Save one or issue one"
              {...row('key')}
            >
              <KeyStep setup={setup} />
            </Row>
          ) : null}
          <Row
            label="For someone else"
            summary={other ? 'On' : 'Off'}
            {...row('other')}
          >
            <div className="flex flex-col items-start gap-3">
              <p className="max-w-[70ch] text-body text-text-muted">
                Writes the text for a developer without access to this console.
                {setup.authKind === 'static'
                  ? ' It never contains a key: send that through a password manager or another private channel.'
                  : ' It contains no secrets.'}
              </p>
              <ToggleSwitch
                variant="compact"
                label="Write it for someone else"
                checked={other}
                onChange={(event) =>
                  setup.setAudience(event.target.checked ? 'other' : 'self')
                }
              />
            </div>
          </Row>
          <Row
            label="Check the connection"
            summary="One command that uses no tokens"
            {...row('check')}
          >
            <ConnectionCheck input={input} />
          </Row>
        </>
      ) : null}
      <Row
        label="Provider addresses"
        summary="For a tool that is not listed"
        {...row('addresses')}
      >
        <ProviderAddresses
          origin={setup.shownOrigin}
          client={setup.client}
          loading={setup.statusPending}
        />
      </Row>
    </div>
  );
}
