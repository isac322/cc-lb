import {
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Loader2,
  Pencil,
} from 'lucide-react';
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  ApiError,
  apiErrorDetail,
  apiErrorWifStages,
  inspectWifStage1,
  type Upstream,
  type UpstreamKind,
  type WifDeploymentIdentity,
  type WifPreflightStagesData,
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
  useUpsertUpstreamCreditGrant,
  useUpstreamCatalog,
} from '../../../lib/queries';
import { useCopyButton } from '../../../lib/useCopyButton';
import {
  buildWifAgentPrompt,
  type ParsedWifHandoff,
  validateWifHandoffPaste,
  type WifPromptIdentityFacts,
} from '../../../lib/wifPrompt';
import { HelpIcon } from '../../ui/HelpIcon';
import {
  Button,
  cx,
  Field,
  INPUT_CLASS,
  Notice,
  SegmentedControl,
  ToggleSwitch,
} from '../../ui/primitives';
import { Select } from '../../ui/Select';
import { isStaleRevision, STALE_EDITOR_MESSAGE } from '../staleRevision';
import {
  buildWifConfig,
  compatibleIdentitiesFor,
  defaultExchangeKindFor,
  initialWifDraft,
  providerKeyForKind,
  WifConfigForm,
  type WifExchangeKind,
  type WifFormDraft,
} from '../WifConfigForm';
import { WifPreflightStages, WifSetupGuide } from '../WifSetupGuide';
import { StepHeading } from './parts';

const EMPTY_IDENTITIES: WifDeploymentIdentity[] = [];

type SetupMode = 'ai' | 'manual';
type ManualStep = 'register' | 'bind';

