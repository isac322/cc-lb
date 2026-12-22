import { createFileRoute, Link, useNavigate } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import {
  ArrowUpRight,
  Check,
  ChevronDown,
  Copy,
  ShieldCheck,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import {
  buildConnectAgentPrompt,
  buildConnectManualSnippets,
  buildProviderEndpointRows,
  type ConnectAuthKind,
  type ConnectClientId,
  validateStaticProxyOrigin,
} from '../components/connect/connectGenerators';
import {
  inferAuthModeForIssuer,
  type UserAuthMode,
  validateConfigPath,
  validateEndpointInput,
  validateProfileName,
} from '../components/federation/setupGenerators';
import { HelpIcon } from '../components/ui/HelpIcon';
import { DocumentFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Badge,
  Button,
  buttonClassName,
  cx,
  Field,
  INPUT_CLASS,
  INPUT_SM_CLASS,
  Notice,
  SECTION_LINK_CLASS,
  Section,
  SegmentedControl,
  Skeleton,
} from '../components/ui/primitives';
import { Select } from '../components/ui/Select';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../components/ui/Table';
import { Tabs, tabPanelProps } from '../components/ui/Tabs';
import {
  type FederationIssuer,
  type FederationRule,
  isPermissionDenied,
} from '../lib/api';
import { resolveDefaultProxyOrigin } from '../lib/proxyOrigin';
import {
  useFederationIssuers,
  useFederationRules,
  usePrincipals,
  useStatus,
} from '../lib/queries';
import { useCopyButton } from '../lib/useCopyButton';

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
    tool:
      search.tool === 'claude' ||
      search.tool === 'codex' ||
      search.tool === 'gemini' ||
      search.tool === 'muse' ||
      search.tool === 'omp' ||
      search.tool === 'opencode' ||
      search.tool === 'sdk'
        ? search.tool
        : undefined,
  }),
  component: ConnectPage,
});

const CLIENT_OPTIONS: readonly { value: ConnectClientId; label: string }[] = [
  { value: 'claude', label: 'Claude Code' },
  { value: 'codex', label: 'Codex CLI' },
  { value: 'gemini', label: 'Gemini CLI' },
  { value: 'muse', label: 'Muse Code' },
  { value: 'omp', label: 'oh-my-pi' },
  { value: 'opencode', label: 'OpenCode' },
  { value: 'sdk', label: 'SDK / curl' },
];

const FED_AUTH_MODE_OPTIONS: readonly { value: UserAuthMode; label: string }[] =
  [
    { value: 'proxy_header', label: 'Proxy header (Zero-CLI)' },
    { value: 'cloudflare_access', label: 'Cloudflare Access (cloudflared)' },
    { value: 'oidc', label: 'OIDC browser SSO (PKCE / Device)' },
    { value: 'workload_file', label: 'Workload token file (OIDC)' },
  ];

function selectPreferredIssuerId(
  enabledIssuers: readonly FederationIssuer[],
  enabledRules: readonly FederationRule[],
): string {
  for (const issuer of enabledIssuers) {
    if (enabledRules.some((rule) => rule.issuer_id === issuer.id)) {
      return issuer.id;
    }
  }
  return enabledIssuers[0]?.id ?? '';
}

function CodePanel({
  title,
  subtitle,
  code,
  copyNoun,
  badge,
}: {
  title: string;
  subtitle?: string;
  code: string;
  copyNoun: string;
  badge?: string;
}) {
  const { copied, copy } = useCopyButton();
  const [copiedCode, setCopiedCode] = useState<string | null>(null);
  const isCurrentCopied = copied && copiedCode === code;

  return (
    <div className="min-w-0 overflow-hidden rounded-sm border border-subtle bg-overlay-2">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-subtle px-3 py-2.5">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="text-title-card text-text">{title}</h3>
            {badge ? <Badge tone="neutral">{badge}</Badge> : null}
          </div>
          {subtitle ? (
            <p className="mt-0.5 text-body-sm text-text-muted">{subtitle}</p>
          ) : null}
        </div>
        <Button
          size="sm"
          variant="secondary"
          iconLeft={
            isCurrentCopied ? (
              <Check className="h-3.5 w-3.5" aria-hidden="true" />
            ) : (
              <Copy className="h-3.5 w-3.5" aria-hidden="true" />
            )
          }
          onClick={() => {
            void copy(code, copyNoun).then((ok) => {
              if (ok) setCopiedCode(code);
            });
          }}
        >
          {isCurrentCopied ? 'Copied' : 'Copy'}
        </Button>
      </div>
      <pre className="max-h-[30rem] overflow-auto whitespace-pre-wrap break-words bg-input-bg p-3 font-mono text-data text-text">
        <code>{code}</code>
      </pre>
    </div>
  );
}

