import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { type ReactNode, useEffect, useRef } from 'react';
import type { UserAuthMode } from '../federation/setupGenerators';
import { HelpIcon } from '../ui/HelpIcon';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  SECTION_LINK_CLASS,
  SegmentedControl,
} from '../ui/primitives';
import { Select, type SelectOption } from '../ui/Select';
import type { ConnectField, ConnectSetup } from './useConnectSetup';

const AUTH_MODE_OPTIONS: readonly (SelectOption & { value: UserAuthMode })[] = [
  { value: 'proxy_header', label: 'Proxy header (Zero-CLI)' },
  { value: 'cloudflare_access', label: 'Cloudflare Access (cloudflared)' },
  { value: 'oidc', label: 'OIDC browser SSO (PKCE / Device)' },
  { value: 'workload_file', label: 'Workload token file (OIDC)' },
];

function isAuthMode(value: string): value is UserAuthMode {
  return AUTH_MODE_OPTIONS.some((option) => option.value === value);
}

const MODE_WORDS: Record<UserAuthMode, string> = {
  proxy_header: 'proxy header',
  cloudflare_access: 'Cloudflare Access',
  oidc: 'browser SSO',
  workload_file: 'workload token file',
};

/** How the tool signs in: "Company SSO, proxy header". */
export function signInSummary(setup: ConnectSetup): string | null {
  if (setup.undecided) return null;
  if (setup.authKind === 'static') return 'Static proxy key';
  return setup.issuer
    ? `${setup.issuer.name}, ${MODE_WORDS[setup.authMode]}`
    : 'Federation';
}

export function fieldErrorId(field: ConnectField): string {
  return `connect-${field}-error`;
}

/** A text field that shows its problem at once, as the blocked copy does. */
function TextField({
  label,
  labelHelp,
  value,
  field,
  error = null,
  leftOut = false,
  type = 'text',
  placeholder,
  action,
  onChange,
  onCommit,
}: {
  label: string;
  labelHelp?: string;
  value: string;
  /** Names the error. */
  field: ConnectField;
  error?: string | null;
  /** A copied link will not hold the value. */
  leftOut?: boolean;
  type?: 'text' | 'url';
  placeholder?: string;
  /** Stands in the row of the field, so that nothing below moves. */
  action?: ReactNode;
  onChange: (value: string) => void;
  onCommit: () => void;
}) {
  const typing = useRef(false);
  const before = useRef(value);
  // Escape goes back to what was last taken over, not to what is being typed.
  useEffect(() => {
    if (!typing.current) before.current = value;
  }, [value]);
  const errorId = fieldErrorId(field);
  const noteId = `connect-${field}-note`;
  const commit = () => {
    // A wrong value was not taken over, so Escape can still undo it.
    if (!error) {
      typing.current = false;
      before.current = value;
    }
    onCommit();
  };
  const input = (
    <Input
      type={type}
      value={value}
      placeholder={placeholder}
      spellCheck={false}
      autoCapitalize="off"
      autoComplete="off"
      aria-invalid={error ? true : undefined}
      aria-describedby={error ? errorId : leftOut ? noteId : undefined}
      className={cx(INPUT_CLASS, 'min-w-0 flex-1 font-mono text-[0.78125rem]')}
      onBlur={commit}
      onChange={(event) => {
        typing.current = true;
        onChange(event.target.value);
      }}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing) return;
        if (event.key === 'Enter') {
          event.preventDefault();
          commit();
        } else if (event.key === 'Escape' && typing.current) {
          event.preventDefault();
          event.stopPropagation();
          typing.current = false;
          onChange(before.current);
        }
      }}
    />
  );
  return (
    // One line fits the gap below the field.
    <div className={cx('min-w-0', (error || leftOut) && '-mb-5')}>
      <Field
        label={label}
        labelHelp={labelHelp}
        error={error ?? undefined}
        errorId={errorId}
        hint={leftOut ? 'The link leaves this out.' : undefined}
        hintId={noteId}
      >
        <div className="flex items-center gap-1">
          {input}
          {action}
        </div>
      </Field>
    </div>
  );
}

