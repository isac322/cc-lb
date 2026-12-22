import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { ChevronDown } from 'lucide-react';
import {
  type ReactNode,
  type RefObject,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react';
import type { UserAuthMode } from '../federation/setupGenerators';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  SECTION_LINK_CLASS,
  SegmentedControl,
  Skeleton,
} from '../ui/primitives';
import { Select, type SelectOption } from '../ui/Select';
import type { ConnectSetup } from './useConnectSetup';

const AUTH_MODE_OPTIONS: readonly (SelectOption & { value: UserAuthMode })[] = [
  {
    value: 'proxy_header',
    label: 'Through an access proxy, nothing to install',
  },
  { value: 'cloudflare_access', label: 'With Cloudflare Access (cloudflared)' },
  { value: 'oidc', label: 'In the browser (OIDC)' },
  { value: 'workload_file', label: 'With a token file, for CI and servers' },
];

function isAuthMode(value: string): value is UserAuthMode {
  return AUTH_MODE_OPTIONS.some((option) => option.value === value);
}

/** One line that says how the reader signs in, and where. */
function SignInSentence({ setup }: { setup: ConnectSetup }) {
  const other = setup.audience === 'other';
  const name = (
    <strong className="font-medium text-text">
      {setup.issuer?.name ?? 'your identity provider'}
    </strong>
  );
  let method: ReactNode;
  if (setup.authKind === 'static') {
    method = (
      <>
        {other ? 'They use' : 'You use'}{' '}
        <strong className="font-medium text-text">a proxy key</strong> saved on{' '}
        {other ? 'their' : 'this'} machine
      </>
    );
  } else if (!setup.issuer) {
    method = other
      ? 'They sign in with your identity provider'
      : 'You sign in with your identity provider';
  } else if (setup.authMode === 'proxy_header') {
    method = (
      <>
        Your access proxy signs {other ? 'them' : 'you'} in with {name}
      </>
    );
  } else if (setup.authMode === 'cloudflare_access') {
    method = (
      <>
        {other ? 'They' : 'You'} sign in with {name} through Cloudflare Access
      </>
    );
  } else if (setup.authMode === 'workload_file') {
    method = <>The machine signs in with its {name} token</>;
  } else {
    method = (
      <>
        {other ? 'They' : 'You'} sign in with {name}
      </>
    );
  }
  return (
    <p className="text-body text-text-muted">
      {method} at{' '}
      <code className="font-mono text-[0.78125rem] text-text [overflow-wrap:anywhere]">
        {setup.shownOrigin}
      </code>
    </p>
  );
}

/** A text field that reports its problem once the reader leaves it. */
function TextField({
  label,
  hint,
  value,
  error = null,
  type = 'text',
  placeholder,
  readOnly = false,
  onChange,
  onCommit,
}: {
  label: string;
  hint?: string;
  value: string;
  error?: string | null;
  type?: 'text' | 'url';
  placeholder?: string;
  readOnly?: boolean;
  onChange?: (value: string) => void;
  onCommit?: () => void;
}) {
  const [typing, setTyping] = useState(false);
  const before = useRef(value);
  const errorId = useId();
  const shownError = typing ? null : error;
  const commit = () => {
    setTyping(false);
    onCommit?.();
  };
  return (
    <Field
      label={label}
      hint={hint}
      error={shownError ?? undefined}
      errorId={errorId}
    >
      <Input
        type={type}
        value={value}
        readOnly={readOnly}
        placeholder={placeholder}
        spellCheck={false}
        autoCapitalize="off"
        autoComplete="off"
        aria-invalid={error ? true : undefined}
        aria-describedby={shownError ? errorId : undefined}
        className={cx(INPUT_CLASS, 'font-mono text-[0.78125rem]')}
        onFocus={() => {
          before.current = value;
        }}
        onBlur={commit}
        onChange={(event) => {
          setTyping(true);
          onChange?.(event.target.value);
        }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === 'Enter') {
            event.preventDefault();
            commit();
          } else if (event.key === 'Escape' && typing) {
            event.preventDefault();
            event.stopPropagation();
            setTyping(false);
            onChange?.(before.current);
          }
        }}
      />
    </Field>
  );
}

