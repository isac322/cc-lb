import { ShieldCheck } from 'lucide-react';
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  preflightWifCandidate,
  type Upstream,
  type UpstreamKind,
  type WifCandidatePreflightResponse,
  type WifDeploymentIdentity,
  type WifStage1InspectResponse,
} from '../../../lib/api';
import {
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
} from '../../../lib/providers';
import {
  useCreateUpstream,
  useInstallUpstreamWifCredential,
  useUpstreamCatalog,
} from '../../../lib/queries';
import { DetailFact, DetailFacts } from '../../ui/DetailPane';
import { Button, Field, INPUT_CLASS, Notice } from '../../ui/primitives';
import { Select } from '../../ui/Select';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from '../staleRevision';
import {
  buildWifConfig,
  compatibleIdentitiesFor,
  defaultExchangeKindFor,
  derivedAudienceFor,
  initialWifDraft,
  providerKeyForKind,
  WifConfigForm,
  type WifExchangeKind,
  type WifFormDraft,
} from '../WifConfigForm';
import { WifPreflightStages, WifSetupGuide } from '../WifSetupGuide';
import { StepHeading, SuccessHeader } from './parts';

const EMPTY_IDENTITIES: WifDeploymentIdentity[] = [];

export interface WifConnectFlow {
  rail: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
  body: ReactNode;
  footer: ReactNode;
  busy: boolean;
}

export function wifUpstreamKindForProvider(
  provider: ProviderFamily,
): UpstreamKind | null {
  switch (provider) {
    case 'anthropic':
      return 'anthropic_api_key';
    case 'openai':
      return 'openai_api_key';
    case 'gemini':
      return 'vertex_credential';
    case 'xai':
      return null;
  }
}

function defaultWifName(provider: ProviderFamily): string {
  return `${PROVIDER_LABELS[provider]} WIF`;
}

