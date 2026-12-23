import { useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Input } from '@ui-sdk/react/input';
import { Textarea } from '@ui-sdk/react/textarea';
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
  qk,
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
  type WifCreditGrantInput,
  type WifPromptIdentityFacts,
} from '../../../lib/wifPrompt';
import { HelpIcon } from '../../ui/HelpIcon';
import {
  Badge,
  Button,
  cx,
  Field,
  INPUT_CLASS,
  INPUT_SM_CLASS,
  Notice,
  SegmentedControl,
  Skeleton,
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

const DEFAULT_PROVIDER_AUDIENCE: Partial<Record<WifExchangeKind, string>> = {
  anthropic_rfc7523: 'https://api.anthropic.com',
  openai_rfc8693: 'https://api.openai.com/v1',
};

export interface WifConnectFlow {
  rail: ReadonlyArray<{ title: string; hint: string }>;
  activeIndex: number;
  stepKey: string;
  hideRail: boolean;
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
    case 'muse':
      return null;
  }
}

export function targetDisplayLabel(
  provider: ProviderFamily,
  geminiTargetKind?: 'vertex_credential' | 'gemini_api_key',
): string {
  if (provider === 'gemini') {
    return geminiTargetKind === 'gemini_api_key'
      ? 'Gemini Direct'
      : 'Vertex AI';
  }
  return PROVIDER_LABELS[provider];
}

function defaultWifName(
  provider: ProviderFamily,
  geminiTargetKind?: 'vertex_credential' | 'gemini_api_key',
  existingNames?: ReadonlySet<string>,
): string {
  const base = `${targetDisplayLabel(provider, geminiTargetKind)} WIF`;
  if (!existingNames?.has(base)) return base;
  let suffix = 2;
  while (existingNames.has(`${base} ${suffix}`)) {
    suffix += 1;
  }
  return `${base} ${suffix}`;
}

interface ParsedSummaryToken {
  label: string;
  value: string;
}

function parsedSummaryTokens(parsed: ParsedWifHandoff): ParsedSummaryToken[] {
  const tokens: ParsedSummaryToken[] = [];
  const push = (label: string, value: string | null | undefined) => {
    if (value?.trim()) tokens.push({ label, value: value.trim() });
  };
  switch (parsed.exchange_kind) {
    case 'anthropic_rfc7523':
      push('Rule', parsed.federation_rule_id);
      push('SA', parsed.service_account_id);
      push('WS', parsed.workspace_id);
      break;
    case 'openai_rfc8693':
      push('IdP', parsed.identity_provider_id);
      push('SA', parsed.service_account_id);
      push('Org', parsed.openai_org_id);
      push('Project', parsed.project_id);
      break;
    case 'google_sts': {
      const providerTail = parsed.workload_identity_provider
        ?.split('/providers/')
        .pop();
      push('Project', parsed.project_id ?? 'Gemini Direct');
      push('Provider', providerTail);
      break;
    }
    case 'google_direct_metadata':
      push('Project', parsed.project_id ?? 'Gemini Direct');
      push('Location', parsed.location);
      push('Quota', parsed.quota_project_id);
      break;
  }
  return tokens;
}

interface HandoffMismatchSwitch {
  label: string;
  nextGeminiTarget?: 'vertex_credential' | 'gemini_api_key';
  nextExchangeKind?: WifExchangeKind;
}

