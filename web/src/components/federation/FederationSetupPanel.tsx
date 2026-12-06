import { Link } from '@tanstack/react-router';
import { ArrowUpRight, Check, ChevronRight, Copy } from 'lucide-react';
import { useMemo, useState } from 'react';
import type { FederationMappingMode } from '../../lib/api';
import { useCopyButton } from '../../lib/useCopyButton';
import { HelpIcon } from '../ui/HelpIcon';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  SECTION_LINK_CLASS,
  Section,
} from '../ui/primitives';
import { Select } from '../ui/Select';
import { Tabs, tabPanelProps } from '../ui/Tabs';
import {
  type AdminIdpPreset,
  buildAdminManualSnippets,
  buildAdminSetupPrompt,
  IDP_PRESETS,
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
}: {
  title: string;
  subtitle?: string;
  code: string;
  copyNoun: string;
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
      <pre className="max-h-96 overflow-auto whitespace-pre-wrap break-words bg-input-bg p-3 font-mono text-data text-text">
        <code>{code}</code>
      </pre>
    </div>
  );
}

export function FederationSetupPanel() {
  const defaultOrigin =
    typeof window !== 'undefined' && window.location?.origin
      ? window.location.origin
      : 'https://cc-lb.example.com';

  const [outputTab, setOutputTab] = useState<OutputTab>('prompt');
  const [proxyUrl, setProxyUrl] = useState(defaultOrigin);

  const [idpPreset, setIdpPreset] =
    useState<AdminIdpPreset>('cloudflare_access');
  const [adminUrl, setAdminUrl] = useState(defaultOrigin);
  const [mappingMode, setMappingMode] =
    useState<FederationMappingMode>('jit_human');
  const [customIssuerUrl, setCustomIssuerUrl] = useState('');
  const [customAudiences, setCustomAudiences] = useState('');
  const [matchHint, setMatchHint] = useState('');
  const [allowUnrestricted, setAllowUnrestricted] = useState(false);

  const validationError = useMemo(() => {
    const proxyErr = validateEndpointInput(proxyUrl, 'Proxy URL');
    if (proxyErr) return proxyErr;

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
    adminUrl,
    customIssuerUrl,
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
    return buildAdminSetupPrompt(adminInput);
  }, [validationError, adminInput]);

  const manualSnippets = useMemo(() => {
    if (validationError) return [];
    return buildAdminManualSnippets(adminInput);
  }, [validationError, adminInput]);

  const idPrefix = 'federation-setup';

  return (
    <Section
      title="Admin setup"
      titleAddon={
        <HelpIcon
          label="Admin setup info"
          text="Register an OIDC issuer and mapping rule via an AI agent prompt or Admin REST commands."
        />
      }
      action={
        <Link
          to="/connect"
          search={{ auth: 'federation' }}
          className={SECTION_LINK_CLASS}
        >
          <span>User onboarding in Connect</span>
          <ArrowUpRight className="size-3.5" aria-hidden="true" />
        </Link>
      }
    >
      <div className="glass rounded-md p-4 space-y-4">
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
              labelHelp="Proxy listener URL for token exchange verification (may differ from Admin URL)."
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
          </div>

          <details
            open={
              Boolean(
                customIssuerUrl.trim() ||
                  customAudiences.trim() ||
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
              <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
                <Field
                  label="Issuer URL override (optional)"
                  labelHelp="Leave blank to use preset default."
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
                  labelHelp="Comma-separated audience IDs."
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
                  labelHelp='JSON object, e.g. {"email_domain":"company.com"}'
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

              <label className="flex items-start gap-2.5 max-md:py-2 text-body-sm text-text-muted select-none">
                <input
                  type="checkbox"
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
                <CodePanel
                  title="Admin federation setup prompt"
                  copyNoun="Setup prompt"
                  code={promptText}
                />
              </div>
            ) : (
              <div {...tabPanelProps(idPrefix, 'manual')} className="space-y-4">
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
    </Section>
  );
}