function AdvancedFields({ setup }: { setup: ConnectSetup }) {
  const [open, setOpen] = useState(false);
  const contentId = useId();
  const proxyHeader = setup.authMode === 'proxy_header';
  const advancedError =
    setup.errors.profile ?? setup.errors.configPath ?? setup.errors.cfAppUrl;
  const shown = open || advancedError !== null;
  const summary = proxyHeader
    ? `Header ${setup.issuer?.proxy_header?.trim() ?? ''}`
    : setup.changes.length > 0
      ? `Changed: ${setup.changes.join(', ')}`
      : 'The server picks the rule, standard file locations';
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <Button
          variant="ghost"
          className="-ml-3"
          aria-expanded={shown}
          aria-controls={shown ? contentId : undefined}
          onClick={() => setOpen((value) => !value)}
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
          Advanced options
        </Button>
        {shown ? null : (
          <span className="min-w-0 text-body-sm text-text-faint [overflow-wrap:anywhere]">
            {summary}
          </span>
        )}
        {setup.changes.length > 0 ? (
          <Button variant="ghost" onClick={setup.resetAdvanced}>
            Reset options
          </Button>
        ) : null}
      </div>
      {shown ? (
        <div
          id={contentId}
          className="grid grid-cols-1 items-start gap-x-4 gap-y-4 @xl:grid-cols-2"
        >
          {proxyHeader ? (
            <TextField
              label="Proxy header"
              hint="Set on the identity provider. Your access proxy adds it to every request."
              value={setup.issuer?.proxy_header?.trim() ?? ''}
              readOnly
            />
          ) : (
            <>
              <Field
                label="Rule"
                hint="The server picks the most specific rule that matches, and refuses the sign-in when it cannot pick one."
              >
                <Select
                  aria-label="Mapping rule"
                  value={setup.ruleId}
                  allLabel="Picked by the server"
                  options={setup.issuerRules.map((rule) => ({
                    value: rule.id,
                    label: rule.name,
                  }))}
                  onChange={setup.setRuleId}
                />
              </Field>
              {setup.authMode === 'cloudflare_access' ? (
                <TextField
                  label="Access application URL"
                  type="url"
                  value={setup.cfAppUrl}
                  error={setup.errors.cfAppUrl}
                  onChange={setup.setCfAppUrl}
                />
              ) : setup.authMode === 'oidc' ? (
                <TextField
                  label="OIDC client ID"
                  hint="Leave empty to use the identity provider's first audience."
                  value={setup.oidcClientId}
                  placeholder={
                    setup.issuer?.audiences[0] ?? '<your-oidc-client-id>'
                  }
                  onChange={setup.setOidcClientId}
                />
              ) : (
                <TextField
                  label="Token file"
                  value={setup.assertionFile}
                  onChange={setup.setAssertionFile}
                />
              )}
              <TextField
                label="Profile name"
                value={setup.profileName}
                error={setup.errors.profile}
                onChange={setup.setProfileName}
              />
              <TextField
                label="Config file (macOS, Linux)"
                value={setup.configPath}
                error={setup.errors.configPath}
                onChange={setup.setConfigPath}
              />
            </>
          )}
        </div>
      ) : null}
    </div>
  );
}

