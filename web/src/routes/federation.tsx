import { createFileRoute, Link, useNavigate } from '@tanstack/react-router';
import {
  ArrowUpRight,
  Copy,
  KeyRound,
  Pencil,
  Plus,
  ShieldCheck,
  Terminal,
  Trash2,
  Unlink,
  Users,
  X,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import {
  type FederationLiveStatus,
  FederationSetupPanel,
} from '../components/federation/FederationSetupPanel';
import { DefaultPluginChainsSummary } from '../components/plugins/DefaultPluginChainsEditor';
import {
  LimitsEditor,
  PENDING_INPUT_CLASS,
} from '../components/principals/LimitsEditor';
import { HelpIcon } from '../components/ui/HelpIcon';
import {
  Badge,
  Button,
  buttonClassName,
  ConfirmDialog,
  cx,
  EmptyState,
  Field,
  IconButton,
  INPUT_CLASS,
  Modal,
  Notice,
  PageHeader,
  SECTION_LINK_CLASS,
  Section,
  SkeletonRow,
  StatusBadge,
  ToggleSwitch,
} from '../components/ui/primitives';
import { RelativeTime } from '../components/ui/RelativeTime';
import { Select } from '../components/ui/Select';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../components/ui/Table';
import { Tabs, tabPanelProps } from '../components/ui/Tabs';
import {
  ApiError,
  apiErrorDetail,
  type FederationJitLimit,
  type FederationJitNameSource,
  type FederationMatchClaims,
} from '../lib/api';
import {
  formatTokenTtl,
  middleTruncate,
  normalizeAuthorityUrl,
  shortIssuerHost,
  structuredRuleClaims,
} from '../lib/federationRuleSummary';
import {
  type FederationExternalIdentity,
  type FederationIssuer,
  type FederationRule,
  type FederationSigningKey,
  useCreateFederationIssuer,
  useCreateFederationRule,
  useDeleteFederationIssuer,
  useDeleteFederationRule,
  useFederationIdentities,
  useFederationIssuers,
  useFederationRules,
  useFederationSigningKeys,
  usePrincipalNameMap,
  usePrincipals,
  useRetireFederationSigningKey,
  useRotateFederationSigningKey,
  useStatus,
  useUnlinkFederationIdentity,
  useUpdateFederationIssuer,
  useUpdateFederationRule,
  useUpstreams,
} from '../lib/queries';
import { useCopyButton } from '../lib/useCopyButton';

export type FederationTab = 'config' | 'setup';

export const Route = createFileRoute('/federation')({
  validateSearch: (
    search: Record<string, unknown>,
  ): {
    tab?: FederationTab;
  } => ({
    tab:
      search.tab === 'setup' || search.tab === 'config'
        ? search.tab
        : undefined,
  }),
  component: FederationPage,
});

// Single-DOM mobile card reflow below 48rem (`@3xl`) so status badges,
// metadata, and row actions stay visible without horizontal scrolling.
const FED_TABLE_WRAPPER_CLASS = '@container glass rounded-md overflow-x-auto';
const FED_TABLE_CLASS = '@max-3xl:block';
const FED_THEAD_CLASS = '@max-3xl:hidden';
const FED_TBODY_CLASS = '@max-3xl:block';
const FED_CARD_ROW_CLASS =
  '@max-3xl:flex @max-3xl:h-auto @max-3xl:flex-wrap @max-3xl:items-start @max-3xl:gap-x-3 @max-3xl:gap-y-2 @max-3xl:p-4';
const FED_CELL_RESET_CLASS = '@max-3xl:p-0!';

interface DialogErrorState {
  message: string;
  isStaleRevision: boolean;
}

function classifyDialogError(
  error: unknown,
  fallback: string,
): DialogErrorState {
  if (error instanceof ApiError) {
    const detail = apiErrorDetail(error);
    if (error.status === 409) {
      const bodyObj =
        error.body && typeof error.body === 'object'
          ? (error.body as Record<string, unknown>)
          : null;
      const bodyCurrentRev =
        typeof bodyObj?.current_revision === 'number'
          ? bodyObj.current_revision
          : null;
      const isStaleRevision =
        error.code === 'stale_revision' ||
        !detail ||
        /revision|stale/i.test(detail);
      const staleDetail =
        detail ??
        (bodyCurrentRev != null
          ? `current revision is ${bodyCurrentRev}`
          : null);
      return {
        isStaleRevision,
        message: isStaleRevision
          ? staleDetail
            ? `Revision conflict (409): ${staleDetail}. Reload the latest revision to review changes before retrying.`
            : 'Revision conflict (409): this record changed elsewhere. Reload the latest revision before retrying.'
          : detail
            ? `Conflict (409): ${detail}.`
            : 'Conflict (409): operation conflicts with existing dependencies or constraints.',
      };
    }
    return {
      isStaleRevision: false,
      message: detail ?? error.message ?? fallback,
    };
  }
  if (error instanceof Error && error.message) {
    return { isStaleRevision: false, message: error.message };
  }
  return { isStaleRevision: false, message: fallback };
}

function formatMutationError(error: unknown, fallback: string): string {
  return classifyDialogError(error, fallback).message;
}

function splitCsv(raw: string): string[] {
  return raw
    .split(/[\n,]/)
    .map((item) => item.trim())
    .filter(Boolean);
}

function signingKeyTone(
  status: FederationSigningKey['status'],
): 'ok' | 'warn' | 'neutral' {
  if (status === 'active') return 'ok';
  if (status === 'verify_only') return 'warn';
  return 'neutral';
}

interface IssuerFormState {
  mode: 'create' | 'edit';
  issuer?: FederationIssuer;
  name: string;
  issuerUrl: string;
  audiencesText: string;
  jwksUri: string;
  proxyHeader: string;
  fallbackSubjectClaim: string;
  inlineJwks: string;
  advancedOpen: boolean;
  enabled: boolean;
}

const RULE_LIST_FIELDS = [
  {
    key: 'groups_any',
    label: 'groups any',
    item: 'group',
    hint: 'Each entry is preserved literally (including commas in directory DNs).',
    placeholder: 'CN=Engineering,OU=Groups,DC=example,DC=com',
  },
  {
    key: 'audiences_any',
    label: 'audiences any',
    item: 'audience',
    hint: 'Token aud must include one of these; each must be listed on the issuer',
    placeholder: 'cc-lb',
  },
] as const;

type RuleListKey = (typeof RULE_LIST_FIELDS)[number]['key'];
type RuleListState = { values: string[]; draft: string; dirty: boolean };

function ruleClaimLists(
  claims?: FederationMatchClaims,
): Record<RuleListKey, RuleListState> {
  return {
    groups_any: { values: claims?.groups_any ?? [], draft: '', dirty: false },
    audiences_any: {
      values: claims?.audiences_any ?? [],
      draft: '',
      dirty: false,
    },
  };
}

function resolveRuleList({ values, draft }: RuleListState): string[] {
  const candidate = draft.trim();
  return candidate && !values.includes(candidate)
    ? [...values, candidate]
    : values;
}

interface ExactClaimEntry {
  key: string;
  value: string;
}

function exactClaimsFromRecord(
  record?: Record<string, string>,
): ExactClaimEntry[] {
  return Object.entries(record ?? {}).map(([key, value]) => ({ key, value }));
}

function ruleHasAdvancedFields(rule: FederationRule): boolean {
  return (
    Object.keys(rule.match_claims.exact_claims ?? {}).length > 0 ||
    (rule.jit_template?.allowed_upstreams?.length ?? 0) > 0 ||
    (rule.jit_template?.default_limits?.length ?? 0) > 0
  );
}

interface RuleFormState {
  mode: 'create' | 'edit';
  rule?: FederationRule;
  issuerId: string;
  name: string;
  mappingMode: 'explicit_principal' | 'jit_human';
  targetPrincipalId: string;
  jitNameSource: FederationJitNameSource;
  jitNamePrefix: string;
  jitAllowedModelsText: string;
  jitAllowedUpstreams: string[];
  jitAllowedUpstreamsDirty: boolean;
  jitDefaultLimits: FederationJitLimit[];
  jitDefaultLimitsDirty: boolean;
  subExact: string;
  subPrefix: string;
  email: string;
  emailDomain: string;
  claimLists: Record<RuleListKey, RuleListState>;
  exactClaims: ExactClaimEntry[];
  exactClaimKeyDraft: string;
  exactClaimValueDraft: string;
  exactClaimsDirty: boolean;
  advancedOpen: boolean;
  allowUnverifiedEmail: boolean;
  allowFallbackSubject: boolean;
  tokenTtlSecs: string;
  enabled: boolean;
}

export function FederationPage() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const [activeTab, setActiveTab] = useState<FederationTab>(() =>
    search.tab === 'setup' ? 'setup' : 'config',
  );
  useEffect(() => {
    setActiveTab(search.tab === 'setup' ? 'setup' : 'config');
  }, [search.tab]);

  const SIGNING_KEYS_PANE = '__signing_keys__';
  const UNMATCHED_IDENTITIES_PANE = '__unmatched_identities__';
  const [selectedPane, setSelectedPane] = useState<string | null>(null);
  const detailPaneRef = useRef<HTMLDivElement | null>(null);
  const prevPaneKeyRef = useRef<string | null>(null);
  const { copy } = useCopyButton();

  const issuersQuery = useFederationIssuers();
  const rulesQuery = useFederationRules();
  const identitiesQuery = useFederationIdentities();
  const signingKeysQuery = useFederationSigningKeys();
  const principalsQuery = usePrincipals();
  const upstreamsQuery = useUpstreams();
  const statusQuery = useStatus();
  const principalNameMap = usePrincipalNameMap();

  const refreshFederationData = () => {
    const fetches: Array<Promise<unknown> | undefined> = [
      issuersQuery.refetch?.(),
      rulesQuery.refetch?.(),
      identitiesQuery.refetch?.(),
      signingKeysQuery.refetch?.(),
      principalsQuery.refetch?.(),
    ];
    void Promise.all(fetches);
  };

  const setTab = (next: FederationTab) => {
    if (activeTab === 'setup' && next === 'config') {
      refreshFederationData();
    }
    setActiveTab(next);
    void navigate({
      search: (prev) => ({
        ...prev,
        tab: next === 'config' ? undefined : next,
      }),
      replace: true,
      resetScroll: false,
    });
  };

  const createIssuer = useCreateFederationIssuer();
  const updateIssuer = useUpdateFederationIssuer();
  const deleteIssuer = useDeleteFederationIssuer();
  const createRule = useCreateFederationRule();
  const updateRule = useUpdateFederationRule();
  const deleteRule = useDeleteFederationRule();
  const unlinkIdentity = useUnlinkFederationIdentity();
  const rotateSigningKey = useRotateFederationSigningKey();
  const retireSigningKey = useRetireFederationSigningKey();

  const [conflictBanner, setConflictBanner] = useState<string | null>(null);
  const [issuerModal, setIssuerModal] = useState<IssuerFormState | null>(null);
  const [issuerFormError, setIssuerFormError] =
    useState<DialogErrorState | null>(null);
  const [issuerReviewNote, setIssuerReviewNote] = useState<string | null>(null);
  const [pendingDeleteIssuer, setPendingDeleteIssuer] =
    useState<FederationIssuer | null>(null);
  const [deleteIssuerError, setDeleteIssuerError] =
    useState<DialogErrorState | null>(null);

  const [ruleModal, setRuleModal] = useState<RuleFormState | null>(null);
  const [ruleFormError, setRuleFormError] = useState<DialogErrorState | null>(
    null,
  );
  const [ruleReviewNote, setRuleReviewNote] = useState<string | null>(null);
  const [pendingDeleteRule, setPendingDeleteRule] =
    useState<FederationRule | null>(null);
  const [deleteRuleError, setDeleteRuleError] =
    useState<DialogErrorState | null>(null);

  const issuerModalSessionRef = useRef(0);
  const deleteIssuerSessionRef = useRef(0);
  const ruleModalSessionRef = useRef(0);
  const deleteRuleSessionRef = useRef(0);

  const setIssuerModalSession = (next: IssuerFormState | null) => {
    issuerModalSessionRef.current += 1;
    setIssuerModal(next);
  };
  const setDeleteIssuerSession = (next: FederationIssuer | null) => {
    deleteIssuerSessionRef.current += 1;
    setPendingDeleteIssuer(next);
  };
  const setRuleModalSession = (next: RuleFormState | null) => {
    ruleModalSessionRef.current += 1;
    setRuleModal(next);
  };
  const setDeleteRuleSession = (next: FederationRule | null) => {
    deleteRuleSessionRef.current += 1;
    setPendingDeleteRule(next);
  };

  const [pendingUnlink, setPendingUnlink] =
    useState<FederationExternalIdentity | null>(null);
  const [rotateConfirmOpen, setRotateConfirmOpen] = useState(false);
  const [pendingRetireKid, setPendingRetireKid] = useState<string | null>(null);

  const issuers = issuersQuery.data?.issuers ?? [];
  const rules = rulesQuery.data?.rules ?? [];
  const identities = identitiesQuery.data?.identities ?? [];
  const signingKeys = signingKeysQuery.data?.signing_keys ?? [];
  const principals = principalsQuery.data?.principals ?? [];
  const upstreams = upstreamsQuery.data?.upstreams ?? [];

  const resolveLiveStatus = (query: {
    isError: boolean;
    isLoading: boolean;
    isPending?: boolean;
    data: unknown;
  }): FederationLiveStatus =>
    query.isError
      ? 'error'
      : query.isLoading || query.isPending || query.data === undefined
        ? 'loading'
        : 'ready';

  const issuersStatus = resolveLiveStatus(issuersQuery);
  const rulesStatus = resolveLiveStatus(rulesQuery);
  const identitiesInitialized = resolveLiveStatus(identitiesQuery) === 'ready';
  const signingKeysInitialized =
    resolveLiveStatus(signingKeysQuery) === 'ready';
  const issuersInitialized = issuersStatus === 'ready';
  const rulesInitialized = rulesStatus === 'ready';

  const identitiesCapped = identitiesInitialized && identities.length >= 200;

  // Match identities by exact authority URL first; fall back to trailing-slash
  // normalization only when no distinct configured issuer shares the normalized URL.
  // Wait for both issuers and identities to initialize before classifying unmatched
  // bindings so loading or errored issuer fetches never misclassify valid identities.
  const { identitiesByIssuerId, unmatchedIdentities } = useMemo(() => {
    const byIssuer = new Map<string, FederationExternalIdentity[]>();
    if (!issuersInitialized || !identitiesInitialized) {
      return {
        identitiesByIssuerId: byIssuer,
        unmatchedIdentities: [] as FederationExternalIdentity[],
      };
    }
    const exactIssuerByUrl = new Map<string, string>();
    const normCounts = new Map<string, number>();
    const normIssuerByUrl = new Map<string, string>();
    for (const iss of issuers) {
      exactIssuerByUrl.set(iss.issuer_url, iss.id);
      const norm = normalizeAuthorityUrl(iss.issuer_url);
      normCounts.set(norm, (normCounts.get(norm) ?? 0) + 1);
      normIssuerByUrl.set(norm, iss.id);
    }
    const unmatched: FederationExternalIdentity[] = [];
    for (const id of identities) {
      const exactId = exactIssuerByUrl.get(id.authority);
      const norm = normalizeAuthorityUrl(id.authority);
      const matchedId =
        exactId ??
        (normCounts.get(norm) === 1 ? normIssuerByUrl.get(norm) : undefined);
      if (matchedId) {
        const list = byIssuer.get(matchedId) ?? [];
        list.push(id);
        byIssuer.set(matchedId, list);
      } else {
        unmatched.push(id);
      }
    }
    return { identitiesByIssuerId: byIssuer, unmatchedIdentities: unmatched };
  }, [identities, identitiesInitialized, issuers, issuersInitialized]);

  const isSigningKeysSelected = selectedPane === SIGNING_KEYS_PANE;
  const isUnmatchedSelected =
    selectedPane === UNMATCHED_IDENTITIES_PANE &&
    unmatchedIdentities.length > 0;
  const selectedIssuer = useMemo(() => {
    if (isSigningKeysSelected || isUnmatchedSelected) return null;
    if (selectedPane) {
      const found = issuers.find((i) => i.id === selectedPane);
      if (found) return found;
    }
    return issuers[0] ?? null;
  }, [isSigningKeysSelected, isUnmatchedSelected, issuers, selectedPane]);

  const activePaneKey = isUnmatchedSelected
    ? UNMATCHED_IDENTITIES_PANE
    : isSigningKeysSelected
      ? SIGNING_KEYS_PANE
      : (selectedIssuer?.id ?? '__empty__');

  useEffect(() => {
    if (
      prevPaneKeyRef.current !== null &&
      prevPaneKeyRef.current !== activePaneKey
    ) {
      detailPaneRef.current?.scrollTo?.({ top: 0 });
    }
    prevPaneKeyRef.current = activePaneKey;
  }, [activePaneKey]);

  const ruleCountByIssuer = useMemo(() => {
    const map = new Map<string, number>();
    for (const r of rules) {
      map.set(r.issuer_id, (map.get(r.issuer_id) ?? 0) + 1);
    }
    return map;
  }, [rules]);

  const scopedRules = useMemo(
    () =>
      selectedIssuer
        ? rules.filter((r) => r.issuer_id === selectedIssuer.id)
        : [],
    [rules, selectedIssuer],
  );

  const scopedIdentities = useMemo(
    () =>
      selectedIssuer ? (identitiesByIssuerId.get(selectedIssuer.id) ?? []) : [],
    [identitiesByIssuerId, selectedIssuer],
  );

  const activeSigningKey = useMemo(
    () => signingKeys.find((k) => k.status === 'active') ?? signingKeys[0],
    [signingKeys],
  );

  const issuerSelectOptions = useMemo(
    () => issuers.map((i) => ({ value: i.id, label: i.name })),
    [issuers],
  );

  const principalSelectOptions = useMemo(
    () =>
      principals.map((p) => ({
        value: p.id,
        label: `${p.name} (${p.kind})`,
      })),
    [principals],
  );

  const openCreateIssuer = () => {
    setIssuerFormError(null);
    setIssuerReviewNote(null);
    setIssuerModalSession({
      mode: 'create',
      name: '',
      issuerUrl: '',
      audiencesText: '',
      jwksUri: '',
      proxyHeader: '',
      fallbackSubjectClaim: '',
      inlineJwks: '',
      advancedOpen: false,
      enabled: true,
    });
  };

  const openEditIssuer = (issuer: FederationIssuer) => {
    setIssuerFormError(null);
    setIssuerReviewNote(null);
    setIssuerModalSession({
      mode: 'edit',
      issuer,
      name: issuer.name,
      issuerUrl: issuer.issuer_url,
      audiencesText: issuer.audiences.join(', '),
      jwksUri: issuer.jwks_uri ?? '',
      proxyHeader: issuer.proxy_header ?? '',
      fallbackSubjectClaim: issuer.fallback_subject_claim ?? '',
      inlineJwks: issuer.inline_jwks ?? '',
      advancedOpen: Boolean(
        issuer.inline_jwks?.trim() || issuer.fallback_subject_claim?.trim(),
      ),
      enabled: issuer.enabled,
    });
  };

  const reloadLatestIssuerInModal = async () => {
    if (!issuerModal?.issuer) return;
    const session = issuerModalSessionRef.current;
    const targetId = issuerModal.issuer.id;
    let result: Awaited<ReturnType<typeof issuersQuery.refetch>>;
    try {
      result = await issuersQuery.refetch();
    } catch {
      if (issuerModalSessionRef.current !== session) return;
      setIssuerFormError({
        isStaleRevision: true,
        message: 'Failed to load the latest issuer. Retry before saving.',
      });
      setIssuerReviewNote(null);
      return;
    }
    if (issuerModalSessionRef.current !== session) return;
    if (result.isError || !result.data) {
      setIssuerFormError({
        isStaleRevision: true,
        message: 'Failed to load the latest issuer. Retry before saving.',
      });
      setIssuerReviewNote(null);
      return;
    }
    const latest = result.data.issuers.find((i) => i.id === targetId);
    if (!latest) {
      setIssuerFormError({
        isStaleRevision: false,
        message: 'This issuer was deleted elsewhere and no longer exists.',
      });
      setIssuerReviewNote(null);
      return;
    }
    setIssuerFormError(null);
    setIssuerModal({
      mode: 'edit',
      issuer: latest,
      name: latest.name,
      issuerUrl: latest.issuer_url,
      audiencesText: latest.audiences.join(', '),
      jwksUri: latest.jwks_uri ?? '',
      proxyHeader: latest.proxy_header ?? '',
      fallbackSubjectClaim: latest.fallback_subject_claim ?? '',
      inlineJwks: latest.inline_jwks ?? '',
      advancedOpen: Boolean(
        issuerModal?.advancedOpen ||
          latest.inline_jwks?.trim() ||
          latest.fallback_subject_claim?.trim(),
      ),
      enabled: latest.enabled,
    });
    setIssuerReviewNote(
      `Loaded latest revision ${latest.revision}. Review the fields above before saving.`,
    );
  };

  const submitIssuerModal = async () => {
    if (!issuerModal) return;
    setIssuerFormError(null);
    setIssuerReviewNote(null);
    const name = issuerModal.name.trim();
    const issuerUrl = issuerModal.issuerUrl.trim();
    const audiences = splitCsv(issuerModal.audiencesText);
    const jwksUri = issuerModal.jwksUri.trim();
    const proxyHeader = issuerModal.proxyHeader.trim();
    const fallbackSubjectClaim = issuerModal.fallbackSubjectClaim.trim();
    const inlineJwks = issuerModal.inlineJwks.trim();

    if (!name || !issuerUrl || audiences.length === 0) {
      setIssuerFormError({
        isStaleRevision: false,
        message: 'Name, Issuer URL, and at least one audience are required.',
      });
      return;
    }

    try {
      if (issuerModal.mode === 'create') {
        await createIssuer.mutateAsync({
          name,
          issuer_url: issuerUrl,
          audiences,
          jwks_uri: jwksUri || null,
          proxy_header: proxyHeader || null,
          fallback_subject_claim: fallbackSubjectClaim || null,
          inline_jwks: inlineJwks || null,
          enabled: issuerModal.enabled,
        });
        toast.success(`Created issuer ${name}`);
      } else if (issuerModal.issuer) {
        await updateIssuer.mutateAsync({
          id: issuerModal.issuer.id,
          revision: issuerModal.issuer.revision,
          body: {
            name,
            issuer_url: issuerUrl,
            audiences,
            jwks_uri: jwksUri || null,
            proxy_header: proxyHeader || null,
            fallback_subject_claim: fallbackSubjectClaim || null,
            inline_jwks: inlineJwks || null,
            enabled: issuerModal.enabled,
          },
        });
        toast.success(`Updated issuer ${name}`);
      }
      setConflictBanner(null);
      setIssuerModalSession(null);
    } catch (error) {
      const classified = classifyDialogError(error, 'Failed to save issuer.');
      setIssuerFormError(classified);
      if (classified.isStaleRevision) {
        setConflictBanner(classified.message);
      }
    }
  };

  const reloadLatestDeleteIssuer = async () => {
    if (!pendingDeleteIssuer) return;
    const session = deleteIssuerSessionRef.current;
    const targetId = pendingDeleteIssuer.id;
    let result: Awaited<ReturnType<typeof issuersQuery.refetch>>;
    try {
      result = await issuersQuery.refetch();
    } catch {
      if (deleteIssuerSessionRef.current !== session) return;
      setDeleteIssuerError({
        isStaleRevision: true,
        message: 'Failed to load the latest issuer. Retry before deleting.',
      });
      return;
    }
    if (deleteIssuerSessionRef.current !== session) return;
    if (result.isError || !result.data) {
      setDeleteIssuerError({
        isStaleRevision: true,
        message: 'Failed to load the latest issuer. Retry before deleting.',
      });
      return;
    }
    const latest = result.data.issuers.find((i) => i.id === targetId);
    if (!latest) {
      setDeleteIssuerError(null);
      setDeleteIssuerSession(null);
      toast.info('Issuer was already deleted.');
      return;
    }
    setPendingDeleteIssuer(latest);
    setDeleteIssuerError({
      isStaleRevision: false,
      message: `Loaded latest revision ${latest.revision} for "${latest.name}". Confirm again to delete it.`,
    });
  };

  const confirmDeleteIssuer = async () => {
    if (!pendingDeleteIssuer) return;
    setDeleteIssuerError(null);
    try {
      await deleteIssuer.mutateAsync({
        id: pendingDeleteIssuer.id,
        revision: pendingDeleteIssuer.revision,
      });
      toast.success(`Deleted issuer ${pendingDeleteIssuer.name}`);
      setConflictBanner(null);
      setDeleteIssuerSession(null);
    } catch (error) {
      const classified = classifyDialogError(error, 'Failed to delete issuer.');
      setDeleteIssuerError(classified);
      if (classified.isStaleRevision) {
        setConflictBanner(classified.message);
      }
    }
  };

  const openCreateRule = (defaultIssuerId?: string) => {
    setRuleFormError(null);
    setRuleReviewNote(null);
    setRuleModalSession({
      mode: 'create',
      issuerId: defaultIssuerId || selectedIssuer?.id || issuers[0]?.id || '',
      name: '',
      mappingMode: 'jit_human',
      targetPrincipalId: principals[0]?.id ?? '',
      jitNameSource: 'email',
      jitNamePrefix: '',
      jitAllowedModelsText: '',
      jitAllowedUpstreams: [],
      jitAllowedUpstreamsDirty: false,
      jitDefaultLimits: [],
      jitDefaultLimitsDirty: false,
      subExact: '',
      subPrefix: '',
      email: '',
      emailDomain: '',
      claimLists: ruleClaimLists(),
      exactClaims: [],
      exactClaimKeyDraft: '',
      exactClaimValueDraft: '',
      exactClaimsDirty: false,
      advancedOpen: false,
      allowUnverifiedEmail: false,
      allowFallbackSubject: false,
      tokenTtlSecs: '900',
      enabled: true,
    });
  };

  const openEditRule = (rule: FederationRule) => {
    setRuleFormError(null);
    setRuleReviewNote(null);
    setRuleModalSession({
      mode: 'edit',
      rule,
      issuerId: rule.issuer_id,
      name: rule.name,
      mappingMode: rule.mapping_mode,
      targetPrincipalId: rule.target_principal_id ?? principals[0]?.id ?? '',
      jitNameSource: rule.jit_template?.name_source ?? 'email',
      jitNamePrefix: rule.jit_template?.name_prefix ?? '',
      jitAllowedModelsText: (rule.jit_template?.allowed_models ?? []).join(
        ', ',
      ),
      jitAllowedUpstreams: rule.jit_template?.allowed_upstreams ?? [],
      jitAllowedUpstreamsDirty: false,
      jitDefaultLimits: (rule.jit_template?.default_limits ?? []).map((l) => ({
        ...l,
      })),
      jitDefaultLimitsDirty: false,
      subExact: rule.match_claims.sub_exact ?? '',
      subPrefix: rule.match_claims.sub_prefix ?? '',
      email: rule.match_claims.email ?? '',
      emailDomain: rule.match_claims.email_domain ?? '',
      claimLists: ruleClaimLists(rule.match_claims),
      exactClaims: exactClaimsFromRecord(rule.match_claims.exact_claims),
      exactClaimKeyDraft: '',
      exactClaimValueDraft: '',
      exactClaimsDirty: false,
      advancedOpen: ruleHasAdvancedFields(rule),
      allowUnverifiedEmail: Boolean(rule.match_claims.allow_unverified_email),
      allowFallbackSubject: Boolean(rule.match_claims.allow_fallback_subject),
      tokenTtlSecs: String(rule.token_ttl_secs),
      enabled: rule.enabled,
    });
  };

  const reloadLatestRuleInModal = async () => {
    if (!ruleModal?.rule) return;
    const session = ruleModalSessionRef.current;
    const targetId = ruleModal.rule.id;
    let issuersResult: Awaited<ReturnType<typeof issuersQuery.refetch>>;
    let rulesResult: Awaited<ReturnType<typeof rulesQuery.refetch>>;
    try {
      [issuersResult, rulesResult] = await Promise.all([
        issuersQuery.refetch(),
        rulesQuery.refetch(),
      ]);
    } catch {
      if (ruleModalSessionRef.current !== session) return;
      setRuleFormError({
        isStaleRevision: true,
        message: 'Failed to load the latest rule. Retry before saving.',
      });
      setRuleReviewNote(null);
      return;
    }
    if (ruleModalSessionRef.current !== session) return;
    if (issuersResult.isError || rulesResult.isError || !rulesResult.data) {
      setRuleFormError({
        isStaleRevision: true,
        message: 'Failed to load the latest rule. Retry before saving.',
      });
      setRuleReviewNote(null);
      return;
    }
    const latest = rulesResult.data.rules.find((r) => r.id === targetId);
    if (!latest) {
      setRuleFormError({
        isStaleRevision: false,
        message: 'This rule was deleted elsewhere and no longer exists.',
      });
      setRuleReviewNote(null);
      return;
    }
    setRuleFormError(null);
    setRuleModal({
      mode: 'edit',
      rule: latest,
      issuerId: latest.issuer_id,
      name: latest.name,
      mappingMode: latest.mapping_mode,
      targetPrincipalId: latest.target_principal_id ?? principals[0]?.id ?? '',
      jitNameSource: latest.jit_template?.name_source ?? 'email',
      jitNamePrefix: latest.jit_template?.name_prefix ?? '',
      jitAllowedModelsText: (latest.jit_template?.allowed_models ?? []).join(
        ', ',
      ),
      jitAllowedUpstreams: latest.jit_template?.allowed_upstreams ?? [],
      jitAllowedUpstreamsDirty: false,
      jitDefaultLimits: (latest.jit_template?.default_limits ?? []).map(
        (l) => ({ ...l }),
      ),
      jitDefaultLimitsDirty: false,
      subExact: latest.match_claims.sub_exact ?? '',
      subPrefix: latest.match_claims.sub_prefix ?? '',
      email: latest.match_claims.email ?? '',
      emailDomain: latest.match_claims.email_domain ?? '',
      claimLists: ruleClaimLists(latest.match_claims),
      exactClaims: exactClaimsFromRecord(latest.match_claims.exact_claims),
      exactClaimKeyDraft: '',
      exactClaimValueDraft: '',
      exactClaimsDirty: false,
      advancedOpen: Boolean(
        ruleModal?.advancedOpen || ruleHasAdvancedFields(latest),
      ),
      allowUnverifiedEmail: Boolean(latest.match_claims.allow_unverified_email),
      allowFallbackSubject: Boolean(latest.match_claims.allow_fallback_subject),
      tokenTtlSecs: String(latest.token_ttl_secs),
      enabled: latest.enabled,
    });
    setRuleReviewNote(
      `Loaded latest revision ${latest.revision}. Review the fields above before saving.`,
    );
  };

  const updateRuleList = (key: RuleListKey, list: RuleListState) => {
    if (!ruleModal) return;
    setRuleModal({
      ...ruleModal,
      claimLists: { ...ruleModal.claimLists, [key]: list },
    });
  };

  const submitRuleModal = async () => {
    if (!ruleModal) return;
    setRuleFormError(null);
    setRuleReviewNote(null);
    const name = ruleModal.name.trim();
    const ttl = Number(ruleModal.tokenTtlSecs.trim());
    if (!ruleModal.issuerId || !name) {
      setRuleFormError({
        isStaleRevision: false,
        message: 'Issuer and rule name are required.',
      });
      return;
    }
    if (!Number.isInteger(ttl) || ttl < 1 || ttl > 3600) {
      setRuleFormError({
        isStaleRevision: false,
        message: 'Token TTL must be between 1 and 3600 seconds.',
      });
      return;
    }
    if (
      ruleModal.mappingMode === 'explicit_principal' &&
      !ruleModal.targetPrincipalId
    ) {
      setRuleFormError({
        isStaleRevision: false,
        message: 'Select a target principal for explicit_principal rules.',
      });
      return;
    }

    if (
      ruleModal.allowFallbackSubject &&
      ruleModal.mappingMode !== 'explicit_principal'
    ) {
      setRuleFormError({
        isStaleRevision: false,
        message: 'Allow fallback subject claim requires explicit_principal.',
      });
      return;
    }
    if (ruleModal.allowFallbackSubject && !ruleModal.subExact.trim()) {
      setRuleFormError({
        isStaleRevision: false,
        message: 'Allow fallback subject claim requires sub exact.',
      });
      return;
    }

    const listClaims: Partial<Record<RuleListKey, string[]>> = {};
    for (const { key } of RULE_LIST_FIELDS) {
      const list = ruleModal.claimLists[key];
      if (ruleModal.mode === 'create' || list.dirty || list.draft.trim()) {
        listClaims[key] = resolveRuleList(list);
      }
    }

    const draftKey = ruleModal.exactClaimKeyDraft.trim();
    const draftVal = ruleModal.exactClaimValueDraft.trim();
    const resolvedExactEntries =
      draftKey && draftVal
        ? [
            ...ruleModal.exactClaims.filter((entry) => entry.key !== draftKey),
            { key: draftKey, value: draftVal },
          ]
        : ruleModal.exactClaims;
    const includeExactClaims =
      ruleModal.mode === 'create' ||
      ruleModal.exactClaimsDirty ||
      Boolean(draftKey && draftVal);
    const exactClaimsPayload = includeExactClaims
      ? Object.fromEntries(
          resolvedExactEntries
            .filter((entry) => entry.key.trim() && entry.value.trim())
            .map((entry) => [entry.key.trim(), entry.value.trim()]),
        )
      : undefined;

    const matchClaims: FederationMatchClaims = {
      sub_exact: ruleModal.subExact.trim() || null,
      sub_prefix: ruleModal.subPrefix.trim() || null,
      email: ruleModal.email.trim() || null,
      email_domain: ruleModal.emailDomain.trim() || null,
      ...listClaims,
      ...(exactClaimsPayload !== undefined
        ? { exact_claims: exactClaimsPayload }
        : {}),
      allow_unverified_email: ruleModal.allowUnverifiedEmail,
      allow_fallback_subject:
        ruleModal.mappingMode === 'explicit_principal'
          ? ruleModal.allowFallbackSubject
          : false,
    };

    const targetPrincipalId =
      ruleModal.mappingMode === 'explicit_principal'
        ? ruleModal.targetPrincipalId
        : null;

    try {
      if (ruleModal.mode === 'create') {
        const createJitTemplate =
          ruleModal.mappingMode === 'jit_human'
            ? {
                name_prefix: ruleModal.jitNamePrefix.trim() || null,
                name_source: ruleModal.jitNameSource,
                allowed_models: splitCsv(ruleModal.jitAllowedModelsText),
                allowed_upstreams: ruleModal.jitAllowedUpstreams,
                default_limits: ruleModal.jitDefaultLimits,
              }
            : null;
        await createRule.mutateAsync({
          issuer_id: ruleModal.issuerId,
          name,
          match_claims: matchClaims,
          mapping_mode: ruleModal.mappingMode,
          target_principal_id: targetPrincipalId,
          jit_template: createJitTemplate,
          token_ttl_secs: ttl,
          enabled: ruleModal.enabled,
        });
        toast.success(`Created rule ${name}`);
      } else if (ruleModal.rule) {
        const editJitTemplate =
          ruleModal.mappingMode === 'jit_human'
            ? {
                name_prefix: ruleModal.jitNamePrefix.trim() || null,
                name_source: ruleModal.jitNameSource,
                allowed_models: splitCsv(ruleModal.jitAllowedModelsText),
                ...(ruleModal.jitAllowedUpstreamsDirty
                  ? { allowed_upstreams: ruleModal.jitAllowedUpstreams }
                  : {}),
                ...(ruleModal.jitDefaultLimitsDirty
                  ? { default_limits: ruleModal.jitDefaultLimits }
                  : {}),
              }
            : null;
        await updateRule.mutateAsync({
          id: ruleModal.rule.id,
          revision: ruleModal.rule.revision,
          body: {
            name,
            match_claims: matchClaims,
            mapping_mode: ruleModal.mappingMode,
            target_principal_id: targetPrincipalId,
            jit_template: editJitTemplate,
            token_ttl_secs: ttl,
            enabled: ruleModal.enabled,
          },
        });
        toast.success(`Updated rule ${name}`);
      }
      setConflictBanner(null);
      setRuleModalSession(null);
    } catch (error) {
      const classified = classifyDialogError(error, 'Failed to save rule.');
      setRuleFormError(classified);
      if (classified.isStaleRevision) {
        setConflictBanner(classified.message);
      }
    }
  };

  const reloadLatestDeleteRule = async () => {
    if (!pendingDeleteRule) return;
    const session = deleteRuleSessionRef.current;
    const targetId = pendingDeleteRule.id;
    let result: Awaited<ReturnType<typeof rulesQuery.refetch>>;
    try {
      result = await rulesQuery.refetch();
    } catch {
      if (deleteRuleSessionRef.current !== session) return;
      setDeleteRuleError({
        isStaleRevision: true,
        message: 'Failed to load the latest rule. Retry before deleting.',
      });
      return;
    }
    if (deleteRuleSessionRef.current !== session) return;
    if (result.isError || !result.data) {
      setDeleteRuleError({
        isStaleRevision: true,
        message: 'Failed to load the latest rule. Retry before deleting.',
      });
      return;
    }
    const latest = result.data.rules.find((r) => r.id === targetId);
    if (!latest) {
      setDeleteRuleError(null);
      setDeleteRuleSession(null);
      toast.info('Rule was already deleted.');
      return;
    }
    setPendingDeleteRule(latest);
    setDeleteRuleError({
      isStaleRevision: false,
      message: `Loaded latest revision ${latest.revision} for "${latest.name}". Confirm again to delete it.`,
    });
  };

  const confirmDeleteRule = async () => {
    if (!pendingDeleteRule) return;
    setDeleteRuleError(null);
    try {
      await deleteRule.mutateAsync({
        id: pendingDeleteRule.id,
        revision: pendingDeleteRule.revision,
      });
      toast.success(`Deleted rule ${pendingDeleteRule.name}`);
      setConflictBanner(null);
      setDeleteRuleSession(null);
    } catch (error) {
      const classified = classifyDialogError(error, 'Failed to delete rule.');
      setDeleteRuleError(classified);
      if (classified.isStaleRevision) {
        setConflictBanner(classified.message);
      }
    }
  };

  const confirmUnlinkIdentity = async () => {
    if (!pendingUnlink) return;
    try {
      await unlinkIdentity.mutateAsync(pendingUnlink.id);
      toast.success(`Unlinked external identity ${pendingUnlink.subject}`);
      setPendingUnlink(null);
    } catch (error) {
      toast.error(formatMutationError(error, 'Failed to unlink identity.'));
    }
  };

  const confirmRotateSigningKey = async () => {
    try {
      const res = await rotateSigningKey.mutateAsync();
      toast.success(`Rotated signing key (${res.signing_key.kid})`);
      setRotateConfirmOpen(false);
    } catch (error) {
      toast.error(formatMutationError(error, 'Failed to rotate signing key.'));
    }
  };

  const confirmRetireSigningKey = async () => {
    if (!pendingRetireKid) return;
    try {
      await retireSigningKey.mutateAsync(pendingRetireKid);
      toast.success(`Retired signing key ${pendingRetireKid}`);
      setPendingRetireKid(null);
    } catch (error) {
      toast.error(formatMutationError(error, 'Failed to retire signing key.'));
    }
  };

  const issuerPending = createIssuer.isPending || updateIssuer.isPending;
  const rulePending = createRule.isPending || updateRule.isPending;
  const dialogOpen = Boolean(
    issuerModal || pendingDeleteIssuer || ruleModal || pendingDeleteRule,
  );

  return (
    <div
      className={cx(
        'flex flex-col gap-6 w-full max-w-[90rem] mx-auto px-4 pt-5 md:px-8 md:pt-8 lg:px-10 lg:pt-8',
        activeTab === 'config'
          ? 'pb-10 lg:h-shell lg:min-h-[36rem] lg:overflow-hidden lg:pb-6'
          : 'pb-10 lg:pb-16',
      )}
    >
      <div className="shrink-0">
        <PageHeader title="Federation" />
      </div>

      <div
        className={cx(
          'flex flex-col gap-6',
          activeTab === 'config' && 'lg:flex-1 lg:min-h-0',
        )}
      >
        <div className="shrink-0">
          <Tabs
            ariaLabel="Federation sections"
            idPrefix="federation"
            value={activeTab}
            onChange={setTab}
            items={[
              {
                value: 'config',
                label: 'Configuration',
                trailing:
                  !issuersInitialized ||
                  (issuersQuery.isFetching &&
                    issuers.length === 0) ? undefined : issuers.length > 0 ? (
                    <Badge tone="neutral">{issuers.length}</Badge>
                  ) : (
                    <span className="text-caption text-text-faint">Empty</span>
                  ),
              },
              {
                value: 'setup',
                label: 'Automated setup',
              },
            ]}
            trailing={
              <Link
                to="/connect"
                search={{ auth: 'federation' }}
                className={cx(SECTION_LINK_CLASS, 'max-md:min-h-10 md:h-9')}
              >
                <span className="max-sm:hidden">
                  User onboarding in Connect
                </span>
                <span className="sm:hidden">Connect</span>
                <ArrowUpRight className="size-3.5" aria-hidden="true" />
              </Link>
            }
          />
        </div>

        {activeTab === 'setup' ? (
          <div {...tabPanelProps('federation', 'setup')}>
            <FederationSetupPanel
              issuerCount={issuers.length}
              ruleCount={rules.length}
              issuersStatus={issuersStatus}
              rulesStatus={rulesStatus}
              serverDefaultProxyOrigin={statusQuery.data?.public_proxy_url}
              onOpenConfiguration={() => setTab('config')}
            />
          </div>
        ) : (
          <div
            {...tabPanelProps('federation', 'config')}
            className="flex flex-col gap-6 lg:flex-1 lg:min-h-0"
          >
            {conflictBanner && !dialogOpen ? (
              <div className="shrink-0">
                <Notice
                  variant="banner"
                  tone="danger"
                  title="Revision conflict"
                  action={
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => {
                        setConflictBanner(null);
                        void Promise.all([
                          issuersQuery.refetch(),
                          rulesQuery.refetch(),
                          identitiesQuery.refetch(),
                          signingKeysQuery.refetch(),
                        ]);
                      }}
                    >
                      Refresh data
                    </Button>
                  }
                >
                  {conflictBanner}
                </Notice>
              </div>
            ) : null}

            <div
              data-testid="federation-split"
              className="grid grid-cols-1 gap-6 lg:grid-cols-[276px_minmax(0,1fr)] lg:gap-0 lg:flex-1 lg:min-h-0"
            >
              {/* Left Rail: pinned header, independently scrollable OIDC issuer list, bottom-pinned Signing Keys */}
              <aside
                aria-label="OIDC issuers list"
                className="flex flex-col border-b border-border pb-4 lg:h-full lg:min-h-0 lg:border-r lg:border-b-0 lg:pr-4 lg:pb-0"
              >
                <div className="shrink-0 flex items-center justify-between gap-2 pb-3">
                  <div className="flex items-center gap-1.5">
                    <h2 className="text-label font-semibold text-text">
                      OIDC issuers
                    </h2>
                    {issuersInitialized ? (
                      <span className="text-caption text-text-faint">
                        ({issuers.length})
                      </span>
                    ) : null}
                    <HelpIcon
                      label="OIDC issuers info"
                      text="Trusted identity providers accepted on POST /v1/oauth/token (RFC 7523 jwt-bearer) or via an optional reverse-proxy IAP header."
                    />
                  </div>
                  {issuers.length > 0 ||
                  isSigningKeysSelected ||
                  isUnmatchedSelected ? (
                    <Button
                      size="sm"
                      variant="primary"
                      iconLeft={<Plus />}
                      onClick={openCreateIssuer}
                    >
                      Add issuer
                    </Button>
                  ) : null}
                </div>

                <div
                  data-testid="federation-issuer-list-scroll"
                  className="min-w-0 lg:flex-1 lg:min-h-0 lg:overflow-y-auto lg:overscroll-contain lg:pr-1"
                >
                  {!issuersInitialized && !issuersQuery.isError ? (
                    <div className="glass rounded-md overflow-hidden">
                      <table className="w-full">
                        <tbody>
                          <SkeletonRow />
                          <SkeletonRow />
                        </tbody>
                      </table>
                    </div>
                  ) : issuers.length > 0 ? (
                    <div className="flex flex-col gap-1 pb-2">
                      {issuers.map((issuer) => {
                        const isSelected =
                          !isSigningKeysSelected &&
                          !isUnmatchedSelected &&
                          selectedIssuer?.id === issuer.id;
                        const rCount = ruleCountByIssuer.get(issuer.id) ?? 0;
                        const iCount =
                          identitiesByIssuerId.get(issuer.id)?.length ?? 0;
                        return (
                          <button
                            key={issuer.id}
                            type="button"
                            aria-current={isSelected ? 'true' : undefined}
                            onClick={() => setSelectedPane(issuer.id)}
                            className={cx(
                              'w-full rounded-sm border px-3 py-2.5 text-left transition-colors',
                              'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
                              isSelected
                                ? 'border-border bg-selected text-text'
                                : 'border-transparent hover:bg-hover-bg text-text-muted',
                            )}
                          >
                            <div className="flex items-center justify-between gap-2">
                              <span className="truncate text-body-sm font-semibold text-text">
                                {issuer.name}
                              </span>
                              <div className="flex shrink-0 items-center gap-1">
                                {!issuer.enabled ? (
                                  <Badge tone="neutral">Disabled</Badge>
                                ) : null}
                                {issuer.proxy_header ? (
                                  <Badge tone="mono">IAP</Badge>
                                ) : null}
                              </div>
                            </div>
                            <div className="mt-1 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-caption text-text-faint">
                              {rulesInitialized ? (
                                <span>
                                  {rCount} {rCount === 1 ? 'rule' : 'rules'}
                                </span>
                              ) : null}
                              {identitiesInitialized && iCount > 0 ? (
                                <span>
                                  {rulesInitialized ? '· ' : ''}
                                  {iCount}
                                  {identitiesCapped ? '+' : ''}{' '}
                                  {iCount === 1 && !identitiesCapped
                                    ? 'identity'
                                    : 'identities'}
                                </span>
                              ) : null}
                              <span className="truncate font-mono text-data">
                                {rulesInitialized ||
                                (identitiesInitialized && iCount > 0)
                                  ? '· '
                                  : ''}
                                {shortIssuerHost(issuer.issuer_url)}
                              </span>
                            </div>
                          </button>
                        );
                      })}
                    </div>
                  ) : isSigningKeysSelected || isUnmatchedSelected ? (
                    <button
                      type="button"
                      onClick={() => setSelectedPane(null)}
                      className="w-full rounded-sm border border-transparent px-3 py-2 text-left text-caption text-text-muted transition-colors hover:bg-hover-bg hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
                    >
                      Issuer setup (0 configured)
                    </button>
                  ) : null}
                </div>

                {/* Rail footer: pinned to bottom of viewport height */}
                <div
                  data-testid="federation-rail-footer"
                  className="shrink-0 mt-4 space-y-1 border-t border-border pt-3 lg:mt-0 lg:pb-1"
                >
                  {issuersInitialized &&
                  identitiesInitialized &&
                  unmatchedIdentities.length > 0 ? (
                    <button
                      type="button"
                      aria-current={isUnmatchedSelected ? 'true' : undefined}
                      onClick={() => setSelectedPane(UNMATCHED_IDENTITIES_PANE)}
                      className={cx(
                        'w-full rounded-sm border px-3 py-2.5 text-left transition-colors',
                        'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
                        isUnmatchedSelected
                          ? 'border-border bg-selected text-text'
                          : 'border-transparent hover:bg-hover-bg text-text-muted',
                      )}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="inline-flex items-center gap-1.5 text-body-sm font-semibold text-text">
                          <Unlink
                            className="size-3.5 text-text-faint"
                            aria-hidden="true"
                          />
                          Unmatched identities
                        </span>
                        <Badge tone="warn">{unmatchedIdentities.length}</Badge>
                      </div>
                      <div className="mt-1 text-caption text-text-faint">
                        {identitiesCapped
                          ? 'In latest 200 loaded · no matching issuer'
                          : 'Authority not tied to a configured issuer'}
                      </div>
                    </button>
                  ) : null}
                  <button
                    type="button"
                    aria-current={isSigningKeysSelected ? 'true' : undefined}
                    onClick={() => setSelectedPane(SIGNING_KEYS_PANE)}
                    className={cx(
                      'w-full rounded-sm border px-3 py-2.5 text-left transition-colors',
                      'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1',
                      isSigningKeysSelected
                        ? 'border-border bg-selected text-text'
                        : 'border-transparent hover:bg-hover-bg text-text-muted',
                    )}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="inline-flex items-center gap-1.5 text-body-sm font-semibold text-text">
                        <KeyRound
                          className="size-3.5 text-text-faint"
                          aria-hidden="true"
                        />
                        Signing keys
                      </span>
                      {signingKeysQuery.isError ? (
                        <Badge tone="danger">Error</Badge>
                      ) : !signingKeysInitialized ? null : signingKeys.length >
                        0 ? (
                        <Badge tone="ok">
                          {
                            signingKeys.filter((k) => k.status === 'active')
                              .length
                          }{' '}
                          active
                        </Badge>
                      ) : (
                        <span className="text-caption text-text-faint">
                          Empty
                        </span>
                      )}
                    </div>
                    {activeSigningKey ? (
                      <div className="mt-1 truncate font-mono text-data text-text-faint">
                        {middleTruncate(activeSigningKey.kid, 10, 6)} ·{' '}
                        {activeSigningKey.algorithm}
                      </div>
                    ) : null}
                  </button>
                </div>
              </aside>

              {/* Right Detail Pane: independently scrollable */}
              <div
                ref={detailPaneRef}
                data-testid="federation-detail-scroll"
                className="min-w-0 space-y-8 lg:h-full lg:min-h-0 lg:overflow-y-auto lg:overscroll-contain lg:pl-6 lg:pr-2 lg:pb-6"
              >
                {isUnmatchedSelected ? (
                  <Section
                    title="Unmatched external identities"
                    titleAddon={
                      <>
                        <Badge tone="warn">{unmatchedIdentities.length}</Badge>
                        <HelpIcon
                          label="Unmatched identities info"
                          text="External identities whose stored authority URL does not match a currently configured OIDC issuer (for example after an issuer URL changed or was deleted). You can unlink stale bindings here."
                        />
                        {identitiesCapped ? (
                          <span className="text-caption text-text-faint">
                            Latest 200 loaded
                          </span>
                        ) : null}
                      </>
                    }
                  >
                    <div className={FED_TABLE_WRAPPER_CLASS}>
                      <Table className={FED_TABLE_CLASS}>
                        <TableHead className={FED_THEAD_CLASS}>
                          <TableRow>
                            <TableHeadCell>Principal</TableHeadCell>
                            <TableHeadCell>Subject</TableHeadCell>
                            <TableHeadCell>Authority</TableHeadCell>
                            <TableHeadCell>Last seen</TableHeadCell>
                            <TableHeadCell className="text-right">
                              Actions
                            </TableHeadCell>
                          </TableRow>
                        </TableHead>
                        <tbody className={FED_TBODY_CLASS}>
                          {unmatchedIdentities.map((identity) => {
                            const principalName =
                              principalNameMap.get(identity.principal_id) ??
                              identity.principal_id;
                            return (
                              <TableRow
                                key={identity.id}
                                className={FED_CARD_ROW_CLASS}
                              >
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    '@max-3xl:order-1 @max-3xl:min-w-0 @max-3xl:flex-1',
                                  )}
                                >
                                  <Link
                                    to="/principals"
                                    search={{
                                      selectedId: identity.principal_id,
                                    }}
                                    className="font-medium text-accent-text hover:underline [overflow-wrap:anywhere]"
                                  >
                                    {principalName}
                                  </Link>
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    '@max-3xl:order-3 @max-3xl:min-w-0 @max-3xl:basis-full',
                                  )}
                                >
                                  <button
                                    type="button"
                                    aria-label={`Copy subject ID ${identity.subject}`}
                                    title={identity.subject}
                                    onClick={() =>
                                      void copy(identity.subject, 'Subject ID')
                                    }
                                    className="inline-flex max-w-full min-w-0 max-md:min-h-10 items-center gap-1.5 rounded-sm border border-border-row bg-overlay-4 px-2 py-0.5 font-mono text-data text-text-muted transition-colors hover:border-border-strong hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                                  >
                                    <span className="truncate">
                                      {middleTruncate(identity.subject, 12, 8)}
                                    </span>
                                    <Copy
                                      className="size-3 shrink-0"
                                      aria-hidden="true"
                                    />
                                  </button>
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    'font-mono text-caption text-text-muted @max-3xl:order-4 @max-3xl:min-w-0 @max-3xl:basis-full [overflow-wrap:anywhere]',
                                  )}
                                >
                                  {identity.authority}
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    'text-text-muted @max-3xl:order-2 @max-3xl:shrink-0 @max-3xl:text-caption',
                                  )}
                                >
                                  <RelativeTime
                                    ts={identity.last_seen_unix_secs * 1000}
                                    compact
                                  />
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    'text-right @max-3xl:order-5 @max-3xl:shrink-0',
                                  )}
                                >
                                  <IconButton
                                    label={`Unlink ${principalName}`}
                                    title="Unlink identity"
                                    className="hover:bg-danger/12 hover:text-danger-text"
                                    onClick={() => setPendingUnlink(identity)}
                                  >
                                    <Unlink />
                                  </IconButton>
                                </TableCell>
                              </TableRow>
                            );
                          })}
                        </tbody>
                      </Table>
                    </div>
                  </Section>
                ) : isSigningKeysSelected ? (
                  <Section
                    title="Signing keys"
                    titleAddon={
                      <HelpIcon
                        label="Signing keys & rotation lifecycle"
                        text="Server-managed Ed25519 keys for short-lived federated proxy bearer tokens (at+jwt). Rotating promotes a fresh active key while keeping the prior key as verify_only so active tokens drain cleanly; retiring a verify_only key rejects remaining tokens signed by it."
                      />
                    }
                    action={
                      signingKeys.length > 0 ? (
                        <Button
                          size="sm"
                          variant="secondary"
                          iconLeft={<KeyRound />}
                          disabled={
                            signingKeysQuery.isLoading ||
                            signingKeysQuery.isError
                          }
                          onClick={() => setRotateConfirmOpen(true)}
                        >
                          Rotate signing key
                        </Button>
                      ) : undefined
                    }
                  >
                    {signingKeysQuery.isLoading ? (
                      <div className="glass rounded-md overflow-hidden">
                        <table className="w-full">
                          <tbody>
                            <SkeletonRow />
                          </tbody>
                        </table>
                      </div>
                    ) : signingKeysQuery.isError ? (
                      <Notice
                        tone="danger"
                        title="Failed to load signing keys"
                        action={
                          <Button
                            size="sm"
                            variant="secondary"
                            onClick={() => void signingKeysQuery.refetch()}
                          >
                            Retry
                          </Button>
                        }
                      >
                        {formatMutationError(
                          signingKeysQuery.error,
                          'Could not load federated signing keys.',
                        )}
                      </Notice>
                    ) : signingKeys.length === 0 ? (
                      <div className="glass rounded-md">
                        <EmptyState
                          icon={<KeyRound />}
                          title="No federated signing keys minted yet"
                          description="A signing key is bootstrapped automatically on first token exchange, or you can rotate one now."
                          action={
                            <Button
                              variant="secondary"
                              iconLeft={<KeyRound />}
                              onClick={() => setRotateConfirmOpen(true)}
                            >
                              Mint signing key
                            </Button>
                          }
                        />
                      </div>
                    ) : (
                      <div className={FED_TABLE_WRAPPER_CLASS}>
                        <Table className={FED_TABLE_CLASS}>
                          <TableHead className={FED_THEAD_CLASS}>
                            <TableRow>
                              <TableHeadCell>KID</TableHeadCell>
                              <TableHeadCell>Algorithm</TableHeadCell>
                              <TableHeadCell>Status</TableHeadCell>
                              <TableHeadCell>Created</TableHeadCell>
                              <TableHeadCell>Rotated / Retired</TableHeadCell>
                              <TableHeadCell className="text-right">
                                Actions
                              </TableHeadCell>
                            </TableRow>
                          </TableHead>
                          <tbody className={FED_TBODY_CLASS}>
                            {signingKeys.map((key) => (
                              <TableRow
                                key={key.kid}
                                className={FED_CARD_ROW_CLASS}
                              >
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    '@max-3xl:order-1 @max-3xl:min-w-0 @max-3xl:flex-1',
                                  )}
                                >
                                  <button
                                    type="button"
                                    aria-label={`Copy signing key ID ${key.kid}`}
                                    title={key.kid}
                                    onClick={() => void copy(key.kid, 'KID')}
                                    className="inline-flex max-w-full min-w-0 max-md:min-h-10 items-center gap-1.5 rounded-sm border border-border-row bg-overlay-4 px-2 py-0.5 font-mono text-data text-text-muted transition-colors hover:border-border-strong hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                                  >
                                    <span className="truncate">{key.kid}</span>
                                    <Copy
                                      className="size-3 shrink-0"
                                      aria-hidden="true"
                                    />
                                  </button>
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    'font-mono text-caption text-text-muted @max-3xl:order-3',
                                  )}
                                >
                                  {key.algorithm}
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    '@max-3xl:order-2 @max-3xl:shrink-0',
                                  )}
                                >
                                  <StatusBadge
                                    tone={signingKeyTone(key.status)}
                                    label={key.status}
                                  />
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    '@max-3xl:order-4 @max-3xl:text-caption @max-3xl:text-text-muted',
                                  )}
                                >
                                  <span className="hidden @max-3xl:inline">
                                    Created{' '}
                                  </span>
                                  <RelativeTime
                                    ts={key.created_at_unix_secs * 1000}
                                    compact
                                  />
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    '@max-3xl:order-5 @max-3xl:text-caption @max-3xl:text-text-muted',
                                  )}
                                >
                                  {key.retired_at_unix_secs ? (
                                    <>
                                      <span className="hidden @max-3xl:inline">
                                        Retired{' '}
                                      </span>
                                      <RelativeTime
                                        ts={key.retired_at_unix_secs * 1000}
                                        compact
                                      />
                                    </>
                                  ) : key.rotated_at_unix_secs ? (
                                    <>
                                      <span className="hidden @max-3xl:inline">
                                        Rotated{' '}
                                      </span>
                                      <RelativeTime
                                        ts={key.rotated_at_unix_secs * 1000}
                                        compact
                                      />
                                    </>
                                  ) : (
                                    <EmptyValue />
                                  )}
                                </TableCell>
                                <TableCell
                                  className={cx(
                                    FED_CELL_RESET_CLASS,
                                    'text-right @max-3xl:order-6 @max-3xl:basis-full @max-3xl:pt-1 @max-3xl:text-left',
                                  )}
                                >
                                  <Button
                                    size="sm"
                                    variant="danger"
                                    disabled={key.status !== 'verify_only'}
                                    onClick={() => setPendingRetireKid(key.kid)}
                                  >
                                    Retire
                                  </Button>
                                </TableCell>
                              </TableRow>
                            ))}
                          </tbody>
                        </Table>
                      </div>
                    )}
                  </Section>
                ) : issuersQuery.isError ? (
                  <Notice
                    tone="danger"
                    title="Failed to load OIDC issuers"
                    action={
                      <Button
                        size="sm"
                        variant="secondary"
                        onClick={() => void issuersQuery.refetch()}
                      >
                        Retry
                      </Button>
                    }
                  >
                    {formatMutationError(
                      issuersQuery.error,
                      'Could not load configured OIDC issuers.',
                    )}
                  </Notice>
                ) : !issuersInitialized ? (
                  <div className="glass rounded-md overflow-hidden">
                    <table className="w-full">
                      <tbody>
                        <SkeletonRow />
                        <SkeletonRow />
                      </tbody>
                    </table>
                  </div>
                ) : !selectedIssuer ? (
                  <div className="glass rounded-md">
                    <EmptyState
                      icon={<ShieldCheck />}
                      title="No OIDC issuers configured"
                      description="Add an OIDC issuer (Google, Okta, Entra, Keycloak, GitHub Actions, or Cloudflare Access) to exchange external JWTs for short-lived proxy tokens."
                      action={
                        <div className="flex flex-wrap items-center justify-center gap-2">
                          <Button
                            variant="primary"
                            iconLeft={<Terminal />}
                            onClick={() => setTab('setup')}
                          >
                            Set up with AI agent
                          </Button>
                          <Button
                            variant="secondary"
                            iconLeft={<Plus />}
                            onClick={openCreateIssuer}
                          >
                            Add issuer manually
                          </Button>
                        </div>
                      }
                    />
                  </div>
                ) : (
                  <>
                    {/* Selected Issuer Header */}
                    <div className="flex flex-wrap items-start justify-between gap-4 border-b border-border pb-5">
                      <div className="min-w-0 max-w-full space-y-2">
                        <div className="flex flex-wrap items-center gap-2">
                          <h2 className="text-title-page text-text">
                            {selectedIssuer.name}
                          </h2>
                          <button
                            type="button"
                            aria-label={`Copy issuer ID ${selectedIssuer.id}`}
                            title={selectedIssuer.id}
                            onClick={() =>
                              void copy(selectedIssuer.id, 'Issuer ID')
                            }
                            className="inline-flex max-w-full min-w-0 max-md:min-h-10 items-center gap-1.5 rounded-sm border border-border-row bg-overlay-4 px-2 py-0.5 font-mono text-data text-text-muted transition-colors hover:border-border-strong hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                          >
                            <span className="truncate">
                              {middleTruncate(selectedIssuer.id, 8, 6)}
                            </span>
                            <Copy
                              className="size-3 shrink-0"
                              aria-hidden="true"
                            />
                          </button>
                          {!selectedIssuer.enabled ? (
                            <StatusBadge tone="neutral" label="Disabled" />
                          ) : null}
                        </div>
                        <div className="flex flex-wrap items-center gap-2">
                          <button
                            type="button"
                            aria-label={`Copy issuer URL ${selectedIssuer.issuer_url}`}
                            title={selectedIssuer.issuer_url}
                            onClick={() =>
                              void copy(selectedIssuer.issuer_url, 'Issuer URL')
                            }
                            className="inline-flex max-w-full min-w-0 max-md:min-h-10 items-center gap-1.5 rounded-sm border border-border-row bg-overlay-4 px-2 py-0.5 font-mono text-data text-text-muted transition-colors hover:border-border-strong hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                          >
                            <span className="truncate">
                              {selectedIssuer.issuer_url}
                            </span>
                            <Copy
                              className="size-3 shrink-0"
                              aria-hidden="true"
                            />
                          </button>
                        </div>
                      </div>
                      <div className="flex shrink-0 flex-wrap items-center gap-2">
                        <Button
                          size="sm"
                          variant="secondary"
                          iconLeft={<Pencil />}
                          onClick={() => openEditIssuer(selectedIssuer)}
                        >
                          Edit
                        </Button>
                        <Button
                          size="sm"
                          variant="danger"
                          iconLeft={<Trash2 />}
                          onClick={() => {
                            setDeleteIssuerError(null);
                            setDeleteIssuerSession(selectedIssuer);
                          }}
                        >
                          Delete
                        </Button>
                      </div>
                    </div>

                    {/* Metadata well: Allowed audiences + Transport/subject options */}
                    <div className="well grid grid-cols-1 gap-4 p-4 md:grid-cols-2">
                      <div className="min-w-0 space-y-1.5">
                        <div className="text-caption font-medium text-text-faint">
                          Allowed audiences ({selectedIssuer.audiences.length})
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {selectedIssuer.audiences.map((aud) => (
                            <button
                              key={aud}
                              type="button"
                              aria-label={`Copy audience ${aud}`}
                              title={aud}
                              onClick={() => void copy(aud, 'Audience')}
                              className="inline-flex max-w-full min-w-0 max-md:min-h-10 items-center gap-1.5 rounded-sm border border-border-row bg-overlay-4 px-2 py-0.5 font-mono text-data text-text-muted transition-colors hover:border-border-strong hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                            >
                              <span className="truncate">
                                {middleTruncate(aud, 24, 14)}
                              </span>
                              <Copy
                                className="size-3 shrink-0"
                                aria-hidden="true"
                              />
                            </button>
                          ))}
                        </div>
                      </div>
                      <div className="min-w-0 space-y-1.5">
                        <div className="text-caption font-medium text-text-faint">
                          Transport & subject options
                        </div>
                        <div className="flex flex-wrap items-center gap-1.5">
                          {selectedIssuer.seeded_by_config ? (
                            <Badge tone="neutral">config</Badge>
                          ) : null}
                          {selectedIssuer.proxy_header ? (
                            <Badge tone="mono">
                              header: {selectedIssuer.proxy_header}
                            </Badge>
                          ) : (
                            <span className="text-body-sm text-text-muted">
                              Standard RFC 7523 jwt-bearer
                            </span>
                          )}
                          {selectedIssuer.fallback_subject_claim ? (
                            <Badge tone="mono">
                              fallback sub:{' '}
                              {selectedIssuer.fallback_subject_claim}
                            </Badge>
                          ) : null}
                        </div>
                      </div>
                    </div>

                    {/* Scoped Mapping Rules */}
                    <Section
                      title="Mapping rules"
                      titleAddon={
                        rulesInitialized ? (
                          <Badge tone="neutral">{scopedRules.length}</Badge>
                        ) : undefined
                      }
                      action={
                        !rulesInitialized ||
                        rulesQuery.isError ||
                        scopedRules.length > 0 ? (
                          <Button
                            size="sm"
                            variant="secondary"
                            iconLeft={<Plus />}
                            onClick={() => openCreateRule(selectedIssuer.id)}
                          >
                            Add rule
                          </Button>
                        ) : undefined
                      }
                    >
                      {rulesQuery.isError ? (
                        <Notice
                          tone="danger"
                          title="Failed to load mapping rules"
                          action={
                            <Button
                              size="sm"
                              variant="secondary"
                              onClick={() => void rulesQuery.refetch()}
                            >
                              Retry
                            </Button>
                          }
                        >
                          {formatMutationError(
                            rulesQuery.error,
                            'Could not load federation mapping rules.',
                          )}
                        </Notice>
                      ) : !rulesInitialized ? (
                        <div className="glass rounded-md overflow-hidden">
                          <table className="w-full">
                            <tbody>
                              <SkeletonRow />
                              <SkeletonRow />
                            </tbody>
                          </table>
                        </div>
                      ) : scopedRules.length === 0 ? (
                        <div className="glass rounded-md">
                          <EmptyState
                            icon={<ShieldCheck />}
                            title="No mapping rules for this issuer"
                            description="Add a rule to map incoming OIDC claims from this issuer to principals and token TTLs."
                            action={
                              <Button
                                variant="secondary"
                                iconLeft={<Plus />}
                                onClick={() =>
                                  openCreateRule(selectedIssuer.id)
                                }
                              >
                                Add rule
                              </Button>
                            }
                          />
                        </div>
                      ) : (
                        <div className={FED_TABLE_WRAPPER_CLASS}>
                          <Table className={FED_TABLE_CLASS}>
                            <TableHead className={FED_THEAD_CLASS}>
                              <TableRow>
                                <TableHeadCell className="w-[24%]">
                                  Rule
                                </TableHeadCell>
                                <TableHeadCell className="w-[24%]">
                                  Target
                                </TableHeadCell>
                                <TableHeadCell className="w-[37%]">
                                  Match claims
                                </TableHeadCell>
                                <TableHeadCell className="w-[7%]">
                                  TTL
                                </TableHeadCell>
                                <TableHeadCell className="w-[8%] text-right">
                                  Actions
                                </TableHeadCell>
                              </TableRow>
                            </TableHead>
                            <tbody className={FED_TBODY_CLASS}>
                              {scopedRules.map((rule) => {
                                const resolvedTargetName =
                                  rule.target_principal_id
                                    ? principalNameMap.get(
                                        rule.target_principal_id,
                                      )
                                    : undefined;
                                const claims = structuredRuleClaims(rule);
                                return (
                                  <TableRow
                                    key={rule.id}
                                    className={FED_CARD_ROW_CLASS}
                                  >
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        '@max-3xl:order-1 @max-3xl:min-w-0 @max-3xl:flex-1',
                                      )}
                                    >
                                      <div className="flex flex-wrap items-center gap-1.5">
                                        <span
                                          className="font-medium text-text [overflow-wrap:anywhere]"
                                          title={rule.id}
                                        >
                                          {rule.name}
                                        </span>
                                        {!rule.enabled ? (
                                          <Badge tone="neutral">Disabled</Badge>
                                        ) : null}
                                      </div>
                                    </TableCell>
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        '@max-3xl:order-3 @max-3xl:min-w-0 @max-3xl:basis-full',
                                      )}
                                    >
                                      {rule.target_principal_id ? (
                                        resolvedTargetName ? (
                                          <Link
                                            to="/principals"
                                            search={{
                                              selectedId:
                                                rule.target_principal_id,
                                            }}
                                            className="inline-block text-body-sm font-medium text-accent-text hover:underline [overflow-wrap:anywhere]"
                                          >
                                            → {resolvedTargetName}
                                          </Link>
                                        ) : (
                                          <div className="text-body-sm text-text-muted [overflow-wrap:anywhere]">
                                            → {rule.target_principal_id}
                                            {!principalsQuery.isLoading &&
                                            !principalsQuery.isError
                                              ? ' (unavailable)'
                                              : ''}
                                          </div>
                                        )
                                      ) : (
                                        <div>
                                          <Badge tone="accent">
                                            <Users
                                              className="size-3"
                                              aria-hidden="true"
                                            />
                                            JIT human
                                          </Badge>
                                          {rule.jit_template?.name_prefix ||
                                          (rule.jit_template?.name_source &&
                                            rule.jit_template.name_source !==
                                              'email') ? (
                                            <div className="mt-1 text-caption text-text-muted">
                                              {[
                                                rule.jit_template.name_prefix
                                                  ? `prefix: ${rule.jit_template.name_prefix}`
                                                  : null,
                                                rule.jit_template.name_source &&
                                                rule.jit_template
                                                  .name_source !== 'email'
                                                  ? `name: ${rule.jit_template.name_source}`
                                                  : null,
                                              ]
                                                .filter(Boolean)
                                                .join(' · ')}
                                            </div>
                                          ) : null}
                                        </div>
                                      )}
                                    </TableCell>
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        '@max-3xl:order-4 @max-3xl:min-w-0 @max-3xl:basis-full',
                                      )}
                                    >
                                      {claims.length === 0 ? (
                                        <span className="text-caption text-text-faint">
                                          any valid token
                                        </span>
                                      ) : (
                                        <div className="flex min-w-0 max-w-full flex-wrap items-center gap-1.5">
                                          {claims.map((claim) =>
                                            claim.isFlag ? (
                                              <Badge
                                                key={`${claim.key}:${claim.value}`}
                                                tone="mono"
                                              >
                                                {claim.key}
                                              </Badge>
                                            ) : (
                                              <button
                                                key={`${claim.key}:${claim.value}`}
                                                type="button"
                                                aria-label={`Copy ${claim.key} ${claim.value}`}
                                                title={`${claim.key}=${claim.value}`}
                                                onClick={() =>
                                                  void copy(
                                                    claim.value,
                                                    claim.key,
                                                  )
                                                }
                                                className="inline-flex max-w-full min-w-0 max-md:min-h-10 items-center overflow-hidden rounded-sm border border-border-row bg-overlay-3 font-mono text-data transition-colors hover:border-border-strong focus-visible:outline-2 focus-visible:outline-accent"
                                              >
                                                <span className="shrink-0 border-r border-border-row bg-overlay-5 px-1.5 py-0.5 text-text-faint">
                                                  {claim.key}
                                                </span>
                                                <span className="max-w-[16rem] truncate px-1.5 py-0.5 text-text">
                                                  {middleTruncate(
                                                    claim.value,
                                                    20,
                                                    10,
                                                  )}
                                                </span>
                                              </button>
                                            ),
                                          )}
                                        </div>
                                      )}
                                    </TableCell>
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        'text-body-sm text-text-muted @max-3xl:order-2 @max-3xl:shrink-0 @max-3xl:text-caption',
                                      )}
                                      title={`${rule.token_ttl_secs}s`}
                                    >
                                      <span className="hidden @max-3xl:inline">
                                        TTL{' '}
                                      </span>
                                      {formatTokenTtl(rule.token_ttl_secs)}
                                    </TableCell>
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        'text-right @max-3xl:order-5 @max-3xl:basis-full @max-3xl:pt-1 @max-3xl:text-left',
                                      )}
                                    >
                                      <div className="inline-flex items-center justify-end gap-0.5 @max-3xl:justify-start">
                                        <IconButton
                                          label={`Edit ${rule.name}`}
                                          title="Edit rule"
                                          onClick={() => openEditRule(rule)}
                                        >
                                          <Pencil />
                                        </IconButton>
                                        <IconButton
                                          label={`Delete ${rule.name}`}
                                          title="Delete rule"
                                          className="hover:bg-danger/12 hover:text-danger-text"
                                          onClick={() => {
                                            setDeleteRuleError(null);
                                            setDeleteRuleSession(rule);
                                          }}
                                        >
                                          <Trash2 />
                                        </IconButton>
                                      </div>
                                    </TableCell>
                                  </TableRow>
                                );
                              })}
                            </tbody>
                          </Table>
                        </div>
                      )}
                    </Section>

                    {/* Scoped External Identities */}
                    <Section
                      title="External identities"
                      titleAddon={
                        <>
                          {scopedIdentities.length > 0 ? (
                            <Badge tone="neutral">
                              {scopedIdentities.length}
                            </Badge>
                          ) : null}
                          <HelpIcon
                            label="External identities info"
                            text="Per-user (authority, subject) bindings created by jit_human rules for this issuer. Fixed explicit_principal mappings are listed under Mapping rules above."
                          />
                          {identitiesCapped ? (
                            <span className="text-caption text-text-faint">
                              Latest 200 loaded
                            </span>
                          ) : null}
                        </>
                      }
                    >
                      {identitiesQuery.isLoading ? (
                        <div className="glass rounded-md overflow-hidden">
                          <table className="w-full">
                            <tbody>
                              <SkeletonRow />
                            </tbody>
                          </table>
                        </div>
                      ) : identitiesQuery.isError ? (
                        <Notice
                          tone="danger"
                          title="Failed to load external identities"
                          action={
                            <Button
                              size="sm"
                              variant="secondary"
                              onClick={() => void identitiesQuery.refetch()}
                            >
                              Retry
                            </Button>
                          }
                        >
                          {formatMutationError(
                            identitiesQuery.error,
                            'Could not load linked external identities.',
                          )}
                        </Notice>
                      ) : scopedIdentities.length === 0 ? (
                        <EmptyState
                          icon={<Unlink />}
                          title={
                            identitiesCapped
                              ? 'No identities for this issuer in latest 200'
                              : 'No federated external identities yet'
                          }
                          description={
                            identitiesCapped
                              ? 'Only the 200 most recently seen external identities are loaded. Older bindings for this issuer may exist beyond this window.'
                              : 'Identities appear automatically after a user signs in via a jit_human rule for this issuer. Fixed explicit_principal mappings are shown in Mapping rules above.'
                          }
                        />
                      ) : (
                        <div className={FED_TABLE_WRAPPER_CLASS}>
                          <Table className={FED_TABLE_CLASS}>
                            <TableHead className={FED_THEAD_CLASS}>
                              <TableRow>
                                <TableHeadCell>Principal</TableHeadCell>
                                <TableHeadCell>Subject</TableHeadCell>
                                <TableHeadCell>Last seen</TableHeadCell>
                                <TableHeadCell className="text-right">
                                  Actions
                                </TableHeadCell>
                              </TableRow>
                            </TableHead>
                            <tbody className={FED_TBODY_CLASS}>
                              {scopedIdentities.map((identity) => {
                                const principalName =
                                  principalNameMap.get(identity.principal_id) ??
                                  identity.principal_id;
                                return (
                                  <TableRow
                                    key={identity.id}
                                    className={FED_CARD_ROW_CLASS}
                                  >
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        '@max-3xl:order-1 @max-3xl:min-w-0 @max-3xl:flex-1',
                                      )}
                                    >
                                      <Link
                                        to="/principals"
                                        search={{
                                          selectedId: identity.principal_id,
                                        }}
                                        className="font-medium text-accent-text hover:underline [overflow-wrap:anywhere]"
                                      >
                                        {principalName}
                                      </Link>
                                      {identity.email_snapshot &&
                                      identity.email_snapshot !==
                                        principalName ? (
                                        <div className="text-caption text-text-muted [overflow-wrap:anywhere]">
                                          {identity.email_snapshot}
                                        </div>
                                      ) : null}
                                    </TableCell>
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        '@max-3xl:order-3 @max-3xl:min-w-0 @max-3xl:basis-full',
                                      )}
                                    >
                                      <button
                                        type="button"
                                        aria-label={`Copy subject ID ${identity.subject}`}
                                        title={identity.subject}
                                        onClick={() =>
                                          void copy(
                                            identity.subject,
                                            'Subject ID',
                                          )
                                        }
                                        className="inline-flex max-w-full min-w-0 max-md:min-h-10 items-center gap-1.5 rounded-sm border border-border-row bg-overlay-4 px-2 py-0.5 font-mono text-data text-text-muted transition-colors hover:border-border-strong hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                                      >
                                        <span className="truncate">
                                          {middleTruncate(
                                            identity.subject,
                                            12,
                                            8,
                                          )}
                                        </span>
                                        <Copy
                                          className="size-3 shrink-0"
                                          aria-hidden="true"
                                        />
                                      </button>
                                    </TableCell>
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        'text-text-muted @max-3xl:order-2 @max-3xl:shrink-0 @max-3xl:text-caption',
                                      )}
                                    >
                                      <RelativeTime
                                        ts={identity.last_seen_unix_secs * 1000}
                                        compact
                                      />
                                    </TableCell>
                                    <TableCell
                                      className={cx(
                                        FED_CELL_RESET_CLASS,
                                        'text-right @max-3xl:order-4 @max-3xl:shrink-0',
                                      )}
                                    >
                                      <IconButton
                                        label={`Unlink ${principalName}`}
                                        title="Unlink identity"
                                        className="hover:bg-danger/12 hover:text-danger-text"
                                        onClick={() =>
                                          setPendingUnlink(identity)
                                        }
                                      >
                                        <Unlink />
                                      </IconButton>
                                    </TableCell>
                                  </TableRow>
                                );
                              })}
                            </tbody>
                          </Table>
                        </div>
                      )}
                    </Section>
                  </>
                )}
              </div>
            </div>
          </div>
        )}
      </div>

      <Modal
        open={Boolean(issuerModal)}
        onOpenChange={(open) => {
          if (!open && !issuerPending) setIssuerModalSession(null);
        }}
        title={
          issuerModal?.mode === 'edit' ? 'Edit OIDC issuer' : 'Add OIDC issuer'
        }
        preventDismiss={issuerPending}
        size="lg"
        footer={
          <>
            <Button
              variant="secondary"
              disabled={issuerPending}
              onClick={() => setIssuerModalSession(null)}
            >
              Cancel
            </Button>
            <Button
              variant="primary"
              loading={issuerPending}
              onClick={() => void submitIssuerModal()}
            >
              {issuerModal?.mode === 'edit' ? 'Save issuer' : 'Create issuer'}
            </Button>
          </>
        }
      >
        {issuerModal ? (
          <div className="space-y-4">
            {issuerFormError ? (
              <Notice
                tone="danger"
                title={
                  issuerFormError.isStaleRevision
                    ? 'Revision conflict'
                    : 'Unable to save issuer'
                }
                action={
                  issuerFormError.isStaleRevision && issuerModal.issuer ? (
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => void reloadLatestIssuerInModal()}
                    >
                      Reload latest
                    </Button>
                  ) : undefined
                }
              >
                {issuerFormError.message}
              </Notice>
            ) : null}
            {issuerReviewNote ? (
              <Notice tone="info" title="Latest revision loaded">
                {issuerReviewNote}
              </Notice>
            ) : null}
            <Field label="Display name">
              <input
                id="fed-issuer-name"
                disabled={issuerPending}
                className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                placeholder="Google Workspace"
                value={issuerModal.name}
                onChange={(e) =>
                  setIssuerModal({ ...issuerModal, name: e.target.value })
                }
              />
            </Field>
            <Field
              label="Issuer URL"
              hint="Must match the JWT iss claim exactly."
            >
              <input
                id="fed-issuer-url"
                disabled={issuerPending}
                className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                placeholder="https://accounts.google.com"
                value={issuerModal.issuerUrl}
                onChange={(e) =>
                  setIssuerModal({ ...issuerModal, issuerUrl: e.target.value })
                }
              />
            </Field>
            <Field
              label="Accepted audiences"
              hint="Comma or newline separated values accepted in aud."
            >
              <input
                id="fed-issuer-audiences"
                disabled={issuerPending}
                className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                placeholder="cc-lb-proxy, api://cc-lb"
                value={issuerModal.audiencesText}
                onChange={(e) =>
                  setIssuerModal({
                    ...issuerModal,
                    audiencesText: e.target.value,
                  })
                }
              />
            </Field>
            <Field
              label="JWKS URI override (optional)"
              hint="Leave empty to resolve via OIDC Discovery (/.well-known/openid-configuration)."
            >
              <input
                id="fed-issuer-jwks-uri"
                disabled={issuerPending}
                className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                placeholder="https://team.cloudflareaccess.com/cdn-cgi/access/certs"
                value={issuerModal.jwksUri}
                onChange={(e) =>
                  setIssuerModal({ ...issuerModal, jwksUri: e.target.value })
                }
              />
            </Field>
            <Field
              label="Proxy header (optional)"
              hint="Optional reverse-proxy IAP JWT header (for example cf-access-jwt-assertion or x-goog-iap-jwt-assertion) to authenticate proxy requests directly without token exchange."
            >
              <input
                id="fed-issuer-proxy-header"
                disabled={issuerPending}
                className={cx(INPUT_CLASS, PENDING_INPUT_CLASS, 'font-mono')}
                placeholder="cf-access-jwt-assertion"
                value={issuerModal.proxyHeader}
                onChange={(e) =>
                  setIssuerModal({
                    ...issuerModal,
                    proxyHeader: e.target.value,
                  })
                }
              />
            </Field>
            <details
              open={issuerModal.advancedOpen}
              onToggle={(e) => {
                const isOpen = e.currentTarget.open;
                setIssuerModal((prev) =>
                  prev && prev.advancedOpen !== isOpen
                    ? { ...prev, advancedOpen: isOpen }
                    : prev,
                );
              }}
              className="rounded-sm border border-subtle p-3"
            >
              <summary className="cursor-pointer text-body-sm font-medium text-text">
                Advanced: Inline JWKS &amp; fallback subject claim
              </summary>
              <div className="mt-3 space-y-3">
                <Field
                  label="Fallback subject claim (optional)"
                  hint="Optional claim used only when JWT sub is empty (e.g. common_name for Cloudflare Access service tokens). Matches explicit_principal sub_exact rules with allow_fallback_subject enabled."
                >
                  <input
                    id="fed-issuer-fallback-subject-claim"
                    disabled={issuerPending}
                    className={cx(
                      INPUT_CLASS,
                      PENDING_INPUT_CLASS,
                      'font-mono',
                    )}
                    placeholder="common_name"
                    value={issuerModal.fallbackSubjectClaim}
                    onChange={(e) =>
                      setIssuerModal({
                        ...issuerModal,
                        fallbackSubjectClaim: e.target.value,
                      })
                    }
                  />
                </Field>
                <Field
                  label="Inline JWKS JSON"
                  hint='Optional {"keys": [...]} JSON set. Avoids outbound JWKS HTTP fetches.'
                >
                  <textarea
                    id="fed-issuer-inline-jwks"
                    disabled={issuerPending}
                    className={cx(
                      INPUT_CLASS,
                      PENDING_INPUT_CLASS,
                      'h-24 py-2 font-mono text-caption',
                    )}
                    placeholder='{"keys": [...]}'
                    value={issuerModal.inlineJwks}
                    onChange={(e) =>
                      setIssuerModal({
                        ...issuerModal,
                        inlineJwks: e.target.value,
                      })
                    }
                  />
                </Field>
              </div>
            </details>
            <ToggleSwitch
              label="Enabled"
              disabled={issuerPending}
              checked={issuerModal.enabled}
              onChange={(e) =>
                setIssuerModal({ ...issuerModal, enabled: e.target.checked })
              }
            />
          </div>
        ) : null}
      </Modal>

      <ConfirmDialog
        open={Boolean(pendingDeleteIssuer)}
        onOpenChange={(open) => {
          if (!open && !deleteIssuer.isPending) {
            setDeleteIssuerError(null);
            setDeleteIssuerSession(null);
          }
        }}
        title="Delete OIDC issuer"
        description={
          pendingDeleteIssuer
            ? `Delete issuer "${pendingDeleteIssuer.name}" and fail future token exchanges referencing it?`
            : undefined
        }
        confirmLabel="Delete issuer"
        destructive
        pending={deleteIssuer.isPending}
        closeOnConfirm={false}
        onConfirm={() => void confirmDeleteIssuer()}
      >
        {deleteIssuerError ? (
          <Notice
            tone="danger"
            title={
              deleteIssuerError.isStaleRevision
                ? 'Revision conflict'
                : 'Cannot delete issuer'
            }
            action={
              deleteIssuerError.isStaleRevision ? (
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => void reloadLatestDeleteIssuer()}
                >
                  Reload latest
                </Button>
              ) : undefined
            }
          >
            {deleteIssuerError.message}
          </Notice>
        ) : null}
      </ConfirmDialog>

      <Modal
        open={Boolean(ruleModal)}
        onOpenChange={(open) => {
          if (!open && !rulePending) setRuleModalSession(null);
        }}
        title={
          ruleModal?.mode === 'edit' ? 'Edit mapping rule' : 'Add mapping rule'
        }
        preventDismiss={rulePending}
        size="lg"
        footer={
          <>
            <Button
              variant="secondary"
              disabled={rulePending}
              onClick={() => setRuleModalSession(null)}
            >
              Cancel
            </Button>
            <Button
              variant="primary"
              loading={rulePending}
              onClick={() => void submitRuleModal()}
            >
              {ruleModal?.mode === 'edit' ? 'Save rule' : 'Create rule'}
            </Button>
          </>
        }
      >
        {ruleModal ? (
          <div className="space-y-4">
            {ruleFormError ? (
              <Notice
                tone="danger"
                title={
                  ruleFormError.isStaleRevision
                    ? 'Revision conflict'
                    : 'Unable to save rule'
                }
                action={
                  ruleFormError.isStaleRevision && ruleModal.rule ? (
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => void reloadLatestRuleInModal()}
                    >
                      Reload latest
                    </Button>
                  ) : undefined
                }
              >
                {ruleFormError.message}
              </Notice>
            ) : null}
            {ruleReviewNote ? (
              <Notice tone="info" title="Latest revision loaded">
                {ruleReviewNote}
              </Notice>
            ) : null}
            {ruleModal.mode === 'create' ? (
              <Field label="OIDC issuer">
                <Select
                  id="fed-rule-issuer"
                  className="w-full"
                  disabled={rulePending}
                  value={ruleModal.issuerId}
                  options={issuerSelectOptions}
                  onChange={(value) =>
                    setRuleModal({ ...ruleModal, issuerId: value })
                  }
                />
              </Field>
            ) : null}
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="Rule name">
                <input
                  id="fed-rule-name"
                  disabled={rulePending}
                  className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  placeholder="eng-humans"
                  value={ruleModal.name}
                  onChange={(e) =>
                    setRuleModal({ ...ruleModal, name: e.target.value })
                  }
                />
              </Field>
              <Field label="Mapping mode">
                <Select
                  id="fed-rule-mode"
                  className="w-full"
                  disabled={rulePending}
                  value={ruleModal.mappingMode}
                  options={[
                    { value: 'jit_human', label: 'jit_human (auto-provision)' },
                    {
                      value: 'explicit_principal',
                      label: 'explicit_principal (fixed target)',
                    },
                  ]}
                  onChange={(value) => {
                    const nextMode =
                      value === 'explicit_principal'
                        ? 'explicit_principal'
                        : 'jit_human';
                    setRuleModal({
                      ...ruleModal,
                      mappingMode: nextMode,
                      allowFallbackSubject:
                        nextMode === 'explicit_principal'
                          ? ruleModal.allowFallbackSubject
                          : false,
                    });
                  }}
                />
              </Field>
            </div>

            {ruleModal.mappingMode === 'explicit_principal' ? (
              principals.length === 0 ? (
                <Notice
                  tone="info"
                  title="No principals available"
                  action={
                    <Link
                      to="/principals"
                      aria-disabled={rulePending || undefined}
                      onClick={(e) => {
                        if (rulePending) {
                          e.preventDefault();
                          return;
                        }
                        setRuleModalSession(null);
                      }}
                      className={cx(
                        buttonClassName('secondary', 'sm'),
                        rulePending && 'control-disabled',
                      )}
                    >
                      <span>Create principal</span>
                      <ArrowUpRight className="size-3.5" aria-hidden="true" />
                    </Link>
                  }
                >
                  Create a principal before binding an explicit_principal rule.
                </Notice>
              ) : (
                <Field label="Target principal">
                  <Select
                    id="fed-rule-principal"
                    className="w-full"
                    disabled={rulePending}
                    value={ruleModal.targetPrincipalId}
                    options={principalSelectOptions}
                    placeholder="Select principal…"
                    onChange={(value) =>
                      setRuleModal({ ...ruleModal, targetPrincipalId: value })
                    }
                  />
                </Field>
              )
            ) : (
              <div className="space-y-4">
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field
                    label="JIT principal name"
                    hint="Adds an 8-char suffix automatically only when an active principal already uses that name."
                  >
                    <Select
                      id="fed-rule-jit-name-source"
                      className="w-full"
                      disabled={rulePending}
                      value={ruleModal.jitNameSource}
                      options={[
                        {
                          value: 'email',
                          label: 'Email address (user@domain.com)',
                        },
                        {
                          value: 'email_local',
                          label: 'Email local part (user)',
                        },
                        {
                          value: 'sub',
                          label: 'Subject claim (sub)',
                        },
                      ]}
                      onChange={(value) =>
                        setRuleModal({
                          ...ruleModal,
                          jitNameSource:
                            value === 'email_local' || value === 'sub'
                              ? value
                              : 'email',
                        })
                      }
                    />
                  </Field>
                  <Field label="JIT name prefix (optional)">
                    <input
                      id="fed-rule-jit-prefix"
                      disabled={rulePending}
                      className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                      placeholder="warp-"
                      value={ruleModal.jitNamePrefix}
                      onChange={(e) =>
                        setRuleModal({
                          ...ruleModal,
                          jitNamePrefix: e.target.value,
                        })
                      }
                    />
                  </Field>
                </div>
                <Field
                  label="Default allowed models (optional)"
                  hint="Comma-separated model globs; empty inherits unrestricted."
                >
                  <input
                    id="fed-rule-jit-models"
                    disabled={rulePending}
                    className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                    placeholder="claude-*"
                    value={ruleModal.jitAllowedModelsText}
                    onChange={(e) =>
                      setRuleModal({
                        ...ruleModal,
                        jitAllowedModelsText: e.target.value,
                      })
                    }
                  />
                </Field>
              </div>
            )}

            {ruleModal.mappingMode === 'jit_human' ? (
              <DefaultPluginChainsSummary
                editAction={
                  <Link
                    to="/plugins"
                    search={{
                      plugin: undefined,
                      action: undefined,
                      tab: 'defaults',
                    }}
                    aria-disabled={rulePending || undefined}
                    onClick={(e) => {
                      if (rulePending) {
                        e.preventDefault();
                        return;
                      }
                      setRuleModalSession(null);
                    }}
                    className={cx(
                      SECTION_LINK_CLASS,
                      rulePending && 'control-disabled',
                    )}
                  >
                    <span>Edit defaults</span>
                    <ArrowUpRight className="size-3.5" aria-hidden="true" />
                  </Link>
                }
              />
            ) : null}

            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="sub exact">
                <input
                  id="fed-rule-sub-exact"
                  disabled={rulePending}
                  className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  placeholder="Optional exact subject"
                  value={ruleModal.subExact}
                  onChange={(e) =>
                    setRuleModal({ ...ruleModal, subExact: e.target.value })
                  }
                />
              </Field>
              <Field label="sub prefix">
                <input
                  id="fed-rule-sub-prefix"
                  disabled={rulePending}
                  className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  placeholder="repo:org/"
                  value={ruleModal.subPrefix}
                  onChange={(e) =>
                    setRuleModal({ ...ruleModal, subPrefix: e.target.value })
                  }
                />
              </Field>
              <Field label="email">
                <input
                  id="fed-rule-email"
                  disabled={rulePending}
                  className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  placeholder="alice@example.com"
                  value={ruleModal.email}
                  onChange={(e) =>
                    setRuleModal({ ...ruleModal, email: e.target.value })
                  }
                />
              </Field>
              <Field label="email domain">
                <input
                  id="fed-rule-email-domain"
                  disabled={rulePending}
                  className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  placeholder="example.com"
                  value={ruleModal.emailDomain}
                  onChange={(e) =>
                    setRuleModal({ ...ruleModal, emailDomain: e.target.value })
                  }
                />
              </Field>
            </div>

            <div className="grid gap-4 sm:grid-cols-2">
              {RULE_LIST_FIELDS.map(
                ({ key, label, item, hint, placeholder }) => {
                  const list = ruleModal.claimLists[key];
                  const addDraft = () => {
                    if (rulePending || !list.draft.trim()) return;
                    updateRuleList(key, {
                      values: resolveRuleList(list),
                      draft: '',
                      dirty: true,
                    });
                  };
                  return (
                    <div key={key} className="min-w-0 space-y-2">
                      <Field label={label} hint={hint}>
                        <input
                          id={`fed-rule-${key}`}
                          disabled={rulePending}
                          className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                          placeholder={placeholder}
                          value={list.draft}
                          onChange={(e) =>
                            updateRuleList(key, {
                              ...list,
                              draft: e.target.value,
                            })
                          }
                          onKeyDown={(e) => {
                            if (e.key === 'Enter') {
                              e.preventDefault();
                              addDraft();
                            }
                          }}
                        />
                      </Field>
                      <div className="flex flex-wrap items-center gap-2">
                        <Button
                          size="sm"
                          variant="secondary"
                          onClick={addDraft}
                          disabled={rulePending || !list.draft.trim()}
                        >
                          Add {item}
                        </Button>
                        {list.values.map((value, idx) => (
                          <span
                            key={`${value}-${idx}`}
                            className="inline-flex items-center gap-1 rounded-sm border border-subtle bg-overlay-3 px-2 py-0.5 text-caption text-text"
                          >
                            <span className="font-mono break-all">{value}</span>
                            <button
                              type="button"
                              disabled={rulePending}
                              aria-label={`Remove ${item} ${value}`}
                              onClick={() =>
                                updateRuleList(key, {
                                  ...list,
                                  values: list.values.filter(
                                    (_, index) => index !== idx,
                                  ),
                                  dirty: true,
                                })
                              }
                              className={cx(
                                'rounded-sm p-0.5 text-text-muted hover:text-text',
                                rulePending && 'control-disabled',
                              )}
                            >
                              <X className="h-3 w-3" />
                            </button>
                          </span>
                        ))}
                      </div>
                    </div>
                  );
                },
              )}
              <Field
                label="Token TTL (seconds)"
                hint="Default 900s, hard cap 3600s."
              >
                <input
                  id="fed-rule-ttl"
                  type="number"
                  min={1}
                  max={3600}
                  disabled={rulePending}
                  className={cx(INPUT_CLASS, PENDING_INPUT_CLASS)}
                  value={ruleModal.tokenTtlSecs}
                  onChange={(e) =>
                    setRuleModal({ ...ruleModal, tokenTtlSecs: e.target.value })
                  }
                />
              </Field>
            </div>

            <details
              open={ruleModal.advancedOpen}
              onToggle={(e) => {
                const isOpen = e.currentTarget.open;
                setRuleModal((prev) =>
                  prev && prev.advancedOpen !== isOpen
                    ? { ...prev, advancedOpen: isOpen }
                    : prev,
                );
              }}
              className="rounded-sm border border-subtle p-3"
            >
              <summary className="cursor-pointer text-body-sm font-medium text-text">
                Advanced claims &amp; JIT defaults
              </summary>
              <div className="mt-3 space-y-4">
                <div
                  role="group"
                  aria-label="Exact claims (key = value)"
                  className="space-y-2"
                >
                  <div className="flex flex-col gap-1">
                    <div className="flex flex-col gap-1.5">
                      <span className="text-label text-text-muted">
                        Exact claims (key = value)
                      </span>
                      <div className="grid gap-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto]">
                        <input
                          id="fed-rule-exact-claim-key"
                          disabled={rulePending}
                          className={cx(
                            INPUT_CLASS,
                            PENDING_INPUT_CLASS,
                            'font-mono',
                          )}
                          placeholder="hd"
                          aria-label="Exact claim key"
                          value={ruleModal.exactClaimKeyDraft}
                          onChange={(e) =>
                            setRuleModal({
                              ...ruleModal,
                              exactClaimKeyDraft: e.target.value,
                            })
                          }
                        />
                        <input
                          id="fed-rule-exact-claim-value"
                          disabled={rulePending}
                          className={cx(
                            INPUT_CLASS,
                            PENDING_INPUT_CLASS,
                            'font-mono',
                          )}
                          placeholder="example.com"
                          aria-label="Exact claim value"
                          value={ruleModal.exactClaimValueDraft}
                          onChange={(e) =>
                            setRuleModal({
                              ...ruleModal,
                              exactClaimValueDraft: e.target.value,
                            })
                          }
                        />
                        <Button
                          size="sm"
                          variant="secondary"
                          disabled={
                            rulePending ||
                            !ruleModal.exactClaimKeyDraft.trim() ||
                            !ruleModal.exactClaimValueDraft.trim()
                          }
                          onClick={() => {
                            const key = ruleModal.exactClaimKeyDraft.trim();
                            const value = ruleModal.exactClaimValueDraft.trim();
                            if (!key || !value) return;
                            setRuleModal({
                              ...ruleModal,
                              exactClaims: [
                                ...ruleModal.exactClaims.filter(
                                  (entry) => entry.key !== key,
                                ),
                                { key, value },
                              ],
                              exactClaimKeyDraft: '',
                              exactClaimValueDraft: '',
                              exactClaimsDirty: true,
                            });
                          }}
                        >
                          Add exact claim
                        </Button>
                      </div>
                    </div>
                    <span className="text-caption text-text-faint">
                      Every listed claim must equal the scalar JWT claim value.
                    </span>
                  </div>
                  {ruleModal.exactClaims.length > 0 ? (
                    <div className="flex flex-wrap items-center gap-2">
                      {ruleModal.exactClaims.map((entry) => (
                        <span
                          key={entry.key}
                          className="inline-flex items-center gap-1 rounded-sm border border-subtle bg-overlay-3 px-2 py-0.5 text-caption text-text"
                        >
                          <span className="font-mono break-all">
                            {entry.key}={entry.value}
                          </span>
                          <button
                            type="button"
                            disabled={rulePending}
                            aria-label={`Remove exact claim ${entry.key}`}
                            onClick={() =>
                              setRuleModal({
                                ...ruleModal,
                                exactClaims: ruleModal.exactClaims.filter(
                                  (item) => item.key !== entry.key,
                                ),
                                exactClaimsDirty: true,
                              })
                            }
                            className={cx(
                              'rounded-sm p-0.5 text-text-muted hover:text-text',
                              rulePending && 'control-disabled',
                            )}
                          >
                            <X className="h-3 w-3" />
                          </button>
                        </span>
                      ))}
                    </div>
                  ) : null}
                </div>

                {ruleModal.mappingMode === 'jit_human' ? (
                  <>
                    <div
                      role="group"
                      aria-label="Default allowed upstreams (optional)"
                      className="flex flex-col gap-1"
                    >
                      <div className="flex flex-col gap-1.5">
                        <span className="text-label text-text-muted">
                          Default allowed upstreams (optional)
                        </span>
                        <div className="flex flex-wrap items-center gap-2">
                          {upstreams.map((upstream) => {
                            const selected =
                              ruleModal.jitAllowedUpstreams.includes(
                                upstream.id,
                              );
                            return (
                              <Button
                                key={upstream.id}
                                size="sm"
                                variant={selected ? 'primary' : 'secondary'}
                                aria-pressed={selected}
                                disabled={rulePending}
                                onClick={() => {
                                  const next = selected
                                    ? ruleModal.jitAllowedUpstreams.filter(
                                        (id) => id !== upstream.id,
                                      )
                                    : [
                                        ...ruleModal.jitAllowedUpstreams,
                                        upstream.id,
                                      ];
                                  setRuleModal({
                                    ...ruleModal,
                                    jitAllowedUpstreams: next,
                                    jitAllowedUpstreamsDirty: true,
                                  });
                                }}
                              >
                                {upstream.name}
                              </Button>
                            );
                          })}
                          {ruleModal.jitAllowedUpstreams
                            .filter((id) => !upstreams.some((u) => u.id === id))
                            .map((unknownId) => (
                              <span
                                key={unknownId}
                                className="inline-flex items-center gap-1 rounded-sm border border-subtle bg-overlay-3 px-2 py-0.5 text-caption text-text"
                              >
                                <span className="font-mono break-all">
                                  {unknownId}
                                </span>
                                <button
                                  type="button"
                                  disabled={rulePending}
                                  aria-label={`Remove upstream ${unknownId}`}
                                  onClick={() =>
                                    setRuleModal({
                                      ...ruleModal,
                                      jitAllowedUpstreams:
                                        ruleModal.jitAllowedUpstreams.filter(
                                          (id) => id !== unknownId,
                                        ),
                                      jitAllowedUpstreamsDirty: true,
                                    })
                                  }
                                  className={cx(
                                    'rounded-sm p-0.5 text-text-muted hover:text-text',
                                    rulePending && 'control-disabled',
                                  )}
                                >
                                  <X className="h-3 w-3" />
                                </button>
                              </span>
                            ))}
                          {upstreamsQuery.isError ? (
                            <span className="inline-flex flex-wrap items-center gap-2 text-caption text-danger-text">
                              <span>Could not load upstreams.</span>
                              <button
                                type="button"
                                disabled={rulePending}
                                onClick={() => void upstreamsQuery.refetch()}
                                className={cx(
                                  'font-medium underline hover:no-underline',
                                  rulePending && 'control-disabled',
                                )}
                              >
                                Retry
                              </button>
                            </span>
                          ) : upstreamsQuery.isLoading &&
                            upstreams.length === 0 ? (
                            <span className="text-caption text-text-muted">
                              Loading upstreams…
                            </span>
                          ) : upstreams.length === 0 &&
                            ruleModal.jitAllowedUpstreams.length === 0 ? (
                            <span className="text-caption text-text-muted">
                              No upstreams configured (unrestricted by default).
                            </span>
                          ) : null}
                        </div>
                      </div>
                      <span className="text-caption text-text-faint">
                        Select specific upstreams for newly provisioned JIT
                        principals; leave empty to allow any upstream.
                      </span>
                    </div>

                    <div
                      role="group"
                      aria-label="Default limits (optional)"
                      className="flex flex-col gap-1"
                    >
                      <div className="flex flex-col gap-1.5">
                        <span className="text-label text-text-muted">
                          Default limits (optional)
                        </span>
                        <LimitsEditor
                          value={ruleModal.jitDefaultLimits}
                          disabled={rulePending}
                          onChange={(next) =>
                            setRuleModal({
                              ...ruleModal,
                              jitDefaultLimits: next,
                              jitDefaultLimitsDirty: true,
                            })
                          }
                        />
                      </div>
                      <span className="text-caption text-text-faint">
                        Applied to newly created JIT principals.
                      </span>
                    </div>
                  </>
                ) : null}
              </div>
            </details>

            <ToggleSwitch
              label="Allow unverified email claims"
              disabled={rulePending}
              description="Unsafe unless the IdP verifies emails without emitting email_verified=true (e.g., Cloudflare Access)."
              checked={ruleModal.allowUnverifiedEmail}
              onChange={(e) =>
                setRuleModal({
                  ...ruleModal,
                  allowUnverifiedEmail: e.target.checked,
                })
              }
            />
            <ToggleSwitch
              label="Allow fallback subject claim"
              description="Permits empty-sub tokens resolved via the issuer's fallback_subject_claim. Requires explicit_principal and sub_exact."
              checked={
                ruleModal.mappingMode === 'explicit_principal'
                  ? ruleModal.allowFallbackSubject
                  : false
              }
              disabled={
                rulePending || ruleModal.mappingMode !== 'explicit_principal'
              }
              onChange={(e) =>
                setRuleModal({
                  ...ruleModal,
                  allowFallbackSubject: e.target.checked,
                })
              }
            />
            <ToggleSwitch
              label="Enabled"
              disabled={rulePending}
              checked={ruleModal.enabled}
              onChange={(e) =>
                setRuleModal({ ...ruleModal, enabled: e.target.checked })
              }
            />
          </div>
        ) : null}
      </Modal>

      <ConfirmDialog
        open={Boolean(pendingDeleteRule)}
        onOpenChange={(open) => {
          if (!open && !deleteRule.isPending) {
            setDeleteRuleError(null);
            setDeleteRuleSession(null);
          }
        }}
        title="Delete mapping rule"
        description={
          pendingDeleteRule
            ? `Delete mapping rule "${pendingDeleteRule.name}"?`
            : undefined
        }
        confirmLabel="Delete rule"
        destructive
        pending={deleteRule.isPending}
        closeOnConfirm={false}
        onConfirm={() => void confirmDeleteRule()}
      >
        {deleteRuleError ? (
          <Notice
            tone="danger"
            title={
              deleteRuleError.isStaleRevision
                ? 'Revision conflict'
                : 'Cannot delete rule'
            }
            action={
              deleteRuleError.isStaleRevision ? (
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => void reloadLatestDeleteRule()}
                >
                  Reload latest
                </Button>
              ) : undefined
            }
          >
            {deleteRuleError.message}
          </Notice>
        ) : null}
      </ConfirmDialog>

      <ConfirmDialog
        open={Boolean(pendingUnlink)}
        onOpenChange={(open) => {
          if (!open && !unlinkIdentity.isPending) setPendingUnlink(null);
        }}
        title="Unlink external identity"
        description={
          pendingUnlink
            ? `Unlink (${pendingUnlink.authority}, ${pendingUnlink.subject}) from its cc-lb principal?`
            : undefined
        }
        confirmLabel="Unlink"
        destructive
        pending={unlinkIdentity.isPending}
        closeOnConfirm={false}
        onConfirm={() => void confirmUnlinkIdentity()}
      />

      <ConfirmDialog
        open={rotateConfirmOpen}
        onOpenChange={(open) => {
          if (!open && !rotateSigningKey.isPending) setRotateConfirmOpen(false);
        }}
        title="Rotate federated signing key"
        description="Generate a new active Ed25519 signing key and demote the current active key to verify_only so existing tokens continue verifying until expiry?"
        confirmLabel="Rotate key"
        pending={rotateSigningKey.isPending}
        closeOnConfirm={false}
        onConfirm={() => void confirmRotateSigningKey()}
      />

      <ConfirmDialog
        open={Boolean(pendingRetireKid)}
        onOpenChange={(open) => {
          if (!open && !retireSigningKey.isPending) setPendingRetireKid(null);
        }}
        title="Retire signing key"
        description={
          pendingRetireKid
            ? `Retire signing key ${pendingRetireKid}? Any unexpired proxy bearer tokens signed with this key will immediately stop working.`
            : undefined
        }
        confirmLabel="Retire key"
        destructive
        pending={retireSigningKey.isPending}
        closeOnConfirm={false}
        onConfirm={() => void confirmRetireSigningKey()}
      />
    </div>
  );
}