export interface WifConnectFlow {
  rail: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
  body: ReactNode;
  statusSlot?: ReactNode;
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

function parsedSummaryLine(parsed: ParsedWifHandoff): string {
  switch (parsed.exchange_kind) {
    case 'anthropic_rfc7523':
      return [
        parsed.federation_rule_id,
        parsed.service_account_id,
        parsed.workspace_id,
      ]
        .filter(Boolean)
        .join(' · ');
    case 'openai_rfc8693':
      return [parsed.identity_provider_id, parsed.service_account_id]
        .filter(Boolean)
        .join(' · ');
    case 'google_sts': {
      const providerTail = parsed.workload_identity_provider
        ?.split('/providers/')
        .pop();
      return [parsed.project_id ?? 'Gemini Direct', providerTail]
        .filter(Boolean)
        .join(' · ');
    }
    case 'google_direct_metadata':
      return [
        parsed.project_id ?? 'Gemini Direct',
        parsed.location,
        parsed.quota_project_id,
      ]
        .filter(Boolean)
        .join(' · ');
  }
}

function applyHandoffToDraft(
  prev: WifFormDraft,
  parsed: ParsedWifHandoff,
): WifFormDraft {
  const next: WifFormDraft = {
    ...prev,
    identityId: parsed.identity_id || prev.identityId,
    audienceOverride:
      parsed.audience_override !== undefined
        ? (parsed.audience_override ?? '')
        : prev.audienceOverride,
  };
  switch (parsed.exchange_kind) {
    case 'anthropic_rfc7523':
      next.anthropicFederationRuleId = parsed.federation_rule_id ?? '';
      next.anthropicOrganizationId = parsed.organization_id ?? '';
      next.anthropicServiceAccountId = parsed.service_account_id ?? '';
      next.anthropicWorkspaceId = parsed.workspace_id ?? '';
      break;
    case 'openai_rfc8693':
      next.openaiIdentityProviderId = parsed.identity_provider_id ?? '';
      next.openaiServiceAccountId = parsed.service_account_id ?? '';
      next.openaiSubjectTokenType = parsed.subject_token_type ?? 'jwt';
      break;
    case 'google_sts':
      next.googleWorkloadIdentityProvider =
        parsed.workload_identity_provider ?? '';
      next.googleServiceAccountEmail = parsed.service_account_email ?? '';
      next.googleQuotaProjectId =
        parsed.quota_project_id !== undefined
          ? (parsed.quota_project_id ?? '')
          : prev.googleQuotaProjectId;
      if (parsed.scopes && parsed.scopes.length > 0) {
        next.googleScopes = parsed.scopes.join(', ');
      }
      break;
    case 'google_direct_metadata':
      next.googleDirectQuotaProjectId =
        parsed.quota_project_id !== undefined
          ? (parsed.quota_project_id ?? '')
          : prev.googleDirectQuotaProjectId;
      if (parsed.scopes && parsed.scopes.length > 0) {
        next.googleDirectScopes = parsed.scopes.join(', ');
      }
      break;
  }
  return next;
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
  const upsertCreditGrant = useUpsertUpstreamCreditGrant();
  const { copied: promptCopied, copy: copyPrompt } = useCopyButton();
  const isReplace = replace !== null;

  const [setupMode, setSetupMode] = useState<SetupMode>('ai');
  const [manualStep, setManualStep] = useState<ManualStep>('register');
  const [wantOrgAdmin, setWantOrgAdmin] = useState(false);
  const [promptOpen, setPromptOpen] = useState(false);
  const [handoffRaw, setHandoffRaw] = useState('');
  const [handoffError, setHandoffError] = useState<string | null>(null);
  const [parsedHandoff, setParsedHandoff] = useState<ParsedWifHandoff | null>(
    null,
  );
  const [editingPaste, setEditingPaste] = useState(true);
  const [reviewFieldsOpen, setReviewFieldsOpen] = useState(false);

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
  const targetProvider = providerKeyForKind(effectiveKind);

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
  const [nameConflict, setNameConflict] = useState(false);
  const [submitStages, setSubmitStages] =
    useState<WifPreflightStagesData | null>(null);
  const [submitVerdict, setSubmitVerdict] = useState<
    'failed' | 'unverified' | null
  >(null);
  const [allowUnverifiedArmed, setAllowUnverifiedArmed] = useState(false);
  const [inspectResponse, setInspectResponse] =
    useState<WifStage1InspectResponse | null>(null);
  const nameInputRef = useRef<HTMLInputElement>(null);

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
    setManualStep('register');
    setHandoffRaw('');
    setHandoffError(null);
    setParsedHandoff(null);
    setEditingPaste(true);
    setReviewFieldsOpen(false);
    setWantOrgAdmin(false);
    setError(null);
    setNameConflict(false);
    setSubmitStages(null);
    setSubmitVerdict(null);
    setAllowUnverifiedArmed(false);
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

  // Reset armed allow_unverified and previous submit feedback on any field change.
  const inputFingerprint = useMemo(
    () =>
      JSON.stringify({
        name,
        draft,
        projectId,
        location,
        geminiTargetKind,
        setupMode,
      }),
    [name, draft, projectId, location, geminiTargetKind, setupMode],
  );
  const prevFingerprintRef = useRef(inputFingerprint);
  useEffect(() => {
    if (prevFingerprintRef.current === inputFingerprint) return;
    prevFingerprintRef.current = inputFingerprint;
    setAllowUnverifiedArmed(false);
    setSubmitStages(null);
    setSubmitVerdict(null);
    setError(null);
    setNameConflict(false);
  }, [inputFingerprint]);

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

  // Load live Stage 1 claims in AI mode so the generated prompt uses real issuer/sub/email.
  useEffect(() => {
    if (!enabled || isReplace || setupMode !== 'ai' || !selectedIdentity?.id) {
      return;
    }
    let cancelled = false;
    const controller = new AbortController();
    inspectWifStage1(
      {
        identity_id: selectedIdentity.id,
        provider: targetProvider,
        exchange_kind: draft.exchangeKind,
      },
      { signal: controller.signal },
    )
      .then((res) => {
        if (!cancelled && !controller.signal.aborted) {
          setInspectResponse(res);
        }
      })
      .catch(() => {
        if (!cancelled && !controller.signal.aborted) {
          setInspectResponse(null);
        }
      });
    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [
    enabled,
    isReplace,
    setupMode,
    selectedIdentity?.id,
    targetProvider,
    draft.exchangeKind,
  ]);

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

  const handleHandoffChange = (raw: string) => {
    setHandoffRaw(raw);
    if (!raw.trim()) {
      setHandoffError(null);
      setParsedHandoff(null);
      return;
    }
    const res = validateWifHandoffPaste(
      raw,
      draft.exchangeKind,
      selectedIdentity?.id ?? '',
      effectiveProvider === 'gemini' ? geminiTargetKind : undefined,
    );
    if (!res.ok) {
      setHandoffError(res.reason);
      setParsedHandoff(null);
      return;
    }
    const data = res.data;
    setHandoffError(null);
    setParsedHandoff(data);
    setEditingPaste(false);
    setDraft((prev) => applyHandoffToDraft(prev, data));
    if (data.provider === 'vertex' || data.provider === 'gemini') {
      if (data.target === 'gemini_api_key' || data.provider === 'gemini') {
        setGeminiTargetKind('gemini_api_key');
      } else {
        setGeminiTargetKind('vertex_credential');
        if (data.project_id) setProjectId(data.project_id);
        if (data.location) setLocation(data.location);
      }
    }
  };

  const busy = createUpstream.isPending || installWif.isPending;
  // Default to true while catalog loads so split-mode notice never flashes.
  const splitMode = catalogQ?.data
    ? !catalogQ.data.wif_runtime.preflight_supported
    : false;
  const preflightSupported = !splitMode;
  const stage1Compatible =
    Boolean(selectedIdentity) && inspectResponse?.compatible !== false;

  const activeInspect =
    inspectResponse &&
    inspectResponse.identity_id === selectedIdentity?.id &&
    inspectResponse.provider === targetProvider &&
    inspectResponse.exchange_kind === draft.exchangeKind
      ? inspectResponse
      : null;

  const promptText = useMemo(() => {
    if (!selectedIdentity || isReplace) return '';
    const identityFacts: WifPromptIdentityFacts = {
      id: selectedIdentity.id,
      kind: selectedIdentity.kind,
      issuerUrl:
        activeInspect?.claims?.iss ?? selectedIdentity.issuer_url ?? null,
      subject: activeInspect?.claims?.sub ?? null,
      gsaEmail: activeInspect?.claims?.email ?? null,
      fixedAudience: selectedIdentity.fixed_audience ?? null,
      reachability:
        activeInspect?.issuer_reachability ??
        (selectedIdentity.jwks_public_hint === true
          ? 'public'
          : selectedIdentity.jwks_public_hint === false
            ? 'private'
            : 'unknown'),
    };
    const quotaProject =
      draft.exchangeKind === 'google_direct_metadata'
        ? draft.googleDirectQuotaProjectId.trim()
        : draft.googleQuotaProjectId.trim();
    return buildWifAgentPrompt({
      provider: targetProvider,
      exchangeKind: draft.exchangeKind,
      identity: identityFacts,
      adminOrigin:
        typeof window !== 'undefined' ? window.location.origin : undefined,
      audienceOverride: draft.audienceOverride.trim() || undefined,
      gcpProject: projectId.trim() || undefined,
      quotaProjectId: quotaProject || undefined,
      location: location.trim() || undefined,
      wantUsage: effectiveProvider === 'anthropic' ? wantOrgAdmin : true,
      wantCredits: true,
      splitMode,
    });
  }, [
    selectedIdentity,
    isReplace,
    activeInspect,
    draft.exchangeKind,
    draft.googleDirectQuotaProjectId,
    draft.googleQuotaProjectId,
    draft.audienceOverride,
    targetProvider,
    projectId,
    location,
    effectiveProvider,
    wantOrgAdmin,
    splitMode,
  ]);

  const submit = async () => {
    if (busy) return;
    setError(null);
    setNameConflict(false);
    setSubmitStages(null);
    setSubmitVerdict(null);

    if (!isReplace && !name.trim()) {
      setError('Enter an upstream name.');
      nameInputRef.current?.focus();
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
            allow_unverified: allowUnverifiedArmed,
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
        allow_unverified: allowUnverifiedArmed,
      });
      if (parsedHandoff?.credit_grant) {
        const g = parsedHandoff.credit_grant;
        const trackingStart = g.tracking_start
          ? Math.floor(Date.parse(g.tracking_start) / 1000)
          : undefined;
        const expiresAt = g.expires_at
          ? Math.floor(Date.parse(g.expires_at) / 1000)
          : null;
        try {
          await upsertCreditGrant.mutateAsync({
            id: created.id,
            body: {
              total_amount_usd_micros: Math.round(
                g.total_amount_usd * 1_000_000,
              ),
              baseline_spent_usd_micros: Math.round(
                (g.baseline_spent_usd ?? 0) * 1_000_000,
              ),
              ...(trackingStart && Number.isFinite(trackingStart)
                ? { tracking_start_unix_secs: trackingStart }
                : {}),
              ...(expiresAt !== null && Number.isFinite(expiresAt)
                ? { expires_at_unix_secs: expiresAt }
                : {}),
              ...(g.label ? { label: g.label } : {}),
            },
          });
        } catch (err) {
          toast.error(
            err instanceof Error
              ? `Created ${created.name}, but credit budget failed: ${err.message}`
              : `Created ${created.name}, but credit budget could not be saved.`,
          );
        }
      }
      toast.success(`${created.name} added`);
      onDone(created);
    } catch (err) {
      if (isStaleRevision(err)) {
        setError(STALE_EDITOR_MESSAGE);
        return;
      }
      if (err instanceof ApiError) {
        const detail = apiErrorDetail(err) ?? err.message;
        const stages = apiErrorWifStages(err);
        if (
          err.code === 'upstream_name_conflict' ||
          err.code === 'name_conflict' ||
          err.status === 409
        ) {
          setNameConflict(true);
          setError(detail);
          nameInputRef.current?.focus();
          return;
        }
        if (err.status === 422 && err.code === 'wif_stage3_unverified') {
          setSubmitStages(stages);
          setSubmitVerdict('unverified');
          setAllowUnverifiedArmed(true);
          setError(detail);
          return;
        }
        if (err.code === 'wif_preflight_failed') {
          setSubmitStages(stages);
          setSubmitVerdict('failed');
          setError(detail);
          return;
        }
        setError(detail);
        return;
      }
      setError(
        err instanceof Error
          ? err.message
          : 'Could not save WIF configuration.',
      );
    }
  };