function detectHandoffMismatchSwitch(
  raw: string,
  effectiveProvider: ProviderFamily,
  currentGeminiTarget: 'vertex_credential' | 'gemini_api_key',
  currentExchangeKind: WifExchangeKind,
): HandoffMismatchSwitch | null {
  if (effectiveProvider !== 'gemini' || !raw.trim()) return null;
  const trimmed = raw.trim();
  const fenceMatch = /```(?:json)?\s*([\s\S]*?)```/i.exec(trimmed);
  const candidate = fenceMatch ? fenceMatch[1].trim() : trimmed;
  let parsed: Record<string, unknown> | null = null;
  try {
    const val: unknown = JSON.parse(candidate);
    if (val && typeof val === 'object' && !Array.isArray(val)) {
      parsed = val as Record<string, unknown>;
    }
  } catch {
    return null;
  }
  if (parsed?.schema !== 'cc-lb.wif.handoff.v1') return null;
  const p = parsed.provider;
  const ex = parsed.exchange_kind;
  const target = parsed.target;
  if (p !== 'vertex' && p !== 'gemini') return null;
  const payloadTarget: 'vertex_credential' | 'gemini_api_key' =
    p === 'gemini' || target === 'gemini_api_key'
      ? 'gemini_api_key'
      : 'vertex_credential';
  const payloadExchange: WifExchangeKind | null =
    ex === 'google_sts' || ex === 'google_direct_metadata' ? ex : null;
  if (
    payloadTarget === currentGeminiTarget &&
    (!payloadExchange || payloadExchange === currentExchangeKind)
  ) {
    return null;
  }
  const targetText =
    payloadTarget === 'gemini_api_key' ? 'Gemini Direct API' : 'Vertex AI';
  const exchangeText =
    payloadExchange === 'google_direct_metadata'
      ? 'GCP Metadata'
      : payloadExchange === 'google_sts'
        ? 'Google STS'
        : null;
  return {
    label:
      payloadTarget !== currentGeminiTarget && exchangeText
        ? `Switch to ${targetText} (${exchangeText})`
        : payloadTarget !== currentGeminiTarget
          ? `Switch to ${targetText}`
          : `Switch to ${exchangeText}`,
    nextGeminiTarget:
      payloadTarget !== currentGeminiTarget ? payloadTarget : undefined,
    nextExchangeKind:
      payloadExchange && payloadExchange !== currentExchangeKind
        ? payloadExchange
        : undefined,
  };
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
      if (parsed.openai_org_id !== undefined) {
        next.openaiOrgId = parsed.openai_org_id ?? '';
      }
      if (parsed.project_id !== undefined) {
        next.openaiProjectId = parsed.project_id ?? '';
      }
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
  const queryClient = useQueryClient();
  const catalogQ = useUpstreamCatalog(enabled);
  const existingNames = useMemo(() => {
    const cached = queryClient.getQueryData<{
      upstreams?: readonly Upstream[];
    }>(qk.upstreams);
    return new Set((cached?.upstreams ?? []).map((item) => item.name));
  }, [queryClient]);
  const createUpstream = useCreateUpstream();
  const installWif = useInstallUpstreamWifCredential();
  const upsertCreditGrant = useUpsertUpstreamCreditGrant();
  const { copied: promptCopied, copy: copyPrompt } = useCopyButton();
  const isReplace = replace !== null;
  const isEditWif = replace !== null && replace.credential_mode === 'wif';
  const isSwitchToWif = replace !== null && replace.credential_mode !== 'wif';
  const needsOnboarding = !isEditWif;

  const [setupMode, setSetupMode] = useState<SetupMode>('ai');
  const [manualGuideOpen, setManualGuideOpen] = useState(true);
  const [wantOrgAdmin, setWantOrgAdmin] = useState(true);
  const [promptOpen, setPromptOpen] = useState(false);
  const [handoffRaw, setHandoffRaw] = useState('');
  const [handoffError, setHandoffError] = useState<string | null>(null);
  const [parsedHandoff, setParsedHandoff] = useState<ParsedWifHandoff | null>(
    null,
  );
  const [lastValidHandoff, setLastValidHandoff] =
    useState<ParsedWifHandoff | null>(null);
  const [lastValidHandoffRaw, setLastValidHandoffRaw] = useState('');
  const [creditGrantDraft, setCreditGrantDraft] =
    useState<WifCreditGrantInput | null>(null);
  const [editingPaste, setEditingPaste] = useState(true);
  const [reviewFieldsOpen, setReviewFieldsOpen] = useState(false);
  const [editStage1Open, setEditStage1Open] = useState(false);
  const [inspectLoading, setInspectLoading] = useState(false);
  const [inspectError, setInspectError] = useState<string | null>(null);
  const [inspectRetryTick, setInspectRetryTick] = useState(0);

  const identities =
    catalogQ?.data?.wif_runtime?.identities ?? EMPTY_IDENTITIES;
  const noIdentitiesConfigured =
    catalogQ?.data?.wif_runtime !== undefined && identities.length === 0;
  const [geminiTargetKind, setGeminiTargetKind] = useState<
    'vertex_credential' | 'gemini_api_key'
  >(() => {
    if (!replace && provider === 'gemini' && initialIdentityId) {
      const match = identities.find((i) => i.id === initialIdentityId);
      if (
        match?.compatible_providers.includes('gemini') &&
        !match.compatible_providers.includes('vertex')
      ) {
        return 'gemini_api_key';
      }
    }
    return 'vertex_credential';
  });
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

  const nameDirtyRef = useRef(false);
  const [name, setName] = useState(() =>
    replace
      ? replace.name
      : defaultWifName(effectiveProvider, geminiTargetKind, existingNames),
  );
  const [projectId, setProjectId] = useState(replace?.vertex?.project_id ?? '');
  const [location, setLocation] = useState(
    replace?.vertex?.location ?? 'global',
  );
  const [draft, setDraft] = useState<WifFormDraft>(() => {
    const base = initialWifDraft(
      effectiveKind,
      replace?.wif_config,
      replace?.base_url,
      identities,
      replace?.vertex?.quota_project_id ?? null,
    );
    if (replace) {
      base.openaiOrgId =
        replace.openai_org_id ?? replace.api_key_access?.openai_org_id ?? '';
      base.openaiProjectId =
        replace.openai_project_id ?? replace.api_key_access?.project_id ?? '';
    }
    if (!replace && initialIdentityId) {
      const match = identities.find((item) => item.id === initialIdentityId);
      if (
        (effectiveKind === 'vertex_credential' ||
          effectiveKind === 'gemini_api_key') &&
        match?.kind === 'gcp_metadata' &&
        match.supports_google_direct
      ) {
        base.exchangeKind = 'google_direct_metadata';
      }
      const compatible = compatibleIdentitiesFor(
        identities,
        effectiveKind,
        base.exchangeKind,
      );
      if (
        identities.length === 0 ||
        compatible.some((item) => item.id === initialIdentityId)
      ) {
        const picked = compatible.find((item) => item.id === initialIdentityId);
        const defaultAud = DEFAULT_PROVIDER_AUDIENCE[base.exchangeKind];
        const seedAud =
          !base.audienceOverride &&
          picked?.fixed_audience &&
          picked.fixed_audience !== defaultAud
            ? picked.fixed_audience
            : base.audienceOverride;
        return {
          ...base,
          identityId: initialIdentityId,
          audienceOverride: seedAud,
        };
      }
    }
    const defaultAud = DEFAULT_PROVIDER_AUDIENCE[base.exchangeKind];
    const initialPicked = identities.find((i) => i.id === base.identityId);
    if (
      !replace &&
      !base.audienceOverride &&
      initialPicked?.fixed_audience &&
      initialPicked.fixed_audience !== defaultAud
    ) {
      base.audienceOverride = initialPicked.fixed_audience;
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
    nameDirtyRef.current = false;
    setName(defaultWifName(provider, geminiTargetKind, existingNames));
    setManualGuideOpen(true);
    setHandoffRaw('');
    setHandoffError(null);
    setParsedHandoff(null);
    setLastValidHandoff(null);
    setLastValidHandoffRaw('');
    setCreditGrantDraft(null);
    setEditingPaste(true);
    setReviewFieldsOpen(false);
    setWantOrgAdmin(true);
    setError(null);
    setNameConflict(false);
    setSubmitStages(null);
    setSubmitVerdict(null);
    setAllowUnverifiedArmed(false);
  }, [
    existingNames,
    geminiTargetKind,
    identities,
    initialIdentityId,
    isReplace,
    provider,
  ]);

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
      const nextIdentityId = keepExistingId
        ? prev.identityId
        : (matchedInitial ?? exchangeCompatible[0]?.id ?? base.identityId);
      const nextPicked = exchangeCompatible.find(
        (item) => item.id === nextIdentityId,
      );
      const defaultAud = DEFAULT_PROVIDER_AUDIENCE[nextExchangeKind];
      const nextAudience =
        !isReplace &&
        !prev.audienceOverride &&
        nextPicked?.fixed_audience &&
        nextPicked.fixed_audience !== defaultAud
          ? nextPicked.fixed_audience
          : prev.audienceOverride;
      const gcpMetadataDirect =
        !isReplace &&
        (effectiveKind === 'vertex_credential' ||
          effectiveKind === 'gemini_api_key') &&
        nextPicked?.kind === 'gcp_metadata' &&
        nextPicked.supports_google_direct;
      return {
        ...prev,
        exchangeKind: gcpMetadataDirect
          ? 'google_direct_metadata'
          : nextExchangeKind,
        identityId: nextIdentityId,
        audienceOverride: nextAudience,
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

  const clearHandoffState = () => {
    setHandoffRaw('');
    setHandoffError(null);
    setParsedHandoff(null);
    setLastValidHandoff(null);
    setLastValidHandoffRaw('');
    setCreditGrantDraft(null);
    setEditingPaste(true);
    setReviewFieldsOpen(false);
  };

  // Seed default collision-free name once upstreams list hydrates if untouched.
  const prevUpstreamsReadyRef = useRef(existingNames.size > 0);
  useEffect(() => {
    if (isReplace || nameDirtyRef.current) return;
    if (existingNames.size === 0 || prevUpstreamsReadyRef.current) return;
    prevUpstreamsReadyRef.current = true;
    setName(defaultWifName(effectiveProvider, geminiTargetKind, existingNames));
  }, [effectiveProvider, existingNames, geminiTargetKind, isReplace]);

  // Reset manual guide disclosure whenever the WIF panel re-opens.
  const prevEnabledRef = useRef(enabled);
  useEffect(() => {
    if (enabled && !prevEnabledRef.current) {
      setManualGuideOpen(true);
    }
    prevEnabledRef.current = enabled;
  }, [enabled]);

  // Align Gemini target kind once catalog loads for a Gemini-only identity.
  useEffect(() => {
    if (isReplace || provider !== 'gemini' || !initialIdentityId) return;
    const match = identities.find((i) => i.id === initialIdentityId);
    if (
      match?.compatible_providers.includes('gemini') &&
      !match.compatible_providers.includes('vertex') &&
      geminiTargetKind !== 'gemini_api_key'
    ) {
      setGeminiTargetKind('gemini_api_key');
    }
  }, [geminiTargetKind, identities, initialIdentityId, isReplace, provider]);

  // Load live Stage 1 claims in AI mode (for New WIF & Switch to WIF) or when Edit expands Stage 1.
  useEffect(() => {
    void inspectRetryTick;
    const shouldInspect =
      enabled &&
      Boolean(selectedIdentity?.id) &&
      ((needsOnboarding && setupMode === 'ai') ||
        (isEditWif && editStage1Open));
    if (!shouldInspect || !selectedIdentity?.id) {
      setInspectLoading(false);
      setInspectError(null);
      return;
    }
    let cancelled = false;
    setInspectLoading(true);
    setInspectError(null);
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
          setInspectError(null);
          setInspectLoading(false);
        }
      })
      .catch((err) => {
        if (!cancelled && !controller.signal.aborted) {
          setInspectResponse(null);
          setInspectError(
            err instanceof Error
              ? err.message
              : 'Could not load Stage 1 identity claims.',
          );
          setInspectLoading(false);
        }
      });
    return () => {
      cancelled = true;
      controller.abort();
    };
  }, [
    enabled,
    needsOnboarding,
    isEditWif,
    editStage1Open,
    setupMode,
    selectedIdentity?.id,
    targetProvider,
    draft.exchangeKind,
    inspectRetryTick,
  ]);

  const handleGeminiTargetKindChange = (
    nextTarget: 'vertex_credential' | 'gemini_api_key',
  ) => {
    setGeminiTargetKind(nextTarget);
    if (!isReplace && !nameDirtyRef.current) {
      setName(defaultWifName('gemini', nextTarget, existingNames));
    }
    clearHandoffState();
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

  const applyValidatedHandoff = (
    raw: string,
    options?: {
      collapse?: boolean;
      overrideTarget?: 'vertex_credential' | 'gemini_api_key';
      overrideExchange?: WifExchangeKind;
    },
  ): boolean => {
    const targetExchange = options?.overrideExchange ?? draft.exchangeKind;
    const targetGemini = options?.overrideTarget ?? geminiTargetKind;
    const res = validateWifHandoffPaste(
      raw,
      targetExchange,
      selectedIdentity?.id ?? '',
      effectiveProvider === 'gemini' ? targetGemini : undefined,
    );
    if (!res.ok) {
      setHandoffError(res.reason);
      return false;
    }
    const data = res.data;
    setHandoffError(null);
    setParsedHandoff(data);
    setLastValidHandoff(data);
    setLastValidHandoffRaw(raw);
    setCreditGrantDraft(data.credit_grant ?? null);
    if (options?.collapse) {
      setEditingPaste(false);
    }
    setDraft((prev) => {
      const next = applyHandoffToDraft(prev, data);
      if (options?.overrideExchange) {
        next.exchangeKind = options.overrideExchange;
      }
      return next;
    });
    if (data.provider === 'vertex' || data.provider === 'gemini') {
      if (data.target === 'gemini_api_key' || data.provider === 'gemini') {
        setGeminiTargetKind('gemini_api_key');
        if (!isReplace && !nameDirtyRef.current) {
          setName(defaultWifName('gemini', 'gemini_api_key', existingNames));
        }
      } else {
        setGeminiTargetKind('vertex_credential');
        if (!isReplace && !nameDirtyRef.current) {
          setName(defaultWifName('gemini', 'vertex_credential', existingNames));
        }
        if (data.project_id) setProjectId(data.project_id);
        if (data.location) setLocation(data.location);
      }
    }
    return true;
  };

  const handleHandoffChange = (raw: string) => {
    setHandoffRaw(raw);
    if (!raw.trim()) {
      setHandoffError(null);
      if (!lastValidHandoff) {
        setParsedHandoff(null);
      }
      return;
    }
    if (editingPaste && lastValidHandoff) {
      const res = validateWifHandoffPaste(
        raw,
        draft.exchangeKind,
        selectedIdentity?.id ?? '',
        effectiveProvider === 'gemini' ? geminiTargetKind : undefined,
      );
      setHandoffError(res.ok ? null : res.reason);
      return;
    }
    const ok = applyValidatedHandoff(raw, { collapse: false });
    if (!ok && !lastValidHandoff) {
      setParsedHandoff(null);
    }
  };

  const handleHandoffPaste = (pasted: string) => {
    setHandoffRaw(pasted);
    if (!pasted.trim()) return;
    applyValidatedHandoff(pasted, { collapse: true });
  };

  const busy =
    createUpstream.isPending ||
    installWif.isPending ||
    upsertCreditGrant.isPending;
  // Default to true while catalog loads so split-mode notice never flashes.
  const splitMode = catalogQ?.data?.wif_runtime
    ? !catalogQ.data.wif_runtime.preflight_supported
    : false;
  const preflightSupported = !splitMode;
  const activeInspect =
    inspectResponse &&
    inspectResponse.identity_id === selectedIdentity?.id &&
    inspectResponse.provider === targetProvider &&
    inspectResponse.exchange_kind === draft.exchangeKind
      ? inspectResponse
      : null;
  const stage1Compatible =
    Boolean(selectedIdentity) && activeInspect?.compatible !== false;

  const inferredGcpProject = (() => {
    const explicit = projectId.trim();
    if (explicit) return explicit;
    if (activeInspect?.claims?.google_project_id) {
      return activeInspect.claims.google_project_id;
    }
    const email = activeInspect?.claims?.email ?? '';
    const m = /@([^.]+)\.iam\.gserviceaccount\.com$/.exec(email);
    return m ? m[1] : undefined;
  })();

  const promptText = useMemo(() => {
    if (!selectedIdentity || isEditWif) return '';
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
      gcpProject: inferredGcpProject,
      quotaProjectId: quotaProject || undefined,
      location: location.trim() || undefined,
      wantUsage: effectiveProvider === 'anthropic' ? wantOrgAdmin : true,
      wantCredits: true,
      splitMode,
    });
  }, [
    selectedIdentity,
    isEditWif,
    activeInspect,
    draft.exchangeKind,
    draft.googleDirectQuotaProjectId,
    draft.googleQuotaProjectId,
    draft.audienceOverride,
    targetProvider,
    inferredGcpProject,
    location,
    effectiveProvider,
    wantOrgAdmin,
    splitMode,
  ]);

  const saveCreditGrantIfPresent = async (
    upstreamId: string,
    labelName: string,
  ) => {
    if (!creditGrantDraft) return;
    const g = creditGrantDraft;
    const trackingStart = g.tracking_start
      ? Math.floor(Date.parse(g.tracking_start) / 1000)
      : undefined;
    const expiresAt = g.expires_at
      ? Math.floor(Date.parse(g.expires_at) / 1000)
      : null;
    try {
      await upsertCreditGrant.mutateAsync({
        id: upstreamId,
        body: {
          total_amount_usd_micros: Math.round(g.total_amount_usd * 1_000_000),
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
          ? `Saved ${labelName}, but credit budget failed: ${err.message}`
          : `Saved ${labelName}, but credit budget could not be saved.`,
      );
    }
  };

  const submit = async (forceAllowUnverified?: boolean) => {
    if (busy) return;
    setError(null);
    setNameConflict(false);
    setSubmitStages(null);
    setSubmitVerdict(null);
    const useAllowUnverified = forceAllowUnverified ?? allowUnverifiedArmed;

    if (!isReplace && !name.trim()) {
      setError('Enter an upstream name.');
      nameInputRef.current?.focus();
      return;
    }
    if (
      effectiveKind === 'vertex_credential' &&
      (!isEditWif || projectId.trim() || location.trim())
    ) {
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
      if (needsOnboarding && setupMode === 'ai' && parsedHandoff) {
        setReviewFieldsOpen(true);
      }
      return;
    }

    const trimmedBaseUrl = draft.baseUrl.trim();
    const trimmedOpenaiOrg = draft.openaiOrgId.trim();
    const trimmedOpenaiProject = draft.openaiProjectId.trim();
    try {
      if (isReplace && replace) {
        const rev = openedSpecRevision ?? replace.spec_revision;
        const vertexChanged =
          effectiveKind === 'vertex_credential' &&
          (projectId.trim() !== (replace.vertex?.project_id ?? '') ||
            location.trim() !== (replace.vertex?.location ?? ''));
        const updated = await installWif.mutateAsync({
          id: replace.id,
          spec_revision: rev,
          body: {
            wif_config: built.config,
            ...(vertexChanged
              ? {
                  vertex_project_id: projectId.trim(),
                  vertex_location: location.trim() || 'global',
                }
              : {}),
            ...(draft.baseUrlOpen && trimmedBaseUrl
              ? { base_url: trimmedBaseUrl }
              : replace.base_url && !draft.baseUrlOpen
                ? { clear_base_url: true }
                : {}),
            ...(effectiveKind === 'openai_api_key'
              ? {
                  ...(trimmedOpenaiOrg
                    ? { openai_org_id: trimmedOpenaiOrg }
                    : replace.openai_org_id
                      ? { clear_openai_org_id: true }
                      : {}),
                  ...(trimmedOpenaiProject
                    ? { project_id: trimmedOpenaiProject }
                    : replace.openai_project_id
                      ? { clear_project_id: true }
                      : {}),
                }
              : {}),
            skip_preflight: !preflightSupported || draft.skipPreflight,
            allow_unverified: useAllowUnverified,
          },
        });
        await saveCreditGrantIfPresent(updated.id, updated.name);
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
        ...(effectiveKind === 'openai_api_key'
          ? {
              ...(trimmedOpenaiOrg ? { openai_org_id: trimmedOpenaiOrg } : {}),
              ...(trimmedOpenaiProject
                ? { project_id: trimmedOpenaiProject }
                : {}),
            }
          : {}),
        skip_preflight: !preflightSupported,
        allow_unverified: useAllowUnverified,
      });
      await saveCreditGrantIfPresent(created.id, created.name);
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
          if (needsOnboarding && setupMode === 'ai') {
            setReviewFieldsOpen(true);
          }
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

  const effectivePreflightActive =
    preflightSupported && !(isEditWif && draft.skipPreflight);

  const statusSlot: ReactNode =
    busy && effectivePreflightActive ? (
      <div
        className="flex items-center gap-2 text-body-sm text-text-muted"
        data-testid="wif-verifying-status"
        aria-live="polite"
      >
        <Loader2
          className="size-3.5 shrink-0 animate-spin"
          aria-hidden="true"
        />
        <span>Checking workload token · provider exchange · API probe…</span>
      </div>
    ) : busy ? (
      <div
        className="flex items-center gap-2 text-body-sm text-text-muted"
        aria-live="polite"
      >
        <Loader2
          className="size-3.5 shrink-0 animate-spin"
          aria-hidden="true"
        />
        <span>Saving WIF configuration…</span>
      </div>
    ) : submitStages ? (
      <div className="flex flex-col gap-2">
        <WifPreflightStages
          stages={submitStages}
          verdict={submitVerdict === 'unverified' ? 'ok' : 'failed'}
          detail={submitVerdict === 'unverified' ? null : error}
        />
        {submitVerdict === 'unverified' ? (
          <Notice
            tone="warning"
            role="status"
            action={
              <Button
                size="sm"
                variant="secondary"
                disabled={busy}
                data-testid="wif-save-unverified"
                onClick={() => void submit(true)}
              >
                Save unverified
              </Button>
            }
          >
            {error ||
              'Workload token and provider exchange passed, but the API probe could not be verified.'}
          </Notice>
        ) : null}
      </div>
    ) : submitVerdict === 'unverified' ? (
      <Notice
        tone="warning"
        role="status"
        action={
          <Button
            size="sm"
            variant="secondary"
            disabled={busy}
            data-testid="wif-save-unverified"
            onClick={() => void submit(true)}
          >
            Save unverified
          </Button>
        }
      >
        {error ||
          'The API probe could not be verified. You can retry or save unverified.'}
      </Notice>
    ) : error && !nameConflict ? (
      <Notice tone="danger" role="alert">
        {error}
      </Notice>
    ) : splitMode ? (
      <Notice tone="info" role="status">
        Live 3-stage verification is unavailable in split admin-server mode (
        <code className="rounded-xs bg-overlay-3 px-1 py-0.5 font-mono text-data">
          skip_preflight: true
        </code>
        ).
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
                clearHandoffState();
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

      {effectiveKind === 'vertex_credential' ? (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label="Project ID">
            <Input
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
            <Input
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

  const identityOptions = compatibleIdentities.map((item) => ({
    value: item.id,
    label: `${item.id} · ${item.label}`,
  }));

  const identitySelector =
    !catalogQ?.data && catalogQ?.isPending ? (
      <Skeleton className="h-9 w-full" />
    ) : compatibleIdentities.length > 1 ? (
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
          onChange={(next) => {
            clearHandoffState();
            const picked = compatibleIdentities.find((i) => i.id === next);
            const defaultAud = DEFAULT_PROVIDER_AUDIENCE[draft.exchangeKind];
            setDraft((prev) => ({
              ...prev,
              identityId: next,
              audienceOverride:
                !isReplace &&
                picked?.fixed_audience &&
                picked.fixed_audience !== defaultAud
                  ? picked.fixed_audience
                  : '',
            }));
          }}
        />
      </Field>
    ) : compatibleIdentities.length === 0 ? (
      <Notice tone="warning" role="status">
        {catalogQ?.data?.wif_runtime && !catalogQ.data.wif_runtime.enabled ? (
          <>
            Server{' '}
            <code className="rounded-xs bg-overlay-3 px-1 py-0.5 font-mono text-data">
              [upstream_wif]
            </code>{' '}
            is disabled in deployment config.
          </>
        ) : (
          <>
            No deployment workload identity supports this provider. Configure{' '}
            <code className="rounded-xs bg-overlay-3 px-1 py-0.5 font-mono text-data">
              [[upstream_wif.identities]]
            </code>{' '}
            in <span className="font-mono">cc-lb.toml</span> or Helm, then check{' '}
            <Link
              to="/settings"
              search={{ category: undefined, field: undefined, q: undefined }}
              hash="workload-identities"
              className="underline underline-offset-2 text-accent-text hover:text-text"
            >
              Settings → Workload identities
            </Link>
            .
          </>
        )}
      </Notice>
    ) : null;

  const googleExchangeField = (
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
          clearHandoffState();
          const nextCompatible = compatibleIdentitiesFor(
            identities,
            effectiveKind,
            exchangeKind,
          );
          setDraft((prev) => ({
            ...prev,
            exchangeKind,
            identityId:
              nextCompatible.find((item) => item.id === prev.identityId)?.id ??
              nextCompatible[0]?.id ??
              prev.identityId,
          }));
        }}
      />
    </Field>
  );

  const displayTarget = targetDisplayLabel(effectiveProvider, geminiTargetKind);
  const creditGrantEditor = creditGrantDraft ? (
    <div className="well flex flex-col gap-2.5 p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-label text-text">Credit grant (optional)</span>
        <Button
          size="sm"
          variant="ghost"
          disabled={busy}
          onClick={() => setCreditGrantDraft(null)}
        >
          Remove credit grant
        </Button>
      </div>
      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
        <Field label="Total USD">
          <Input
            aria-label="Credit grant total USD"
            type="number"
            step="0.01"
            min="0"
            className={INPUT_SM_CLASS}
            disabled={busy}
            value={String(creditGrantDraft.total_amount_usd)}
            onChange={(e) =>
              setCreditGrantDraft((prev) =>
                prev
                  ? {
                      ...prev,
                      total_amount_usd: Number(e.target.value) || 0,
                    }
                  : prev,
              )
            }
          />
        </Field>
        <Field label="Baseline spent USD">
          <Input
            aria-label="Credit grant baseline spent USD"
            type="number"
            step="0.01"
            min="0"
            className={INPUT_SM_CLASS}
            disabled={busy}
            value={String(creditGrantDraft.baseline_spent_usd ?? 0)}
            onChange={(e) =>
              setCreditGrantDraft((prev) =>
                prev
                  ? {
                      ...prev,
                      baseline_spent_usd: Number(e.target.value) || 0,
                    }
                  : prev,
              )
            }
          />
        </Field>
        <Field label="Tracking start">
          <Input
            aria-label="Credit grant tracking start"
            type="date"
            className={INPUT_SM_CLASS}
            disabled={busy}
            value={creditGrantDraft.tracking_start ?? ''}
            onChange={(e) =>
              setCreditGrantDraft((prev) =>
                prev
                  ? { ...prev, tracking_start: e.target.value || null }
                  : prev,
              )
            }
          />
        </Field>
        <Field label="Expires at">
          <Input
            aria-label="Credit grant expires at"
            type="date"
            className={INPUT_SM_CLASS}
            disabled={busy}
            value={creditGrantDraft.expires_at ?? ''}
            onChange={(e) =>
              setCreditGrantDraft((prev) =>
                prev ? { ...prev, expires_at: e.target.value || null } : prev,
              )
            }
          />
        </Field>
      </div>
      <Field label="Label">
        <Input
          aria-label="Credit grant label"
          className={INPUT_SM_CLASS}
          disabled={busy}
          value={creditGrantDraft.label ?? ''}
          placeholder="e.g. Monthly subscription credit"
          onChange={(e) =>
            setCreditGrantDraft((prev) =>
              prev ? { ...prev, label: e.target.value || null } : prev,
            )
          }
        />
      </Field>
    </div>
  ) : null;

  if (isEditWif) {
    const rail = [{ title: 'Edit WIF', hint: 'Bound identity & exchange' }];
    const noCompatibleIdentity =
      compatibleIdentities.length === 0 && !draft.legacySubjectSource;
    const hideIdentity =
      compatibleIdentities.length <= 1 && !draft.legacySubjectSource;
    const boundSummary = selectedIdentity
      ? `${selectedIdentity.id} · ${selectedIdentity.label} (${selectedIdentity.target_summary})`
      : draft.identityId.trim()
        ? draft.identityId.trim()
        : null;
    const body = (
      <div className="flex flex-col gap-4">
        {hideIdentity && boundSummary ? (
          <div className="well flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-body-sm">
            <span className="text-text-faint">Workload identity</span>
            <span className="break-all font-mono text-data text-text">
              {boundSummary}
            </span>
          </div>
        ) : null}
        {effectiveKind === 'vertex_credential' ? (
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <Field label="Project ID">
              <Input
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
              <Input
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
        {effectiveProvider === 'gemini' ? googleExchangeField : null}
        <WifConfigForm
          kind={effectiveKind}
          draft={draft}
          onChange={setDraft}
          catalog={catalogQ?.data ?? null}
          busy={busy}
          hideIdentitySelector={hideIdentity}
          hideGoogleExchangeSelector
          showAnthropicQuickFill={false}
        />
        {selectedIdentity ? (
          <div className="well">
            <SdkButton
              type="button"
              className="flex w-full max-md:min-h-10 items-center justify-between gap-2 px-3 py-2 text-left text-body-sm font-medium text-text-muted transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
              aria-expanded={editStage1Open}
              onClick={() => setEditStage1Open((prev) => !prev)}
            >
              <span className="inline-flex items-center gap-1.5">
                {editStage1Open ? (
                  <ChevronDown className="size-3.5" aria-hidden="true" />
                ) : (
                  <ChevronRight className="size-3.5" aria-hidden="true" />
                )}
                <span>Workload identity claims &amp; trust setup</span>
              </span>
              <span className="font-mono text-caption text-text-faint">
                {selectedIdentity.id}
              </span>
            </SdkButton>
            {editStage1Open ? (
              <div className="border-t border-subtle p-3">
                <WifSetupGuide
                  identityId={selectedIdentity.id}
                  provider={effectiveProvider}
                  targetProvider={targetProvider}
                  exchangeKind={draft.exchangeKind}
                  displayLabel={displayTarget}
                  onInspectChange={setInspectResponse}
                />
              </div>
            ) : null}
          </div>
        ) : null}
      </div>
    );
    const submitLabel = busy
      ? effectivePreflightActive
        ? 'Saving…'
        : 'Saving…'
      : submitVerdict === 'unverified'
        ? 'Re-verify & save'
        : draft.skipPreflight && preflightSupported
          ? 'Save unverified'
          : 'Save changes';
    const footer = (
      <>
        <Button disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          variant="primary"
          loading={busy}
          disabled={busy || noCompatibleIdentity}
          data-testid="wif-connect-submit"
          onClick={() => void submit(false)}
        >
          {submitLabel}
        </Button>
      </>
    );
    return {
      rail,
      activeIndex: 0,
      stepKey: 'edit',
      hideRail: true,
      body,
      statusSlot,
      footer,
      busy,
    };
  }

  const rail = [
    {
      title: isSwitchToWif
        ? 'Switch to WIF'
        : setupMode === 'ai'
          ? 'Connect with AI'
          : 'Manual setup',
      hint:
        setupMode === 'ai'
          ? 'Copy prompt, paste JSON & save'
          : 'Register trust & bind IDs',
    },
  ];
  const activeIndex = 0;

  const nameField = isSwitchToWif ? null : (
    <Field
      label="Upstream name"
      error={nameConflict ? (error ?? 'Name already exists.') : undefined}
    >
      <Input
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
        onChange={(e) => {
          nameDirtyRef.current = true;
          setName(e.target.value);
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !busy && name.trim()) {
            e.preventDefault();
            void submit(false);
          }
        }}
      />
    </Field>
  );

  const submitLabel = busy
    ? effectivePreflightActive
      ? isSwitchToWif
        ? 'Switching…'
        : 'Adding…'
      : 'Saving…'
    : submitVerdict === 'unverified'
      ? 'Re-verify & save'
      : isSwitchToWif
        ? 'Switch to WIF'
        : 'Add WIF';

  const showPrePasteAzureAudience =
    selectedIdentity?.kind === 'azure_imds' && !selectedIdentity.fixed_audience;

  const inspectBlockingPrompt =
    !splitMode && (Boolean(inspectError) || inspectLoading);
  const hasPendingHandoffEdit = Boolean(
    editingPaste &&
      lastValidHandoff &&
      (handoffRaw !== lastValidHandoffRaw || handoffError),
  );
  const aiSubmitBlocked =
    setupMode === 'ai' &&
    (!parsedHandoff || !stage1Compatible || hasPendingHandoffEdit);
  const manualSubmitBlocked = setupMode === 'manual' && !stage1Compatible;
  const mismatchSwitch = handoffError
    ? detectHandoffMismatchSwitch(
        handoffRaw,
        effectiveProvider,
        geminiTargetKind,
        draft.exchangeKind,
      )
    : null;

  const body = (
    <div className="flex flex-col gap-4">
      {noIdentitiesConfigured ? (
        <>
          <StepHeading
            title={
              isSwitchToWif
                ? `Switch ${replace?.name} to WIF`
                : `Connect ${displayTarget} WIF`
            }
            subtitle="Configure a deployment workload identity before adding a WIF upstream."
          />
          {identitySelector}
        </>
      ) : (
        <>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <SegmentedControl<SetupMode>
              ariaLabel="Setup method"
              size="sm"
              value={setupMode}
              onChange={(next) => {
                if (next === setupMode) return;
                setSetupMode(next);
              }}
              options={[
                { value: 'ai', label: 'With AI agent' },
                { value: 'manual', label: 'Manual' },
              ]}
            />
          </div>

          {setupMode === 'ai' ? (
            <>
              <StepHeading
                title={
                  isSwitchToWif
                    ? `Switch ${replace?.name} to WIF`
                    : `Connect ${displayTarget} WIF`
                }
                subtitle={
                  isSwitchToWif
                    ? 'Copy the prompt, then paste the returned JSON below.'
                    : 'Copy the prompt into your AI agent, then paste the returned JSON below.'
                }
              />

              {!isReplace && provider === 'gemini' ? (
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
                  {googleExchangeField}
                </div>
              ) : isSwitchToWif && effectiveProvider === 'gemini' ? (
                googleExchangeField
              ) : null}

              {identitySelector}

              {inspectError && !splitMode ? (
                <Notice
                  tone="danger"
                  role="alert"
                  action={
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => setInspectRetryTick((t) => t + 1)}
                    >
                      Retry
                    </Button>
                  }
                >
                  Could not load workload identity claims: {inspectError}
                </Notice>
              ) : null}
              {activeInspect &&
              !activeInspect.probe_ok &&
              activeInspect.probe_error ? (
                <Notice tone="warning" role="status">
                  Live claim lookup unavailable ({activeInspect.probe_error}).
                  Prompt uses deployment config defaults.
                </Notice>
              ) : null}
              {activeInspect?.incompatibility_reason ? (
                <Notice tone="danger" role="alert">
                  {activeInspect.incompatibility_reason}
                </Notice>
              ) : null}
              {activeInspect?.warnings?.map((warning, idx) => (
                <Notice key={`${warning}:${idx}`} tone="warning" role="status">
                  {warning}
                </Notice>
              ))}

              {showPrePasteAzureAudience ? (
                <Field
                  label="Expected audience"
                  hint="Set the Entra Application ID URI before copying the prompt so the agent uses the matching audience."
                >
                  <Input
                    aria-label="Expected audience"
                    className={INPUT_CLASS}
                    value={draft.audienceOverride}
                    placeholder="api://<AZURE_APP_ID>"
                    spellCheck={false}
                    disabled={busy}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        audienceOverride: e.target.value,
                      }))
                    }
                  />
                </Field>
              ) : null}

              {selectedIdentity ? (
                <div className="well">
                  <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
                    <div className="flex min-w-0 items-center gap-2">
                      <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-subtle-strong bg-bg text-caption font-medium tabular-nums text-text">
                        1
                      </span>
                      <span className="text-body-sm font-medium text-text">
                        Run prompt in your AI agent
                      </span>
                      <Badge tone="neutral">{selectedIdentity.id}</Badge>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <Button
                        size="sm"
                        variant="ghost"
                        className="max-md:min-h-10"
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
                        variant={parsedHandoff ? 'secondary' : 'primary'}
                        data-testid="wif-copy-prompt"
                        disabled={
                          busy || inspectBlockingPrompt || !stage1Compatible
                        }
                        loading={inspectLoading && !splitMode}
                        iconLeft={
                          promptCopied ? (
                            <Check className="text-traffic-success-text" />
                          ) : (
                            <Copy />
                          )
                        }
                        onClick={() => void copyPrompt(promptText)}
                      >
                        {inspectLoading && !splitMode
                          ? 'Loading claims…'
                          : promptCopied
                            ? 'Copied'
                            : 'Copy prompt'}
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
                            text="Anthropic has no read-only usage scope. org:admin grants full organization and key management to the service account. Leave off for serving-only setup."
                          />
                        }
                        onChange={(e) => setWantOrgAdmin(e.target.checked)}
                      />
                    </div>
                  ) : null}

                  {promptOpen ? (
                    <pre className="max-h-40 overflow-y-auto whitespace-pre-wrap break-words border-t border-subtle bg-bg p-3 font-mono text-caption text-text">
                      {promptText}
                    </pre>
                  ) : null}
                </div>
              ) : null}

              <div className="flex flex-col gap-2">
                <div className="flex items-center gap-2">
                  <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-subtle-strong bg-bg text-caption font-medium tabular-nums text-text">
                    2
                  </span>
                  <span className="text-label text-text">
                    Paste handoff JSON
                  </span>
                </div>
                {parsedHandoff && !editingPaste ? (
                  <div
                    className="well flex flex-wrap items-center justify-between gap-2 px-3 py-2"
                    data-testid="wif-parsed-bar"
                  >
                    <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-body-sm">
                      <Check
                        className="size-3.5 shrink-0 text-traffic-success-text"
                        aria-hidden="true"
                      />
                      {parsedSummaryTokens(parsedHandoff).map((token) => (
                        <span
                          key={`${token.label}:${token.value}`}
                          title={token.value}
                          className="inline-flex max-w-[14rem] items-center gap-1 rounded-xs bg-bg px-1.5 py-0.5 text-caption"
                        >
                          <span className="text-text-faint">{token.label}</span>
                          <span className="truncate font-mono text-data text-text">
                            {token.value}
                          </span>
                        </span>
                      ))}
                      {creditGrantDraft ? (
                        <span className="shrink-0 rounded-xs bg-bg px-1.5 py-0.5 font-mono text-caption text-text-muted tabular-nums">
                          ${creditGrantDraft.total_amount_usd.toFixed(0)} credit
                          grant
                        </span>
                      ) : null}
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <Button
                        size="sm"
                        variant="ghost"
                        className="max-md:min-h-10"
                        aria-expanded={reviewFieldsOpen}
                        onClick={() => setReviewFieldsOpen((prev) => !prev)}
                      >
                        {reviewFieldsOpen ? 'Hide fields' : 'Edit fields'}
                      </Button>
                      <Button
                        size="sm"
                        variant="secondary"
                        iconLeft={<Pencil />}
                        disabled={busy}
                        onClick={() => setEditingPaste(true)}
                      >
                        Paste again
                      </Button>
                    </div>
                  </div>
                ) : (
                  <div className="flex flex-col gap-1.5">
                    <Textarea
                      aria-label="Agent handoff JSON"
                      data-agent-secret
                      data-testid="wif-handoff-input"
                      rows={4}
                      className={cx(
                        INPUT_CLASS,
                        'h-auto py-2 font-mono text-caption',
                        handoffError &&
                          'border-danger focus-visible:outline-danger',
                      )}
                      placeholder='{"schema":"cc-lb.wif.handoff.v1", ...}'
                      spellCheck={false}
                      disabled={busy}
                      value={handoffRaw}
                      onPaste={(e) => {
                        const text = e.clipboardData.getData('text');
                        if (!text) return;
                        e.preventDefault();
                        handleHandoffPaste(text);
                      }}
                      onChange={(e) => handleHandoffChange(e.target.value)}
                    />
                    {lastValidHandoff && editingPaste ? (
                      <div className="flex justify-end gap-1.5">
                        <Button
                          size="sm"
                          variant="ghost"
                          disabled={busy}
                          onClick={() => {
                            setHandoffError(null);
                            setHandoffRaw(lastValidHandoffRaw);
                            setEditingPaste(false);
                          }}
                        >
                          Cancel
                        </Button>
                        <Button
                          size="sm"
                          variant="secondary"
                          disabled={busy || !handoffRaw.trim()}
                          onClick={() => {
                            applyValidatedHandoff(handoffRaw, {
                              collapse: true,
                            });
                          }}
                        >
                          Apply JSON
                        </Button>
                      </div>
                    ) : null}
                  </div>
                )}
                {handoffError ? (
                  <div
                    className="flex flex-wrap items-center justify-between gap-2 text-caption text-danger-text"
                    role="alert"
                    data-agent-secret
                  >
                    <span>{handoffError}</span>
                    {mismatchSwitch ? (
                      <Button
                        size="sm"
                        variant="secondary"
                        disabled={busy}
                        onClick={() => {
                          applyValidatedHandoff(handoffRaw, {
                            collapse: true,
                            overrideTarget: mismatchSwitch.nextGeminiTarget,
                            overrideExchange: mismatchSwitch.nextExchangeKind,
                          });
                        }}
                      >
                        {mismatchSwitch.label}
                      </Button>
                    ) : null}
                  </div>
                ) : null}
              </div>

              {reviewFieldsOpen ? (
                <div className="well flex flex-col gap-3 p-3">
                  {effectiveKind === 'vertex_credential' ? (
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                      <Field label="Project ID">
                        <Input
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
                        <Input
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
                    hideGoogleExchangeSelector
                    showAnthropicQuickFill={false}
                    enforcePreflight
                  />
                  {creditGrantEditor}
                </div>
              ) : null}

              {parsedHandoff ? nameField : null}
            </>
          ) : (
            <>
              <StepHeading
                title={
                  isSwitchToWif
                    ? `Switch ${replace?.name} to WIF`
                    : `Connect ${displayTarget} WIF`
                }
                subtitle={
                  isSwitchToWif
                    ? 'Register trust in the provider console, then enter the generated IDs below.'
                    : preflightSupported
                      ? 'Register trust in the provider console, enter the IDs below, and verify on save.'
                      : 'Register trust in the provider console, enter the IDs below, and name this upstream.'
                }
              />

              {googleTargetAndLocationFields}

              {isSwitchToWif && effectiveProvider === 'gemini'
                ? googleExchangeField
                : null}

              {identitySelector}

              {selectedIdentity ? (
                <div className="well">
                  <button
                    type="button"
                    className="flex w-full max-md:min-h-10 items-center justify-between gap-2 px-3 py-2 text-left text-body-sm font-medium text-text-muted transition-colors hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                    aria-expanded={manualGuideOpen}
                    onClick={() => setManualGuideOpen((prev) => !prev)}
                  >
                    <span className="inline-flex items-center gap-1.5">
                      {manualGuideOpen ? (
                        <ChevronDown className="size-3.5" aria-hidden="true" />
                      ) : (
                        <ChevronRight className="size-3.5" aria-hidden="true" />
                      )}
                      <span>{displayTarget} console setup guide</span>
                    </span>
                    <span className="font-mono text-caption text-text-faint">
                      {selectedIdentity.id}
                    </span>
                  </button>
                  {manualGuideOpen ? (
                    <div className="border-t border-subtle p-3">
                      <WifSetupGuide
                        identityId={selectedIdentity.id}
                        provider={effectiveProvider}
                        targetProvider={targetProvider}
                        exchangeKind={draft.exchangeKind}
                        displayLabel={displayTarget}
                        onInspectChange={setInspectResponse}
                      />
                    </div>
                  ) : null}
                </div>
              ) : null}

              {effectiveProvider === 'anthropic' ? (
                <Notice tone="warning" role="status">
                  For reported usage on Anthropic WIF, grant{' '}
                  <code className="rounded-xs bg-overlay-3 px-1 py-0.5 font-mono text-data">
                    org:admin
                  </code>{' '}
                  in the Claude Console rule and set the service account role to{' '}
                  <strong>Admin</strong>. Anthropic has no read-only usage
                  scope.
                </Notice>
              ) : null}

              <WifConfigForm
                kind={effectiveKind}
                draft={draft}
                onChange={setDraft}
                catalog={catalogQ?.data ?? null}
                busy={busy}
                hideIdentitySelector
                hideGoogleExchangeSelector
                showAnthropicQuickFill={!isReplace}
                enforcePreflight
              />

              {creditGrantEditor}

              {nameField}
            </>
          )}
        </>
      )}
    </div>
  );

  const footer = (
    <>
      {onBackToKind ? (
        <Button className="mr-auto" disabled={busy} onClick={onBackToKind}>
          Back
        </Button>
      ) : null}
      <Button disabled={busy} onClick={onCancel}>
        Cancel
      </Button>
      {noIdentitiesConfigured ? null : (
        <Button
          variant="primary"
          loading={busy}
          disabled={
            busy ||
            (setupMode === 'manual' ? manualSubmitBlocked : aiSubmitBlocked)
          }
          data-testid="wif-connect-submit"
          onClick={() => void submit(false)}
        >
          {submitLabel}
        </Button>
      )}
    </>
  );

  return {
    rail,
    activeIndex,
    stepKey: `${setupMode}:${isSwitchToWif ? 'switch' : 'create'}`,
    hideRail: isReplace,
    body,
    statusSlot,
    footer,
    busy,
  };
}
