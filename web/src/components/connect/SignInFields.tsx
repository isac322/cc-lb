import { Link } from '@tanstack/react-router';
import { Input } from '@ui-sdk/react/input';
import { useId, useRef, useState } from 'react';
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
import type { SetupFormat } from './SetupText';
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
export function signInSummary(setup: ConnectSetup): string {
  if (setup.authKind === 'static') return 'Static proxy key';
  return setup.issuer
    ? `${setup.issuer.name}, ${MODE_WORDS[setup.authMode]}`
    : 'Federation';
}

export function fieldErrorId(field: ConnectField): string {
  return `connect-${field}-error`;
}

/** A text field that reports its problem once the reader leaves it. */
function TextField({
  label,
  labelHelp,
  value,
  field,
  error = null,
  type = 'text',
  placeholder,
  readOnly = false,
  onChange,
  onCommit,
}: {
  label: string;
  labelHelp?: string;
  value: string;
  /** Set when the value can be wrong; names the error. */
  field?: ConnectField;
  error?: string | null;
  type?: 'text' | 'url';
  placeholder?: string;
  readOnly?: boolean;
  onChange?: (value: string) => void;
  onCommit?: () => void;
}) {
  const [typing, setTyping] = useState(false);
  const before = useRef(value);
  const fallbackId = useId();
  const errorId = field ? fieldErrorId(field) : fallbackId;
  const shownError = typing ? null : error;
  const commit = () => {
    setTyping(false);
    onCommit?.();
  };
  return (
    <Field
      label={label}
      labelHelp={labelHelp}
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

function FederationFields({ setup }: { setup: ConnectSetup }) {
  return (
    <>
      <Field label="Federation Issuer">
        <Select
          aria-label="Federation issuer"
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
        <TextField
          label="Proxy header"
          value={setup.issuer?.proxy_header?.trim() ?? ''}
          readOnly
        />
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
              onChange={setup.setCfAppUrl}
            />
          ) : setup.authMode === 'oidc' ? (
            <TextField
              label="OIDC client ID (optional)"
              value={setup.oidcClientId}
              placeholder={
                setup.issuer?.audiences[0] ?? '<your-oidc-client-id>'
              }
              onChange={setup.setOidcClientId}
            />
          ) : (
            <TextField
              label="Assertion token file path"
              value={setup.assertionFile}
              onChange={setup.setAssertionFile}
            />
          )}
          <TextField
            label="Profile name"
            field="profile"
            value={setup.profileName}
            error={setup.errors.profile}
            onChange={setup.setProfileName}
          />
          <TextField
            label="Config path (Unix)"
            field="configPath"
            value={setup.configPath}
            error={setup.errors.configPath}
            onChange={setup.setConfigPath}
          />
        </>
      )}
    </>
  );
}

/** Everything that changes the generated text, except the tool. */
export function SignInFields({
  setup,
  format,
  onFormatChange,
}: {
  setup: ConnectSetup;
  format: SetupFormat;
  onFormatChange: (format: SetupFormat) => void;
}) {
  const federated = setup.authKind === 'federation';
  const configured =
    federated && !setup.loading && setup.problem !== 'federation-missing';
  return (
    <div className="@container min-w-0">
      <div className="grid grid-cols-1 items-start gap-x-4 gap-y-4 @xl:grid-cols-2">
        <Field
          label="Authentication method"
          labelHelp="Both federated JWTs and static proxy keys work across Anthropic, OpenAI, Gemini, and xAI."
        >
          <SegmentedControl
            ariaLabel="Authentication method"
            className="self-start"
            value={setup.authKind}
            onChange={setup.selectAuth}
            options={[
              { value: 'federation', label: 'Federation' },
              { value: 'static', label: 'Static proxy key' },
            ]}
          />
        </Field>
        <div
          className="flex min-w-0 flex-col items-stretch gap-1"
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
            onChange={setup.setOrigin}
            onCommit={setup.commitOrigin}
          />
          {setup.origin !== setup.defaultOrigin ? (
            <Button
              variant="ghost"
              className="-ml-3 self-start"
              onClick={setup.resetOrigin}
            >
              Reset
            </Button>
          ) : null}
        </div>
        {configured && setup.issuers.length > 0 ? (
          <FederationFields setup={setup} />
        ) : null}
        <Field label="Output">
          <SegmentedControl
            ariaLabel="Setup output format"
            className="self-start"
            value={format}
            onChange={onFormatChange}
            options={[
              { value: 'prompt', label: 'Agent prompt' },
              { value: 'manual', label: 'Manual snippets' },
            ]}
          />
        </Field>
      </div>
      {federated ? (
        <Link to="/federation" className={cx(SECTION_LINK_CLASS, 'mt-4')}>
          Manage issuers in Federation
        </Link>
      ) : setup.problem === 'keys-off' ? null : (
        <p className="mt-4 flex flex-wrap items-center gap-x-4 gap-y-1 text-body-sm text-text-muted">
          <span className="inline-flex flex-wrap items-center gap-1.5">
            Key file:{' '}
            <code className="font-mono text-data text-text">
              ~/.config/cc-lb/proxy-key
            </code>
            <HelpIcon
              label="Static proxy key file help"
              text="Store an issued sk-cclb-... key in ~/.config/cc-lb/proxy-key (mode 0600). If missing when you paste the prompt, your agent will pause and guide you."
            />
          </span>
          <Link to="/principals" className={SECTION_LINK_CLASS}>
            Issue key in Principals
          </Link>
        </p>
      )}
    </div>
  );
}