  const statusSlot: ReactNode =
    busy && preflightSupported ? (
      <div
        className="flex items-center gap-2 text-body-sm text-text-muted"
        data-testid="wif-verifying-status"
        aria-live="polite"
      >
        <Loader2
          className="size-3.5 shrink-0 animate-spin"
          aria-hidden="true"
        />
        <span>Verifying Stage 1 · Stage 2 · Stage 3…</span>
      </div>
    ) : submitStages ? (
      <div className="flex flex-col gap-2">
        <WifPreflightStages
          stages={submitStages}
          verdict={submitVerdict === 'unverified' ? 'ok' : 'failed'}
          detail={submitVerdict === 'unverified' ? null : error}
        />
        {submitVerdict === 'unverified' ? (
          <Notice tone="warning" role="status">
            {error
              ? `${error} Review and click again to save anyway.`
              : 'Stage 1 & 2 passed; Stage 3 was unverified. Review and click again to save anyway.'}
          </Notice>
        ) : null}
      </div>
    ) : error ? (
      <Notice tone="danger" role="alert">
        {error}
      </Notice>
    ) : splitMode ? (
      <Notice tone="info" role="status">
        Live 3-stage verification is unavailable in split admin-server mode (
        <span className="font-mono">skip_preflight: true</span>).
      </Notice>
    ) : undefined;