function FederationFields({ setup }: { setup: ConnectSetup }) {
  return (
    <>
      <Field label="Identity provider">
        <Select
          aria-label="Identity provider"
          value={setup.issuer?.id ?? ''}
          options={setup.issuers.map(({ id, name }) => ({
            value: id,
            label: name,
          }))}
          onChange={setup.selectIssuer}
        />
      </Field>
      <Field label="Auth mode">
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
      {setup.authMode === 'proxy_header' ? (
        <div className="flex min-w-0 flex-col gap-1.5">
          <span className="text-label text-text-muted">Proxy header</span>
          <span className="wrap-anywhere py-1.5 font-mono text-data text-text">
            {setup.issuer?.proxy_header?.trim()}
          </span>
        </div>
      ) : (
        <>
          <Field
            label="Mapping rule (optional)"
            hint="By default, the server picks the single most specific matching rule and denies access if it cannot pick one."
          >
            <Select
              aria-label="Mapping rule"
              value={setup.ruleId}
              allLabel="Auto-match on exchange"
              options={setup.issuerRules.map((rule) => ({
                value: rule.id,
                label: `${rule.name} (${rule.mapping_mode})`,
              }))}
              onChange={setup.setRuleId}
            />
          </Field>
          {setup.authMode === 'cloudflare_access' ? (
            <TextField
              label="Access application URL"
              type="url"
              field="cfAppUrl"
              value={setup.cfAppUrl}
              error={setup.errors.cfAppUrl}
              leftOut={setup.leftOut.cfAppUrl}
              onChange={setup.setCfAppUrl}
              onCommit={() => setup.commit('access_url')}
            />
          ) : setup.authMode === 'oidc' ? (
            <TextField
              label="OIDC client ID (optional)"
              value={setup.oidcClientId}
              placeholder={
                setup.issuer?.audiences[0] ?? '<your-oidc-client-id>'
              }
              field="clientId"
              error={setup.errors.clientId}
              leftOut={setup.leftOut.clientId}
              onChange={setup.setOidcClientId}
              onCommit={() => setup.commit('client_id')}
            />
          ) : (
            <TextField
              label="Assertion token file path"
              value={setup.assertionFile}
              field="tokenFile"
              error={setup.errors.tokenFile}
              leftOut={setup.leftOut.tokenFile}
              onChange={setup.setAssertionFile}
              onCommit={() => setup.commit('token_file')}
            />
          )}
          <TextField
            label="Profile name"
            field="profile"
            value={setup.profileName}
            error={setup.errors.profile}
            leftOut={setup.leftOut.profile}
            onChange={setup.setProfileName}
            onCommit={() => setup.commit('profile')}
          />
          <TextField
            label="Config path (Unix)"
            field="configPath"
            value={setup.configPath}
            error={setup.errors.configPath}
            leftOut={setup.leftOut.configPath}
            onChange={setup.setConfigPath}
            onCommit={() => setup.commit('config')}
          />
        </>
      )}
    </>
  );
}

/** Everything that changes the generated text, except the tool. */
export function SignInFields({ setup }: { setup: ConnectSetup }) {
  const originRef = useRef<HTMLDivElement>(null);
  const federated = !setup.undecided && setup.authKind === 'federation';
  const configured =
    federated && !setup.loading && setup.problem !== 'federation-missing';
  return (
    <div className="@container min-w-0">
      <div className="grid grid-cols-1 items-start gap-x-4 gap-y-6 @xl:grid-cols-2">
        <Field
          label="Authentication method"
          labelHelp="Both federated JWTs and static proxy keys work across Anthropic, OpenAI, Gemini, xAI, and Muse."
        >
          <SegmentedControl
            ariaLabel="Authentication method"
            className="self-start"
            // Neither is marked while nobody and nothing has chosen.
            value={setup.undecided ? '' : setup.authKind}
            onChange={(auth) => {
              if (auth) setup.selectAuth(auth);
            }}
            options={[
              { value: 'federation', label: 'Federation' },
              { value: 'static', label: 'Static proxy key' },
            ]}
          />
        </Field>
        <div
          ref={originRef}
          className="min-w-0"
          data-testid="connect-proxy-origin-inline"
        >
          <TextField
            label="Proxy origin"
            labelHelp="Defaults to listener.public_proxy_url (CC_LB_LISTENER__PUBLIC_PROXY_URL) when set, or this browser origin."
            type="url"
            field="origin"
            value={setup.origin}
            placeholder={setup.defaultOrigin}
            error={setup.errors.origin}
            leftOut={setup.leftOut.origin}
            onChange={setup.setOrigin}
            onCommit={() => setup.commit('origin')}
            action={
              setup.origin !== setup.defaultOrigin ? (
                <Button
                  variant="ghost"
                  // The button goes away, so the focus moves to its field.
                  onClick={() => {
                    setup.resetOrigin();
                    originRef.current?.querySelector('input')?.focus();
                  }}
                >
                  Reset
                </Button>
              ) : null
            }
          />
        </div>
        {configured && setup.issuers.length > 0 ? (
          <FederationFields setup={setup} />
        ) : null}
        <Field label="Output">
          <SegmentedControl
            ariaLabel="Setup output format"
            className="self-start"
            value={setup.format}
            onChange={setup.setFormat}
            options={[
              { value: 'prompt', label: 'Agent prompt' },
              { value: 'manual', label: 'Manual snippets' },
            ]}
          />
        </Field>
      </div>
      {federated ? (
        <Link to="/federation" className={cx(SECTION_LINK_CLASS, 'mt-4')}>
          Manage identity providers in Federation
        </Link>
      ) : setup.undecided || setup.problem === 'keys-off' ? null : (
        <p className="mt-4 flex flex-wrap items-center gap-1.5 text-body-sm text-text-muted">
          Key file:{' '}
          <code className="font-mono text-data text-text">
            ~/.config/cc-lb/proxy-key
          </code>
          <HelpIcon
            label="Static proxy key file help"
            text="Store an issued sk-cclb-... key in ~/.config/cc-lb/proxy-key (mode 0600). If missing when you paste the prompt, your agent will pause and guide you."
          />
        </p>
      )}
    </div>
  );
}