export function useWifConnect({
  replace,
  provider,
  initialIdentityId,
  enabled = true,
  onCancel,
  onBackToKind,
  onDone,
}: {
  replace: Upstream | null;
  provider: ProviderFamily;
  initialIdentityId?: string;
  enabled?: boolean;
  onCancel: () => void;
  onBackToKind?: () => void;
  onDone: (upstream: Upstream) => void;
}): WifConnectFlow {
  const catalogQ = useUpstreamCatalog(enabled);
  const createUpstream = useCreateUpstream();
  const installWif = useInstallUpstreamWifCredential();
  const isReplace = replace !== null;
  const [geminiTargetKind, setGeminiTargetKind] = useState<
    'vertex_credential' | 'gemini_api_key'
  >('vertex_credential');
  const effectiveKind: UpstreamKind =
    replace?.kind ??
    (provider === 'gemini'
      ? geminiTargetKind
      : wifUpstreamKindForProvider(provider)) ??
    'anthropic_api_key';
  const effectiveProvider = providerOf(effectiveKind);

  const [openedSpecRevision, setOpenedSpecRevision] = useState<number | null>(
    () => replace?.spec_revision ?? null,
  );
  const replaceIdRef = useRef<string | null>(replace?.id ?? null);
  useEffect(() => {
    const nextId = replace?.id ?? null;
    if (nextId !== replaceIdRef.current) {
      replaceIdRef.current = nextId;
      setOpenedSpecRevision(replace?.spec_revision ?? null);
    }
  }, [replace?.id, replace?.spec_revision]);

  const [name, setName] = useState(() =>
    replace ? replace.name : defaultWifName(effectiveProvider),
  );
  const [projectId, setProjectId] = useState(replace?.vertex?.project_id ?? '');
  const [location, setLocation] = useState(
    replace?.vertex?.location ?? 'global',
  );
  const identities = catalogQ?.data?.wif_runtime.identities ?? EMPTY_IDENTITIES;
  const [draft, setDraft] = useState<WifFormDraft>(() => {
    const base = initialWifDraft(
      effectiveKind,
      replace?.wif_config,
      replace?.base_url,
      identities,
      replace?.vertex?.quota_project_id ?? null,
    );
    if (!replace && initialIdentityId) {
      const compatible = compatibleIdentitiesFor(
        identities,
        effectiveKind,
        base.exchangeKind,
      );
      if (
        identities.length === 0 ||
        compatible.some((item) => item.id === initialIdentityId)
      ) {
        return { ...base, identityId: initialIdentityId };
      }
    }
    return base;
  });
  const [error, setError] = useState<string | null>(null);

  const [wizardStep, setWizardStep] = useState<'setup' | 'verify' | 'confirm'>(
    'setup',
  );
  const [inspectResponse, setInspectResponse] =
    useState<WifStage1InspectResponse | null>(null);
  const [verifying, setVerifying] = useState(false);
  const [preflightResult, setPreflightResult] =
    useState<WifCandidatePreflightResponse | null>(null);

  const prevProviderRef = useRef(provider);
  useEffect(() => {
    if (isReplace || prevProviderRef.current === provider) return;
    prevProviderRef.current = provider;
    const nextKind: UpstreamKind =
      provider === 'gemini'
        ? geminiTargetKind
        : (wifUpstreamKindForProvider(provider) ?? 'anthropic_api_key');
    const base = initialWifDraft(nextKind, null, null, identities);
    const compatible = compatibleIdentitiesFor(
      identities,
      nextKind,
      base.exchangeKind,
    );
    const matchedInitial =
      initialIdentityId &&
      compatible.some((item) => item.id === initialIdentityId)
        ? initialIdentityId
        : null;
    setDraft(matchedInitial ? { ...base, identityId: matchedInitial } : base);
    setName(defaultWifName(provider));
    setWizardStep('setup');
    setPreflightResult(null);
    setError(null);
  }, [geminiTargetKind, identities, initialIdentityId, isReplace, provider]);

  const hydratedIdentitiesRef = useRef(identities.length > 0);
  useEffect(() => {
    if (identities.length === 0) return;
    if (hydratedIdentitiesRef.current) return;
    hydratedIdentitiesRef.current = true;
    if (
      isReplace &&
      replace?.wif_config?.subject_source &&
      !replace.wif_config.identity_id
    ) {
      return;
    }
    const base = initialWifDraft(
      effectiveKind,
      isReplace ? replace?.wif_config : null,
      isReplace ? replace?.base_url : null,
      identities,
      isReplace ? (replace?.vertex?.quota_project_id ?? null) : null,
    );
    setDraft((prev) => {
      const nextExchangeKind =
        !replace?.wif_config &&
        prev.exchangeKind ===
          defaultExchangeKindFor(effectiveKind, EMPTY_IDENTITIES)
          ? base.exchangeKind
          : prev.exchangeKind;
      const exchangeCompatible = compatibleIdentitiesFor(
        identities,
        effectiveKind,
        nextExchangeKind,
      );
      const keepExistingId =
        Boolean(prev.identityId.trim()) &&
        (isReplace ||
          exchangeCompatible.some((item) => item.id === prev.identityId));
      const matchedInitial =
        !isReplace && initialIdentityId
          ? exchangeCompatible.find((item) => item.id === initialIdentityId)?.id
          : undefined;
      return {
        ...prev,
        exchangeKind: nextExchangeKind,
        identityId: keepExistingId
          ? prev.identityId
          : (matchedInitial ?? exchangeCompatible[0]?.id ?? base.identityId),
      };
    });
  }, [effectiveKind, identities, initialIdentityId, isReplace, replace]);

  const handleGeminiTargetKindChange = (
    nextTarget: 'vertex_credential' | 'gemini_api_key',
  ) => {
    setGeminiTargetKind(nextTarget);
    const nextCompatible = compatibleIdentitiesFor(
      identities,
      nextTarget,
      draft.exchangeKind,
    );
    setDraft((prev) => {
      const keepIdentity = nextCompatible.some(
        (item) => item.id === prev.identityId,
      );
      return keepIdentity
        ? prev
        : { ...prev, identityId: nextCompatible[0]?.id ?? prev.identityId };
    });
  };

  useEffect(() => {
    void effectiveKind;
    void projectId;
    void location;
    void draft;
    setPreflightResult(null);
  }, [effectiveKind, projectId, location, draft]);

  const compatibleIdentities = useMemo(
    () =>
      compatibleIdentitiesFor(identities, effectiveKind, draft.exchangeKind),
    [identities, effectiveKind, draft.exchangeKind],
  );
  const selectedIdentity = useMemo(() => {
    if (draft.legacySubjectSource && !draft.identityId.trim()) return null;
    if (draft.identityId.trim()) {
      return (
        compatibleIdentities.find((item) => item.id === draft.identityId) ??
        null
      );
    }
    return null;
  }, [compatibleIdentities, draft.identityId, draft.legacySubjectSource]);

  const busy = createUpstream.isPending || installWif.isPending || verifying;
  const preflightSupported =
    catalogQ?.data?.wif_runtime.preflight_supported ?? true;
  const verifiedOk = preflightResult?.verdict === 'ok';
  const stage1Compatible =
    Boolean(selectedIdentity) && inspectResponse?.compatible !== false;

  const runVerify = async () => {
    if (busy) return;
    setError(null);
    if (effectiveKind === 'vertex_credential') {
      if (!projectId.trim()) {
        setError(
          'Enter a Google Cloud project ID before verifying Vertex WIF.',
        );
        return;
      }
      if (!location.trim()) {
        setError('Enter a Vertex AI location before verifying.');
        return;
      }
    }
    const built = buildWifConfig(draft, catalogQ?.data ?? null);
    if (!built.ok) {
      setError(built.error);
      return;
    }
    setVerifying(true);
    try {
      const trimmedBaseUrl = draft.baseUrl.trim();
      const res = await preflightWifCandidate({
        kind: effectiveKind,
        wif_config: built.config,
        ...(draft.baseUrlOpen && trimmedBaseUrl
          ? { base_url: trimmedBaseUrl }
          : {}),
        ...(effectiveKind === 'vertex_credential'
          ? {
              project_id: projectId.trim(),
              location: location.trim() || 'global',
              express: replace?.vertex?.express ?? false,
              ...(replace?.vertex?.api_version
                ? { api_version: replace.vertex.api_version }
                : {}),
            }
          : {}),
      });
      setPreflightResult(res);
      if (res.verdict === 'ok') {
        toast.success(
          res.stages.stage3.status === 'passed'
            ? 'All 3 WIF verification checks passed'
            : res.detail,
        );
      } else {
        toast.error(res.detail ?? 'WIF verification failed');
      }
    } catch (err) {
      const msg =
        err instanceof Error ? err.message : 'WIF verification request failed.';
      setError(msg);
      toast.error(msg);
    } finally {
      setVerifying(false);
    }
  };

  const validateStep2Fields = (): boolean => {
    if (!isReplace && effectiveKind === 'vertex_credential') {
      if (!projectId.trim()) {
        setError('Enter a Google Cloud project ID for Vertex WIF.');
        return false;
      }
      if (!location.trim()) {
        setError('Enter a Vertex AI location.');
        return false;
      }
    }
    const built = buildWifConfig(draft, catalogQ?.data ?? null);
    if (!built.ok) {
      setError(built.error);
      return false;
    }
    return true;
  };

  const submit = async () => {
    if (busy) return;
    setError(null);

    if (!isReplace && preflightSupported && !verifiedOk) {
      setError(
        'Run 3-stage verification and ensure all checks pass before adding this WIF upstream.',
      );
      return;
    }
    if (!isReplace && !name.trim()) {
      setError('Enter an upstream name.');
      return;
    }
    if (!isReplace && effectiveKind === 'vertex_credential') {
      if (!projectId.trim()) {
        setError('Enter a Google Cloud project ID for Vertex WIF.');
        return;
      }
      if (!location.trim()) {
        setError('Enter a Vertex AI location.');
        return;
      }
    }

    const built = buildWifConfig(draft, catalogQ?.data ?? null);
    if (!built.ok) {
      setError(built.error);
      return;
    }

    const trimmedBaseUrl = draft.baseUrl.trim();
    try {
      if (isReplace && replace) {
        const updated = await installWif.mutateAsync({
          id: replace.id,
          spec_revision: openedSpecRevision ?? replace.spec_revision,
          body: {
            wif_config: built.config,
            ...(draft.baseUrlOpen && trimmedBaseUrl
              ? { base_url: trimmedBaseUrl }
              : replace.base_url && !draft.baseUrlOpen
                ? { clear_base_url: true }
                : {}),
            skip_preflight: !preflightSupported || draft.skipPreflight,
          },
        });
        toast.success(`${updated.name} WIF configuration saved`);
        onDone(updated);
        return;
      }

      const created = await createUpstream.mutateAsync({
        name: name.trim(),
        kind: effectiveKind,
        credential_mode: 'wif',
        wif_config: built.config,
        ...(draft.baseUrlOpen && trimmedBaseUrl
          ? { base_url: trimmedBaseUrl }
          : {}),
        ...(effectiveKind === 'vertex_credential'
          ? {
              project_id: projectId.trim(),
              location: location.trim() || 'global',
              express: false,
            }
          : {}),
        skip_preflight: !preflightSupported,
      });
      toast.success(`${created.name} added`);
      onDone(created);
    } catch (err) {
      setError(
        isStaleRevision(err)
          ? STALE_EDITOR_MESSAGE
          : err instanceof Error
            ? err.message
            : 'Could not save WIF configuration.',
      );
    }
  };

  const googleTargetAndLocationFields = (
    <>
      {!isReplace && provider === 'gemini' ? (
        <Field label="Google WIF API target">
          <Select
            aria-label="Google WIF API target"
            value={geminiTargetKind}
            options={[
              { value: 'vertex_credential', label: 'Vertex AI (Cloud)' },
              {
                value: 'gemini_api_key',
                label: 'Gemini Direct API (experimental)',
              },
            ]}
            disabled={busy}
            className="w-full"
            onChange={(next) =>
              handleGeminiTargetKindChange(
                next as 'vertex_credential' | 'gemini_api_key',
              )
            }
          />
        </Field>
      ) : null}

      {!isReplace && effectiveKind === 'vertex_credential' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Project ID">
            <input
              aria-label="Project ID"
              className={INPUT_CLASS}
              value={projectId}
              placeholder="my-gcp-project"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => setProjectId(e.target.value)}
            />
          </Field>
          <Field label="Location">
            <input
              aria-label="Location"
              className={INPUT_CLASS}
              value={location}
              placeholder="global"
              spellCheck={false}
              disabled={busy}
              onChange={(e) => setLocation(e.target.value)}
            />
          </Field>
        </div>
      ) : null}
    </>
  );

  const verificationPanel = preflightSupported ? (
    <div className="flex flex-col gap-3 rounded-sm border border-subtle bg-bg-sub p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="text-body-sm font-medium text-text">
            {isReplace
              ? '3-stage exchange verification'
              : 'Mandatory 3-stage exchange verification'}
          </div>
          <div className="text-caption text-text-muted">
            Validates Stage 1 token mint, Stage 2 federation exchange, and Stage
            3 {PROVIDER_LABELS[effectiveProvider]} probe before{' '}
            {isReplace ? 'saving' : 'creation'}.
          </div>
        </div>
        <Button
          size="sm"
          variant={
            isReplace ? 'secondary' : verifiedOk ? 'secondary' : 'primary'
          }
          iconLeft={<ShieldCheck />}
          loading={verifying}
          disabled={busy && !verifying}
          data-testid="wif-verify-btn"
          onClick={() => void runVerify()}
        >
          {verifying
            ? 'Verifying…'
            : verifiedOk
              ? 'Re-verify exchange'
              : 'Verify exchange'}
        </Button>
      </div>

      {preflightResult ? (
        <WifPreflightStages
          stages={preflightResult.stages}
          verdict={preflightResult.verdict}
          detail={preflightResult.detail}
        />
      ) : null}
    </div>
  ) : (
    <Notice tone="info" role="status">
      Live 3-stage verification is unavailable in split admin-server mode
      because this server runs without the proxy runtime lifecycle. Saving will
      store this WIF configuration unverified (
      <span className="font-mono">skip_preflight: true</span>); send a test
      request through the proxy after saving.
    </Notice>
  );

  if (isReplace) {
    const rail = [
      { title: 'Federation target', hint: 'Bind identity & Stage 2 exchange' },
    ];
    const body = (
      <div className="flex flex-col gap-4">
        <StepHeading
          title={
            replace?.credential_mode === 'wif'
              ? `Edit WIF for ${replace.name}`
              : `Switch ${replace?.name} to WIF`
          }
          subtitle={
            replace?.credential_mode !== 'wif'
              ? 'Switching removes the stored static secret atomically once saved.'
              : 'Update the bound deployment identity or Stage 2 exchange fields.'
          }
        />
        {error ? (
          <Notice tone="danger" role="alert">
            {error}
          </Notice>
        ) : null}
        <WifConfigForm
          kind={effectiveKind}
          draft={draft}
          onChange={setDraft}
          catalog={catalogQ?.data ?? null}
          busy={busy}
        />
        {verificationPanel}
      </div>
    );
    const footer = (
      <>
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant="primary"
          loading={createUpstream.isPending || installWif.isPending}
          data-testid="wif-connect-submit"
          onClick={() => void submit()}
        >
          {busy
            ? 'Saving…'
            : replace?.credential_mode === 'wif'
              ? 'Save changes'
              : 'Switch to WIF'}
        </Button>
      </>
    );
    return { rail, activeIndex: 0, body, footer, busy };
  }

  const rail = [
    {
      title: 'Identity & Setup',
      hint: 'Pick Stage 1 & copy provider fields',
    },
    {
      title: preflightSupported ? 'Bind & Verify' : 'Bind IDs',
      hint: preflightSupported
        ? 'Enter Stage 2 IDs & run 3-stage check'
        : 'Enter Stage 2 federation IDs',
    },
    {
      title: 'Name & Save',
      hint: preflightSupported
        ? 'Confirm verified upstream'
        : 'Save unverified WIF upstream',
    },
  ];
  const activeIndex =
    wizardStep === 'setup' ? 0 : wizardStep === 'verify' ? 1 : 2;
  const identityOptions = compatibleIdentities.map((item) => ({
    value: item.id,
    label: `${item.id} · ${item.label}`,
  }));
  const effectiveAudience =
    draft.audienceOverride.trim() || derivedAudienceFor(draft);

  const body = (
    <div className="flex flex-col gap-4">
      {error ? (
        <Notice tone="danger" role="alert">
          {error}
        </Notice>
      ) : null}

      {wizardStep === 'setup' ? (
        <>
          <StepHeading
            title={`Register trust in ${PROVIDER_LABELS[effectiveProvider]}`}
            subtitle="Copy these values into the provider console, then continue with the generated IDs."
          />

          {provider === 'gemini' ? (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field label="Google WIF API target">
                <Select
                  aria-label="Google WIF API target"
                  value={geminiTargetKind}
                  options={[
                    {
                      value: 'vertex_credential',
                      label: 'Vertex AI (Cloud)',
                    },
                    {
                      value: 'gemini_api_key',
                      label: 'Gemini Direct API (experimental)',
                    },
                  ]}
                  disabled={busy}
                  className="w-full"
                  onChange={(next) =>
                    handleGeminiTargetKindChange(
                      next as 'vertex_credential' | 'gemini_api_key',
                    )
                  }
                />
              </Field>
              <Field label="Google exchange">
                <Select
                  aria-label="Google exchange"
                  value={draft.exchangeKind}
                  options={[
                    {
                      value: 'google_sts',
                      label: 'Google Cloud STS (federated)',
                    },
                    ...(identities.some((i) => i.supports_google_direct)
                      ? [
                          {
                            value: 'google_direct_metadata',
                            label: 'GCP Metadata direct access token',
                          },
                        ]
                      : []),
                  ]}
                  disabled={busy}
                  className="w-full"
                  onChange={(next) => {
                    const exchangeKind = next as WifExchangeKind;
                    const nextCompatible = compatibleIdentitiesFor(
                      identities,
                      effectiveKind,
                      exchangeKind,
                    );
                    setDraft((prev) => ({
                      ...prev,
                      exchangeKind,
                      identityId:
                        nextCompatible.find(
                          (item) => item.id === prev.identityId,
                        )?.id ??
                        nextCompatible[0]?.id ??
                        prev.identityId,
                    }));
                  }}
                />
              </Field>
            </div>
          ) : null}

          {identityOptions.length > 0 ? (
            <Field
              label="Workload identity"
              hint={
                selectedIdentity
                  ? `${selectedIdentity.label} · ${selectedIdentity.target_summary}${
                      selectedIdentity.fixed_audience
                        ? ` · fixed aud ${selectedIdentity.fixed_audience}`
                        : ''
                    }${
                      selectedIdentity.restriction_reason
                        ? ` · ${selectedIdentity.restriction_reason}`
                        : ''
                    }`
                  : undefined
              }
            >
              <Select
                aria-label="Workload identity"
                value={selectedIdentity?.id ?? ''}
                options={identityOptions}
                disabled={busy}
                className="w-full"
                onChange={(next) =>
                  setDraft((prev) => ({ ...prev, identityId: next }))
                }
              />
            </Field>
          ) : (
            <Notice tone="warning">
              {catalogQ?.data && !catalogQ.data.wif_runtime.enabled
                ? 'Server [upstream_wif] is disabled in deployment config.'
                : 'No deployment workload identity supports this provider. Configure [[upstream_wif.identities]] in cc-lb.toml or Helm.'}
            </Notice>
          )}

          {selectedIdentity ? (
            <WifSetupGuide
              identityId={selectedIdentity.id}
              provider={effectiveProvider}
              targetProvider={providerKeyForKind(effectiveKind)}
              exchangeKind={draft.exchangeKind}
              onInspectChange={setInspectResponse}
            />
          ) : null}
        </>
      ) : wizardStep === 'verify' ? (
        <>
          <StepHeading
            title={
              preflightSupported
                ? `Bind ${PROVIDER_LABELS[effectiveProvider]} IDs & verify`
                : `Bind ${PROVIDER_LABELS[effectiveProvider]} IDs`
            }
            subtitle={
              preflightSupported
                ? 'Paste the IDs from the provider console, then run the 3-stage check.'
                : 'Paste the IDs from the provider console, then continue to save.'
            }
          />

          {selectedIdentity ? (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-sm border border-subtle bg-bg-sub px-3 py-2 text-body-sm">
              <div className="min-w-0">
                <span className="font-mono font-medium text-text">
                  {selectedIdentity.id}
                </span>{' '}
                <span className="text-text-muted">
                  · {selectedIdentity.label}
                </span>
              </div>
              <Button
                size="sm"
                disabled={busy}
                onClick={() => setWizardStep('setup')}
              >
                Change identity
              </Button>
            </div>
          ) : null}

          {googleTargetAndLocationFields}

          <WifConfigForm
            kind={effectiveKind}
            draft={draft}
            onChange={setDraft}
            catalog={catalogQ?.data ?? null}
            busy={busy}
            hideIdentitySelector
            enforcePreflight
          />

          {verificationPanel}
        </>
      ) : (
        <>
          <SuccessHeader
            title={
              preflightSupported
                ? 'WIF trust & exchange verified'
                : 'Ready to save WIF upstream'
            }
            subtitle={
              preflightSupported
                ? 'All 3 live checks passed. Name this upstream and save.'
                : 'Live verification is unavailable in split admin-server mode. Name this upstream and save with skip_preflight.'
            }
          />

          <Field label="Name">
            <input
              aria-label="Upstream name"
              className={INPUT_CLASS}
              value={name}
              disabled={busy}
              onChange={(e) => setName(e.target.value)}
            />
          </Field>

          <DetailFacts>
            <DetailFact label="Workload identity">
              <span className="font-mono text-data">
                {selectedIdentity?.id ?? '—'}
              </span>
            </DetailFact>
            <DetailFact label="Provider exchange">
              {draft.exchangeKind}
            </DetailFact>
            <DetailFact label="Effective audience">
              <span className="font-mono text-data break-all">
                {effectiveAudience}
              </span>
            </DetailFact>
            <DetailFact label="Target">
              <span className="font-mono text-data break-all">
                {draft.exchangeKind === 'anthropic_rfc7523'
                  ? `${draft.anthropicFederationRuleId} -> ${draft.anthropicServiceAccountId}`
                  : draft.exchangeKind === 'openai_rfc8693'
                    ? `${draft.openaiIdentityProviderId} -> ${draft.openaiServiceAccountId}`
                    : effectiveKind === 'gemini_api_key'
                      ? `Gemini Direct API · ${
                          draft.exchangeKind === 'google_sts'
                            ? draft.googleWorkloadIdentityProvider
                            : 'GCP Metadata direct'
                        }`
                      : draft.exchangeKind === 'google_sts'
                        ? `${projectId} · ${draft.googleWorkloadIdentityProvider}`
                        : `${projectId} (${location})`}
              </span>
            </DetailFact>
          </DetailFacts>
        </>
      )}
    </div>
  );

  const footer =
    wizardStep === 'setup' ? (
      <>
        {onBackToKind ? (
          <Button className="mr-auto" disabled={busy} onClick={onBackToKind}>
            Back
          </Button>
        ) : null}
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant="primary"
          disabled={!stage1Compatible || busy}
          data-testid="wif-wizard-next"
          onClick={() => {
            setError(null);
            setWizardStep('verify');
          }}
        >
          Next: Paste IDs
        </Button>
      </>
    ) : wizardStep === 'verify' ? (
      <>
        <Button
          className="mr-auto"
          disabled={busy}
          onClick={() => setWizardStep('setup')}
        >
          Back
        </Button>
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant="primary"
          disabled={(preflightSupported && !verifiedOk) || busy}
          data-testid="wif-wizard-next"
          onClick={() => {
            setError(null);
            if (!preflightSupported && !validateStep2Fields()) {
              return;
            }
            setWizardStep('confirm');
          }}
        >
          Next: Confirm
        </Button>
      </>
    ) : (
      <>
        <Button
          className="mr-auto"
          disabled={busy}
          onClick={() => setWizardStep('verify')}
        >
          Back
        </Button>
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant="primary"
          loading={createUpstream.isPending}
          disabled={(preflightSupported && !verifiedOk) || busy}
          data-testid="wif-connect-submit"
          onClick={() => void submit()}
        >
          {createUpstream.isPending ? 'Adding…' : 'Add WIF upstream'}
        </Button>
      </>
    );

  return { rail, activeIndex, body, footer, busy };
}