  const googleTargetAndLocationFields = (
    <>
      {!isReplace && provider === 'gemini' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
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
                    nextCompatible.find((item) => item.id === prev.identityId)
                      ?.id ??
                    nextCompatible[0]?.id ??
                    prev.identityId,
                }));
              }}
            />
          </Field>
        </div>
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

  if (isReplace) {
    const rail = [
      { title: 'Federation target', hint: 'Bind identity & verify on save' },
    ];
    const hideIdentity =
      compatibleIdentities.length <= 1 && !draft.legacySubjectSource;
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
              ? 'Switching removes the stored static secret atomically once verified and saved.'
              : 'Update the bound deployment identity or Stage 2 exchange fields.'
          }
        />
        <WifConfigForm
          kind={effectiveKind}
          draft={draft}
          onChange={setDraft}
          catalog={catalogQ?.data ?? null}
          busy={busy}
          hideIdentitySelector={hideIdentity}
        />
      </div>
    );
    const submitLabel = installWif.isPending
      ? 'Verifying & saving…'
      : allowUnverifiedArmed
        ? 'Save anyway (unverified)'
        : replace?.credential_mode === 'wif'
          ? 'Save changes'
          : 'Switch to WIF';
    const footer = (
      <>
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant="primary"
          loading={installWif.isPending}
          disabled={busy}
          data-testid="wif-connect-submit"
          onClick={() => void submit()}
        >
          {submitLabel}
        </Button>
      </>
    );
    return { rail, activeIndex: 0, body, statusSlot, footer, busy };
  }

  const rail =
    setupMode === 'ai'
      ? [
          {
            title: 'Connect with AI',
            hint: 'Copy prompt, paste JSON & save',
          },
        ]
      : [
          {
            title: 'Register trust',
            hint: 'Copy claims into provider console',
          },
          {
            title: 'Bind & save',
            hint: 'Enter IDs, name & verify on save',
          },
        ];
  const activeIndex =
    setupMode === 'ai' ? 0 : manualStep === 'register' ? 0 : 1;

  const identityOptions = compatibleIdentities.map((item) => ({
    value: item.id,
    label: `${item.id} · ${item.label}`,
  }));

  const identitySelector =
    compatibleIdentities.length > 1 ? (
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
    ) : compatibleIdentities.length === 0 ? (
      <Notice tone="warning">
        {catalogQ?.data && !catalogQ.data.wif_runtime.enabled
          ? 'Server [upstream_wif] is disabled in deployment config.'
          : 'No deployment workload identity supports this provider. Configure [[upstream_wif.identities]] in cc-lb.toml or Helm.'}
      </Notice>
    ) : null;

  const nameField = (
    <Field label="Name">
      <input
        ref={nameInputRef}
        aria-label="Upstream name"
        aria-invalid={nameConflict ? true : undefined}
        data-testid="wif-name-input"
        className={cx(
          INPUT_CLASS,
          nameConflict && 'border-danger focus-visible:outline-danger',
        )}
        value={name}
        disabled={busy}
        onChange={(e) => setName(e.target.value)}
      />
    </Field>
  );

  const submitLabel = createUpstream.isPending
    ? 'Verifying & adding…'
    : allowUnverifiedArmed
      ? 'Add anyway (unverified)'
      : 'Add WIF upstream';

  const body = (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <SegmentedControl<SetupMode>
          ariaLabel="Setup method"
          size="sm"
          value={setupMode}
          onChange={(next) => setSetupMode(next)}
          options={[
            { value: 'ai', label: 'With AI agent' },
            { value: 'manual', label: 'Manual' },
          ]}
        />
      </div>

      {setupMode === 'ai' ? (
        <>
          <StepHeading
            title={`Connect ${PROVIDER_LABELS[effectiveProvider]} WIF`}
            subtitle="Copy the prompt into your AI agent, then paste the returned JSON below."
          />

          {provider === 'gemini' ? (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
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

          {identitySelector}

          {selectedIdentity ? (
            <div className="rounded-sm border border-subtle bg-bg-sub">
              <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
                <div className="min-w-0">
                  <span className="text-body-sm font-medium text-text">
                    1. Run prompt in your AI agent
                  </span>{' '}
                  <span className="font-mono text-caption text-text-muted">
                    {selectedIdentity.id}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-expanded={promptOpen}
                    iconLeft={
                      promptOpen ? (
                        <ChevronDown className="size-3.5" />
                      ) : (
                        <ChevronRight className="size-3.5" />
                      )
                    }
                    onClick={() => setPromptOpen((prev) => !prev)}
                  >
                    Preview prompt
                  </Button>
                  <Button
                    size="sm"
                    variant="secondary"
                    data-testid="wif-copy-prompt"
                    iconLeft={
                      promptCopied ? <Check className="text-ok" /> : <Copy />
                    }
                    onClick={() => void copyPrompt(promptText)}
                  >
                    {promptCopied ? 'Copied' : 'Copy prompt'}
                  </Button>
                </div>
              </div>

              {effectiveProvider === 'anthropic' ? (
                <div className="flex items-center border-t border-subtle px-3 py-1.5">
                  <ToggleSwitch
                    variant="compact"
                    size="sm"
                    className="w-full justify-between"
                    checked={wantOrgAdmin}
                    disabled={busy}
                    label="Include org:admin for reported usage"
                    labelHelp={
                      <HelpIcon
                        tone="warn"
                        label="org:admin scope warning"
                        text="Assigns the organization Admin role to the service account so cc-lb can read reported API usage and credit balances. Leave off for serving-only setup."
                      />
                    }
                    onChange={(e) => setWantOrgAdmin(e.target.checked)}
                  />
                </div>
              ) : null}

              {promptOpen ? (
                <pre className="max-h-56 overflow-y-auto whitespace-pre-wrap break-words border-t border-subtle bg-bg p-3 font-mono text-caption text-text">
                  {promptText}
                </pre>
              ) : null}
            </div>
          ) : null}

          <div className="flex flex-col gap-2">
            <span className="text-label text-text">2. Paste handoff JSON</span>
            {parsedHandoff && !editingPaste ? (
              <div
                className="flex flex-wrap items-center justify-between gap-2 rounded-sm border border-subtle bg-bg-sub px-3 py-2"
                data-testid="wif-parsed-bar"
              >
                <div className="flex min-w-0 items-center gap-2 text-body-sm">
                  <Check
                    className="size-3.5 shrink-0 text-ok"
                    aria-hidden="true"
                  />
                  <span className="truncate font-mono text-data text-text">
                    {parsedSummaryLine(parsedHandoff)}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="ghost"
                    aria-expanded={reviewFieldsOpen}
                    onClick={() => setReviewFieldsOpen((prev) => !prev)}
                  >
                    {reviewFieldsOpen ? 'Hide fields' : 'Review fields'}
                  </Button>
                  <Button
                    size="sm"
                    variant="secondary"
                    iconLeft={<Pencil />}
                    disabled={busy}
                    onClick={() => setEditingPaste(true)}
                  >
                    Edit
                  </Button>
                </div>
              </div>
            ) : (
              <textarea
                aria-label="Agent handoff JSON"
                data-testid="wif-handoff-input"
                rows={4}
                className={cx(
                  INPUT_CLASS,
                  'h-auto py-2 font-mono text-caption',
                  handoffError && 'border-danger focus-visible:outline-danger',
                )}
                placeholder='{"schema":"cc-lb.wif.handoff.v1", ...}'
                spellCheck={false}
                disabled={busy}
                value={handoffRaw}
                onChange={(e) => handleHandoffChange(e.target.value)}
              />
            )}
            {handoffError ? (
              <div className="text-caption text-danger-text" role="alert">
                {handoffError}
              </div>
            ) : null}
          </div>

          {reviewFieldsOpen ? (
            <div className="flex flex-col gap-3 rounded-sm border border-subtle bg-bg-sub p-3">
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
              <WifConfigForm
                kind={effectiveKind}
                draft={draft}
                onChange={setDraft}
                catalog={catalogQ?.data ?? null}
                busy={busy}
                hideIdentitySelector
                enforcePreflight
              />
            </div>
          ) : null}

          {nameField}
        </>
      ) : manualStep === 'register' ? (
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

          {identitySelector}

          {selectedIdentity ? (
            <WifSetupGuide
              identityId={selectedIdentity.id}
              provider={effectiveProvider}
              targetProvider={targetProvider}
              exchangeKind={draft.exchangeKind}
              onInspectChange={setInspectResponse}
            />
          ) : null}
        </>
      ) : (
        <>
          <StepHeading
            title={`Bind ${PROVIDER_LABELS[effectiveProvider]} IDs & save`}
            subtitle={
              preflightSupported
                ? 'Paste the IDs from the provider console. Verification runs automatically when you save.'
                : 'Paste the IDs from the provider console and name this upstream.'
            }
          />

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

          {nameField}
        </>
      )}
    </div>
  );

  const footer =
    setupMode === 'manual' && manualStep === 'register' ? (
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
            setManualStep('bind');
          }}
        >
          Next: Bind IDs
        </Button>
      </>
    ) : setupMode === 'manual' ? (
      <>
        <Button
          className="mr-auto"
          disabled={busy}
          onClick={() => setManualStep('register')}
        >
          Back
        </Button>
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant="primary"
          loading={createUpstream.isPending}
          disabled={busy}
          data-testid="wif-connect-submit"
          onClick={() => void submit()}
        >
          {submitLabel}
        </Button>
      </>
    ) : (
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
          loading={createUpstream.isPending}
          disabled={busy || !selectedIdentity}
          data-testid="wif-connect-submit"
          onClick={() => void submit()}
        >
          {submitLabel}
        </Button>
      </>
    );

  return { rail, activeIndex, body, statusSlot, footer, busy };
}
