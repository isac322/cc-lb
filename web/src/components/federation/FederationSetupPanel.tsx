import { Check, Copy, Terminal } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import type {
  FederationIssuer,
  FederationMappingMode,
  FederationRule,
} from '../../lib/api';
import { useCopyButton } from '../../lib/useCopyButton';
import {
  Badge,
  Button,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  Section,
  SegmentedControl,
} from '../ui/primitives';
import { Select } from '../ui/Select';
import { Tabs, tabPanelProps } from '../ui/Tabs';
import {
  type AdminIdpPreset,
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  buildUserManualSnippets,
  buildUserOnboardingPrompt,
  IDP_PRESETS,
  inferAuthModeForIssuer,
  parseAndValidateMatchClaims,
  type SetupAudience,
  type UserAuthMode,
  validateConfigPath,
  validateEndpointInput,
  validateProfileName,
} from './setupGenerators';

type OutputTab = 'prompt' | 'manual';

const AUTH_MODE_OPTIONS: readonly { value: UserAuthMode; label: string }[] = [
  { value: 'cloudflare_access', label: 'Cloudflare Access (cloudflared)' },
  { value: 'oidc', label: 'OIDC browser SSO (PKCE / Device)' },
  { value: 'workload_file', label: 'Workload token file (WIF)' },
];

const IDP_PRESET_OPTIONS: readonly { value: AdminIdpPreset; label: string }[] =
  Object.values(IDP_PRESETS).map((preset) => ({
    value: preset.id,
    label: preset.label,
  }));

const MAPPING_MODE_OPTIONS: readonly {
  value: FederationMappingMode;
  label: string;
}[] = [
  { value: 'jit_human', label: 'jit_human (auto-provision humans)' },
  { value: 'explicit_principal', label: 'explicit_principal (fixed binding)' },
];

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
    <div className="overflow-hidden rounded-sm border border-subtle bg-overlay-2">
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
      <div className="p-3">
        <pre className="max-h-96 overflow-auto whitespace-pre-wrap break-words rounded-sm border border-subtle bg-input-bg p-3 font-mono text-data text-text">
          <code>{code}</code>
        </pre>
      </div>
    </div>
  );
}

