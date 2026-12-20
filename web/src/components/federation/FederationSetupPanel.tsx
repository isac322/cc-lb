import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { ArrowRight, Check, ChevronRight, Copy } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import type { FederationMappingMode } from '../../lib/api';
import { resolveDefaultProxyOrigin } from '../../lib/proxyOrigin';
import { useCopyButton } from '../../lib/useCopyButton';
import { CheckboxInput } from '../ui/NativeControls';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  Section,
  SegmentedControl,
} from '../ui/primitives';
import { Select } from '../ui/Select';
import {
  type AdminIdpPreset,
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  IDP_PRESETS,
  normalizeAndValidateFallbackSubjectClaim,
  normalizeAndValidateProxyHeader,
  parseAndValidateMatchClaims,
  validateEndpointInput,
} from './setupGenerators';

type OutputTab = 'prompt' | 'manual';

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
  primaryCopy = false,
}: {
  title: string;
  subtitle?: string;
  code: string;
  copyNoun: string;
  primaryCopy?: boolean;
}) {
  const { copied, copy } = useCopyButton();
  const [copiedCode, setCopiedCode] = useState<string | null>(null);
  const isCurrentCopied = copied && copiedCode === code;

  return (
    <div className="overflow-hidden rounded-sm border border-subtle bg-overlay-2">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-subtle px-3 py-2.5">
        <div className="min-w-0 flex-1">
          <h3 className="text-title-card text-text">{title}</h3>
          {subtitle ? (
            <p className="mt-0.5 text-body-sm text-text-muted">{subtitle}</p>
          ) : null}
        </div>
        <Button
          size="sm"
          variant={primaryCopy ? 'primary' : 'secondary'}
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
          {isCurrentCopied ? 'Copied' : primaryCopy ? 'Copy prompt' : 'Copy'}
        </Button>
      </div>
      <pre
        data-agent-secret=""
        className="max-h-96 overflow-auto whitespace-pre-wrap break-words bg-input-bg p-3 font-mono text-data text-text"
      >
        <code>{code}</code>
      </pre>
    </div>
  );
}

export type FederationLiveStatus = 'loading' | 'error' | 'ready';

export interface FederationSetupPanelProps {
  issuerCount?: number;
  ruleCount?: number;
  issuersStatus?: FederationLiveStatus;
  rulesStatus?: FederationLiveStatus;
  serverDefaultProxyOrigin?: string | null;
  onOpenConfiguration?: () => void;
}