function ConnectPage() {
  const statusQuery = useStatus();
  const defaultProxyOrigin = resolveDefaultProxyOrigin(
    statusQuery.data?.public_proxy_url,
  );
  const proxyKeysDisabled = statusQuery.data?.proxy_keys_disabled === true;
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });

  const issuersQuery = useFederationIssuers();
  const rulesQuery = useFederationRules();
  const principalsQuery = usePrincipals();

  const issuers = issuersQuery.data?.issuers ?? [];
  const rules = rulesQuery.data?.rules ?? [];

  const enabledIssuers = useMemo(
    () => issuers.filter((i) => i.enabled),
    [issuers],
  );
  const enabledRules = useMemo(() => rules.filter((r) => r.enabled), [rules]);

  const enabledIssuerIds = useMemo(
    () => new Set(enabledIssuers.map((i) => i.id)),
    [enabledIssuers],
  );

  const hasWorkingFederation = useMemo(
    () => enabledRules.some((r) => enabledIssuerIds.has(r.issuer_id)),
    [enabledRules, enabledIssuerIds],
  );

  const federationError = Boolean(issuersQuery.isError || rulesQuery.isError);
  const federationLoaded =
    !issuersQuery.isPending && !rulesQuery.isPending && !federationError;
  const preferredIssuerId = useMemo(
    () => selectPreferredIssuerId(enabledIssuers, enabledRules),
    [enabledIssuers, enabledRules],
  );

  const [authKind, setAuthKind] = useState<ConnectAuthKind>(
    () => search.auth ?? (proxyKeysDisabled ? 'federation' : 'static'),
  );
  const [userPickedAuth, setUserPickedAuth] = useState(Boolean(search.auth));

  useEffect(() => {
    if (search.auth) {
      setAuthKind(search.auth);
      setUserPickedAuth(true);
    }
  }, [search.auth]);

  // Automatically default to Static when Federation has no working enabled
  // issuer + rule pair, unless static proxy keys are disabled by config or
  // the user explicitly clicked a tab.
  useEffect(() => {
    if (userPickedAuth) return;
    if (proxyKeysDisabled) {
      setAuthKind('federation');
      return;
    }
    if (!federationLoaded) return;
    setAuthKind(hasWorkingFederation ? 'federation' : 'static');
  }, [
    federationLoaded,
    hasWorkingFederation,
    proxyKeysDisabled,
    userPickedAuth,
  ]);

  const [client, setClient] = useState<ConnectClientId>(
    () => search.tool ?? 'claude',
  );
  const [proxyOrigin, setProxyOrigin] = useState<string>(defaultProxyOrigin);
  const [editingOrigin, setEditingOrigin] = useState(false);
  const [hasLocalOverride, setHasLocalOverride] = useState(false);
  const originBeforeEditRef = useRef<string>('');
  const originInputRef = useRef<HTMLInputElement | null>(null);
  const [outputTab, setOutputTab] = useState<'prompt' | 'manual'>('prompt');
  const [showAdvanced, setShowAdvanced] = useState(false);

  const [selectedIssuerId, setSelectedIssuerId] = useState<string>(() =>
    federationLoaded ? preferredIssuerId : '',
  );
  const [selectedRuleId, setSelectedRuleId] = useState<string>('');
  const [authModeOverride, setAuthModeOverride] = useState<UserAuthMode | null>(
    null,
  );
  const [profileName, setProfileName] = useState('default');
  const [configPath, setConfigPath] = useState(
    '$HOME/.config/cc-lb-auth/config.toml',
  );
  const [cfAppUrl, setCfAppUrl] = useState(defaultProxyOrigin);
  const [hasLocalCfAppUrlOverride, setHasLocalCfAppUrlOverride] =
    useState(false);
  const [oidcClientId, setOidcClientId] = useState('');
  const [assertionFilePath, setAssertionFilePath] = useState(
    '/var/run/secrets/oidc/token',
  );

  useEffect(() => {
    if (search.tool) setClient(search.tool);
  }, [search.tool]);

  useEffect(() => {
    if (!hasLocalOverride) {
      setProxyOrigin(defaultProxyOrigin);
    }
  }, [defaultProxyOrigin, hasLocalOverride]);

  useEffect(() => {
    if (!hasLocalCfAppUrlOverride) {
      setCfAppUrl(defaultProxyOrigin);
    }
  }, [defaultProxyOrigin, hasLocalCfAppUrlOverride]);

  useEffect(() => {
    if (!editingOrigin) return;
    originInputRef.current?.focus();
    originInputRef.current?.select();
  }, [editingOrigin]);

  useEffect(() => {
    if (!federationLoaded) return;
    if (
      !selectedIssuerId ||
      !enabledIssuers.some((issuer) => issuer.id === selectedIssuerId)
    ) {
      setSelectedIssuerId(preferredIssuerId);
    }
  }, [federationLoaded, enabledIssuers, preferredIssuerId, selectedIssuerId]);

  const selectedIssuer = useMemo(
    () => enabledIssuers.find((i) => i.id === selectedIssuerId) ?? null,
    [enabledIssuers, selectedIssuerId],
  );

  const matchingRules = useMemo(
    () =>
      selectedIssuerId
        ? enabledRules.filter((r) => r.issuer_id === selectedIssuerId)
        : enabledRules,
    [enabledRules, selectedIssuerId],
  );

  const selectedRule = useMemo(
    () => matchingRules.find((r) => r.id === selectedRuleId) ?? null,
    [matchingRules, selectedRuleId],
  );

  useEffect(() => {
    if (
      selectedRuleId &&
      !matchingRules.some((rule) => rule.id === selectedRuleId)
    ) {
      setSelectedRuleId('');
    }
  }, [matchingRules, selectedRuleId]);

  const selectedIssuerHasEnabledRule = matchingRules.length > 0;
  const supportsProxyHeader =
    Boolean(selectedIssuer?.proxy_header?.trim()) &&
    selectedIssuerHasEnabledRule;
  const authModeOptions = useMemo(
    () =>
      supportsProxyHeader
        ? FED_AUTH_MODE_OPTIONS
        : FED_AUTH_MODE_OPTIONS.filter((opt) => opt.value !== 'proxy_header'),
    [supportsProxyHeader],
  );
  const inferredAuthMode = inferAuthModeForIssuer(selectedIssuer);
  const effectiveAuthMode: UserAuthMode =
    authModeOverride &&
    (authModeOverride !== 'proxy_header' || supportsProxyHeader)
      ? authModeOverride
      : inferredAuthMode === 'proxy_header' && !selectedIssuerHasEnabledRule
        ? 'cloudflare_access'
        : inferredAuthMode;

  const adminOrigin =
    typeof window !== 'undefined' && window.location?.origin
      ? window.location.origin
      : 'https://admin.example.com';

  const validationError = useMemo(() => {
    if (authKind === 'static') {
      return validateStaticProxyOrigin(proxyOrigin, 'Proxy Origin URL');
    }
    const originErr = validateEndpointInput(proxyOrigin, 'Proxy Origin URL', {
      allowClusterHttp: true,
    });
    if (originErr) {
      if (originErr.includes('loopback')) {
        return 'Federation (cc-lb-auth) requires https:// (http:// is allowed only for loopback hosts or Kubernetes Service names such as cc-lb.<namespace>.svc.cluster.local). Use Static proxy key for plain HTTP IP/LAN endpoints.';
      }
      return originErr;
    }
    if (hasWorkingFederation && effectiveAuthMode !== 'proxy_header') {
      const profileErr = validateProfileName(profileName);
      if (profileErr) return profileErr;
      const cfgErr = validateConfigPath(configPath);
      if (cfgErr) return cfgErr;
      if (effectiveAuthMode === 'cloudflare_access') {
        return validateEndpointInput(cfAppUrl, 'Access application URL');
      }
    }
    return null;
  }, [
    proxyOrigin,
    authKind,
    hasWorkingFederation,
    profileName,
    configPath,
    effectiveAuthMode,
    cfAppUrl,
  ]);

  const generatorInput = useMemo(
    () => ({
      authKind,
      client,
      proxyOrigin,
      adminOrigin,
      federation: {
        authMode: effectiveAuthMode,
        profileName,
        configPath,
        issuer: selectedIssuer,
        rule: effectiveAuthMode === 'proxy_header' ? null : selectedRule,
        cfAppUrl,
        oidcClientId,
        assertionFilePath,
      },
    }),
    [
      authKind,
      client,
      proxyOrigin,
      adminOrigin,
      effectiveAuthMode,
      profileName,
      configPath,
      selectedIssuer,
      selectedRule,
      cfAppUrl,
      oidcClientId,
      assertionFilePath,
    ],
  );

  const promptText = useMemo(
    () => (validationError ? '' : buildConnectAgentPrompt(generatorInput)),
    [validationError, generatorInput],
  );

  const manualSnippets = useMemo(
    () => (validationError ? [] : buildConnectManualSnippets(generatorInput)),
    [validationError, generatorInput],
  );

  const providerRows = useMemo(
    () => buildProviderEndpointRows(proxyOrigin),
    [proxyOrigin],
  );

  const issuerSelectOptions = enabledIssuers.map((i) => ({
    value: i.id,
    label: i.name,
  }));
  const ruleSelectOptions = matchingRules.map((r) => ({
    value: r.id,
    label: `${r.name} (${r.mapping_mode})`,
  }));

  const selectedClientLabel =
    CLIENT_OPTIONS.find((option) => option.value === client)?.label ?? 'Client';
  const principalsCount = principalsQuery.data?.principals.length ?? 0;
  const federationLoading =
    authKind === 'federation' && !federationError && !federationLoaded;
  const federationBlocked =
    authKind === 'federation' &&
    federationLoaded &&
    !federationError &&
    !hasWorkingFederation;
  const staticBlocked = authKind === 'static' && proxyKeysDisabled;
  const idPrefix = 'connect-setup';

  return (
    <DocumentFrame title="Connect">
      <div className="glass rounded-md p-4 md:p-6 space-y-5">
        <h2 className="sr-only">Client setup</h2>
        {/* Authentication method + Quiet Proxy Endpoint line */}
        <div className="flex flex-col gap-4 lg:flex-row lg:items-end lg:justify-between">
          <Field
            label="Authentication method"
            labelHelp="Both federated JWTs and static proxy keys work across Anthropic, OpenAI, Gemini, xAI, and Muse."
          >
            <SegmentedControl
              ariaLabel="Authentication method"
              className="max-sm:grid max-sm:w-full max-sm:grid-cols-2"
              value={authKind}
              onChange={(next) => {
                setUserPickedAuth(true);
                setAuthKind(next);
                void navigate({
                  search: (prev) => ({ ...prev, auth: next }),
                  replace: true,
                  resetScroll: false,
                });
              }}
              options={[
                { value: 'federation', label: 'Federation' },
                { value: 'static', label: 'Static proxy key' },
              ]}
            />
          </Field>

          <div
            data-testid="connect-proxy-origin-inline"
            className="well flex flex-wrap items-center gap-x-2 gap-y-1.5 px-3 min-h-8 py-1 max-md:min-h-10 text-caption max-w-full"
          >
            <span className="inline-flex items-center gap-1 text-text-muted shrink-0">
              Proxy origin:
              <HelpIcon
                label="Proxy origin default"
                text="Defaults to listener.public_proxy_url (CC_LB_LISTENER__PUBLIC_PROXY_URL) when set, or this browser origin."
              />
            </span>
            {editingOrigin ? (
              <>
                <Input
                  ref={originInputRef}
                  type="url"
                  aria-label="Proxy origin URL"
                  value={proxyOrigin}
                  onChange={(e) => {
                    setProxyOrigin(e.target.value);
                    setHasLocalOverride(true);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      e.preventDefault();
                      const trimmed = proxyOrigin.trim();
                      if (!trimmed) {
                        setProxyOrigin(defaultProxyOrigin);
                        setHasLocalOverride(false);
                      } else {
                        setProxyOrigin(trimmed);
                        setHasLocalOverride(trimmed !== defaultProxyOrigin);
                      }
                      setEditingOrigin(false);
                    } else if (e.key === 'Escape') {
                      e.preventDefault();
                      const prev = originBeforeEditRef.current;
                      setProxyOrigin(prev);
                      setHasLocalOverride(prev !== defaultProxyOrigin);
                      setEditingOrigin(false);
                    }
                  }}
                  placeholder={defaultProxyOrigin}
                  className={cx(
                    INPUT_SM_CLASS,
                    'w-full sm:w-72 flex-1 font-mono text-data',
                  )}
                />
                <Button
                  size="sm"
                  variant="ghost"
                  iconLeft={<Check className="size-3.5" aria-hidden="true" />}
                  onClick={() => {
                    const trimmed = proxyOrigin.trim();
                    if (!trimmed) {
                      setProxyOrigin(defaultProxyOrigin);
                      setHasLocalOverride(false);
                    } else {
                      setProxyOrigin(trimmed);
                      setHasLocalOverride(trimmed !== defaultProxyOrigin);
                    }
                    setEditingOrigin(false);
                  }}
                >
                  Done
                </Button>
              </>
            ) : (
              <>
                <code className="min-w-0 truncate font-mono text-data text-text">
                  {proxyOrigin}
                </code>
                <Button
                  size="sm"
                  variant="ghost"
                  className="text-accent-text hover:text-accent-text"
                  onClick={() => {
                    originBeforeEditRef.current = proxyOrigin;
                    setEditingOrigin(true);
                  }}
                >
                  Change
                </Button>
              </>
            )}
            {proxyOrigin !== defaultProxyOrigin ? (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  setProxyOrigin(defaultProxyOrigin);
                  setHasLocalOverride(false);
                  setEditingOrigin(false);
                }}
              >
                Reset
              </Button>
            ) : null}
          </div>
        </div>

        {authKind === 'federation' &&
        (isPermissionDenied(issuersQuery.error) ||
          isPermissionDenied(rulesQuery.error)) ? (
          <PermissionState />
        ) : authKind === 'federation' && federationError ? (
          <Notice
            tone="danger"
            title="Failed to load federation status"
            action={
              <Button
                size="sm"
                variant="secondary"
                onClick={() => {
                  void issuersQuery.refetch();
                  void rulesQuery.refetch();
                }}
              >
                Retry
              </Button>
            }
          >
            Could not verify configured OIDC issuers and mapping rules.
          </Notice>
        ) : federationLoading ? (
          <div className="well space-y-2 p-3.5" aria-busy="true">
            <Skeleton className="h-4 w-48" />
            <Skeleton className="h-4 w-72" />
          </div>
        ) : federationBlocked ? (
          <Notice
            tone="warning"
            title="Federation is not configured yet"
            action={
              <Link
                to="/federation"
                className={buttonClassName('secondary', 'sm')}
              >
                <ShieldCheck className="size-3.5" aria-hidden="true" />
                <span>Configure Federation</span>
                <ArrowUpRight className="size-3.5" aria-hidden="true" />
              </Link>
            }
          >
            Requires at least one enabled OIDC issuer and mapping rule.
          </Notice>
        ) : authKind === 'federation' ? (
          <div className="well space-y-3 p-3.5">
            {!selectedIssuerHasEnabledRule ? (
              <Notice
                tone="warning"
                title="Selected issuer has no enabled mapping rule"
              >
                Enable or create a mapping rule for{' '}
                <span className="font-medium">
                  {selectedIssuer?.name ?? 'this issuer'}
                </span>{' '}
                in{' '}
                <Link
                  to="/federation"
                  className="inline-flex items-center gap-0.5 font-medium text-accent-text underline"
                >
                  <span>Federation</span>
                  <ArrowUpRight className="size-3.5" aria-hidden="true" />
                </Link>{' '}
                before users authenticate (requests without a matching enabled
                rule are rejected with 403).
              </Notice>
            ) : null}
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              <Field label="Federation Issuer">
                <Select
                  aria-label="Federation issuer"
                  value={selectedIssuerId}
                  options={issuerSelectOptions}
                  onChange={(next) => {
                    setSelectedIssuerId(next);
                    setAuthModeOverride(null);
                  }}
                />
              </Field>

              <Field label="Auth mode">
                <Select
                  aria-label="Federation auth mode"
                  value={effectiveAuthMode}
                  options={authModeOptions}
                  onChange={(next) => setAuthModeOverride(next as UserAuthMode)}
                />
              </Field>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              <SdkButton
                type="button"
                aria-expanded={showAdvanced}
                onClick={() => setShowAdvanced((v) => !v)}
                className="inline-flex items-center gap-1.5 max-md:min-h-10 text-caption font-medium text-text-muted hover:text-text"
              >
                <ChevronDown
                  aria-hidden="true"
                  className={cx(
                    'h-3.5 w-3.5 transition-transform',
                    showAdvanced && 'rotate-180',
                  )}
                />
                <span>Advanced options</span>
              </SdkButton>
              <Link to="/federation" className={SECTION_LINK_CLASS}>
                <ShieldCheck className="size-3.5" aria-hidden="true" />
                <span>Manage issuers in Federation</span>
                <ArrowUpRight className="size-3.5" aria-hidden="true" />
              </Link>
            </div>

            {showAdvanced ? (
              <div className="grid grid-cols-1 gap-3 pt-2 border-t border-subtle md:grid-cols-2">
                {effectiveAuthMode === 'proxy_header' ? (
                  <Field label="Proxy header">
                    <Input
                      type="text"
                      readOnly
                      value={selectedIssuer?.proxy_header?.trim() ?? ''}
                      className={cx(
                        INPUT_CLASS,
                        'font-mono text-data control-disabled',
                      )}
                    />
                  </Field>
                ) : (
                  <Field
                    label="Mapping rule (optional)"
                    hint="By default, the server picks the single most specific matching rule and denies access if it cannot pick one."
                  >
                    <Select
                      aria-label="Mapping rule"
                      value={selectedRuleId}
                      allLabel="Auto-match on exchange"
                      options={ruleSelectOptions}
                      onChange={setSelectedRuleId}
                    />
                  </Field>
                )}

                {effectiveAuthMode ===
                'proxy_header' ? null : effectiveAuthMode ===
                  'cloudflare_access' ? (
                  <Field label="Access application URL">
                    <Input
                      type="url"
                      value={cfAppUrl}
                      onChange={(e) => {
                        setCfAppUrl(e.target.value);
                        setHasLocalCfAppUrlOverride(true);
                      }}
                      className={cx(INPUT_CLASS, 'font-mono text-data')}
                    />
                  </Field>
                ) : effectiveAuthMode === 'oidc' ? (
                  <Field label="OIDC client ID (optional)">
                    <Input
                      type="text"
                      value={oidcClientId}
                      onChange={(e) => setOidcClientId(e.target.value)}
                      placeholder={
                        selectedIssuer?.audiences[0] ?? '<your-oidc-client-id>'
                      }
                      className={cx(INPUT_CLASS, 'font-mono text-data')}
                    />
                  </Field>
                ) : (
                  <Field label="Assertion token file path">
                    <Input
                      type="text"
                      value={assertionFilePath}
                      onChange={(e) => setAssertionFilePath(e.target.value)}
                      className={cx(INPUT_CLASS, 'font-mono text-data')}
                    />
                  </Field>
                )}

                {effectiveAuthMode !== 'proxy_header' ? (
                  <>
                    <Field label="Profile name">
                      <Input
                        type="text"
                        value={profileName}
                        onChange={(e) => setProfileName(e.target.value)}
                        className={cx(INPUT_CLASS, 'font-mono text-data')}
                      />
                    </Field>

                    <Field label="Config path (Unix)">
                      <Input
                        type="text"
                        value={configPath}
                        onChange={(e) => setConfigPath(e.target.value)}
                        className={cx(INPUT_CLASS, 'font-mono text-data')}
                      />
                    </Field>
                  </>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : staticBlocked ? (
          <Notice
            tone="warning"
            title="Static proxy keys are disabled"
            action={
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => {
                    setUserPickedAuth(true);
                    setAuthKind('federation');
                    void navigate({
                      search: (prev) => ({ ...prev, auth: 'federation' }),
                      replace: true,
                      resetScroll: false,
                    });
                  }}
                >
                  Use Federation
                </Button>
                <Link
                  to="/settings"
                  search={{
                    category: 'identity',
                    field: 'proxy_keys.disabled',
                    q: undefined,
                  }}
                  className={buttonClassName('ghost', 'sm')}
                >
                  <span>Open Settings</span>
                  <ArrowUpRight className="size-3.5" aria-hidden="true" />
                </Link>
              </div>
            }
          >
            Server configuration blocks static proxy-key authentication and new
            key issuance (
            <code className="font-mono text-data">
              proxy_keys.disabled = true
            </code>
            ). Existing keys are preserved without being revoked. Use Federation
            to connect clients.
          </Notice>
        ) : principalsQuery.isSuccess && principalsCount === 0 ? (
          <Notice tone="warning" title="No principal exists yet">
            Create a principal and issue its first proxy key in{' '}
            <Link
              to="/principals"
              className="inline-flex items-center gap-0.5 font-medium text-accent-text underline"
            >
              Principals
              <ArrowUpRight className="size-3.5" aria-hidden="true" />
            </Link>{' '}
            before running the setup prompt.
          </Notice>
        ) : (
          <div className="well flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-caption text-text-muted">
            <span className="inline-flex items-center gap-1.5">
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
              <span>Issue key in Principals</span>
              <ArrowUpRight className="size-3.5" aria-hidden="true" />
            </Link>
          </div>
        )}

        {!federationBlocked &&
        !staticBlocked &&
        !(
          authKind === 'federation' &&
          hasWorkingFederation &&
          !selectedIssuerHasEnabledRule
        ) ? (
          <div className="space-y-4">
            <div className="flex flex-col gap-3 sm:flex-row sm:items-end sm:justify-between">
              <div className="min-w-0 flex-1">
                <Tabs
                  ariaLabel="Client / tool"
                  idPrefix="connect-client"
                  value={client}
                  onChange={(next) => {
                    setClient(next);
                    void navigate({
                      search: (prev) => ({ ...prev, tool: next }),
                      replace: true,
                      resetScroll: false,
                    });
                  }}
                  items={CLIENT_OPTIONS}
                />
              </div>
              <SegmentedControl
                ariaLabel="Setup output format"
                className="shrink-0 max-sm:grid max-sm:w-full max-sm:grid-cols-2"
                value={outputTab}
                onChange={setOutputTab}
                options={[
                  { value: 'prompt', label: 'Agent prompt' },
                  { value: 'manual', label: 'Manual snippets' },
                ]}
              />
            </div>

            {validationError ? (
              <Notice tone="danger" title="Fix invalid input before copying">
                {validationError}
              </Notice>
            ) : (
              <div className="space-y-3">
                {outputTab === 'prompt' ? (
                  <div {...tabPanelProps(idPrefix, 'prompt')}>
                    <CodePanel
                      title={`${selectedClientLabel} prompt`}
                      copyNoun="Setup prompt"
                      code={promptText}
                    />
                  </div>
                ) : (
                  <div
                    {...tabPanelProps(idPrefix, 'manual')}
                    className="space-y-4"
                  >
                    {manualSnippets.map((snippet) => (
                      <CodePanel
                        key={snippet.id}
                        title={snippet.title}
                        subtitle={snippet.subtitle}
                        copyNoun={snippet.title}
                        code={snippet.code}
                      />
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        ) : null}
      </div>

      <Section
        title="Provider endpoints & headers"
        titleAddon={
          <HelpIcon
            label="Provider path prefix rule"
            text="Always include the provider path prefix. Without it, /v1/responses goes to OpenAI and /v1/messages goes to Anthropic, even for an xAI or Muse model. Unprefixed /v1/models returns 404 operation_not_supported."
          />
        }
      >
        <div className="glass rounded-md overflow-x-auto">
          <Table>
            <TableHead>
              <tr>
                <TableHeadCell>Provider</TableHeadCell>
                <TableHeadCell>Base URL</TableHeadCell>
                <TableHeadCell>Accepted auth headers</TableHeadCell>
                <TableHeadCell>Notes</TableHeadCell>
              </tr>
            </TableHead>
            <tbody>
              {providerRows.map((row) => (
                <TableRow key={row.provider}>
                  <TableCell className="font-medium text-text">
                    {row.provider}
                  </TableCell>
                  <TableCell className="font-mono text-data text-text">
                    {row.baseUrl}
                  </TableCell>
                  <TableCell className="font-mono text-data text-text-muted">
                    {row.authHeaders}
                  </TableCell>
                  <TableCell className="text-text-muted">{row.notes}</TableCell>
                </TableRow>
              ))}
            </tbody>
          </Table>
        </div>
      </Section>
    </DocumentFrame>
  );
}