export function FederationSetupPanel({
  issuers,
  rules,
}: {
  issuers: readonly FederationIssuer[];
  rules: readonly FederationRule[];
}) {
  const defaultOrigin =
    typeof window !== 'undefined' && window.location?.origin
      ? window.location.origin
      : 'https://cc-lb.example.com';

  const [audience, setAudience] = useState<SetupAudience>('user');
  const [outputTab, setOutputTab] = useState<OutputTab>('prompt');

  const [selectedIssuerId, setSelectedIssuerId] = useState<string>(
    () => issuers[0]?.id ?? '',
  );
  const didAutoInitIssuerRef = useRef(issuers.length > 0);
  const [selectedRuleId, setSelectedRuleId] = useState<string>('');
  const [authModeOverride, setAuthModeOverride] = useState<UserAuthMode | null>(
    null,
  );
  const [proxyUrl, setProxyUrl] = useState(defaultOrigin);
  const [profileName, setProfileName] = useState('default');
  const [configPath, setConfigPath] = useState(
    '$HOME/.config/cc-lb-auth/config.toml',
  );
  const [cfAppUrl, setCfAppUrl] = useState(defaultOrigin);
  const [oidcClientId, setOidcClientId] = useState('');
  const [assertionFilePath, setAssertionFilePath] = useState(
    '/var/run/secrets/oidc/token',
  );

  const [idpPreset, setIdpPreset] =
    useState<AdminIdpPreset>('cloudflare_access');
  const [adminUrl, setAdminUrl] = useState(defaultOrigin);
  const [mappingMode, setMappingMode] =
    useState<FederationMappingMode>('jit_human');
  const [customIssuerUrl, setCustomIssuerUrl] = useState('');
  const [customAudiences, setCustomAudiences] = useState('');
  const [matchHint, setMatchHint] = useState('');
  const [allowUnrestricted, setAllowUnrestricted] = useState(false);

  // Auto-select the first issuer once on initial async load without overriding
  // an explicit "Any enabled issuer" ("") selection afterward.
  useEffect(() => {
    if (!didAutoInitIssuerRef.current && issuers.length > 0 && issuers[0]) {
      didAutoInitIssuerRef.current = true;
      setSelectedIssuerId(issuers[0].id);
      return;
    }
    if (
      selectedIssuerId &&
      !issuers.some((issuer) => issuer.id === selectedIssuerId)
    ) {
      setSelectedIssuerId(issuers[0]?.id ?? '');
    }
  }, [issuers, selectedIssuerId]);

  const selectedIssuer = useMemo(
    () => issuers.find((i) => i.id === selectedIssuerId) ?? null,
    [issuers, selectedIssuerId],
  );

  const matchingRules = useMemo(
    () =>
      selectedIssuerId
        ? rules.filter((r) => r.issuer_id === selectedIssuerId)
        : rules,
    [rules, selectedIssuerId],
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

  const effectiveAuthMode: UserAuthMode =
    authModeOverride ?? inferAuthModeForIssuer(selectedIssuer);

  const validationError = useMemo(() => {
    const proxyErr = validateEndpointInput(proxyUrl, 'Proxy URL');
    if (proxyErr) return proxyErr;

    if (audience === 'user') {
      const profileErr = validateProfileName(profileName);
      if (profileErr) return profileErr;
      const configPathErr = validateConfigPath(configPath);
      if (configPathErr) return configPathErr;
      if (effectiveAuthMode === 'cloudflare_access') {
        return validateEndpointInput(cfAppUrl, 'Access application URL');
      }
      return null;
    }

    const adminErr = validateEndpointInput(adminUrl, 'Admin URL');
    if (adminErr) return adminErr;
    const issuerErr = validateEndpointInput(
      customIssuerUrl,
      'Issuer URL override',
      { required: false },
    );
    if (issuerErr) return issuerErr;

    return parseAndValidateMatchClaims(matchHint, idpPreset, allowUnrestricted)
      .error;
  }, [
    proxyUrl,
    audience,
    profileName,
    configPath,
    effectiveAuthMode,
    cfAppUrl,
    adminUrl,
    customIssuerUrl,
    matchHint,
    idpPreset,
    allowUnrestricted,
  ]);

  const issuerSelectOptions = useMemo(
    () => issuers.map((i) => ({ value: i.id, label: i.name })),
    [issuers],
  );

  const ruleSelectOptions = useMemo(
    () =>
      matchingRules.map((r) => ({
        value: r.id,
        label: `${r.name} (${r.mapping_mode})`,
      })),
    [matchingRules],
  );

  const userInput = useMemo(
    () => ({
      proxyUrl,
      authMode: effectiveAuthMode,
      profileName,
      configPath,
      issuer: selectedIssuer,
      rule: selectedRule,
      cfAppUrl,
      oidcClientId,
      assertionFilePath,
    }),
    [
      proxyUrl,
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

  const adminInput = useMemo(
    () => ({
      adminUrl,
      proxyUrl,
      idpPreset,
      mappingMode,
      customIssuerUrl,
      customAudiences,
      matchHint,
      allowUnrestricted,
    }),
    [
      adminUrl,
      proxyUrl,
      idpPreset,
      mappingMode,
      customIssuerUrl,
      customAudiences,
      matchHint,
      allowUnrestricted,
    ],
  );

  const promptText = useMemo(() => {
    if (validationError) return '';
    return audience === 'user'
      ? buildUserOnboardingPrompt(userInput)
      : buildAdminSetupPrompt(adminInput);
  }, [validationError, audience, userInput, adminInput]);

  const manualSnippets = useMemo(() => {
    if (validationError) return [];
    return audience === 'user'
      ? buildUserManualSnippets(userInput)
      : buildAdminManualSnippets(adminInput);
  }, [validationError, audience, userInput, adminInput]);

  const idPrefix = 'federation-setup';

  return (
    <Section
      title="Client & agent setup"
      subtitle="Copy an agent-ready prompt or manual shell commands populated from your current issuers and rules."
      action={
        <SegmentedControl
          ariaLabel="Setup audience"
          value={audience}
          onChange={setAudience}
          options={[
            { value: 'user', label: 'User onboarding' },
            { value: 'admin', label: 'Admin setup' },
          ]}
        />
      }
    >
      <div className="glass rounded-md p-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2 text-body-sm text-text-muted">
            <Terminal className="h-4 w-4 text-text-faint" aria-hidden="true" />
            <span>
              {audience === 'user'
                ? 'Give teammates a prompt or commands to install cc-lb-auth and connect their agent.'
                : 'Register an OIDC issuer and mapping rule via an AI agent or Admin API.'}
            </span>
          </div>
        </div>

        {audience === 'user' ? (
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3">
            <Field
              label="Proxy URL"
              hint="If proxy runs on another port or host than Admin Web, replace this URL."
            >
              <input
                type="url"
                value={proxyUrl}
                onChange={(e) => setProxyUrl(e.target.value)}
                placeholder="https://proxy.example.com"
                className={cx(INPUT_CLASS, 'font-mono text-data')}
              />
            </Field>

            <Field label="Issuer">
              <Select
                aria-label="Setup issuer"
                value={selectedIssuerId}
                allLabel={
                  issuers.length === 0
                    ? 'No issuer selected (template)'
                    : 'Any enabled issuer'
                }
                options={issuerSelectOptions}
                onChange={(next) => {
                  didAutoInitIssuerRef.current = true;
                  setSelectedIssuerId(next);
                  setAuthModeOverride(null);
                }}
              />
            </Field>

            <Field label="Mapping rule (optional)">
              <Select
                aria-label="Setup mapping rule"
                value={selectedRuleId}
                allLabel="Auto-match on exchange"
                options={ruleSelectOptions}
                onChange={setSelectedRuleId}
              />
            </Field>

            <Field label="Auth mode">
              <Select
                aria-label="Auth mode"
                value={effectiveAuthMode}
                options={AUTH_MODE_OPTIONS}
                onChange={(next) => setAuthModeOverride(next as UserAuthMode)}
              />
            </Field>

            {effectiveAuthMode === 'cloudflare_access' ? (
              <Field
                label="Access application URL"
                hint="Passed to cloudflared access token -app=..."
              >
                <input
                  type="url"
                  value={cfAppUrl}
                  onChange={(e) => setCfAppUrl(e.target.value)}
                  placeholder="https://proxy.example.com"
                  className={cx(INPUT_CLASS, 'font-mono text-data')}
                />
              </Field>
            ) : effectiveAuthMode === 'oidc' ? (
              <Field
                label="OIDC client ID"
                hint={
                  selectedIssuer?.audiences[0]
                    ? `Defaults to issuer audience (${selectedIssuer.audiences[0]}) when blank.`
                    : 'Public native/desktop OIDC client_id from your IdP.'
                }
              >
                <input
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
              <Field
                label="Token file path"
                hint="Path where CI or workload runtime writes a regular non-symlink OIDC JWT file."
              >
                <input
                  type="text"
                  value={assertionFilePath}
                  onChange={(e) => setAssertionFilePath(e.target.value)}
                  placeholder="/var/run/secrets/oidc/token"
                  className={cx(INPUT_CLASS, 'font-mono text-data')}
                />
              </Field>
            )}

            <Field
              label="Profile name"
              hint="Section name inside [profiles.<name>] and --profile argument."
            >
              <input
                type="text"
                value={profileName}
                onChange={(e) => setProfileName(e.target.value)}
                placeholder="default"
                className={cx(INPUT_CLASS, 'font-mono text-data')}
              />
            </Field>

            <Field
              label="Config path (Unix)"
              hint="Target path passed to cc-lb-auth --config in prompts and shell snippets."
            >
              <input
                type="text"
                value={configPath}
                onChange={(e) => setConfigPath(e.target.value)}
                placeholder="$HOME/.config/cc-lb-auth/config.toml"
                className={cx(INPUT_CLASS, 'font-mono text-data')}
              />
            </Field>
          </div>
        ) : (
          <div className="space-y-3">
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3">
              <Field label="IdP preset">
                <Select
                  aria-label="IdP preset"
                  value={idpPreset}
                  options={IDP_PRESET_OPTIONS}
                  onChange={(next) => setIdpPreset(next as AdminIdpPreset)}
                />
              </Field>

              <Field label="Admin URL">
                <input
                  type="url"
                  value={adminUrl}
                  onChange={(e) => setAdminUrl(e.target.value)}
                  placeholder="https://admin.example.com"
                  className={cx(INPUT_CLASS, 'font-mono text-data')}
                />
              </Field>

              <Field
                label="Proxy URL"
                hint="Proxy listener URL for token exchange verification (may differ from Admin URL)."
              >
                <input
                  type="url"
                  value={proxyUrl}
                  onChange={(e) => setProxyUrl(e.target.value)}
                  placeholder="https://proxy.example.com"
                  className={cx(INPUT_CLASS, 'font-mono text-data')}
                />
              </Field>

              <Field label="Mapping mode">
                <Select
                  aria-label="Mapping mode"
                  value={mappingMode}
                  options={MAPPING_MODE_OPTIONS}
                  onChange={(next) =>
                    setMappingMode(next as FederationMappingMode)
                  }
                />
              </Field>

              <Field
                label="Issuer URL override (optional)"
                hint="Leave blank to use preset placeholder."
              >
                <input
                  type="url"
                  value={customIssuerUrl}
                  onChange={(e) => setCustomIssuerUrl(e.target.value)}
                  placeholder={IDP_PRESETS[idpPreset].issuerUrlPlaceholder}
                  className={cx(INPUT_CLASS, 'font-mono text-data')}
                />
              </Field>

              <Field
                label="Audiences (optional)"
                hint="Comma-separated audience IDs."
              >
                <input
                  type="text"
                  value={customAudiences}
                  onChange={(e) => setCustomAudiences(e.target.value)}
                  placeholder={IDP_PRESETS[idpPreset].audienceExample}
                  className={cx(INPUT_CLASS, 'font-mono text-data')}
                />
              </Field>

              <Field
                label="Claim match JSON (optional)"
                hint='For example {"email_domain":"company.com"}'
              >
                <input
                  type="text"
                  value={matchHint}
                  onChange={(e) => setMatchHint(e.target.value)}
                  placeholder={
                    idpPreset === 'cloudflare_access'
                      ? '{"sub_exact":"<cloudflare-access-sub>"}'
                      : '{"email_domain":"<your-company.com>"}'
                  }
                  className={cx(INPUT_CLASS, 'font-mono text-data')}
                />
              </Field>
            </div>

            <label className="inline-flex items-center gap-2 text-body-sm text-text-muted select-none">
              <input
                type="checkbox"
                checked={allowUnrestricted}
                onChange={(e) => setAllowUnrestricted(e.target.checked)}
                className="h-4 w-4 rounded-xs border border-subtle-strong accent-accent"
              />
              <span>
                Allow unrestricted rule (matches every valid token from this
                issuer)
              </span>
            </label>

            <Notice tone="info" title={IDP_PRESETS[idpPreset].label}>
              {IDP_PRESETS[idpPreset].notes}
            </Notice>
          </div>
        )}

        {validationError ? (
          <Notice tone="danger" title="Fix invalid setup inputs before copying">
            {validationError}
          </Notice>
        ) : null}

        <Tabs
          ariaLabel="Setup output format"
          idPrefix={idPrefix}
          value={outputTab}
          onChange={setOutputTab}
          items={[
            { value: 'prompt', label: 'Agent prompt' },
            { value: 'manual', label: 'Manual commands' },
          ]}
        />

        {outputTab === 'prompt' ? (
          <div {...tabPanelProps(idPrefix, 'prompt')}>
            {validationError ? (
              <Notice
                tone="warning"
                title="Generated output hidden until inputs are valid"
              >
                Resolve the input error above to render copyable prompts and
                commands.
              </Notice>
            ) : (
              <CodePanel
                title={
                  audience === 'user'
                    ? 'Workstation onboarding prompt'
                    : 'Admin federation setup prompt'
                }
                subtitle="Paste directly into Claude Code, oh-my-pi, or another coding agent."
                badge="Agent prompt"
                copyNoun="Setup prompt"
                code={promptText}
              />
            )}
          </div>
        ) : (
          <div {...tabPanelProps(idPrefix, 'manual')} className="space-y-4">
            {validationError ? (
              <Notice
                tone="warning"
                title="Generated output hidden until inputs are valid"
              >
                Resolve the input error above to render copyable prompts and
                commands.
              </Notice>
            ) : (
              manualSnippets.map((snippet) => (
                <CodePanel
                  key={snippet.id}
                  title={snippet.title}
                  subtitle={snippet.subtitle}
                  copyNoun={snippet.title}
                  code={snippet.code}
                />
              ))
            )}
          </div>
        )}
      </div>
    </Section>
  );
}