export function FederationSetupPanel({
  issuerCount = 0,
  ruleCount = 0,
  issuersStatus = 'ready',
  rulesStatus = 'ready',
  serverDefaultProxyOrigin,
  onOpenConfiguration,
}: FederationSetupPanelProps) {
  const defaultProxyOrigin = resolveDefaultProxyOrigin(
    serverDefaultProxyOrigin,
  );
  const adminDefaultOrigin =
    typeof window !== 'undefined' && window.location?.origin
      ? window.location.origin
      : 'https://cc-lb.example.com';

  const [outputTab, setOutputTab] = useState<OutputTab>('prompt');
  const [proxyUrl, setProxyUrl] = useState(defaultProxyOrigin);
  const [hasLocalProxyOverride, setHasLocalProxyOverride] = useState(false);

  useEffect(() => {
    if (!hasLocalProxyOverride) {
      setProxyUrl(defaultProxyOrigin);
    }
  }, [defaultProxyOrigin, hasLocalProxyOverride]);

  const [idpPreset, setIdpPreset] =
    useState<AdminIdpPreset>('cloudflare_access');
  const [adminUrl, setAdminUrl] = useState(adminDefaultOrigin);
  const [mappingMode, setMappingMode] =
    useState<FederationMappingMode>('jit_human');
  const [customIssuerUrl, setCustomIssuerUrl] = useState('');
  const [customAudiences, setCustomAudiences] = useState('');
  const [proxyHeader, setProxyHeader] = useState('');
  const [fallbackSubjectClaim, setFallbackSubjectClaim] = useState('');
  const [matchHint, setMatchHint] = useState('');
  const [allowUnrestricted, setAllowUnrestricted] = useState(false);

  const validationError = useMemo(() => {
    const proxyErr = validateEndpointInput(proxyUrl, 'Proxy URL', {
      allowClusterHttp: true,
    });
    if (proxyErr) return proxyErr;

    const adminErr = validateEndpointInput(adminUrl, 'Admin URL');
    if (adminErr) return adminErr;
    const issuerErr = validateEndpointInput(
      customIssuerUrl,
      'Issuer URL override',
      { required: false },
    );
    if (issuerErr) return issuerErr;

    const headerErr = normalizeAndValidateProxyHeader(proxyHeader).error;
    if (headerErr) return headerErr;

    const fallbackSub =
      normalizeAndValidateFallbackSubjectClaim(fallbackSubjectClaim);
    if (fallbackSub.error) return fallbackSub.error;

    const matchParsed = parseAndValidateMatchClaims(
      matchHint,
      idpPreset,
      allowUnrestricted,
    );
    if (matchParsed.error) return matchParsed.error;

    if (
      fallbackSub.value ||
      matchParsed.claims.allow_fallback_subject === true
    ) {
      if (mappingMode !== 'explicit_principal') {
        return 'Fallback subject claim requires mapping mode "explicit_principal" (jit_human rejects fallback-subject tokens).';
      }
      if (!matchParsed.claims.sub_exact) {
        return 'Fallback subject claim requires a "sub_exact" filter in Claim match JSON (e.g. {"sub_exact": "<client_id>.access", "allow_fallback_subject": true}).';
      }
    }

    return null;
  }, [
    proxyUrl,
    adminUrl,
    customIssuerUrl,
    proxyHeader,
    fallbackSubjectClaim,
    mappingMode,
    matchHint,
    idpPreset,
    allowUnrestricted,
  ]);

  const adminInput = useMemo(
    () => ({
      adminUrl,
      proxyUrl,
      idpPreset,
      mappingMode,
      customIssuerUrl,
      customAudiences,
      proxyHeader,
      fallbackSubjectClaim,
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
      proxyHeader,
      fallbackSubjectClaim,
      matchHint,
      allowUnrestricted,
    ],
  );

  const promptText = useMemo(() => {
    if (validationError) return '';
    return buildAdminSetupPrompt(adminInput);
  }, [validationError, adminInput]);

  const manualSnippets = useMemo(() => {
    if (validationError) return [];
    return buildAdminManualSnippets(adminInput);
  }, [validationError, adminInput]);

  return (
    <Section
      title="Automated setup"
      subtitle="Generate an AI agent prompt or Admin REST commands to register an OIDC issuer and mapping rule."
    >
      <div className="glass rounded-md p-4 md:p-5 space-y-4">
        <div className="space-y-3">
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
            <Field label="IdP preset" labelHelp={IDP_PRESETS[idpPreset].notes}>
              <Select
                aria-label="IdP preset"
                value={idpPreset}
                options={IDP_PRESET_OPTIONS}
                onChange={(next) => setIdpPreset(next as AdminIdpPreset)}
              />
            </Field>

            <Field label="Admin URL">
              <Input
                type="url"
                value={adminUrl}
                onChange={(e) => setAdminUrl(e.target.value)}
                placeholder="https://admin.example.com"
                className={cx(INPUT_CLASS, 'font-mono text-data')}
              />
            </Field>

            <Field
              label="Proxy URL"
              labelHelp="Proxy listener URL for token exchange verification (may differ from Admin URL)."
            >
              <Input
                type="url"
                value={proxyUrl}
                onChange={(e) => {
                  setProxyUrl(e.target.value);
                  setHasLocalProxyOverride(true);
                }}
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
          </div>

          <details
            open={
              Boolean(
                customIssuerUrl.trim() ||
                  customAudiences.trim() ||
                  proxyHeader.trim() ||
                  fallbackSubjectClaim.trim() ||
                  matchHint.trim() ||
                  allowUnrestricted,
              ) || undefined
            }
            className="group/overrides"
          >
            <summary className="inline-flex min-h-8 max-md:min-h-10 cursor-pointer list-none items-center gap-1.5 text-label text-text-muted hover:text-text [&::-webkit-details-marker]:hidden">
              <ChevronRight
                aria-hidden="true"
                strokeWidth={1.75}
                className="size-3 shrink-0 transition-transform duration-150 group-open/overrides:rotate-90"
              />
              <span>Optional overrides</span>
            </summary>
            <div className="well mt-2 space-y-3 p-3.5">
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                <Field
                  label="Issuer URL override (optional)"
                  labelHelp="Leave blank to use preset default."
                >
                  <Input
                    type="url"
                    value={customIssuerUrl}
                    onChange={(e) => setCustomIssuerUrl(e.target.value)}
                    placeholder={IDP_PRESETS[idpPreset].issuerUrlPlaceholder}
                    className={cx(INPUT_CLASS, 'font-mono text-data')}
                  />
                </Field>

                <Field
                  label="Audiences (optional)"
                  labelHelp="Comma-separated audience IDs."
                >
                  <Input
                    type="text"
                    value={customAudiences}
                    onChange={(e) => setCustomAudiences(e.target.value)}
                    placeholder={IDP_PRESETS[idpPreset].audienceExample}
                    className={cx(INPUT_CLASS, 'font-mono text-data')}
                  />
                </Field>

                <Field
                  label="Proxy header (optional)"
                  labelHelp="IAP header carrying the signed JWT (e.g. cf-access-jwt-assertion) for direct proxy auth. For Google IAP, configure issuer https://cloud.google.com/iap and jwks_uri https://www.gstatic.com/iap/verify/public_key-jwk in Configuration -> Add issuer."
                >
                  <Input
                    type="text"
                    value={proxyHeader}
                    onChange={(e) => setProxyHeader(e.target.value)}
                    placeholder={
                      idpPreset === 'cloudflare_access'
                        ? 'cf-access-jwt-assertion'
                        : 'x-goog-iap-jwt-assertion'
                    }
                    className={cx(INPUT_CLASS, 'font-mono text-data')}
                  />
                </Field>

                <Field
                  label="Claim match JSON (optional)"
                  labelHelp='JSON object, e.g. {"audiences_any":["cc-lb"]}. Each audience must be listed on the issuer.'
                >
                  <Input
                    type="text"
                    data-agent-secret=""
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

                <Field
                  label="Fallback subject claim (optional)"
                  labelHelp="Claim used only when JWT sub is empty (e.g. common_name for Cloudflare Access service tokens). Requires explicit_principal with sub_exact and allow_fallback_subject enabled."
                >
                  <Input
                    type="text"
                    value={fallbackSubjectClaim}
                    onChange={(e) => setFallbackSubjectClaim(e.target.value)}
                    placeholder={
                      idpPreset === 'cloudflare_access'
                        ? 'common_name'
                        : 'client_id'
                    }
                    className={cx(INPUT_CLASS, 'font-mono text-data')}
                  />
                </Field>
              </div>

              <label className="flex items-start gap-2.5 max-md:py-2 text-body-sm text-text-muted select-none">
                <CheckboxInput
                  checked={allowUnrestricted}
                  onChange={(e) => setAllowUnrestricted(e.target.checked)}
                  className="mt-0.5 h-4 w-4 shrink-0 rounded-xs border border-subtle-strong accent-accent"
                />
                <span>
                  Allow unrestricted rule (matches every valid token from this
                  issuer)
                </span>
              </label>
            </div>
          </details>
        </div>

        {validationError ? (
          <Notice tone="danger" title="Fix invalid setup inputs before copying">
            {validationError}
          </Notice>
        ) : (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <SegmentedControl
                ariaLabel="Setup output format"
                className="max-sm:grid max-sm:w-full max-sm:grid-cols-2"
                value={outputTab}
                onChange={setOutputTab}
                options={[
                  { value: 'prompt', label: 'Agent prompt' },
                  { value: 'manual', label: 'Manual commands' },
                ]}
              />
            </div>

            {outputTab === 'prompt' ? (
              <CodePanel
                title="Admin federation setup prompt"
                copyNoun="Setup prompt"
                primaryCopy
                code={promptText}
              />
            ) : (
              <div className="space-y-4">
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

        {onOpenConfiguration ? (
          <div className="well flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-caption text-text-muted">
            <span>
              {issuersStatus === 'loading'
                ? 'Checking registered issuers and rules…'
                : issuersStatus === 'error'
                  ? 'Could not load registered issuers. Open Configuration to inspect or retry.'
                  : issuerCount > 0
                    ? `Live state: ${issuerCount} issuer${issuerCount === 1 ? '' : 's'} · ${
                        rulesStatus === 'loading'
                          ? 'checking rules…'
                          : rulesStatus === 'error'
                            ? 'rules unavailable'
                            : `${ruleCount} rule${ruleCount === 1 ? '' : 's'} currently registered`
                      }.`
                    : rulesStatus === 'error'
                      ? 'No issuers registered yet (could not load rules). After your agent runs this setup, inspect Configuration.'
                      : 'No issuers registered yet. After your agent runs this setup, verify the created records in Configuration.'}
            </span>
            <SdkButton
              type="button"
              onClick={onOpenConfiguration}
              className="inline-flex items-center gap-1 font-medium text-accent-text hover:underline"
            >
              <span>Open Configuration</span>
              <ArrowRight className="size-3.5" aria-hidden="true" />
            </SdkButton>
          </div>
        ) : null}
      </div>
    </Section>
  );
}