function SignInFields({ setup }: { setup: ConnectSetup }) {
  const federated = setup.authKind === 'federation';
  return (
    <div className="@container flex flex-col gap-5">
      <Field
        label="Sign-in method"
        hint="Both work for Anthropic, OpenAI, Gemini and xAI."
      >
        <SegmentedControl
          ariaLabel="Authentication method"
          className="self-start"
          value={setup.authKind}
          onChange={setup.selectAuth}
          options={[
            { value: 'federation', label: 'Federated sign-in' },
            { value: 'static', label: 'Proxy key' },
          ]}
        />
      </Field>
      {federated && setup.issuer ? (
        <>
          <div className="grid grid-cols-1 gap-4 @xl:grid-cols-2">
            <Field label="Identity provider">
              <Select
                aria-label="Federation issuer"
                value={setup.issuer.id}
                options={setup.issuers.map((issuer) => ({
                  value: issuer.id,
                  label: issuer.name,
                }))}
                onChange={setup.selectIssuer}
              />
            </Field>
            <Field label="How to sign in">
              <Select
                aria-label="Federation auth mode"
                value={setup.authMode}
                options={
                  setup.supportsProxyHeader
                    ? AUTH_MODE_OPTIONS
                    : AUTH_MODE_OPTIONS.filter(
                        (option) => option.value !== 'proxy_header',
                      )
                }
                onChange={(next) => {
                  if (isAuthMode(next)) setup.setAuthMode(next);
                }}
              />
            </Field>
          </div>
          <AdvancedFields setup={setup} />
        </>
      ) : null}
      <div className="flex flex-col items-start gap-1">
        <div className="w-full">
          <TextField
            label="Public proxy URL"
            type="url"
            hint="Where the tool sends requests. This only changes the text on this page."
            value={setup.origin}
            placeholder={setup.defaultOrigin}
            error={setup.errors.origin}
            onChange={setup.setOrigin}
            onCommit={setup.commitOrigin}
          />
        </div>
        <p className="w-full text-caption text-text-faint [overflow-wrap:anywhere]">
          {setup.defaultOriginSource === 'server'
            ? 'The default comes from '
            : setup.defaultOriginSource === 'unset'
              ? 'The default is this page’s own address, because none is set in '
              : 'The default is this page’s own address, because the server’s own value could not be read from '}
          <Link
            to="/settings"
            search={{
              category: 'network',
              field: 'listener.public_proxy_url',
              q: undefined,
            }}
            className="touch-target rounded-xs text-accent-text underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
          >
            Settings
          </Link>
          {' (listener.public_proxy_url or CC_LB_LISTENER__PUBLIC_PROXY_URL).'}
        </p>
        {setup.origin !== setup.defaultOrigin ? (
          <Button
            variant="ghost"
            className="-ml-3 h-auto! whitespace-normal! py-1.5 text-left [overflow-wrap:anywhere]"
            onClick={setup.resetOrigin}
          >
            Reset to {setup.defaultOrigin}
          </Button>
        ) : null}
      </div>
      {federated ? (
        <Link to="/federation" className={cx(SECTION_LINK_CLASS, 'self-start')}>
          Manage identity providers
        </Link>
      ) : null}
    </div>
  );
}

/** Focuses what needs attention in the open form: a wrong field, else the first control. */
export function focusSignInForm(form: HTMLElement | null) {
  const target =
    form?.querySelector<HTMLElement>('[aria-invalid=true]') ??
    form?.querySelector<HTMLElement>('[role=radio][aria-checked=true]');
  target?.focus();
}

/**
 * How the tool signs in and where it connects. A sentence with "Change" in the
 * guided page; the fields themselves in the workbench.
 */
export function SignInPanel({
  setup,
  open,
  onOpenChange,
  alwaysOpen = false,
  formRef,
}: {
  setup: ConnectSetup;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  alwaysOpen?: boolean;
  formRef: RefObject<HTMLDivElement | null>;
}) {
  const formId = useId();
  const openedByUser = useRef(false);
  useEffect(() => {
    if (!open || !openedByUser.current) return;
    openedByUser.current = false;
    focusSignInForm(formRef.current);
  }, [open, formRef]);

  if (alwaysOpen) {
    return (
      <div ref={formRef} data-testid="connect-proxy-origin-inline">
        <SignInFields setup={setup} />
      </div>
    );
  }

  const loading = setup.gate === 'loading' && !open;
  return (
    <div
      data-testid="connect-proxy-origin-inline"
      className="border-y border-subtle"
    >
      <div className="flex min-h-12 items-center justify-between gap-4 py-1.5">
        {loading ? (
          <div className="min-w-0 flex-1" aria-busy="true">
            <span className="sr-only">Loading sign-in settings</span>
            <Skeleton className="h-4 w-72 max-w-full" />
          </div>
        ) : (
          <div className="min-w-0 flex-1 py-1">
            <SignInSentence setup={setup} />
            {setup.changes.length > 0 && !open ? (
              <p className="mt-0.5 text-body-sm text-text-faint [overflow-wrap:anywhere]">
                With {setup.changes.join(', ')}
              </p>
            ) : null}
          </div>
        )}
        <Button
          variant="ghost"
          className="-mr-3"
          aria-expanded={open}
          aria-controls={open ? formId : undefined}
          aria-label={open ? 'Done' : 'Change sign-in and public proxy URL'}
          onClick={() => {
            // A wrong value keeps the form open and gets the focus instead.
            if (open && setup.gate === 'invalid') {
              focusSignInForm(formRef.current);
              return;
            }
            openedByUser.current = !open;
            onOpenChange(!open);
          }}
        >
          {open ? 'Done' : 'Change'}
        </Button>
      </div>
      {open ? (
        <div id={formId} ref={formRef} className="pt-2 pb-5">
          <SignInFields setup={setup} />
        </div>
      ) : null}
    </div>
  );
}
