import {
  createFileRoute,
  Link,
  stripSearchParams,
  useNavigate,
} from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import {
  ArrowUpRight,
  Coins,
  ExternalLink,
  KeyRound,
  Link2,
  Plus,
  PowerOff,
  RefreshCw,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Area,
  AreaChart,
  CartesianGrid,
  Label,
  Line,
  LineChart,
  ReferenceLine,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts';
import { toast } from 'sonner';
import * as z from 'zod';
import { UpstreamsListEmpty } from '../components/onboarding/ListEmptyStates';
import {
  CHART_AXIS,
  CHART_CURSOR,
  CHART_GRID,
  SeriesFillGradient,
  useChartId,
} from '../components/ui/charts';
import {
  DetailFact,
  DetailFacts,
  DetailHeader,
  DetailHeaderSkeleton,
  DetailPane,
  DetailRow,
  DetailRows,
  DetailSection,
  DetailSectionGrid,
} from '../components/ui/DetailPane';
import {
  EntityFilter,
  EntityList,
  type EntityListView,
  type EntityListViewConfig,
  EntityToolbar,
  useEntityListView,
} from '../components/ui/EntityList';
import { HelpIcon } from '../components/ui/HelpIcon';
import { SplitFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import { ProviderLogo } from '../components/ui/ProviderLogo';
import {
  Badge,
  Button,
  buttonClassName,
  ConfirmDialog,
  cx,
  EmptyState,
  Hint,
  IconButton,
  Notice,
  SegmentedControl,
  Skeleton,
  StatusBadge,
} from '../components/ui/primitives';
import { RelativeTime } from '../components/ui/RelativeTime';
import {
  FeedLiveStatus,
  RequestEventsFeed,
} from '../components/ui/RequestEventsFeed';
import { PaceLegend } from '../components/ui/UsageMeter';
import { ApiKeyAccessSection } from '../components/upstreams/ApiKeyAccessSection';
import {
  ApiKeyNotice,
  apiKeyNoticeOf,
  apiKeyUsable,
} from '../components/upstreams/ApiKeyNotice';
import { ApiUsageCard } from '../components/upstreams/ApiUsageCard';
import {
  buildQuotaChartData,
  type ChartMarker,
} from '../components/upstreams/buildQuotaChartData';
import { XaiCreditStrip } from '../components/upstreams/CreditStrip';
import {
  reportsNoCredits,
  selectCodexCredits,
  serverClockOffsetMillis,
} from '../components/upstreams/codexCredits';
import {
  apiKeyRemediationMessage,
  isAnthropicBaseUrl,
  usageFixLine,
} from '../components/upstreams/connect/apiKeyCopy';
import { ConsoleLink } from '../components/upstreams/connect/parts';
import {
  UpstreamConnectDialog,
  type UpstreamConnectTarget,
} from '../components/upstreams/connect/UpstreamConnectDialog';
import { errorMessage } from '../components/upstreams/connect/useOAuthConnectSession';
import { EndpointRow } from '../components/upstreams/EndpointRow';
import { FallbackLocationsFact } from '../components/upstreams/FallbackLocations';
import { InlineNameEditor } from '../components/upstreams/InlineNameEditor';
import { LimitResetAction } from '../components/upstreams/LimitResetAction';
import { OAuthReconnectNotice } from '../components/upstreams/OAuthReconnectNotice';
import { selectPeriodUnknownMeters } from '../components/upstreams/periodUnknownMeters';
import { QuotaObservedAt } from '../components/upstreams/QuotaObservedAt';
import {
  QuotaPeriodUnknownRow,
  QuotaWindowRow,
  QuotaWindowRowSkeleton,
  QuotaWindowRows,
} from '../components/upstreams/QuotaWindowRows';
import {
  GEMINI_GROUP_PLACEHOLDER_TEXT,
  geminiGroupPlaceholderState,
  geminiRetainedReading,
  hasQuotaCardPace,
  hasReportedXaiQuota,
  isSubscriptionInactive,
  selectQuotaCardSnapshots,
  selectQuotaDetailState,
  selectVisibleGraphWindows,
} from '../components/upstreams/quotaWindowVisibility';
import { UpstreamLinksSection } from '../components/upstreams/UpstreamLinksSection';
import { UpstreamPlanCaption } from '../components/upstreams/UpstreamPlanCaption';
import {
  countReconnectNudges,
  formatSpan,
  UPSTREAM_LATEST_WINDOWS_BY_PROVIDER,
  type UpstreamUsageRow,
  useUpstreamUsageData,
} from '../components/upstreams/UpstreamUsageTable';
import {
  FinishUsageReportSetup,
  needsUsageReportScope,
  UsageReportLinkGuide,
  UsageReportSetupProgress,
} from '../components/upstreams/UsageReportLink';
import {
  QuotaFreshnessCaption,
  upstreamHealth,
  WIF_AUTH_BLOCKED_LABEL,
} from '../components/upstreams/upstreamHealth';
import { WifDetailSection } from '../components/upstreams/WifDetailSection';
import { WarmupCardMinimal } from '../components/upstreams/warmup/WarmupCardMinimal';
import {
  ApiError,
  type ApiKeyProvider,
  apiKeyAccessOf,
  isPermissionDenied,
  keyUsageProvenance,
  MUSE_QUOTA_WINDOWS,
  type OrganizationMetadataInner,
  type UpstreamOAuthStatusResponse,
  WIF_RECONFIGURATION_REQUIRED,
  windowLabel,
  XAI_QUOTA_WINDOWS,
} from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import { getWindowColor } from '../lib/colors';
import {
  creditChartCoordinate,
  creditMiniData,
  formatCreditInteger,
} from '../lib/creditHistory';
import { fmtChartTooltipTs, formatCount } from '../lib/format';
import { isGenerationRequestKind } from '../lib/logRows';
import {
  isTerminalOAuthReconnectReason,
  type OAuthReconnectNudge,
  REFRESH_EXPIRING_SOON_SECS,
} from '../lib/oauthReconnect';
import { useEffectiveProviders } from '../lib/previewControls';
import { providerPlanLabel } from '../lib/providerPlan';
import {
  capabilitiesOf,
  classifyVertexCredential,
  isMissingCredentialError,
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
  providerOf,
  requestEventKindsForProvider,
  upstreamAttentionReason,
  upstreamAuthMode,
  upstreamKindLabel,
  upstreamMatchesAuthFilter,
  upstreamTypeLabel,
  vertexBillingUrl,
} from '../lib/providers';
import {
  type UpdateUpstreamWarmupSettingsRequest,
  type Upstream,
  useCreateUpstreamLink,
  useCreditHistory,
  useDeleteUpstream,
  usePrincipalNameMap,
  useRecheckApiKey,
  useStatus,
  useSubscriptionQuotaLatest,
  useSubscriptionQuotaSeries,
  useTriggerSubscriptionMetadataRefresh,
  useUpdateUpstreamWarmupSettings,
  useUpstreamCatalog,
  useUpstreamKeyUsage,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
  useUpstreams,
} from '../lib/queries';
import {
  formatQuotaPercent,
  QUOTA_SEVERITY_TEXT_CLASS,
  type QuotaSeverity,
  quotaSeverity,
  snapshotQuotaPacePct,
  snapshotQuotaSeverity,
  worstQuotaSeverity,
} from '../lib/quotaSeverity';
import {
  TIME_PRESET_OPTIONS,
  TIME_PRESETS,
  useSharedTimeRange,
} from '../lib/timePresets';
import { useRequestEventsFeed } from '../lib/useRequestEventsFeed';

const UPSTREAM_FILTERS = [
  'all',
  'attention',
  'disabled',
  'oauth',
  'api_key',
  'credential',
  'wif',
] as const;
type UpstreamFilter = (typeof UPSTREAM_FILTERS)[number];
const UPSTREAM_STATUS_FILTERS = ['all', 'attention', 'disabled'] as const;
type UpstreamStatusFilter = (typeof UPSTREAM_STATUS_FILTERS)[number];
const UPSTREAM_AUTH_FILTERS = [
  'all',
  'oauth',
  'api_key',
  'credential',
  'wif',
] as const;
type UpstreamAuthFilter = (typeof UPSTREAM_AUTH_FILTERS)[number];
const UPSTREAM_PROVIDER_FILTERS = ['all', ...PROVIDER_FAMILIES] as const;
type UpstreamProviderFilter = (typeof UPSTREAM_PROVIDER_FILTERS)[number];
const UPSTREAM_SORTS = ['attention', 'usage', 'name'] as const;
type UpstreamSort = (typeof UPSTREAM_SORTS)[number];

const UPSTREAM_VIEW_DEFAULTS = {
  q: '',
  filter: 'all',
  status: 'all',
  auth: 'all',
  providerFilter: 'all',
  sort: 'attention',
} as const;

const upstreamSearchSchema = z.object({
  selectedId: z.string().optional(),
  action: z.enum(['new', 'reconnect']).optional(),
  wifIdentity: z.string().optional(),
  wifProvider: z.enum(PROVIDER_FAMILIES).optional(),
  q: z.string().default('').catch(''),
  filter: z.enum(UPSTREAM_FILTERS).default('all').catch('all'),
  status: z.enum(UPSTREAM_STATUS_FILTERS).default('all').catch('all'),
  auth: z.enum(UPSTREAM_AUTH_FILTERS).default('all').catch('all'),
  providerFilter: z.enum(UPSTREAM_PROVIDER_FILTERS).default('all').catch('all'),
  sort: z.enum(UPSTREAM_SORTS).default('attention').catch('attention'),
});

export const Route = createFileRoute('/upstreams')({
  validateSearch: upstreamSearchSchema,
  // Defaults stay out of the address bar.
  search: { middlewares: [stripSearchParams(UPSTREAM_VIEW_DEFAULTS)] },
  component: UpstreamsPage,
});

const UPSTREAM_FILTER_OPTIONS: readonly {
  value: UpstreamFilter;
  label: string;
}[] = [
  { value: 'all', label: 'All upstreams' },
  { value: 'attention', label: 'Needs attention' },
  { value: 'disabled', label: 'Disabled' },
  { value: 'oauth', label: 'Subscription' },
  { value: 'api_key', label: 'API key' },
  { value: 'credential', label: 'Vertex credential' },
  { value: 'wif', label: 'Workload identity (WIF)' },
];
const UPSTREAM_SORT_OPTIONS: readonly {
  value: UpstreamSort;
  label: string;
}[] = [
  { value: 'attention', label: 'Needs attention first' },
  { value: 'usage', label: 'Highest usage' },
  { value: 'name', label: 'Name' },
];

/** The row's provider-specific window facts, in reading order. */
const ROW_WINDOWS_BY_PROVIDER: Record<
  ProviderFamily,
  readonly (readonly [string, string])[]
> = {
  anthropic: [
    ['5h', '5h'],
    ['7d', '7d'],
    ['7d_fable', 'Fable'],
  ],
  openai: [
    ['5h', '5h'],
    ['7d', '7d'],
  ],
  xai: XAI_QUOTA_WINDOWS.map((window) => [window, windowLabel(window)]),
  muse: MUSE_QUOTA_WINDOWS.map((window) => [window, windowLabel(window)]),
  gemini: [
    ['gemini_5h', windowLabel('gemini_5h')],
    ['gemini_7d', windowLabel('gemini_7d')],
    ['third_party_5h', windowLabel('third_party_5h')],
    ['third_party_7d', windowLabel('third_party_7d')],
  ],
};

/**
 * Hide provider windows only when every OAuth row proves them absent and no
 * row keeps them as a Gemini group placeholder beside a reported sibling.
 */
function visibleRowWindowsByProvider(
  rows: readonly UpstreamUsageRow[],
): Record<ProviderFamily, readonly (readonly [string, string])[]> {
  const visible: Record<
    ProviderFamily,
    readonly (readonly [string, string])[]
  > = {
    anthropic: ROW_WINDOWS_BY_PROVIDER.anthropic,
    openai: ROW_WINDOWS_BY_PROVIDER.openai,
    gemini: ROW_WINDOWS_BY_PROVIDER.gemini,
    xai: ROW_WINDOWS_BY_PROVIDER.xai,
    muse: ROW_WINDOWS_BY_PROVIDER.muse,
  };

  for (const provider of PROVIDER_FAMILIES) {
    if (provider === 'xai') continue;
    const oauthRows = rows.filter(
      (row) =>
        providerOf(row.upstream.kind) === provider &&
        row.upstream.kind.endsWith('_oauth'),
    );
    if (oauthRows.length === 0) continue;
    visible[provider] = ROW_WINDOWS_BY_PROVIDER[provider].filter(
      ([windowName]) =>
        oauthRows.some(
          (row) =>
            row.windows.find((snapshot) => snapshot.window === windowName)
              ?.state !== 'absent' ||
            geminiGroupPlaceholderState(row.windows, windowName) != null,
        ),
    );
  }

  return visible;
}

const ROW_FACTS_CLASS_BY_COUNT: Record<number, string> = {
  1: 'grid grid-cols-[repeat(1,auto)] gap-x-2.5',
  2: 'grid grid-cols-[repeat(2,auto)] gap-x-2.5',
  3: 'grid grid-cols-[repeat(3,auto)] gap-x-2.5',
  4: 'grid grid-cols-2 gap-x-2.5 gap-y-0.5',
};
const ROW_FACT_CLASS = 'grid grid-cols-[auto_4.5ch] items-baseline gap-x-1';
/** Windows whose utilization counts toward a row's peak. */
const PEAK_WINDOWS: ReadonlySet<string> = new Set([
  '5h',
  '7d',
  'gemini_5h',
  'gemini_7d',
  'third_party_5h',
  'third_party_7d',
  '7d_sonnet',
  '7d_opus',
  '7d_fable',
  ...XAI_QUOTA_WINDOWS,
  ...MUSE_QUOTA_WINDOWS,
]);

type RowSnapshot = UpstreamUsageRow['windows'][number];

/**
 * The subscription window with the highest current used%; null without one.
 * A Gemini reading retained from an earlier poll is not current.
 */
function peakSnapshot(row: UpstreamUsageRow): RowSnapshot | null {
  let peak: RowSnapshot | null = null;
  for (const snap of row.windows) {
    if (!PEAK_WINDOWS.has(snap.window) || snap.utilization == null) continue;
    if (
      geminiRetainedReading(row.windows, row.periodUnknownMeters, snap.window)
    )
      continue;
    if (peak === null || snap.utilization > (peak.utilization ?? -1))
      peak = snap;
  }
  return peak;
}

/** Highest used% (0-100) across the subscription windows; null without one. */
function peakUsedPct(row: UpstreamUsageRow): number | null {
  const utilization = peakSnapshot(row)?.utilization;
  return utilization == null ? null : utilization * 100;
}

/**
 * The row's quota severity: the worst pace-relative severity across its
 * current subscription windows at `nowUnixSecs`, the same rule each figure
 * is inked by. Disabled rows and retained Gemini readings carry none.
 */
function rowQuotaSeverity(
  row: UpstreamUsageRow,
  nowUnixSecs: number,
): QuotaSeverity {
  if (!row.upstream.enabled) return 'none';
  return worstQuotaSeverity(
    row.windows
      .filter(
        (snap) =>
          PEAK_WINDOWS.has(snap.window) &&
          !geminiRetainedReading(
            row.windows,
            row.periodUnknownMeters,
            snap.window,
          ),
      )
      .map((snap) => snapshotQuotaSeverity(snap, nowUnixSecs)),
  );
}

/**
 * A status problem worth a phrase: reconnect nudges, danger health and API
 * keys that were never verified.
 */
function rowProblem(
  row: UpstreamUsageRow,
): { tone: 'warn' | 'danger'; label: string } | null {
  if (row.nudge) return { tone: row.nudge.tone, label: row.nudge.label };
  if (isMissingCredentialError(row.upstream.status.last_apply_error))
    return { tone: 'warn', label: 'Needs credential' };
  if (row.upstream.status.last_apply_error === WIF_RECONFIGURATION_REQUIRED)
    return { tone: 'danger', label: WIF_AUTH_BLOCKED_LABEL };
  if (
    row.upstream.kind !== 'anthropic_oauth' &&
    row.upstream.kind.endsWith('_oauth') &&
    (row.upstream.status.last_apply_error || row.runtimeError)
  )
    return { tone: 'warn', label: 'Refresh failing' };
  if (
    row.upstream.enabled &&
    (row.health.tone === 'danger' || row.health.tone === 'warn')
  )
    return { tone: row.health.tone, label: row.health.label };
  const attentionReason = upstreamAttentionReason(row.upstream);
  if (attentionReason === 'apply_error')
    return { tone: 'danger', label: 'Last apply failed' };
  if (attentionReason === 'key_unverified')
    return { tone: 'warn', label: 'Key not verified' };
  if (attentionReason === 'credential_check')
    return { tone: 'warn', label: 'Credential check failed' };
  if (row.upstream.enabled && isSubscriptionInactive(row.windows))
    return { tone: 'warn', label: 'Plan inactive' };
  return null;
}

function needsAttention(row: UpstreamUsageRow, nowUnixSecs: number): boolean {
  // Disabled rows stay out of quota attention, but a confirmed OAuth nudge
  // still needs the same recovery path as an enabled row.
  if (!row.upstream.enabled) return row.nudge != null;
  const quota = rowQuotaSeverity(row, nowUnixSecs);
  return rowProblem(row) !== null || quota === 'warn' || quota === 'danger';
}

function compareUpstreamNames(
  a: UpstreamUsageRow,
  b: UpstreamUsageRow,
): number {
  return a.upstream.name.localeCompare(b.upstream.name, undefined, {
    numeric: true,
    sensitivity: 'base',
  });
}

function compareByUsage(a: UpstreamUsageRow, b: UpstreamUsageRow): number {
  return (
    (peakUsedPct(b) ?? -1) - (peakUsedPct(a) ?? -1) ||
    compareUpstreamNames(a, b)
  );
}

/**
 * Most urgent first: terminal credential failures, then danger (a danger
 * status such as unreadable credentials, or a window in pace-relative
 * danger), then warn, healthy, and disabled. Ties fall back to usage, then
 * name.
 */
function attentionRank(row: UpstreamUsageRow, nowUnixSecs: number): number {
  if (!row.upstream.enabled && row.nudge == null) return 4;
  if (row.nudge != null && isTerminalOAuthReconnectReason(row.nudge.reason))
    return 0;
  const problem = rowProblem(row);
  const quota = rowQuotaSeverity(row, nowUnixSecs);
  if (problem?.tone === 'danger' || quota === 'danger') return 1;
  if (problem || quota === 'warn') return 2;
  return row.upstream.enabled ? 3 : 4;
}

function upstreamRowId(row: UpstreamUsageRow): string {
  return row.upstream.id;
}

function UpstreamSidebarToolbar({
  q,
  status,
  auth,
  provider,
  availableProviders,
  sort,
  attentionCount,
  disabledCount,
  authCounts,
  providerCounts,
  onChange,
  onClearFacets,
}: {
  q: string;
  status: UpstreamStatusFilter;
  auth: UpstreamAuthFilter;
  provider: UpstreamProviderFilter;
  availableProviders: readonly ProviderFamily[];
  sort: UpstreamSort;
  attentionCount: number;
  disabledCount: number;
  authCounts: Record<Exclude<UpstreamAuthFilter, 'all'>, number>;
  providerCounts: Partial<Record<ProviderFamily, number>>;
  onChange: (patch: {
    q?: string;
    filter?: UpstreamFilter;
    status?: UpstreamStatusFilter;
    auth?: UpstreamAuthFilter;
    providerFilter?: UpstreamProviderFilter;
    sort?: UpstreamSort;
  }) => void;
  onClearFacets: () => void;
}) {
  const activeLabels = [
    status === 'attention'
      ? 'Needs attention'
      : status === 'disabled'
        ? 'Disabled'
        : null,
    auth === 'oauth'
      ? 'Subscription'
      : auth === 'api_key'
        ? 'API key'
        : auth === 'credential'
          ? 'Vertex credential'
          : auth === 'wif'
            ? 'WIF'
            : null,
    provider !== 'all' ? PROVIDER_LABELS[provider] : null,
  ].filter((x): x is string => x !== null);

  return (
    <EntityToolbar<UpstreamSort>
      entity="upstream"
      query={q}
      onSearch={(q) => onChange({ q })}
      activeLabels={activeLabels}
      onClear={onClearFacets}
      sort={{
        value: sort,
        label:
          sort === 'attention'
            ? 'Attention'
            : sort === 'usage'
              ? 'Highest usage'
              : 'Name',
        options: [
          { id: 'attention', label: 'Needs attention first' },
          { id: 'usage', label: 'Highest usage' },
          { id: 'name', label: 'Name (A–Z)' },
        ],
        onChange: (sort) => onChange({ sort }),
      }}
    >
      <EntityFilter<UpstreamStatusFilter>
        title="Status"
        value={status}
        onChange={(status) => onChange({ filter: 'all', status })}
        options={[
          { id: 'all', label: 'All statuses' },
          {
            id: 'attention',
            label:
              attentionCount > 0
                ? `Needs attention (${attentionCount})`
                : 'Needs attention',
          },
          {
            id: 'disabled',
            label:
              disabledCount > 0 ? `Disabled (${disabledCount})` : 'Disabled',
          },
        ]}
      />
      <EntityFilter<UpstreamAuthFilter>
        title="Auth"
        value={auth}
        onChange={(auth) => onChange({ filter: 'all', auth })}
        options={[
          { id: 'all', label: 'Any auth' },
          {
            id: 'oauth',
            label:
              authCounts.oauth > 0
                ? `Subscription (${authCounts.oauth})`
                : 'Subscription',
          },
          {
            id: 'api_key',
            label:
              authCounts.api_key > 0
                ? `API key (${authCounts.api_key})`
                : 'API key',
          },
          {
            id: 'credential',
            label:
              authCounts.credential > 0
                ? `Vertex credential (${authCounts.credential})`
                : 'Vertex credential',
          },
          {
            id: 'wif',
            label: authCounts.wif > 0 ? `WIF (${authCounts.wif})` : 'WIF',
          },
        ]}
      />
      {availableProviders.length > 1 ? (
        <EntityFilter<UpstreamProviderFilter>
          title="Provider"
          value={provider}
          onChange={(providerFilter) =>
            onChange({ filter: 'all', providerFilter })
          }
          options={[
            { id: 'all', label: 'Any provider' },
            ...availableProviders.map((id) => ({
              id,
              label:
                (providerCounts[id] ?? 0) > 0
                  ? `${PROVIDER_LABELS[id]} (${providerCounts[id]})`
                  : PROVIDER_LABELS[id],
            })),
          ]}
        />
      ) : null}
    </EntityToolbar>
  );
}

function UpstreamsPage() {
  const can = useOrdinaryPermission();
  const mayReadAccount = can('upstreams:read') && can('upstreams:read_account');
  const mayCreate = can('upstreams:create');
  const mayReconnect = can('upstream_credentials:update');
  const createUpstreamLink = useCreateUpstreamLink();
  const search = Route.useSearch();
  const providerScope = useEffectiveProviders();
  const { selectedId, action, wifIdentity, wifProvider } = search;
  const legacyFilter = search.filter ?? 'all';
  const searchStatus = search.status ?? 'all';
  const searchAuth = search.auth ?? 'all';
  const searchProvider = search.providerFilter ?? 'all';
  const effectiveStatus: UpstreamStatusFilter =
    searchStatus !== 'all'
      ? searchStatus
      : legacyFilter === 'attention' || legacyFilter === 'disabled'
        ? legacyFilter
        : 'all';
  const effectiveAuth: UpstreamAuthFilter =
    searchAuth !== 'all'
      ? searchAuth
      : legacyFilter === 'oauth' ||
          legacyFilter === 'api_key' ||
          legacyFilter === 'credential' ||
          legacyFilter === 'wif'
        ? legacyFilter
        : 'all';
  const effectiveProvider: UpstreamProviderFilter = searchProvider;
  const hasActiveFacets =
    effectiveStatus !== 'all' ||
    effectiveAuth !== 'all' ||
    effectiveProvider !== 'all';
  const view: EntityListView<UpstreamFilter, UpstreamSort> = {
    q: search.q ?? '',
    filter: legacyFilter,
    sort: search.sort ?? 'attention',
  };
  const navigate = useNavigate({ from: Route.fullPath });
  // Upstreams, the 5s /latest poll, runtime status, reconnect nudges and
  // 7-day spend in one place; the DetailView polls /latest with the same
  // key, so TanStack dedups it into one request.
  const upstreamUsage = useUpstreamUsageData(undefined, {
    creditHistory: false,
  });
  const rowWindowsByProvider = useMemo(
    () => visibleRowWindowsByProvider(upstreamUsage.rows),
    [upstreamUsage.rows],
  );
  // One dialog serves every entry point: "Add upstream" (header, empty state,
  // and the ?action=new deep link used by the command palette) and
  // Connect/Reconnect on an OAuth upstream (card button, reconnect notice,
  // ?action=reconnect).
  const [connectTarget, setConnectTarget] =
    useState<UpstreamConnectTarget | null>(null);
  const openCreate = useCallback(
    () => setConnectTarget({ mode: 'create' }),
    [],
  );
  const handledCreateAction = useRef(false);
  useEffect(() => {
    if (action !== 'new') {
      handledCreateAction.current = false;
      return;
    }
    if (handledCreateAction.current) return;
    handledCreateAction.current = true;
    if (mayCreate) {
      setConnectTarget({
        mode: 'create',
        ...(wifIdentity ? { initialWifIdentityId: wifIdentity } : {}),
        ...(wifProvider ? { initialProvider: wifProvider } : {}),
      });
    }
    navigate({
      replace: true,
      search: (previous) => ({
        ...previous,
        action: undefined,
        wifIdentity: undefined,
        wifProvider: undefined,
      }),
    });
  }, [action, mayCreate, navigate, wifIdentity, wifProvider]);

  // One clock for every quota judgment on this render: the row figures, the
  // attention filter and the attention sort.
  const nowUnixSecs = Math.floor(Date.now() / 1000);
  const viewConfig = useMemo<
    EntityListViewConfig<UpstreamUsageRow, UpstreamFilter, UpstreamSort>
  >(
    () => ({
      searchText: ({ upstream }) => {
        const plan =
          mayReadAccount && upstreamAuthMode(upstream.kind) === 'subscription'
            ? providerPlanLabel(
                providerOf(upstream.kind),
                upstream.subscription_plan,
              )
            : null;
        return [
          upstream.name,
          upstream.id,
          upstreamKindLabel(upstream.kind, upstream.credential_mode),
          upstream.wif_config?.identity_id,
          upstream.vertex?.project_id,
          upstream.openai_org_id,
          upstream.wif_principal?.organization?.name,
          upstream.wif_principal?.service_account?.name,
          plan,
          ...(upstream.links ?? []).map((link) => link.peer_name),
        ];
      },
      alwaysShowToolbar: true,
      defaultFilter: 'all',
      filters: {
        all: () => true,
        attention: (row) => needsAttention(row, nowUnixSecs),
        disabled: (row) => !row.upstream.enabled,
        oauth: (row) =>
          upstreamMatchesAuthFilter(
            row.upstream.kind,
            'oauth',
            row.upstream.credential_mode,
          ),
        api_key: (row) =>
          upstreamMatchesAuthFilter(
            row.upstream.kind,
            'api_key',
            row.upstream.credential_mode,
          ),
        credential: (row) =>
          upstreamMatchesAuthFilter(
            row.upstream.kind,
            'credential',
            row.upstream.credential_mode,
          ),
        wif: (row) =>
          upstreamMatchesAuthFilter(
            row.upstream.kind,
            'wif',
            row.upstream.credential_mode,
          ),
      },
      sorts: {
        attention: (a, b) =>
          attentionRank(a, nowUnixSecs) - attentionRank(b, nowUnixSecs) ||
          compareByUsage(a, b),
        usage: compareByUsage,
        name: compareUpstreamNames,
      },
    }),
    [mayReadAccount, nowUnixSecs],
  );
  const scopedRows = upstreamUsage.rows.filter(
    (row) =>
      providerScope === undefined ||
      providerScope.includes(providerOf(row.upstream.kind)),
  );
  const reconnectCount = countReconnectNudges(scopedRows);
  const attentionCount = useMemo(
    () => scopedRows.filter((row) => needsAttention(row, nowUnixSecs)).length,
    [scopedRows, nowUnixSecs],
  );
  const disabledCount = useMemo(
    () => scopedRows.filter((row) => !row.upstream.enabled).length,
    [scopedRows],
  );
  const authCounts = useMemo(() => {
    const counts: Record<Exclude<UpstreamAuthFilter, 'all'>, number> = {
      oauth: 0,
      api_key: 0,
      credential: 0,
      wif: 0,
    };
    for (const row of scopedRows) {
      if (row.upstream.credential_mode === 'wif') {
        counts.wif += 1;
      } else {
        const mode = upstreamAuthMode(row.upstream.kind);
        if (mode === 'subscription') counts.oauth += 1;
        else if (mode === 'google_credential') counts.credential += 1;
        else counts.api_key += 1;
      }
    }
    return counts;
  }, [scopedRows]);
  const providerCounts = useMemo(() => {
    const counts: Partial<Record<ProviderFamily, number>> = {};
    for (const row of scopedRows) {
      const p = providerOf(row.upstream.kind);
      counts[p] = (counts[p] ?? 0) + 1;
    }
    return counts;
  }, [scopedRows]);
  const availableProviders = useMemo(() => {
    const present = new Set(
      scopedRows.map((row) => providerOf(row.upstream.kind)),
    );
    return PROVIDER_FAMILIES.filter((p) => present.has(p));
  }, [scopedRows]);
  const facetFilteredRows = useMemo(() => {
    if (!hasActiveFacets) return scopedRows;
    return scopedRows.filter((row) => {
      if (effectiveStatus === 'attention' && !needsAttention(row, nowUnixSecs))
        return false;
      if (effectiveStatus === 'disabled' && row.upstream.enabled) return false;
      if (
        effectiveAuth !== 'all' &&
        !upstreamMatchesAuthFilter(
          row.upstream.kind,
          effectiveAuth,
          row.upstream.credential_mode,
        )
      ) {
        return false;
      }
      if (
        effectiveProvider !== 'all' &&
        providerOf(row.upstream.kind) !== effectiveProvider
      ) {
        return false;
      }
      return true;
    });
  }, [
    scopedRows,
    hasActiveFacets,
    effectiveStatus,
    effectiveAuth,
    effectiveProvider,
    nowUnixSecs,
  ]);
  const flatListViewRaw = useEntityListView(
    facetFilteredRows,
    { ...view, filter: 'all' },
    viewConfig,
  );
  const flatListView = {
    ...flatListViewRaw,
    narrowed: flatListViewRaw.narrowed || hasActiveFacets,
  };
  const providerCount = new Set(
    flatListView.visible.map((row) => providerOf(row.upstream.kind)),
  ).size;
  const groupByProvider = providerCount > 1;
  const listView = groupByProvider
    ? {
        ...flatListView,
        visible: [...flatListView.visible].sort(
          (a, b) =>
            PROVIDER_FAMILIES.indexOf(providerOf(a.upstream.kind)) -
            PROVIDER_FAMILIES.indexOf(providerOf(b.upstream.kind)),
        ),
      }
    : flatListView;

  const selectedRow = scopedRows.find((row) => row.upstream.id === selectedId);
  const selected = selectedRow?.upstream ?? null;
  // `resetScroll: false`: the router's scroll restoration would otherwise
  // snap the list pane back to its top on every selection, so arrowing to
  // a row below the fold would leave it out of view.
  const select = (id: string | undefined) =>
    navigate({
      search: {
        selectedId: id,
        ...view,
        status: effectiveStatus,
        auth: effectiveAuth,
        providerFilter: effectiveProvider,
      },
      resetScroll: false,
    });
  const changeView = (
    patch: Partial<EntityListView<UpstreamFilter, UpstreamSort>> & {
      status?: UpstreamStatusFilter;
      auth?: UpstreamAuthFilter;
      providerFilter?: UpstreamProviderFilter;
    },
  ) =>
    navigate({
      replace: true,
      resetScroll: false,
      search: {
        selectedId,
        ...view,
        status: effectiveStatus,
        auth: effectiveAuth,
        providerFilter: effectiveProvider,
        ...patch,
      },
    });

  // From md the detail pane is never blank: pick the first row of the
  // current sort and filter. The sorts rank by quota and connection status,
  // so wait for both; picking earlier selects a row that then sorts away
  // from the top.
  const firstVisibleId = listView.visible[0]?.upstream.id;
  const sortInputsPending =
    upstreamUsage.isLoading ||
    upstreamUsage.quotaPending ||
    upstreamUsage.statusPending;
  useEffect(() => {
    if (sortInputsPending || selected || !firstVisibleId) return;
    if (window.matchMedia('(min-width: 768px)').matches) {
      navigate({
        search: (previous) => ({ ...previous, selectedId: firstVisibleId }),
        replace: true,
        resetScroll: false,
      });
    }
  }, [sortInputsPending, selected, firstVisibleId, navigate]);

  const total = scopedRows.length;
  const denied = isPermissionDenied(upstreamUsage.inventoryError);

  return (
    <SplitFrame>
      <EntityList
        className={cx(
          'w-full shrink-0 border-r border-subtle md:w-[360px] xl:w-[400px]',
          selected ? 'hidden md:flex' : 'flex',
        )}
        title="Upstreams"
        noun="upstreams"
        groupLabel={
          groupByProvider
            ? (row) => PROVIDER_LABELS[providerOf(row.upstream.kind)]
            : undefined
        }
        countLine={
          upstreamUsage.isLoading
            ? null
            : [
                `${formatCount(total)} ${total === 1 ? 'upstream' : 'upstreams'}`,
                reconnectCount > 0
                  ? `${formatCount(reconnectCount)} need${reconnectCount === 1 ? 's' : ''} reconnect`
                  : null,
              ]
                .filter(Boolean)
                .join(' · ')
        }
        action={
          mayCreate && !denied ? (
            <Button
              size="sm"
              variant="primary"
              iconLeft={<Plus />}
              onClick={openCreate}
            >
              Add upstream
            </Button>
          ) : undefined
        }
        loading={upstreamUsage.isLoading}
        totalCount={total}
        result={listView}
        toolbar={{
          view,
          filterOptions: UPSTREAM_FILTER_OPTIONS,
          sortOptions: UPSTREAM_SORT_OPTIONS,
          onViewChange: changeView,
          onClear: () =>
            changeView({
              q: '',
              filter: 'all',
              status: 'all',
              auth: 'all',
              providerFilter: 'all',
            }),
        }}
        toolbarSlot={
          <UpstreamSidebarToolbar
            q={view.q}
            status={effectiveStatus}
            auth={effectiveAuth}
            provider={effectiveProvider}
            availableProviders={availableProviders}
            sort={view.sort}
            attentionCount={attentionCount}
            disabledCount={disabledCount}
            authCounts={authCounts}
            providerCounts={providerCounts}
            onChange={changeView}
            onClearFacets={() =>
              changeView({
                filter: 'all',
                status: 'all',
                auth: 'all',
                providerFilter: 'all',
              })
            }
          />
        }
        getId={upstreamRowId}
        renderRow={(row) => {
          const { upstream } = row;
          const provider = providerOf(upstream.kind);
          const rowWindows =
            provider === 'xai'
              ? ROW_WINDOWS_BY_PROVIDER.xai.filter(([window]) =>
                  row.windows.some(
                    (snap) =>
                      snap.window === window && hasReportedXaiQuota(snap),
                  ),
                )
              : rowWindowsByProvider[provider];
          const oauth = upstream.kind.endsWith('_oauth');
          const quotaPending = oauth && upstreamUsage.quotaPending;
          const peakSnap = oauth ? peakSnapshot(row) : null;
          const peak =
            peakSnap?.utilization == null ? null : peakSnap.utilization * 100;
          const problem = rowProblem(row);
          const credits =
            upstream.enabled && upstream.kind === 'openai_oauth'
              ? selectCodexCredits(
                  row.windows,
                  row.creditMaxStalenessSecs,
                  Date.now() + (row.creditClockOffsetMillis ?? 0),
                )
              : null;
          const creditValue = formatCreditInteger(
            credits?.balanceStale ? null : credits?.balance,
          );
          const hasCreditValue = creditValue !== '—';
          const facts = oauth
            ? rowWindows.flatMap(([windowName]) => {
                const snap = row.windows.find((s) => s.window === windowName);
                if (
                  snap?.state === 'absent' ||
                  snap?.state === 'unobserved' ||
                  snap?.utilization == null ||
                  !Number.isFinite(snap.utilization)
                ) {
                  return [];
                }
                const retained = geminiRetainedReading(
                  row.windows,
                  row.periodUnknownMeters,
                  windowName,
                );
                const ageSecs =
                  snap.age_secs ??
                  (snap.observed_at_unix_millis == null
                    ? null
                    : nowUnixSecs - snap.observed_at_unix_millis / 1000);
                return [
                  {
                    window: windowName,
                    used: snap.utilization * 100,
                    severity: retained
                      ? ('none' as const)
                      : snapshotQuotaSeverity(snap, nowUnixSecs),
                    // An earlier poll's reading: never shown as current.
                    stale: retained
                      ? ageSecs == null
                        ? 'Stale reading'
                        : `Stale reading, ${formatSpan(ageSecs)} ago`
                      : null,
                  },
                ];
              })
            : [];
          const factsText = facts
            .map(
              (f) =>
                `${windowLabel(f.window, { long: true })} ${formatQuotaPercent(f.used)}${f.stale ? ` (${f.stale})` : ''}`,
            )
            .join(' · ');
          return {
            leading: upstream.enabled ? (
              <ProviderLogo provider={provider} size={16} />
            ) : (
              <span className="inline-flex items-center gap-2">
                <ProviderLogo
                  provider={provider}
                  size={16}
                  className="grayscale opacity-40"
                />
                <PowerOff
                  aria-hidden="true"
                  className="size-3.5"
                  strokeWidth={1.75}
                />
              </span>
            ),
            name: upstream.name,
            muted: !upstream.enabled,
            srOnly: upstream.enabled ? undefined : 'Disabled',
            title: [
              upstream.name,
              !upstream.enabled ? 'Disabled' : null,
              problem?.label,
              factsText ? `${factsText} used` : null,
              (oauth && provider !== 'anthropic') ||
              row.runtimeError === WIF_RECONFIGURATION_REQUIRED
                ? null
                : row.runtimeError,
            ]
              .filter(Boolean)
              .join('\n'),
            trailing: !upstream.enabled ? null : quotaPending ? (
              <Skeleton as="span" className="inline-block h-4 w-8" />
            ) : peakSnap != null && peak != null ? (
              <>
                <span
                  className={
                    QUOTA_SEVERITY_TEXT_CLASS[
                      snapshotQuotaSeverity(peakSnap, nowUnixSecs)
                    ]
                  }
                >
                  {formatQuotaPercent(peak)}
                </span>
                <span className="sr-only"> used</span>
              </>
            ) : upstream.credential_mode === 'wif' ? (
              <Badge tone="neutral">WIF</Badge>
            ) : null,
            caption: (
              <>
                <UpstreamPlanCaption
                  mayReadAccount={mayReadAccount}
                  upstream={upstream}
                />
                {problem ? (
                  <>
                    <span
                      aria-hidden="true"
                      className={cx('status-dot shrink-0', problem.tone)}
                    />
                    <span
                      className={cx(
                        'truncate',
                        problem.tone === 'danger'
                          ? 'text-danger-text'
                          : 'text-warn-text',
                      )}
                    >
                      {problem.label}
                    </span>
                  </>
                ) : null}
                {upstream.links && upstream.links.length > 0 ? (
                  <span className="inline-flex min-w-0 items-center gap-1 text-text-faint">
                    <Link2 className="size-3 shrink-0" aria-hidden="true" />
                    <span className="truncate">
                      {upstream.links.length === 1
                        ? upstream.links[0]?.direction === 'outgoing'
                          ? `Credits: ${upstream.links[0].peer_name}`
                          : `From ${upstream.links[0]?.peer_name}`
                        : upstream.links[0]?.direction === 'outgoing'
                          ? `${upstream.links.length} credit upstreams`
                          : `${upstream.links.length} subscriptions`}
                    </span>
                  </span>
                ) : null}
              </>
            ),
            captionTrailingBelow:
              upstream.enabled && provider === 'gemini' && oauth,
            captionTrailing: !upstream.enabled ? null : quotaPending ? (
              <Skeleton as="span" className="inline-block h-3 w-24" />
            ) : oauth && (rowWindows.length > 0 || hasCreditValue) ? (
              <span
                className={
                  ROW_FACTS_CLASS_BY_COUNT[
                    rowWindows.length + (hasCreditValue ? 1 : 0)
                  ]
                }
                data-testid="upstream-row-quota"
              >
                {rowWindows.map(([windowName, label]) => {
                  const snap = row.windows.find(
                    (candidate) => candidate.window === windowName,
                  );
                  const placeholder = geminiGroupPlaceholderState(
                    row.windows,
                    windowName,
                  );
                  if (placeholder != null) {
                    const status = GEMINI_GROUP_PLACEHOLDER_TEXT[placeholder];
                    return (
                      <span
                        key={windowName}
                        className={ROW_FACT_CLASS}
                        data-window={windowName}
                        data-placeholder={placeholder}
                        title={`${windowLabel(windowName, { long: true })}: ${status}`}
                      >
                        <span className="text-text-faint">
                          {windowLabel(windowName)}
                        </span>
                        <span className="text-right text-text-faint">
                          <span aria-hidden="true">—</span>
                          <span className="sr-only">{status}</span>
                        </span>
                      </span>
                    );
                  }
                  if (snap?.state === 'absent') {
                    return (
                      <span
                        key={windowName}
                        className={ROW_FACT_CLASS}
                        data-window={windowName}
                      >
                        <span className="sr-only">No {label} window</span>
                        <span aria-hidden="true" className="invisible">
                          {label}
                        </span>
                      </span>
                    );
                  }
                  const fact = facts.find((f) => f.window === windowName);
                  if (fact?.stale != null) {
                    return (
                      <span
                        key={windowName}
                        className={ROW_FACT_CLASS}
                        data-window={windowName}
                        data-state="stale"
                        title={`${windowLabel(windowName, { long: true })}: last reading ${formatQuotaPercent(fact.used)} · ${fact.stale}`}
                      >
                        <span className="text-text-faint">
                          {windowLabel(windowName)}
                        </span>
                        <span className="text-right text-warn-text">
                          <span aria-hidden="true">Stale</span>
                          <span className="sr-only">{`${fact.stale}: last reading ${formatQuotaPercent(fact.used)}`}</span>
                        </span>
                      </span>
                    );
                  }
                  const severity = fact?.severity ?? 'none';
                  return (
                    <span
                      key={windowName}
                      aria-hidden={fact ? undefined : true}
                      className={cx(ROW_FACT_CLASS, !fact && 'invisible')}
                      data-window={windowName}
                    >
                      <span
                        className="text-text-faint"
                        title={windowLabel(windowName, { long: true })}
                      >
                        {windowLabel(windowName)}
                      </span>
                      <span
                        className={cx(
                          'text-right',
                          severity === 'warn' || severity === 'danger'
                            ? QUOTA_SEVERITY_TEXT_CLASS[severity]
                            : 'text-text-muted',
                        )}
                      >
                        {fact ? formatQuotaPercent(fact.used) : ''}
                      </span>
                    </span>
                  );
                })}
                {hasCreditValue ? (
                  <span
                    className="inline-flex items-center gap-1 whitespace-nowrap text-text-muted"
                    data-slot="upstream-row-credits"
                    title={`Credits: ${creditValue}`}
                  >
                    <Coins aria-hidden="true" className="size-3 shrink-0" />
                    <span className="sr-only">Credits: </span>
                    {creditValue}
                  </span>
                ) : null}
              </span>
            ) : null,
          };
        }}
        selectedId={selectedId}
        onSelect={select}
        empty={
          <UpstreamsListEmpty onCreate={mayCreate ? openCreate : undefined} />
        }
        unavailable={denied ? <PermissionState /> : undefined}
        skeletonTestId="upstream-list-loading-row"
      />

      {/* Phones show the list or the selected upstream, never both; from md
          the detail sits beside the list and DetailPane owns its scroll.
          Keyed by the selection so each upstream opens at the top. */}
      <div
        key={selected?.id ?? 'none'}
        className={cx(
          'min-h-0 min-w-0 flex-1 flex-col',
          denied ? 'hidden' : selected ? 'flex' : 'hidden md:flex',
        )}
        data-testid="upstream-detail-pane"
      >
        {denied ? null : selected ? (
          <DetailView
            key={selected.id}
            upstream={selected}
            reconnectNudge={selectedRow?.nudge}
            onBack={() => select(undefined)}
            onSelectUpstream={(id) => select(id)}
            onCreateAndLinkWif={(source) =>
              setConnectTarget({
                mode: 'create',
                initialProvider: providerOf(source.kind),
                initialCredentialMode: 'wif',
                linkFromUpstream: { id: source.id, name: source.name },
              })
            }
            onCreateAndLinkApiKey={(source) =>
              setConnectTarget({
                mode: 'create',
                initialProvider: providerOf(source.kind),
                initialCredentialMode: 'api_key',
                linkFromUpstream: { id: source.id, name: source.name },
              })
            }
            onConnect={() =>
              setConnectTarget({ mode: 'reconnect', upstream: selected })
            }
          />
        ) : upstreamUsage.isLoading ? (
          <UpstreamDetailLoadingShell />
        ) : total ? (
          <div className="flex flex-1 items-center justify-center px-4 md:px-8">
            <EmptyState
              headingLevel={2}
              title="Select an upstream"
              description="Pick an upstream from the list to see its configuration, OAuth state, and recent requests."
            />
          </div>
        ) : (
          <div className="flex flex-1 items-center justify-center px-4 md:px-8">
            <EmptyState
              headingLevel={2}
              title="Upstream details appear here"
              description="Quota, OAuth state, settings, and recent requests show here once you add an upstream."
            />
          </div>
        )}
      </div>

      <UpstreamConnectDialog
        target={
          !denied &&
          (connectTarget?.mode === 'reconnect' ? mayReconnect : mayCreate)
            ? connectTarget
            : null
        }
        onClose={() => setConnectTarget(null)}
        onCreated={async (created) => {
          const linkSource =
            connectTarget?.mode === 'create'
              ? connectTarget.linkFromUpstream
              : undefined;
          if (linkSource) {
            try {
              await createUpstreamLink.mutateAsync({
                sourceId: linkSource.id,
                body: {
                  target_upstream_id: created.id,
                  relation: 'subscription_credits',
                },
              });
              toast.success(`Linked to ${linkSource.name}`);
            } catch (err) {
              toast.error(
                err instanceof Error
                  ? `Created ${created.name}, but linking failed: ${err.message}`
                  : `Created ${created.name}, but linking failed.`,
              );
            }
          }
          select(created.id);
        }}
      />
    </SplitFrame>
  );
}

const QUOTA_HISTORY_RANGES = TIME_PRESETS;
const QUOTA_HISTORY_RANGE_OPTIONS = TIME_PRESET_OPTIONS;
// Loading placeholder mirrors SegmentedControl (size md) so nothing shifts.
const QUOTA_HISTORY_RANGE_GROUP_CLASS =
  'inline-flex items-center gap-0.5 rounded-sm border border-subtle bg-overlay-2 p-0.5';
const QUOTA_HISTORY_RANGE_ITEM_CLASS =
  'h-9 md:h-[1.625rem] px-2.5 text-xs rounded-sm';
const QUOTA_CHART_HEIGHT = 280;

/**
 * Windows that keep a gradient fill in the quota-history chart: the two
 * shared windows, Gemini's model-family windows, xAI's and Muse's subscription
 * windows and Anthropic's Fable window. Legacy model windows and Anthropic overage
 * draw as bare strokes so five-plus overlapping windows stay readable.
 * Unified restrictions and Codex credits never draw.
 */
const QUOTA_FILL_WINDOWS: Record<string, true> = {
  '5h': true,
  '7d': true,
  gemini_5h: true,
  gemini_7d: true,
  third_party_5h: true,
  third_party_7d: true,
  xai_weekly: true,
  xai_monthly: true,
  muse_5h: true,
  muse_7d: true,
  '7d_fable': true,
};

function IdentitySkeleton() {
  return (
    <div
      data-testid="upstream-metadata-loading"
      className="grid grid-cols-2 gap-x-6 gap-y-4 @2xl:grid-cols-3 @4xl:grid-cols-4"
    >
      {['w-24', 'w-20', 'w-28', 'w-16'].map((width) => (
        <div key={width} className="flex flex-col gap-1.5">
          <Skeleton className="h-3 w-16" />
          <Skeleton className={cx('h-4', width)} />
        </div>
      ))}
    </div>
  );
}

function UpstreamDetailLoadingShell() {
  return (
    <DetailPane
      data-testid="upstream-detail-loading-shell"
      aria-busy="true"
      aria-label="Loading upstream details"
      header={<DetailHeaderSkeleton />}
    >
      <DetailSectionGrid>
        <DetailSection
          span="full"
          title="Quota"
          description={<Skeleton as="span" className="block h-4 w-56" />}
        >
          <QuotaWindowRows>
            {Array.from({ length: 3 }).map((_, index) => (
              <QuotaWindowRowSkeleton key={index} />
            ))}
          </QuotaWindowRows>
        </DetailSection>
        <DetailSection
          span="full"
          title="Quota history"
          action={
            <div
              aria-hidden="true"
              className={QUOTA_HISTORY_RANGE_GROUP_CLASS}
              data-testid="quota-history-range-control"
            >
              {QUOTA_HISTORY_RANGES.map((range) => (
                <span
                  key={range}
                  className={cx(
                    'skeleton inline-flex items-center justify-center',
                    QUOTA_HISTORY_RANGE_ITEM_CLASS,
                  )}
                >
                  <span className="invisible">{range}</span>
                </span>
              ))}
            </div>
          }
        >
          <div>
            <div
              data-testid="quota-history-legend-slot"
              className="mb-3 flex min-h-5 flex-wrap items-center gap-x-5 gap-y-1"
            >
              <Skeleton className="h-3 w-20" />
              <Skeleton className="h-3 w-20" />
            </div>
            <Skeleton
              className="w-full"
              style={{ height: QUOTA_CHART_HEIGHT }}
            />
          </div>
        </DetailSection>
        <DetailSection collapsible defaultOpen title="Account metadata">
          <div
            data-testid="upstream-detail-loading-metadata"
            className="min-h-9"
          >
            <IdentitySkeleton />
          </div>
        </DetailSection>
      </DetailSectionGrid>
    </DetailPane>
  );
}

type OAuthBadge = { tone: 'ok' | 'warn' | 'danger' | 'neutral'; label: string };

// Refresh tokens live on a multi-week clock, so "soon" is measured in days.
function refreshTokenExpiryTone(
  expiresAtUnixSecs: number,
): 'ok' | 'warn' | 'danger' {
  const now = Math.floor(Date.now() / 1000);
  if (expiresAtUnixSecs <= now) return 'danger';
  if (expiresAtUnixSecs - now < REFRESH_EXPIRING_SOON_SECS) return 'warn';
  return 'ok';
}

// The reconnect classifier owns terminal failures and the mode-specific login
// deadline. A usable credential can be green; an observed retry or a lapsed
// renewable access token remains yellow, never a new reconnect requirement.
function oauthBadge(
  entry: UpstreamOAuthStatusResponse | undefined,
  reconnect: OAuthReconnectNudge | null,
  lastApplyError: string | null | undefined,
  nowUnixSecs: number,
): OAuthBadge {
  if (entry?.status === 'wrong_kind')
    return { tone: 'neutral', label: 'Unknown' };
  if (entry?.status === 'corrupted')
    return { tone: 'danger', label: 'Reconnect required' };
  if (reconnect?.tone === 'danger')
    return {
      tone: 'danger',
      label:
        reconnect.reason === 'long_lived_expired' ||
        reconnect.reason === 'refresh_token_expired' ||
        reconnect.reason === 'access_token_expired'
          ? 'Login expired'
          : 'Reconnect required',
    };
  if (!entry) return { tone: 'neutral', label: 'Unknown' };
  if (!entry.has_credentials || entry.status === 'missing')
    return { tone: 'neutral', label: 'Not connected' };
  if (lastApplyError)
    return {
      tone: 'warn',
      label: entry.mode === 'long_lived_365d' ? 'Degraded' : 'Retrying',
    };
  if (reconnect?.tone === 'warn')
    return {
      tone: 'warn',
      label:
        reconnect.reason === 'refresh_token_missing'
          ? 'Refresh missing'
          : 'Login expiring',
    };
  if (entry.mode == null || entry.expires_at_unix_secs == null)
    return { tone: 'neutral', label: 'Unknown' };
  if (entry.kind === 'anthropic_oauth' && entry.mode === 'long_lived_365d')
    return { tone: 'ok', label: 'Long-lived' };
  if (entry.kind === 'anthropic_oauth' && !entry.can_refresh)
    return { tone: 'warn', label: 'Renewal unavailable' };
  if (entry.can_refresh && entry.expires_at_unix_secs <= nowUnixSecs)
    return { tone: 'warn', label: 'Renewing' };
  return { tone: 'ok', label: 'Connected' };
}

function PromotionalCreditsBadge({
  orgMeta,
}: {
  orgMeta: OrganizationMetadataInner | null | undefined;
}) {
  const hasAny =
    orgMeta?.overage_credit_granted === true ||
    orgMeta?.overage_credit_eligible === true ||
    (orgMeta?.overage_credit_amount_minor_units != null &&
      orgMeta.overage_credit_amount_minor_units > 0);
  if (!hasAny || !orgMeta) {
    return null;
  }
  const amount = orgMeta.overage_credit_amount_minor_units;
  const currency = orgMeta.overage_credit_currency ?? 'USD';
  const amountText =
    amount == null
      ? '—'
      : `${(amount / 100).toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })} ${currency}`;
  const status = orgMeta.overage_credit_granted
    ? 'Granted'
    : orgMeta.overage_credit_eligible
      ? 'Eligible'
      : 'Available';
  return (
    <Notice tone={orgMeta.overage_credit_granted ? 'success' : 'info'}>
      Promo credits:{' '}
      <span className="tabular-nums text-text">{amountText}</span> · {status}
    </Notice>
  );
}

function TrialBanner({
  orgMeta,
}: {
  orgMeta: OrganizationMetadataInner | null | undefined;
}) {
  if (!orgMeta?.claude_code_trial_ends_at) return null;
  return (
    <Notice>
      Claude Code trial ends{' '}
      <RelativeTime ts={orgMeta.claude_code_trial_ends_at * 1000} />
    </Notice>
  );
}

function PaymentWarning({
  orgMeta,
}: {
  orgMeta: OrganizationMetadataInner | null | undefined;
}) {
  if (!orgMeta?.payment_auth_hosted_invoice_url) return null;
  return (
    <Notice
      tone="warning"
      action={
        <a
          href={orgMeta.payment_auth_hosted_invoice_url}
          target="_blank"
          rel="noreferrer"
          className="inline-flex items-center gap-1 rounded-sm text-text underline decoration-border-strong underline-offset-2 transition-colors hover:decoration-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        >
          Open invoice <ExternalLink className="w-3 h-3" />
        </a>
      }
    >
      Payment authorization is required for this organization.
    </Notice>
  );
}

export function DetailView({
  upstream,
  reconnectNudge = null,
  onBack,
  onConnect,
  onSelectUpstream,
  onCreateAndLinkWif,
  onCreateAndLinkApiKey,
}: {
  upstream: Upstream;
  reconnectNudge?: OAuthReconnectNudge | null;
  onBack: () => void;
  /** Opens the shared connect dialog for this provider. */
  onConnect: () => void;
  onSelectUpstream?: (id: string) => void;
  onCreateAndLinkWif?: (source: Upstream) => void;
  onCreateAndLinkApiKey?: (source: Upstream) => void;
}) {
  const can = useOrdinaryPermission();
  const canCreate = can('upstreams:create');
  const canEdit = can('upstreams:update');
  const canDelete = can('upstreams:delete');
  const canReplace = can('upstream_credentials:update');
  const canUpdateOpenaiOrgKey = can('openai_org_credential:update');
  const canEditVertexTarget = canEdit && upstream.vertex?.express === false;
  const canRecheck = can('upstreams:probe_stored');
  const { action } = Route.useSearch();
  const capabilities = capabilitiesOf(upstream.kind);
  const isWif = upstream.credential_mode === 'wif';
  const authMode = upstreamAuthMode(upstream.kind);
  const isSubscription = authMode === 'subscription';
  const isApiKey = authMode === 'api_key' && !isWif;
  const isVertexCredential = authMode === 'google_credential' && !isWif;
  const catalogQ = useUpstreamCatalog(true);
  const [linkPickerOpen, setLinkPickerOpen] = useState(false);
  const [openaiDrawerOpen, setOpenaiDrawerOpen] = useState(false);
  const linkPickerUpstreamRef = useRef(upstream.id);
  useEffect(() => {
    if (linkPickerUpstreamRef.current !== upstream.id) {
      linkPickerUpstreamRef.current = upstream.id;
      setLinkPickerOpen(false);
      setOpenaiDrawerOpen(false);
    }
  }, [upstream.id]);
  const wifRuntimeEnabled = catalogQ?.data?.wif_runtime?.enabled === true;
  const currentProvider = providerOf(upstream.kind);
  const hasCompatibleWifIdentity = useMemo(() => {
    const ids = catalogQ?.data?.wif_runtime?.identities ?? [];
    if (ids.length === 0) return false;
    return ids.some((item) => {
      if (!item.available) return false;
      if (item.compatible_providers.length === 0) return true;
      return currentProvider === 'gemini'
        ? item.compatible_providers.includes('vertex') ||
            item.compatible_providers.includes('gemini')
        : item.compatible_providers.includes(
            currentProvider as 'anthropic' | 'openai',
          );
    });
  }, [catalogQ?.data?.wif_runtime?.identities, currentProvider]);
  const wifSwitchDisabledHint =
    catalogQ?.data?.wif_runtime && !wifRuntimeEnabled
      ? 'Workload identity federation is disabled in server configuration.'
      : catalogQ?.data?.wif_runtime && !hasCompatibleWifIdentity
        ? 'No deployment workload identity is configured for this provider. Add one in Settings → Workload identities.'
        : undefined;
  const incomingSubLinks = (upstream.links ?? []).filter(
    (l) => l.direction === 'incoming',
  );
  const incomingSubLink = incomingSubLinks[0];
  const navigate = useNavigate({ from: Route.fullPath });
  const toggle = useUpdateUpstreamWarmupSettings();
  const del = useDeleteUpstream();
  const subscriptionMetadataQ = useUpstreamSubscriptionMetadata(
    isSubscription ? upstream.id : null,
  );
  const triggerSubscriptionMetadataRefresh =
    useTriggerSubscriptionMetadataRefresh();
  const upstreamOAuthQ = useUpstreamOAuthStatus(
    isSubscription ? upstream.id : null,
  );
  const statusQ = useStatus();
  const principalNameMap = usePrincipalNameMap();
  const upstreamRuntimeStatus = useMemo(
    () => statusQ.data?.upstreams.find((u) => u.id === upstream.id) ?? null,
    [statusQ.data, upstream.id],
  );
  const [confirmDeleteOpen, setConfirmDeleteOpen] = useState(false);
  // Requested `enabled` value awaiting confirmation. `enabled` outlives
  // `open` so the dialog copy stays put during its close transition.
  const [enabledConfirm, setEnabledConfirm] = useState({
    open: false,
    enabled: false,
  });
  const confirmEnabled = enabledConfirm.enabled;
  // The quota-history range is the shared, persisted preset: choosing it on
  // any non-Logs surface re-scopes this chart and vice versa.
  const { range, setRange } = useSharedTimeRange();
  const [isolatedWindow, setIsolatedWindow] = useState<string | null>(null);
  const chartId = useChartId();

  // ?action=reconnect deep link: consume the param exactly once, then open the
  // connect dialog. The ref survives StrictMode's double effect pass;
  // DetailView is keyed by upstream id, so a selection change remounts and
  // re-arms it. Cancelling the dialog never touches the nudge itself.
  const handledReconnectAction = useRef(false);
  useEffect(() => {
    if (action !== 'reconnect') {
      handledReconnectAction.current = false;
      return;
    }
    if (handledReconnectAction.current) return;
    handledReconnectAction.current = true;
    navigate({
      replace: true,
      search: (previous) => ({ ...previous, action: undefined }),
    });
    if (isSubscription && canReplace) onConnect();
  }, [action, canReplace, isSubscription, onConnect, navigate]);

  // Keep a separate wall clock for snapshot freshness/countdowns. Series
  // requests use stable range keys and resolve their own absolute bounds
  // when each request starts.
  const [nowUnixSecs, setNowUnixSecs] = useState(() =>
    Math.floor(Date.now() / 1000),
  );
  useEffect(() => {
    const interval = setInterval(() => {
      setNowUnixSecs(Math.floor(Date.now() / 1000));
    }, 60_000);
    return () => clearInterval(interval);
  }, []);
  const rangeSecs = useMemo(() => {
    switch (range) {
      case '1h':
        return 3600;
      case '6h':
        return 21600;
      case '24h':
        return 86400;
      case '7d':
        return 604800;
    }
  }, [range]);
  // Backend rejects (until - since) / bucket_secs > max_points_per_series * 2.
  // Default max_points_per_series = 1000, so we target <= 500 points/series
  // for a 2-window query.
  const bucketSecsForRange = useMemo(() => {
    switch (range) {
      case '1h':
        return 60;
      case '6h':
        return 60;
      case '24h':
        return 300;
      case '7d':
        return 1800;
    }
  }, [range]);

  // Use the same upstreamIds + windows as UpstreamsPage so TanStack dedups
  // the /latest poll into a single request. selectedLatest extracts our row.
  const allUpstreams = useUpstreams();
  const allUpstreamIds = useMemo(
    () => allUpstreams.data?.upstreams.map((u) => u.id).join(',') ?? '',
    [allUpstreams.data],
  );
  // Disabling this upstream leaves the other enabled ones serving the pool.
  const poolImpact = allUpstreams.data
    ? {
        total: allUpstreams.data.upstreams.length,
        remaining: allUpstreams.data.upstreams.filter(
          (u) => u.enabled && u.id !== upstream.id,
        ).length,
      }
    : null;
  const quotaWindows =
    UPSTREAM_LATEST_WINDOWS_BY_PROVIDER[providerOf(upstream.kind)];
  const quotaSkeletonRows = providerOf(upstream.kind) === 'anthropic' ? 3 : 2;
  const quotaLatest = useSubscriptionQuotaLatest({
    upstreamIds: allUpstreamIds,
    windows: quotaWindows,
    source: 'merged',
    refetchInterval: 5_000,
    enabled: capabilities.subscriptionQuota,
  });
  const selectedLatest = useMemo(
    () =>
      quotaLatest.data?.upstreams.find((u) => u.upstream_id === upstream.id) ??
      null,
    [quotaLatest.data, upstream.id],
  );
  // Poll responses can rerender between minute ticks. Credit fields and their
  // caption evaluate freshness against the same render clock, read as the
  // server's (`/latest` `now_unix_secs` advanced by time since receipt).
  const creditNowUnixMillis =
    Date.now() +
    serverClockOffsetMillis(quotaLatest.data, quotaLatest.dataUpdatedAt);
  const creditMaxStalenessSecs = quotaLatest.data?.max_staleness_secs;
  const { quotaCards, rawMeters, quotaDetailState, showPaceLegend } =
    useMemo(() => {
      const quotaCards = selectQuotaCardSnapshots({
        latestWindows: selectedLatest?.windows,
        provider: providerOf(upstream.kind),
        creditMaxStalenessSecs,
        creditNowUnixMillis,
      });
      const rawMeters = selectPeriodUnknownMeters(selectedLatest);
      return {
        quotaCards,
        rawMeters,
        quotaDetailState: selectQuotaDetailState({
          latestWindows: selectedLatest?.windows,
          cards: quotaCards,
          rawMeters,
          provider: providerOf(upstream.kind),
        }),
        showPaceLegend: quotaCards.some(
          (snap) =>
            hasQuotaCardPace(snap, nowUnixSecs) &&
            !geminiRetainedReading(
              selectedLatest?.windows,
              selectedLatest?.period_unknown_meters,
              snap.window,
            ),
        ),
      };
    }, [
      selectedLatest,
      upstream.kind,
      nowUnixSecs,
      creditMaxStalenessSecs,
      creditNowUnixMillis,
    ]);
  // An account that explicitly reports no credits shows no credits row, so no
  // chart. Missing or failed `/latest` data keeps recorded history visible.
  const creditsReportNone = reportsNoCredits(
    selectedLatest?.windows ?? [],
    creditMaxStalenessSecs,
    creditNowUnixMillis,
  );
  const quotaFreshnessObservations = useMemo(() => {
    const credits = selectCodexCredits(
      selectedLatest?.windows ?? [],
      quotaLatest.data?.max_staleness_secs,
      creditNowUnixMillis,
    );
    return [
      ...quotaCards.filter(
        (snapshot) => snapshot.credits == null && snapshot.window !== 'unified',
      ),
      ...(credits?.freshnessObservations ?? []),
      ...rawMeters,
    ];
  }, [
    selectedLatest,
    quotaLatest.data?.max_staleness_secs,
    creditNowUnixMillis,
    quotaCards,
    rawMeters,
  ]);
  const quotaSeries = useSubscriptionQuotaSeries({
    upstreamIds: upstream.id,
    windows: quotaWindows,
    source: 'merged',
    rangeSecs,
    bucketSecs: bucketSecsForRange,
    enabled: capabilities.quotaHistory,
  });
  const seriesSinceUnixSecs =
    quotaSeries.data?.since_unix_secs ?? nowUnixSecs - rangeSecs;
  const seriesUntilUnixSecs = quotaSeries.data?.until_unix_secs ?? nowUnixSecs;

  // API usage follows the same shared preset as the quota history; 1h/6h
  // bucket by minute so the chart has more than one point (as on Overview).
  const [apiUsageMetric, setApiUsageMetric] = useState<'tokens' | 'cost'>(
    'tokens',
  );
  const apiUsageQ = useUpstreamKeyUsage(
    isApiKey || isWif || isVertexCredential ? upstream.id : null,
    range,
    range === '7d' || range === '24h' ? 'hour' : 'minute',
    isWif ? upstream.spec_revision : undefined,
  );
  // One inline editor at a time in the pane, so one primary Save.
  const [activeEditor, setActiveEditor] = useState<
    'workspace' | 'endpoint' | 'budget' | null
  >(null);
  /** Opening an editor closes the other; closing only clears its own. */
  const editorToggle =
    (id: 'workspace' | 'endpoint' | 'budget') => (editing: boolean) =>
      setActiveEditor((current) =>
        editing ? id : current === id ? null : current,
      );

  const chartData = useMemo(() => {
    return buildQuotaChartData(
      quotaSeries.data?.series,
      selectedLatest?.windows,
      range,
    );
  }, [quotaSeries.data, selectedLatest, range]);

  const visibleGraphWindows = useMemo(
    () =>
      selectVisibleGraphWindows({
        latestWindows: selectedLatest?.windows,
        series: quotaSeries.data?.series,
        sinceUnixSecs: seriesSinceUnixSecs,
      }),
    [selectedLatest, quotaSeries.data, seriesSinceUnixSecs],
  );

  const effectiveIsolatedWindow =
    isolatedWindow && visibleGraphWindows.includes(isolatedWindow)
      ? isolatedWindow
      : null;

  // The chart plots used% (as Claude reports it), clamped to the 0-100 axis.
  const chartRows = useMemo(
    () =>
      chartData.rows
        .filter((row) => row.unix >= seriesSinceUnixSecs)
        .map((row) => {
          const next: typeof row = { ...row };
          for (const [key, value] of Object.entries(row)) {
            if (key !== 'unix' && typeof value === 'number') {
              next[key] = Math.min(100, Math.max(0, value));
            }
          }
          return next;
        }),
    [chartData.rows, seriesSinceUnixSecs],
  );

  const xDomain = useMemo<[number, number]>(
    () => [seriesSinceUnixSecs, seriesUntilUnixSecs],
    [seriesSinceUnixSecs, seriesUntilUnixSecs],
  );
  // Four ticks inset from the edges so the first and last labels never clip;
  // the credit chart below shares them so both plots read as one timeline.
  const historyTicks = [1, 3, 5, 7].map(
    (i) =>
      seriesSinceUnixSecs +
      ((seriesUntilUnixSecs - seriesSinceUnixSecs) * i) / 8,
  );
  const historyTickFormatter = (val: number) => {
    const d = new Date(Number(val) * 1000);
    return range === '7d' || range === '24h'
      ? `${d.getMonth() + 1}/${d.getDate()} ${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
      : `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
  };

  // OpenAI credits are a balance, not a share of a window: they get their own
  // small chart under the quota plot instead of a second axis on it.
  const creditHistoryQ = useCreditHistory(
    upstream.kind === 'openai_oauth' ? [upstream.id] : [],
    rangeSecs,
  );
  // The credit response carries its own server-clock interval; the quota
  // series bounds come from a separately timed request, so the credit plot
  // uses its own interval and ticks rather than borrowing `xDomain`.
  const creditHistory = useMemo(
    () => creditMiniData(creditHistoryQ.data).get(upstream.id),
    [creditHistoryQ.data, upstream.id],
  );
  const creditPoints = useMemo(() => {
    const points = (creditHistory?.history.series ?? []).map((point) => ({
      unix: point.at_unix_millis / 1000,
      credits: creditChartCoordinate(point.balance),
      raw: point.balance,
      isolated: false,
    }));
    // A step line needs a numeric neighbour to draw anything; a reading
    // between gaps would vanish without its own marker.
    for (const [i, point] of points.entries()) {
      point.isolated =
        point.credits != null &&
        points[i - 1]?.credits == null &&
        points[i + 1]?.credits == null;
    }
    return points;
  }, [creditHistory]);
  const creditDomain: [number, number] = [
    creditHistory?.start ?? seriesSinceUnixSecs,
    creditHistory?.end ?? seriesUntilUnixSecs,
  ];
  // Mount the chart only when a mark lands inside the axis: a reading within
  // the range, or a step carried into it from an earlier reading. A stale
  // predecessor followed by a gap, both before the range, draws nothing.
  const creditPlottable = creditPoints.some((point, i) => {
    if (point.credits == null || point.unix > creditDomain[1]) return false;
    if (point.unix >= creditDomain[0]) return true;
    const next = creditPoints[i + 1];
    return next?.credits != null && next.unix >= creditDomain[0];
  });
  const creditTicks = [1, 3, 5, 7].map(
    (i) => creditDomain[0] + ((creditDomain[1] - creditDomain[0]) * i) / 8,
  );

  const upstreamProvider = providerOf(upstream.kind);
  const generationKinds = requestEventKindsForProvider(upstreamProvider).filter(
    isGenerationRequestKind,
  );
  const feed = useRequestEventsFeed({
    filters: {
      upstream_id: upstream.id,
      event_kind_set: generationKinds,
    },
    providers: [upstreamProvider],
    mode: 'infinite',
    initialHistoryLimit: 500,
    pageSize: 50,
    maxRetained: 500,
  });

  const metadataDenied =
    !can('upstreams:read_account') ||
    isPermissionDenied(subscriptionMetadataQ.error);
  const metadata = metadataDenied ? undefined : subscriptionMetadataQ.data;
  const metadataPending =
    isSubscription &&
    !metadataDenied &&
    metadata === undefined &&
    subscriptionMetadataQ.isPending;
  const quotaLatestPending =
    quotaLatest.data === undefined && quotaLatest.isPending;
  const quotaHistoryPending =
    quotaLatestPending ||
    (quotaSeries.data === undefined && quotaSeries.isPending);
  const oauthStatusPending =
    isSubscription &&
    upstreamOAuthQ.data === undefined &&
    upstreamOAuthQ.isPending;
  const subMeta = metadata?.subscription_metadata;
  const orgMeta = metadata?.organization_metadata;
  const principalEntry = upstreamOAuthQ.data?.has_credentials
    ? upstreamOAuthQ.data
    : null;
  const hasBoundToken = Boolean(principalEntry);
  // Credential status needs `upstreams:read_account`; a denial is not a failure.
  const oauthStatusDenied = isPermissionDenied(upstreamOAuthQ.error);
  const oauthStatusBadge: OAuthBadge =
    upstreamOAuthQ.isError && reconnectNudge?.tone !== 'danger'
      ? { tone: 'danger', label: 'Unavailable' }
      : oauthBadge(
          upstreamOAuthQ.data,
          reconnectNudge,
          upstream.status.last_apply_error,
          nowUnixSecs,
        );
  const headerHealth = upstreamHealth(
    upstream.enabled,
    upstreamRuntimeStatus?.status,
    reconnectNudge,
    upstream.status.last_apply_error,
  );
  const recheckKey = useRecheckApiKey();
  const keyAccess = apiKeyAccessOf(upstream);
  const keyNotice = isApiKey ? apiKeyNoticeOf(keyAccess) : null;
  const apiKeyProvider: ApiKeyProvider | null =
    upstream.kind === 'anthropic_api_key' &&
    isAnthropicBaseUrl(upstream.base_url ?? '')
      ? 'anthropic'
      : upstream.kind === 'openai_api_key'
        ? 'openai'
        : upstream.kind === 'gemini_api_key'
          ? 'gemini'
          : upstream.kind === 'xai_api_key'
            ? 'xai'
            : upstream.kind === 'muse_api_key'
              ? 'muse'
              : null;
  /** Replace key, from the key notice or Access: one dialog for the pane. */
  const [replaceOpen, setReplaceOpen] = useState(false);
  const [wifSwitchOpen, setWifSwitchOpen] = useState(false);
  const [wifRevertOpen, setWifRevertOpen] = useState(false);
  const keyUsage =
    (keyAccess || isWif) && apiUsageQ.data
      ? keyUsageProvenance(apiUsageQ.data, keyAccess)
      : undefined;
  const usageReportsStopped = keyUsage?.stopped === true;
  const [usageLinkOpen, setUsageLinkOpen] = useState(false);
  const usageScopeMissing = needsUsageReportScope(upstream, keyUsage);

  // The toggle PATCH is not optimistic, so `upstream.enabled` still holds the
  // pre-request value while it is in flight; the requested value lives in the
  // in-flight mutation variables.
  const toggleRequestedEnabled =
    toggle.variables?.body.enabled ?? !upstream.enabled;
  const togglePendingLabel = toggle.isPending
    ? toggleRequestedEnabled
      ? 'Enabling...'
      : 'Disabling...'
    : null;

  const planLabel =
    upstream.kind === 'vertex_api_key' && upstream.vertex?.express
      ? 'Express: generate and count only'
      : isSubscription
        ? (providerPlanLabel(upstreamProvider, metadata) ?? 'Subscription')
        : upstreamTypeLabel(upstream.kind, upstream.credential_mode);
  // The header carries plan, account and organization; the collapsed

  const vertexCredentialHealth = isVertexCredential
    ? classifyVertexCredential(
        upstream.status.last_apply_error ??
          upstreamRuntimeStatus?.last_apply_error,
      )
    : null;
  // A credential-less shell is a setup step owned by the `No credential yet`
  // notice, not an error to repeat as raw validator text.
  const vertexApplyError = isVertexCredential
    ? (upstream.status.last_apply_error ??
      upstreamRuntimeStatus?.last_apply_error ??
      null)
    : null;
  const vertexCredentialError = isMissingCredentialError(vertexApplyError)
    ? null
    : vertexApplyError;
  // metadata section keeps only what the header does not say. API-key
  // endpoint and key status live in Access, where they are edited.
  const accountEmail = orgMeta?.account_email || metadata?.account_email;
  const accountName = orgMeta?.account_display_name || metadata?.account_name;
  const accountIdentity = accountEmail || accountName;
  const teamName =
    upstreamProvider === 'xai' ? metadata?.account_team_name : null;
  const workspaceId =
    upstreamProvider === 'openai' ? metadata?.account_id : null;
  const projectId = upstreamProvider === 'gemini' ? metadata?.project_id : null;
  const headerValues = Array.from(
    new Set(
      [
        accountIdentity,
        orgMeta?.organization_name,
        teamName,
        workspaceId,
        projectId,
      ].filter((value): value is string => Boolean(value)),
    ),
  );
  const wifHeaderSummary = isWif
    ? [
        upstream.wif_config?.identity_id ?? null,
        upstream.vertex?.project_id ?? null,
        upstream.wif_principal?.workspace?.name ??
          (upstream.wif_config?.exchange.kind === 'anthropic_rfc7523'
            ? (upstream.wif_config.exchange.workspace_id ?? null)
            : null),
        upstream.openai_project_id ??
          upstream.api_key_access?.project_id ??
          null,
      ].filter((value): value is string => Boolean(value))
    : [];
  const headerMeta: React.ReactNode[] = !isSubscription
    ? [
        ...wifHeaderSummary.map((value) => (
          <span
            key={`wif:${value}`}
            className="font-mono text-caption text-text-muted"
          >
            {value}
          </span>
        )),
        ...(incomingSubLink
          ? [
              <SdkButton
                key="from-sub"
                type="button"
                className="inline-flex items-center gap-1 text-caption text-accent-text underline underline-offset-2 hover:text-text focus-visible:outline-2 focus-visible:outline-accent"
                data-testid="header-credits-from-link"
                onClick={() =>
                  onSelectUpstream
                    ? onSelectUpstream(incomingSubLink.peer_id)
                    : void navigate({
                        search: (prev) => ({
                          ...prev,
                          selectedId: incomingSubLink.peer_id,
                        }),
                      })
                }
              >
                Credits from {incomingSubLink.peer_name}
                {incomingSubLinks.length > 1
                  ? ` +${incomingSubLinks.length - 1}`
                  : ''}
              </SdkButton>,
            ]
          : []),
      ]
    : metadataPending
      ? [<Skeleton key="meta" as="span" className="inline-block h-4 w-48" />]
      : headerValues.map((value) => (
          <span key={value} className="min-w-0 break-all">
            {value === workspaceId
              ? `Workspace: ${value}`
              : value === projectId
                ? `Project: ${value}`
                : value === teamName
                  ? `Team: ${value}`
                  : value}
          </span>
        ));

  const metadataFacts: { label: string; value: React.ReactNode }[] = [];
  if (accountName && !headerValues.includes(accountName))
    metadataFacts.push({ label: 'Account name', value: accountName });
  if (subMeta?.organization_role)
    metadataFacts.push({ label: 'Role', value: subMeta.organization_role });
  if (subMeta?.workspace_role)
    metadataFacts.push({ label: 'Seat', value: subMeta.workspace_role });
  if (orgMeta?.billing_type)
    metadataFacts.push({
      label: 'Billing',
      // "stripe_subscription" → "Stripe subscription"
      value: `${orgMeta.billing_type.charAt(0).toUpperCase()}${orgMeta.billing_type.slice(1).replaceAll('_', ' ')}`,
    });
  if (orgMeta?.subscription_created_at_unix_secs)
    metadataFacts.push({
      label: 'Subscribed',
      value: (
        <RelativeTime
          ts={new Date(orgMeta.subscription_created_at_unix_secs * 1000)}
        />
      ),
    });

  const identityRefreshButton =
    upstreamProvider === 'anthropic' && canRecheck ? (
      <IconButton
        label="Refresh subscription metadata"
        disabled={triggerSubscriptionMetadataRefresh.isPending}
        onClick={() => {
          triggerSubscriptionMetadataRefresh.mutate(upstream.id, {
            onSuccess: () => toast.success('Metadata refreshed'),
            onError: (error) => {
              if (
                error instanceof ApiError &&
                error.status === 409 &&
                error.code === 'stale_oauth_credential'
              ) {
                toast.error(
                  'Reconnect this upstream to refresh account metadata.',
                  {
                    action: { label: 'Reconnect', onClick: onConnect },
                  },
                );
                return;
              }
              const message =
                error instanceof ApiError
                  ? error.message || `Request failed (${error.status})`
                  : error instanceof Error
                    ? error.message
                    : String(error);
              toast.error(`Metadata refresh failed: ${message}`);
            },
          });
        }}
      >
        <RefreshCw
          strokeWidth={1.75}
          className={cx(
            triggerSubscriptionMetadataRefresh.isPending && 'animate-spin',
          )}
        />
      </IconButton>
    ) : undefined;

  const identity = (
    <DetailSection
      collapsible
      span={upstream.kind !== 'anthropic_oauth' ? 'full' : undefined}
      // Open whenever a credential is bound: the expanded facts then stand
      // beside the taller Credential section so the shared row has no hole.
      defaultOpen={hasBoundToken}
      title="Account metadata"
      headerAction={identityRefreshButton}
    >
      <div data-testid="upstream-metadata-strip" className="min-h-9">
        {metadataDenied ? (
          <PermissionState headingLevel={3} />
        ) : metadataPending ? (
          <IdentitySkeleton />
        ) : subscriptionMetadataQ.isError && !subscriptionMetadataQ.data ? (
          <p className="text-body-sm text-danger-text">
            Account details could not be loaded. Try again later.
          </p>
        ) : metadataFacts.length ? (
          <DetailFacts>
            {metadataFacts.map((f) => (
              <DetailFact key={f.label} label={f.label}>
                {f.value}
              </DetailFact>
            ))}
          </DetailFacts>
        ) : (
          <p className="flex items-center text-body-sm text-text-muted">
            No subscription metadata reported yet.
          </p>
        )}
      </div>
    </DetailSection>
  );

  const showQuotaFreshness =
    !quotaLatestPending &&
    quotaDetailState === 'rows' &&
    quotaFreshnessObservations.some(
      (s) =>
        (s.state === 'stale' || s.state === 'fresh') &&
        s.observed_at_unix_millis != null,
    );
  const showQuotaPace =
    !quotaLatestPending && quotaDetailState === 'rows' && showPaceLegend;

  const quotaWindowsSection = (
    <DetailSection
      span="full"
      title="Quota"
      titleAddon={
        upstream.kind === 'xai_oauth' ? (
          <HelpIcon
            tone="help"
            label="xAI quota and warm-up"
            text="Grok subscriptions use billing-period quotas (7d and untimed 1mo) rather than rolling 5-hour windows, so xAI OAuth upstreams are excluded from scheduled warm-up unless rolling windows are verified."
          />
        ) : upstream.kind === 'muse_oauth' ? (
          <HelpIcon
            tone="help"
            label="Muse Code subscription routing"
            text="Meta limits this subscription to Muse Code, so cc-lb routes only Muse Code requests here and never sends warm-up requests. Add a Muse API key for other clients."
          />
        ) : undefined
      }
      description={
        showQuotaFreshness || showQuotaPace ? (
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-caption">
            {showQuotaFreshness ? (
              <QuotaFreshnessCaption snapshots={quotaFreshnessObservations} />
            ) : null}
            {showQuotaFreshness && showQuotaPace ? (
              <span aria-hidden="true" className="text-text-faint">
                ·
              </span>
            ) : null}
            {showQuotaPace ? <PaceLegend /> : null}
          </div>
        ) : undefined
      }
      action={
        capabilities.limitReset ? (
          <LimitResetAction
            key={upstream.id}
            upstream={upstream}
            credentialsStored={upstreamOAuthQ.data?.has_credentials}
            quotaWindows={
              quotaLatest.isError ? [] : (selectedLatest?.windows ?? [])
            }
          />
        ) : undefined
      }
    >
      {isPermissionDenied(quotaLatest.error) ? (
        <PermissionState headingLevel={4} />
      ) : quotaLatestPending ? (
        <QuotaWindowRows>
          {Array.from({ length: quotaSkeletonRows }).map((_, index) => (
            <QuotaWindowRowSkeleton key={index} />
          ))}
        </QuotaWindowRows>
      ) : quotaDetailState === 'no-data' ? (
        <EmptyState title={`No subscription quota data for ${upstream.name}`} />
      ) : quotaDetailState === 'not-offered' ? (
        <EmptyState title="Not offered" />
      ) : quotaDetailState === 'no-reading' ? (
        <EmptyState title="No quota reading yet" />
      ) : (
        <QuotaWindowRows>
          {quotaCards.map((snap) => (
            <QuotaWindowRow
              key={snap.window}
              snap={snap}
              creditObservations={selectedLatest?.windows}
              maxStalenessSecs={quotaLatest.data?.max_staleness_secs}
              nowUnixSecs={
                snap.credits != null ? creditNowUnixMillis / 1000 : nowUnixSecs
              }
              placeholder={geminiGroupPlaceholderState(
                selectedLatest?.windows,
                snap.window,
              )}
              retained={geminiRetainedReading(
                selectedLatest?.windows,
                selectedLatest?.period_unknown_meters,
                snap.window,
              )}
            />
          ))}
          {rawMeters.map((meter) => (
            <QuotaPeriodUnknownRow
              key={JSON.stringify([
                meter.group,
                meter.model_id,
                meter.bucket_id,
                meter.known_period?.trim() ?? '',
              ])}
              meter={meter}
              nowUnixSecs={nowUnixSecs}
            />
          ))}
        </QuotaWindowRows>
      )}
      {upstreamProvider === 'xai' && metadata?.xai_credit_balances ? (
        <XaiCreditStrip balances={metadata.xai_credit_balances} />
      ) : null}
    </DetailSection>
  );

  const quotaHistory = (
    <DetailSection
      span="full"
      title="Quota history"
      action={
        <div data-testid="quota-history-range-control">
          <SegmentedControl
            ariaLabel="Quota history range"
            value={range}
            onChange={setRange}
            options={QUOTA_HISTORY_RANGE_OPTIONS}
          />
        </div>
      }
    >
      {isPermissionDenied(quotaSeries.error) ? (
        <PermissionState headingLevel={4} />
      ) : (
        <div>
          {quotaHistoryPending ||
          (chartData.rows.length > 0 && visibleGraphWindows.length > 0) ? (
            <div
              data-testid="quota-history-legend-slot"
              className="mb-3 flex min-h-5 flex-wrap items-center gap-x-5 gap-y-1 max-md:gap-y-0"
            >
              {quotaHistoryPending ? (
                <>
                  <Skeleton className="h-3 w-20" />
                  <Skeleton className="h-3 w-20" />
                </>
              ) : chartData.rows.length > 0 &&
                visibleGraphWindows.length > 0 ? (
                visibleGraphWindows.map((windowName) => {
                  const dimmed =
                    effectiveIsolatedWindow !== null &&
                    effectiveIsolatedWindow !== windowName;
                  const currentSnap = selectedLatest?.windows.find(
                    (w) => w.window === windowName,
                  );
                  const current = currentSnap?.utilization;
                  const currentSeverity = currentSnap
                    ? snapshotQuotaSeverity(currentSnap, nowUnixSecs)
                    : 'none';
                  return (
                    <SdkButton
                      key={windowName}
                      type="button"
                      onClick={() =>
                        setIsolatedWindow((prev) =>
                          prev === windowName ? null : windowName,
                        )
                      }
                      aria-pressed={effectiveIsolatedWindow === windowName}
                      className="-mx-1.5 flex min-h-6 max-md:min-h-10 cursor-pointer items-center gap-1.5 rounded-sm px-1.5 text-body-sm transition-colors hover:bg-overlay-5 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1"
                    >
                      <span
                        aria-hidden="true"
                        className={cx(
                          'size-2.5 shrink-0 rounded-xs',
                          dimmed && 'opacity-40',
                        )}
                        style={{
                          backgroundColor: getWindowColor(windowName).stroke,
                        }}
                      />
                      <span
                        className={
                          dimmed ? 'text-text-faint' : 'text-text-muted'
                        }
                        title={windowLabel(windowName, { long: true })}
                      >
                        {windowLabel(windowName)}
                      </span>
                      {current != null ? (
                        <span
                          className={cx(
                            'tabular-nums',
                            dimmed
                              ? 'text-text-faint'
                              : QUOTA_SEVERITY_TEXT_CLASS[currentSeverity],
                          )}
                        >
                          {formatQuotaPercent(current * 100)} used
                        </span>
                      ) : null}
                    </SdkButton>
                  );
                })
              ) : null}
            </div>
          ) : null}
          <div
            className="w-full"
            style={{ minWidth: 0, height: QUOTA_CHART_HEIGHT }}
          >
            {quotaHistoryPending ? (
              <Skeleton className="h-full w-full" />
            ) : !chartRows.length || !visibleGraphWindows.length ? (
              <EmptyState title="No data in range" />
            ) : (
              <ResponsiveContainer width="100%" height={QUOTA_CHART_HEIGHT}>
                <AreaChart
                  data={chartRows}
                  margin={{ top: 20, right: 12, bottom: 0, left: 0 }}
                >
                  <CartesianGrid {...CHART_GRID} />
                  <XAxis
                    {...CHART_AXIS}
                    dataKey="unix"
                    type="number"
                    domain={xDomain}
                    ticks={historyTicks}
                    interval={0}
                    tickFormatter={historyTickFormatter}
                  />
                  <YAxis
                    {...CHART_AXIS}
                    tickFormatter={(val) => `${val}%`}
                    ticks={[0, 25, 50, 75, 100]}
                    width={44}
                    domain={[0, 100]}
                    allowDataOverflow={false}
                  />
                  <Tooltip
                    cursor={CHART_CURSOR}
                    content={({ active, payload, label }) => {
                      if (!active || !payload?.length) return null;
                      const first = selectedLatest?.windows[0];
                      return (
                        <div className="glass-strong min-w-40 rounded-md px-3 py-2 text-body-sm text-text">
                          <div className="mb-1 text-caption text-text-muted">
                            {fmtChartTooltipTs(Number(label))}
                          </div>
                          {payload.map((p, i) => {
                            const key = String(p.dataKey);
                            // A sample's pace comes from its own moment inside
                            // the latest snapshot's window; samples from earlier
                            // windows have no known reset and stay neutral
                            // rather than judged by today's pace.
                            const sampleSnap = selectedLatest?.windows.find(
                              (w) => w.window === key,
                            );
                            const samplePace = sampleSnap
                              ? snapshotQuotaPacePct(sampleSnap, Number(label))
                              : null;
                            return (
                              <div
                                key={i}
                                className="flex items-center justify-between gap-4 py-px"
                              >
                                <span
                                  className="flex items-center gap-1.5 text-text-muted"
                                  title={windowLabel(key, { long: true })}
                                >
                                  <span
                                    aria-hidden="true"
                                    className="size-2.5 shrink-0 rounded-xs"
                                    style={{
                                      backgroundColor:
                                        getWindowColor(key).stroke,
                                    }}
                                  />
                                  {windowLabel(key)}
                                </span>
                                <span
                                  className={cx(
                                    'tabular-nums',
                                    typeof p.value === 'number' &&
                                      QUOTA_SEVERITY_TEXT_CLASS[
                                        quotaSeverity(p.value, samplePace)
                                      ],
                                  )}
                                >
                                  {typeof p.value === 'number'
                                    ? `${formatQuotaPercent(p.value)} used`
                                    : '—'}
                                </span>
                              </div>
                            );
                          })}
                          {first?.source && (
                            <div className="mt-1.5 border-t border-subtle pt-1.5 text-caption text-text-muted">
                              Source: {first.source} · observed{' '}
                              <QuotaObservedAt snapshot={first} />
                            </div>
                          )}
                        </div>
                      );
                    }}
                  />
                  {(() => {
                    const visible =
                      2 * (seriesUntilUnixSecs - seriesSinceUnixSecs);
                    const markers: ChartMarker[] = [];
                    const paired = new Map<
                      string,
                      { start?: ChartMarker; reset?: ChartMarker }
                    >();
                    for (const marker of chartData.markers) {
                      let bucket = paired.get(marker.window);
                      if (bucket === undefined) {
                        bucket = {};
                        paired.set(marker.window, bucket);
                      }
                      if (marker.kind === 'start') bucket.start = marker;
                      else if (marker.kind === 'reset') bucket.reset = marker;
                      else markers.push(marker);
                    }
                    for (const pair of paired.values()) {
                      if (
                        pair.start &&
                        pair.reset &&
                        Math.abs(pair.reset.ts - pair.start.ts) / visible < 0.25
                      )
                        markers.push(pair.reset);
                      else {
                        if (pair.start) markers.push(pair.start);
                        if (pair.reset) markers.push(pair.reset);
                      }
                    }
                    const span = seriesUntilUnixSecs - seriesSinceUnixSecs;
                    // Markers that land on (nearly) the same instant
                    // share one line and one label, so "7d start" and
                    // "7d (Fable) start" never print over each other.
                    const groups: {
                      ts: number;
                      kind: ChartMarker['kind'];
                      windows: string[];
                    }[] = [];
                    for (const marker of [...markers].sort(
                      (a, b) => a.ts - b.ts,
                    )) {
                      if (
                        marker.ts < seriesSinceUnixSecs ||
                        marker.ts > seriesUntilUnixSecs + span ||
                        !visibleGraphWindows.includes(marker.window) ||
                        (effectiveIsolatedWindow !== null &&
                          effectiveIsolatedWindow !== marker.window)
                      )
                        continue;
                      const group = groups.find(
                        (g) =>
                          g.kind === marker.kind &&
                          Math.abs(g.ts - marker.ts) <= span * 0.01,
                      );
                      if (group) group.windows.push(marker.window);
                      else
                        groups.push({
                          ts: marker.ts,
                          kind: marker.kind,
                          windows: [marker.window],
                        });
                    }
                    // Labels of neighbouring lines alternate between
                    // above the plot and just inside its top edge.
                    let previousTs = Number.NEGATIVE_INFINITY;
                    let previousRaised = false;
                    return groups.map((group) => {
                      const crowded = group.ts - previousTs < span * 0.15;
                      const raised = !(crowded && previousRaised);
                      previousTs = group.ts;
                      previousRaised = raised;
                      const firstWindow = group.windows[0] ?? '';
                      const names = group.windows
                        .map((window) => windowLabel(window))
                        .join(', ');
                      const markerLabel =
                        group.kind === 'start'
                          ? `${names} start`
                          : `${names} reset`;
                      const markerAnchor: 'start' | 'middle' | 'end' =
                        group.ts >= seriesUntilUnixSecs - span * 0.2
                          ? 'end'
                          : group.ts <= seriesSinceUnixSecs + span * 0.2
                            ? 'start'
                            : 'middle';
                      return (
                        <ReferenceLine
                          key={`marker-${group.kind}-${group.ts}`}
                          x={group.ts}
                          stroke={getWindowColor(firstWindow).stroke}
                          strokeOpacity={0.5}
                          strokeDasharray={
                            group.kind === 'start' ? '4 6' : '2 4'
                          }
                        >
                          <Label
                            value={markerLabel}
                            position={raised ? 'top' : 'insideTop'}
                            textAnchor={markerAnchor}
                            fontSize={12}
                            fill="var(--color-text-muted)"
                          />
                        </ReferenceLine>
                      );
                    });
                  })()}
                  <defs>
                    {visibleGraphWindows.map((windowName) =>
                      QUOTA_FILL_WINDOWS[windowName] ? (
                        <SeriesFillGradient
                          key={windowName}
                          id={`${chartId}-${windowName}`}
                          color={getWindowColor(windowName).fill}
                          // Many overlapping windows stack their tints; keep
                          // each lighter so the lower lines still read.
                          strength={
                            effectiveIsolatedWindow === null &&
                            visibleGraphWindows.length > 3
                              ? 1
                              : 2
                          }
                        />
                      ) : null,
                    )}
                  </defs>
                  {visibleGraphWindows.map((windowName) => (
                    <Area
                      key={windowName}
                      type="monotone"
                      dataKey={windowName}
                      stroke={getWindowColor(windowName).stroke}
                      strokeWidth={1.5}
                      // Only live windows get a gradient fill; legacy windows
                      // and Anthropic overage remain individually traceable
                      // strokes. Credit observations are excluded upstream.
                      fill={
                        QUOTA_FILL_WINDOWS[windowName]
                          ? `url(#${chartId}-${windowName})`
                          : 'none'
                      }
                      fillOpacity={1}
                      isAnimationActive={false}
                      connectNulls={false}
                      hide={
                        effectiveIsolatedWindow !== null &&
                        effectiveIsolatedWindow !== windowName
                      }
                    />
                  ))}
                </AreaChart>
              </ResponsiveContainer>
            )}
          </div>
          {creditPlottable && !creditsReportNone ? (
            <div className="mt-4" data-testid="quota-history-credits">
              <div className="mb-1 flex items-center gap-1.5 text-caption text-text-muted">
                <Coins aria-hidden="true" className="size-3 shrink-0" />
                Credits
              </div>
              <ResponsiveContainer width="100%" height={96}>
                <LineChart
                  data={creditPoints}
                  margin={{ top: 8, right: 12, bottom: 0, left: 0 }}
                >
                  <CartesianGrid {...CHART_GRID} />
                  <XAxis
                    {...CHART_AXIS}
                    dataKey="unix"
                    type="number"
                    domain={creditDomain}
                    allowDataOverflow
                    ticks={creditTicks}
                    interval={0}
                    tickFormatter={historyTickFormatter}
                  />
                  <YAxis
                    {...CHART_AXIS}
                    width={44}
                    domain={['auto', 'auto']}
                    allowDecimals={false}
                    tickCount={3}
                    tickFormatter={(val) =>
                      formatCreditInteger(String(Math.trunc(Number(val))))
                    }
                  />
                  <Tooltip
                    cursor={CHART_CURSOR}
                    content={({ active, payload, label }) =>
                      active && payload?.length ? (
                        <div className="glass-strong min-w-32 rounded-md px-3 py-2 text-body-sm text-text">
                          <div className="mb-1 text-caption text-text-muted">
                            {fmtChartTooltipTs(Number(label))}
                          </div>
                          <div className="flex items-center justify-between gap-3">
                            <span className="inline-flex items-center gap-1.5 text-text-muted">
                              <Coins aria-hidden="true" className="size-3" />
                              Credits
                            </span>
                            <span className="font-medium tabular-nums">
                              {formatCreditInteger(payload[0].payload.raw)}
                            </span>
                          </div>
                        </div>
                      ) : null
                    }
                  />
                  <Line
                    type="stepAfter"
                    dataKey="credits"
                    stroke="var(--color-text-muted)"
                    strokeWidth={1.5}
                    dot={(props: {
                      cx?: number;
                      cy?: number;
                      index?: number;
                    }) =>
                      props.index != null &&
                      creditPoints[props.index]?.isolated &&
                      props.cx != null &&
                      props.cy != null ? (
                        <circle
                          key={`credit-dot-${props.index}`}
                          cx={props.cx}
                          cy={props.cy}
                          r={2}
                          fill="var(--color-text-muted)"
                          data-slot="credit-isolated-dot"
                        />
                      ) : (
                        <g key={`credit-dot-${props.index}`} />
                      )
                    }
                    activeDot={false}
                    connectNulls={false}
                    isAnimationActive={false}
                  />
                </LineChart>
              </ResponsiveContainer>
            </div>
          ) : null}
        </div>
      )}
    </DetailSection>
  );

  const titleId = 'upstream-detail-title';
  const hasBillingNotice =
    capabilities.anthropicBillingNotice &&
    (orgMeta?.claude_code_trial_ends_at ||
      orgMeta?.payment_auth_hosted_invoice_url ||
      orgMeta?.overage_credit_granted ||
      orgMeta?.overage_credit_eligible ||
      (orgMeta?.overage_credit_amount_minor_units != null &&
        orgMeta.overage_credit_amount_minor_units > 0));
  // A shell created before its credential is installed is a setup step.
  const credentialMissing =
    isMissingCredentialError(upstream.status.last_apply_error) ||
    isMissingCredentialError(upstreamRuntimeStatus?.last_apply_error);
  const applyError =
    isSubscription || credentialMissing || isWif
      ? null
      : upstreamRuntimeStatus?.last_apply_error;
  const wifAuthBlocked =
    isWif && upstream.status.last_apply_error === WIF_RECONFIGURATION_REQUIRED;
  const refreshFailing =
    isSubscription &&
    upstream.kind !== 'anthropic_oauth' &&
    !reconnectNudge &&
    !credentialMissing &&
    Boolean(
      upstream.status.last_apply_error ||
        upstreamRuntimeStatus?.last_apply_error,
    );
  const planInactive = isSubscriptionInactive(selectedLatest?.windows);
  const hasNotices =
    planInactive ||
    reconnectNudge != null ||
    refreshFailing ||
    credentialMissing ||
    keyNotice != null ||
    !!applyError ||
    !!hasBillingNotice ||
    usageReportsStopped ||
    (upstream.kind === 'vertex_api_key' && upstream.vertex?.express === true) ||
    (vertexCredentialHealth !== null && vertexCredentialHealth !== 'ok');

  return (
    <>
      <DetailPane
        aria-labelledby={titleId}
        header={
          <DetailHeader
            backLabel="All upstreams"
            onBack={onBack}
            title={
              <span className="flex min-w-0 items-center gap-2">
                <ProviderLogo provider={providerOf(upstream.kind)} size={16} />
                <InlineNameEditor upstream={upstream} />
              </span>
            }
            titleId={titleId}
            badge={
              metadataPending ? (
                <Skeleton as="span" className="inline-block h-5 w-24" />
              ) : (
                <Badge>{planLabel}</Badge>
              )
            }
            // One danger surface per problem: when the reconnect or key
            // notice below owns the diagnosis, the header stays quiet.
            status={
              headerHealth.tone === 'danger' &&
              !wifAuthBlocked &&
              !reconnectNudge &&
              !keyNotice ? (
                <StatusBadge tone="danger" label={headerHealth.label} />
              ) : null
            }
            meta={headerMeta}
            id={upstream.id}
            idLabel="Upstream ID"
            enabled={upstream.enabled}
            onEnabledChange={(checked) =>
              setEnabledConfirm({ open: true, enabled: checked })
            }
            enabledDisabled={!canEdit || toggle.isPending}
            pendingLabel={togglePendingLabel}
            onDelete={() => setConfirmDeleteOpen(true)}
            deleteDisabled={!canDelete}
            deleting={del.isPending}
          />
        }
        notices={
          hasNotices ? (
            <>
              {reconnectNudge ? (
                <OAuthReconnectNotice
                  nudge={reconnectNudge}
                  onReconnect={onConnect}
                />
              ) : null}
              {planInactive ? (
                <Notice tone="warning" title="Plan inactive">
                  Meta reports no active Muse Code plan for this account. New
                  requests use another Muse upstream when one is available.
                  Renew the plan with Meta.
                </Notice>
              ) : null}
              {refreshFailing ? (
                <Notice tone="warning" title="Refresh failing">
                  The latest account refresh failed.
                </Notice>
              ) : null}
              {keyNotice ? (
                <ApiKeyNotice
                  kind={keyNotice}
                  provider={apiKeyProvider}
                  lastError={keyAccess?.last_error ?? null}
                  onReplace={
                    canReplace ? () => setReplaceOpen(true) : undefined
                  }
                  onRecheck={
                    canRecheck
                      ? () => recheckKey.mutate(upstream.id)
                      : undefined
                  }
                  rechecking={recheckKey.isPending}
                  recheckError={
                    recheckKey.error ? errorMessage(recheckKey.error) : null
                  }
                />
              ) : null}
              {upstream.kind === 'vertex_api_key' &&
              upstream.vertex?.express ? (
                <Notice tone="info" title="Express mode">
                  Use a project key or a credential → get caching, model list
                  and Live.
                </Notice>
              ) : null}
              {isVertexCredential && vertexCredentialHealth === 'rejected' ? (
                <Notice
                  tone="danger"
                  title="Credential rejected"
                  action={
                    <Button
                      size="sm"
                      iconLeft={<KeyRound />}
                      disabled={!canReplace}
                      onClick={() => setReplaceOpen(true)}
                    >
                      Replace credential
                    </Button>
                  }
                >
                  Replace the credential to restore routing.
                </Notice>
              ) : null}
              {isVertexCredential && vertexCredentialHealth === 'warning' ? (
                <Notice
                  tone="warning"
                  title="Credential check warning"
                  action={
                    <Button
                      size="sm"
                      iconLeft={<RefreshCw />}
                      loading={recheckKey.isPending}
                      disabled={!canRecheck}
                      onClick={() => recheckKey.mutate(upstream.id)}
                    >
                      {recheckKey.isPending ? 'Checking…' : 'Re-check'}
                    </Button>
                  }
                >
                  <p>
                    The credential could not be used for the latest request.
                    {vertexCredentialError ? ` ${vertexCredentialError}` : ''}
                  </p>
                  {recheckKey.error ? (
                    <p role="alert" className="mt-1 text-danger-text">
                      Re-check failed: {errorMessage(recheckKey.error)}
                    </p>
                  ) : null}
                </Notice>
              ) : null}
              {credentialMissing ? (
                <Notice
                  tone="warning"
                  title="No credential yet"
                  action={
                    isWif && canReplace ? (
                      <Button size="sm" onClick={() => setReplaceOpen(true)}>
                        Edit WIF
                      </Button>
                    ) : undefined
                  }
                >
                  Connect a credential to start routing requests to this
                  upstream.
                </Notice>
              ) : null}
              {applyError ? (
                <Notice
                  tone="danger"
                  title="Last apply failed"
                  action={
                    isWif && (canReplace || canRecheck) ? (
                      <div className="flex items-center gap-1.5">
                        {canRecheck ? (
                          <Button
                            size="sm"
                            variant="ghost"
                            loading={recheckKey.isPending}
                            onClick={() => recheckKey.mutate(upstream.id)}
                          >
                            Re-check
                          </Button>
                        ) : null}
                        {canReplace ? (
                          <Button
                            size="sm"
                            onClick={() => setReplaceOpen(true)}
                          >
                            Edit WIF
                          </Button>
                        ) : null}
                      </div>
                    ) : undefined
                  }
                >
                  <span className="break-words">{applyError}</span>
                </Notice>
              ) : null}
              {usageReportsStopped && keyUsage ? (
                <Notice
                  tone="warning"
                  variant="banner"
                  title="Usage reports stopped"
                >
                  {/* What the card shows meanwhile lives in its caption. */}
                  {keyUsage.report_hint ?? usageFixLine(keyUsage.key_class)}
                </Notice>
              ) : null}
              {hasBillingNotice ? (
                <>
                  <TrialBanner orgMeta={orgMeta} />
                  <PaymentWarning orgMeta={orgMeta} />
                  <PromotionalCreditsBadge orgMeta={orgMeta} />
                </>
              ) : null}
            </>
          ) : null
        }
      >
        <DetailSectionGrid>
          {capabilities.subscriptionQuota ? (
            <>
              {quotaWindowsSection}
              {capabilities.quotaHistory ? quotaHistory : null}
            </>
          ) : isApiKey || isWif || isVertexCredential ? (
            isPermissionDenied(apiUsageQ.error) ? (
              <DetailSection span="full" title="Usage">
                <PermissionState headingLevel={4} />
              </DetailSection>
            ) : (
              <ApiUsageCard
                provider={providerOf(upstream.kind)}
                data={apiUsageQ.data}
                isLoading={apiUsageQ.data === undefined && apiUsageQ.isPending}
                range={range}
                onRangeChange={setRange}
                metric={apiUsageMetric}
                onMetricChange={setApiUsageMetric}
                provenance={keyUsage}
                month={apiUsageQ.data?.month}
                monthLoading={
                  apiUsageQ.data === undefined && apiUsageQ.isPending
                }
                monthError={
                  apiUsageQ.error ? errorMessage(apiUsageQ.error) : null
                }
                usageModeShown={
                  !isWif &&
                  !isVertexCredential &&
                  upstream.kind !== 'gemini_api_key' &&
                  upstream.kind !== 'vertex_api_key' &&
                  providerOf(upstream.kind) !== 'xai' &&
                  providerOf(upstream.kind) !== 'muse' &&
                  apiKeyUsable(keyAccess)
                }
                vertexBillingHref={
                  upstream.kind === 'vertex_api_key' ||
                  upstream.kind === 'vertex_credential'
                    ? vertexBillingUrl(upstream.vertex?.project_id)
                    : undefined
                }
                isVertexWif={isWif && upstream.kind === 'vertex_credential'}
                vertexProjectId={upstream.vertex?.project_id ?? null}
                vertexServiceAccountEmail={
                  upstream.wif_config?.exchange.kind === 'google_sts'
                    ? (upstream.wif_config.exchange.service_account_email ??
                      null)
                    : upstream.wif_config?.exchange.kind ===
                        'google_direct_metadata'
                      ? (upstream.wif_config.exchange.service_account ?? null)
                      : null
                }
                wifBillingRecovery={
                  !isWif
                    ? undefined
                    : !upstream.enabled
                      ? 'disabled'
                      : wifAuthBlocked
                        ? 'auth_blocked'
                        : 'eligible'
                }
                openaiOrgId={
                  upstream.openai_org_id ?? keyAccess?.openai_org_id ?? null
                }
                openaiProjectId={
                  upstream.openai_project_id ?? keyAccess?.project_id ?? null
                }
                openaiDrawerOpen={openaiDrawerOpen}
                onOpenaiDrawerOpenChange={setOpenaiDrawerOpen}
                onReplaceKey={
                  canReplace ? () => setReplaceOpen(true) : undefined
                }
                onSwitchToWif={
                  !isWif &&
                  canReplace &&
                  !wifSwitchDisabledHint &&
                  (upstream.kind === 'anthropic_api_key' ||
                    upstream.kind === 'openai_api_key' ||
                    upstream.kind === 'gemini_api_key')
                    ? () => setWifSwitchOpen(true)
                    : undefined
                }
                onEditEndpoint={
                  canEdit ? () => setActiveEditor('endpoint') : undefined
                }
                onRecheckKey={
                  canRecheck ? () => recheckKey.mutate(upstream.id) : undefined
                }
                creditGrant={apiUsageQ.data?.credit_grant ?? null}
                upstreamId={upstream.id}
                upstreamSpecRevision={upstream.spec_revision}
                canEditBudget={canEdit}
                budgetEditorOpen={activeEditor === 'budget'}
                onBudgetEditorOpenChange={editorToggle('budget')}
                setupProgress={
                  usageScopeMissing ? (
                    <UsageReportSetupProgress upstream={upstream} />
                  ) : undefined
                }
                setupAction={
                  usageScopeMissing ? (
                    <FinishUsageReportSetup
                      upstream={upstream}
                      open={usageLinkOpen}
                      onOpen={() => setUsageLinkOpen(true)}
                    />
                  ) : undefined
                }
              />
            )
          ) : (
            <DetailSection span="full" title="Usage">
              <p role="status" className="text-body-sm font-medium text-text">
                Provider quota not collected for{' '}
                {PROVIDER_LABELS[providerOf(upstream.kind)]}{' '}
                {upstreamTypeLabel(upstream.kind, upstream.credential_mode)}.
              </p>
              <p className="mt-2 text-body-sm text-text-muted">
                <Link
                  to="/"
                  className="text-accent-text underline underline-offset-2"
                >
                  Open Overview
                </Link>{' '}
                → compare recorded requests, tokens and estimated list price.
              </p>
              {isVertexCredential ? (
                <p className="mt-2 text-body-sm text-text-muted">
                  <ConsoleLink
                    href={vertexBillingUrl(upstream.vertex?.project_id)}
                  >
                    Open Google Cloud credits
                  </ConsoleLink>{' '}
                  → see the remaining credit for this project. Google shows it
                  only to an account with billing access.
                </p>
              ) : null}
            </DetailSection>
          )}

          {isSubscription ? (
            <DetailSection
              span="full"
              data-testid="recent-requests-card"
              title={
                <span className="inline-flex flex-wrap items-center gap-2">
                  <span>Recent requests</span>
                  <FeedLiveStatus feed={feed} />
                </span>
              }
              action={
                <Link
                  to="/logs"
                  search={{ upstream_id: upstream.id }}
                  className={cx(
                    buttonClassName('ghost', 'sm'),
                    'text-accent-text hover:text-accent-text',
                  )}
                >
                  <span>Open in Logs</span>
                  <ArrowUpRight className="size-3.5" aria-hidden="true" />
                </Link>
              }
            >
              <RequestEventsFeed
                feed={feed}
                principalNameMap={principalNameMap}
                providerScope={upstreamProvider}
                columns={{ upstream: false }}
                tableContainerClassName="glass min-h-48 h-96 max-h-[60vh] overflow-auto rounded-md"
                emptyTitle="No recent requests for this upstream"
              />
            </DetailSection>
          ) : null}

          {isSubscription ? (
            <>
              {upstream.kind === 'anthropic_oauth' ? (
                <>
                  <DetailSection
                    title="Credential"
                    titleAddon={
                      oauthStatusPending ? (
                        <Skeleton as="span" className="h-5 w-20" />
                      ) : oauthStatusDenied ? null : (
                        <span data-testid="oauth-current-status">
                          <StatusBadge
                            tone={oauthStatusBadge.tone}
                            label={oauthStatusBadge.label}
                          />
                        </span>
                      )
                    }
                    action={
                      oauthStatusPending ? (
                        <Skeleton className="h-7 w-24" />
                      ) : (
                        <div className="flex flex-wrap items-center gap-2">
                          <Button
                            size="sm"
                            iconLeft={<KeyRound />}
                            disabled={!canReplace}
                            onClick={onConnect}
                          >
                            {hasBoundToken ? 'Reconnect' : 'Connect'}
                          </Button>
                        </div>
                      )
                    }
                  >
                    <div
                      data-testid="oauth-status-card-body"
                      className="flex flex-col gap-3"
                    >
                      {oauthStatusPending ? (
                        <div
                          data-testid="oauth-status-loading-grid"
                          className="space-y-3"
                        >
                          <div className="grid grid-cols-1 gap-4 @md:grid-cols-2">
                            {Array.from({ length: 3 }).map((_, index) => (
                              <div key={index}>
                                <Skeleton className="h-3 w-20" />
                                <Skeleton className="mt-1 h-5 w-28" />
                              </div>
                            ))}
                          </div>
                          <div>
                            <Skeleton className="h-3 w-16" />
                            <Skeleton className="mt-1 h-3 w-full max-w-56" />
                          </div>
                        </div>
                      ) : oauthStatusDenied ? (
                        <PermissionState headingLevel={4} />
                      ) : upstreamOAuthQ.isError || !upstreamOAuthQ.data ? (
                        <p className="text-body-sm text-danger-text">
                          Credential status could not be loaded. Refresh this
                          page to try again.
                        </p>
                      ) : !hasBoundToken ? null : principalEntry ? (
                        <div
                          data-testid="oauth-status-loaded-grid"
                          className="space-y-3"
                        >
                          <div className="grid grid-cols-1 gap-4 @md:grid-cols-3">
                            <div>
                              <div className="text-label text-text-faint">
                                Access token
                              </div>
                              <div className="mt-1 text-body text-text">
                                {principalEntry.expires_at_unix_secs ? (
                                  <span>
                                    Expires{' '}
                                    <RelativeTime
                                      ts={
                                        new Date(
                                          principalEntry.expires_at_unix_secs *
                                            1000,
                                        )
                                      }
                                    />
                                  </span>
                                ) : (
                                  <span className="text-text-faint">—</span>
                                )}
                              </div>
                            </div>
                            <div>
                              <div className="flex items-center gap-1.5 text-label text-text-faint">
                                <span>Credential mode</span>
                                {principalEntry.mode === 'long_lived_365d' ||
                                principalEntry.mode === 'refreshing' ? (
                                  <HelpIcon
                                    label="Credential mode details"
                                    text={
                                      principalEntry.mode === 'long_lived_365d'
                                        ? 'Never refreshed — reauthorize once a year.'
                                        : 'Auto-refreshes while valid; reauthorize about every 30 days.'
                                    }
                                  />
                                ) : null}
                              </div>
                              <div
                                data-testid="oauth-credential-mode"
                                className="mt-1 text-body text-text"
                              >
                                {principalEntry.mode === 'long_lived_365d' ? (
                                  <span>365-day token</span>
                                ) : principalEntry.mode === 'refreshing' ? (
                                  <span>Refreshing</span>
                                ) : (
                                  <span className="text-text-faint">
                                    Unknown
                                  </span>
                                )}
                              </div>
                            </div>
                            <div>
                              <div className="text-label text-text-faint">
                                Refresh token
                              </div>
                              <div className="mt-1 text-body text-text">
                                {principalEntry.can_refresh ? (
                                  principalEntry.refresh_token_present ? (
                                    'Present'
                                  ) : (
                                    <span className="text-warn-text">
                                      Missing
                                    </span>
                                  )
                                ) : principalEntry.refresh_token_present ? (
                                  <span className="text-text-muted">
                                    Stored, unused
                                  </span>
                                ) : (
                                  <span className="text-text-muted">
                                    Not stored
                                  </span>
                                )}
                              </div>
                              {/* The refresh-token clock only matters when the
                            credential can actually be refreshed; for a
                            long-lived credential it would paint a false
                            danger badge. */}
                              {principalEntry.can_refresh &&
                              principalEntry.refresh_token_expires_at_unix_secs !=
                                null ? (
                                <div
                                  data-testid="oauth-refresh-token-expiry"
                                  className="mt-0.5 text-caption text-text-faint"
                                >
                                  Expires{' '}
                                  <span
                                    className={
                                      {
                                        ok: 'text-text-muted',
                                        warn: 'text-warn-text',
                                        danger: 'text-danger-text',
                                      }[
                                        refreshTokenExpiryTone(
                                          principalEntry.refresh_token_expires_at_unix_secs,
                                        )
                                      ]
                                    }
                                  >
                                    <RelativeTime
                                      ts={
                                        new Date(
                                          principalEntry.refresh_token_expires_at_unix_secs *
                                            1000,
                                        )
                                      }
                                    />
                                  </span>
                                </div>
                              ) : null}
                            </div>
                          </div>
                          {principalEntry.scopes.length ? (
                            <div>
                              <div className="text-label text-text-faint">
                                Scopes
                              </div>
                              <div className="mt-1 break-all font-mono text-data text-text-muted">
                                {principalEntry.scopes.join(', ')}
                              </div>
                            </div>
                          ) : null}
                        </div>
                      ) : (
                        <p className="text-body-sm text-text-muted">
                          Token is bound on the upstream but no credential
                          details are available right now.
                        </p>
                      )}
                      {/* The effective endpoint closes the Credential body in
                      every state, as Access row 1 does for API keys. */}
                      <DetailRows>
                        {oauthStatusPending ? (
                          <DetailRow label="Endpoint">
                            <Skeleton className="h-4 w-36" />
                          </DetailRow>
                        ) : (
                          <EndpointRow
                            upstream={upstream}
                            kind="oauth"
                            editing={activeEditor === 'endpoint'}
                            onEditingChange={editorToggle('endpoint')}
                          />
                        )}
                      </DetailRows>
                    </div>
                  </DetailSection>
                  {identity}
                </>
              ) : (
                <>
                  <DetailSection
                    title="Connection"
                    titleAddon={
                      oauthStatusPending ? (
                        <Skeleton as="span" className="h-5 w-20" />
                      ) : (
                        <StatusBadge
                          tone={
                            reconnectNudge
                              ? 'warn'
                              : upstreamOAuthQ.isError || !upstreamOAuthQ.data
                                ? 'danger'
                                : hasBoundToken
                                  ? 'ok'
                                  : 'neutral'
                          }
                          label={
                            reconnectNudge
                              ? 'Reconnect required'
                              : upstreamOAuthQ.isError || !upstreamOAuthQ.data
                                ? 'Unavailable'
                                : hasBoundToken
                                  ? 'Connected'
                                  : 'Not connected'
                          }
                        />
                      )
                    }
                    span="full"
                    action={
                      oauthStatusPending ? (
                        <Skeleton className="h-7 w-24" />
                      ) : (
                        <div className="flex flex-wrap items-center gap-2">
                          <Button
                            size="sm"
                            iconLeft={<KeyRound />}
                            disabled={!canReplace}
                            onClick={onConnect}
                          >
                            {hasBoundToken ? 'Reconnect' : 'Connect'}
                          </Button>
                        </div>
                      )
                    }
                  >
                    <div
                      data-testid="provider-oauth-connection"
                      className="space-y-3"
                    >
                      {oauthStatusDenied ? (
                        <PermissionState headingLevel={4} />
                      ) : (upstreamOAuthQ.isError || !upstreamOAuthQ.data) &&
                        !reconnectNudge ? (
                        <p className="text-body-sm text-danger-text">
                          Connection status could not be loaded. Refresh this
                          page to try again.
                        </p>
                      ) : null}
                      <DetailRows>
                        <EndpointRow
                          upstream={upstream}
                          kind="oauth"
                          editing={activeEditor === 'endpoint'}
                          onEditingChange={editorToggle('endpoint')}
                        />
                      </DetailRows>
                    </div>
                  </DetailSection>
                  {metadataFacts.length > 0 ||
                  metadataDenied ||
                  metadataPending ||
                  subscriptionMetadataQ.isError
                    ? identity
                    : null}
                </>
              )}
              <UpstreamLinksSection
                upstream={upstream}
                allUpstreams={allUpstreams.data?.upstreams ?? []}
                canUpdate={canEdit}
                canCreate={canCreate}
                wifRuntimeEnabled={wifRuntimeEnabled}
                hasCompatibleWifIdentity={hasCompatibleWifIdentity}
                pickerOpenControlled={linkPickerOpen}
                onPickerOpenChange={setLinkPickerOpen}
                onSelectUpstream={(id) =>
                  onSelectUpstream
                    ? onSelectUpstream(id)
                    : void navigate({
                        search: (prev) => ({ ...prev, selectedId: id }),
                      })
                }
                onCreateAndLinkWif={(source) => onCreateAndLinkWif?.(source)}
                onCreateAndLinkApiKey={(source) =>
                  onCreateAndLinkApiKey?.(source)
                }
              />
              {capabilities.warmup ? (
                <WarmupCardMinimal
                  upstream={upstream}
                  credentialNoticeShown={reconnectNudge != null}
                />
              ) : null}
            </>
          ) : isWif ? (
            <WifDetailSection
              upstream={upstream}
              canEdit={canReplace}
              canRecheck={canRecheck}
              canSwitchToStoredSecret={canReplace}
              applyErrorOverride={
                upstreamRuntimeStatus?.last_apply_error ===
                WIF_RECONFIGURATION_REQUIRED
                  ? undefined
                  : upstreamRuntimeStatus?.last_apply_error
              }
              endpointEditing={activeEditor === 'endpoint'}
              onEndpointEditingChange={editorToggle('endpoint')}
              onEditWif={() => setReplaceOpen(true)}
              onSwitchToStoredSecret={() => setWifRevertOpen(true)}
              onLinkUsageReports={
                usageScopeMissing ? () => setUsageLinkOpen(true) : undefined
              }
              onOpenOpenaiReporting={
                upstream.kind === 'openai_api_key' && canUpdateOpenaiOrgKey
                  ? () => setOpenaiDrawerOpen(true)
                  : undefined
              }
            />
          ) : isVertexCredential ? (
            <DetailSection
              span="full"
              title="Credential"
              titleAddon={
                <>
                  <HelpIcon
                    tone="help"
                    label="Vertex credential security"
                    text="Google credential stored encrypted; never shown again. Use a least-privilege service account with Vertex AI User (roles/aiplatform.user) and permission to use the quota project."
                  />
                  <span role="status">
                    {vertexCredentialHealth === 'rejected' ? (
                      <StatusBadge tone="danger" label="Credential rejected" />
                    ) : vertexCredentialHealth === 'warning' ? (
                      <StatusBadge tone="warn" label="Warning" />
                    ) : (
                      <StatusBadge
                        tone={keyAccess?.verified ? 'ok' : 'neutral'}
                        label={
                          !upstream.api_key_access
                            ? 'No credentials installed'
                            : keyAccess?.verified
                              ? 'Verified'
                              : 'Unverified'
                        }
                      />
                    )}
                  </span>
                </>
              }
              action={
                canReplace ? (
                  <div className="flex flex-wrap items-center gap-2">
                    {vertexCredentialHealth !== 'rejected' ? (
                      <Button
                        size="sm"
                        iconLeft={<KeyRound />}
                        onClick={() => setReplaceOpen(true)}
                      >
                        {upstream.api_key_access
                          ? 'Replace credential'
                          : 'Install credential'}
                      </Button>
                    ) : null}
                    {wifSwitchDisabledHint ? (
                      <Hint label={wifSwitchDisabledHint}>
                        <span>
                          <Button size="sm" variant="ghost" disabled>
                            Switch to WIF
                          </Button>
                        </span>
                      </Hint>
                    ) : (
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() => setWifSwitchOpen(true)}
                      >
                        Switch to WIF
                      </Button>
                    )}
                  </div>
                ) : !canReplace && canEditVertexTarget ? (
                  <Button size="sm" onClick={() => setReplaceOpen(true)}>
                    Edit target
                  </Button>
                ) : undefined
              }
            >
              <DetailFacts>
                <DetailFact label="Type">
                  {upstream.vertex?.credential_type ?? 'Unknown'}
                </DetailFact>
                <DetailFact label="Quota project">
                  {upstream.vertex?.quota_project_id ? (
                    <span className="font-mono text-data">
                      {upstream.vertex.quota_project_id}
                    </span>
                  ) : (
                    <span>Not set</span>
                  )}
                </DetailFact>
                <FallbackLocationsFact vertex={upstream.vertex} />
                <DetailFact label="Last error">
                  {apiKeyRemediationMessage(keyAccess?.last_error) ??
                    vertexCredentialError ??
                    '—'}
                </DetailFact>
              </DetailFacts>
              <DetailRows className="mt-3">
                <EndpointRow
                  upstream={upstream}
                  kind="credential"
                  editing={activeEditor === 'endpoint'}
                  onEditingChange={editorToggle('endpoint')}
                />
              </DetailRows>
            </DetailSection>
          ) : (
            <ApiKeyAccessSection
              upstream={upstream}
              workspaceEditing={activeEditor === 'workspace'}
              onWorkspaceEditingChange={editorToggle('workspace')}
              endpointEditing={activeEditor === 'endpoint'}
              onEndpointEditingChange={editorToggle('endpoint')}
              onReplace={() => setReplaceOpen(true)}
              onSwitchToWif={
                !isWif &&
                (upstream.kind === 'anthropic_api_key' ||
                  upstream.kind === 'openai_api_key' ||
                  upstream.kind === 'gemini_api_key')
                  ? () => setWifSwitchOpen(true)
                  : undefined
              }
              wifSwitchDisabledHint={wifSwitchDisabledHint}
              onOpenOpenaiReporting={
                upstream.kind === 'openai_api_key' && canUpdateOpenaiOrgKey
                  ? () => setOpenaiDrawerOpen(true)
                  : undefined
              }
              usageReportsStopped={usageReportsStopped}
              usageAttribution={keyUsage?.attribution}
            />
          )}
          {isSubscription ? null : (
            <>
              <UpstreamLinksSection
                upstream={upstream}
                allUpstreams={allUpstreams.data?.upstreams ?? []}
                canUpdate={canEdit}
                canCreate={canCreate}
                onSelectUpstream={(id) =>
                  onSelectUpstream
                    ? onSelectUpstream(id)
                    : void navigate({
                        search: (prev) => ({ ...prev, selectedId: id }),
                      })
                }
                onCreateAndLinkWif={(source) => onCreateAndLinkWif?.(source)}
              />
              <DetailSection
                span="full"
                data-testid="recent-requests-card"
                title={
                  <span className="inline-flex flex-wrap items-center gap-2">
                    <span>Recent requests</span>
                    <FeedLiveStatus feed={feed} />
                  </span>
                }
                action={
                  <Link
                    to="/logs"
                    search={{ upstream_id: upstream.id }}
                    className={cx(
                      buttonClassName('ghost', 'sm'),
                      'text-accent-text hover:text-accent-text',
                    )}
                  >
                    <span>Open in Logs</span>
                    <ArrowUpRight className="size-3.5" aria-hidden="true" />
                  </Link>
                }
              >
                <RequestEventsFeed
                  feed={feed}
                  principalNameMap={principalNameMap}
                  providerScope={upstreamProvider}
                  columns={{ upstream: false }}
                  tableContainerClassName="glass min-h-48 h-96 max-h-[60vh] overflow-auto rounded-md"
                  emptyTitle="No recent requests for this upstream"
                />
              </DetailSection>
            </>
          )}
        </DetailSectionGrid>
      </DetailPane>

      {isSubscription ? null : (
        <UpstreamConnectDialog
          target={
            wifRevertOpen && canReplace
              ? { mode: 'replace', upstream }
              : wifSwitchOpen && canReplace
                ? { mode: 'wif-replace', upstream }
                : isWif
                  ? canReplace && replaceOpen
                    ? { mode: 'wif-replace', upstream }
                    : null
                  : (canReplace || canEditVertexTarget) && replaceOpen
                    ? { mode: 'replace', upstream }
                    : null
          }
          onClose={() => {
            setReplaceOpen(false);
            setWifSwitchOpen(false);
            setWifRevertOpen(false);
          }}
          onCreated={() => {
            setReplaceOpen(false);
            setWifSwitchOpen(false);
            setWifRevertOpen(false);
          }}
        />
      )}

      {isWif && upstream.kind === 'anthropic_api_key' ? (
        // Stays mounted after the link lands so the last step can finish.
        <UsageReportLinkGuide
          open={usageLinkOpen}
          onOpenChange={setUsageLinkOpen}
          upstream={upstream}
          provenance={keyUsage}
          canRecheck={canRecheck}
        />
      ) : null}

      <ConfirmDialog
        open={canDelete && confirmDeleteOpen}
        onOpenChange={setConfirmDeleteOpen}
        title="Delete upstream?"
        description={
          <>
            <span className="font-medium text-text">{upstream.name}</span> will
            be permanently removed. This cannot be undone.
          </>
        }
        confirmLabel={del.isPending ? 'Deleting...' : 'Delete'}
        destructive
        pending={del.isPending}
        closeOnConfirm={false}
        onConfirm={() =>
          del.mutate(
            { id: upstream.id, spec_revision: upstream.spec_revision },
            {
              onSuccess: () => {
                setConfirmDeleteOpen(false);
                toast.success('Upstream deleted');
                onBack();
              },
            },
          )
        }
      />

      <ConfirmDialog
        open={canEdit && enabledConfirm.open}
        onOpenChange={(open) =>
          setEnabledConfirm((prev) => ({ ...prev, open }))
        }
        title={confirmEnabled ? 'Enable upstream?' : 'Disable upstream?'}
        description={
          confirmEnabled ? (
            <>
              <span className="font-medium text-text">{upstream.name}</span>{' '}
              will start receiving requests again.
              {!capabilities.warmup || upstream.warmup_enabled
                ? null
                : ' Warm-up is turned back on too.'}
            </>
          ) : (
            <>
              <span className="font-medium text-text">{upstream.name}</span>{' '}
              will stop receiving requests.
              {capabilities.warmup && upstream.warmup_enabled
                ? ' Warm-up is turned off too.'
                : null}
              {poolImpact ? (
                <span
                  className="block mt-2 text-text-muted"
                  data-testid="upstream-disable-pool-impact"
                >
                  {poolImpact.remaining === 0
                    ? `No other upstream is enabled — requests will fail until one is.`
                    : `${poolImpact.remaining} of ${poolImpact.total} upstreams will remain enabled.`}
                </span>
              ) : null}
            </>
          )
        }
        confirmLabel={confirmEnabled ? 'Enable' : 'Disable'}
        destructive={!confirmEnabled}
        onConfirm={() => {
          const nextEnabled = confirmEnabled;
          // Warm-up follows the upstream: disabling pauses it, enabling
          // turns it back on.
          const body: UpdateUpstreamWarmupSettingsRequest = {
            enabled: nextEnabled,
          };
          if (capabilities.warmup && upstream.warmup_enabled !== nextEnabled) {
            body.warmup_enabled = nextEnabled;
          }
          toggle.mutate(
            { id: upstream.id, body, spec_revision: upstream.spec_revision },
            {
              onSuccess: () =>
                toast.success(
                  nextEnabled ? 'Upstream enabled' : 'Upstream disabled',
                ),
            },
          );
        }}
      />
    </>
  );
}
