import { useMemo } from 'react';
import {
  isPermissionDenied,
  type UpstreamLatestSnapshots,
  type XaiCreditBalances,
} from '../../../lib/api';
import {
  creditChartCoordinate,
  creditMiniData,
  formatCreditInteger,
} from '../../../lib/creditHistory';
import { useUpstreamHistory } from '../../../lib/hooks/useLimitHistory';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { sourceWords } from '../../../lib/limitNames';
import { ago } from '../../../lib/numbers';
import { capabilitiesOf } from '../../../lib/providers';
import {
  useCreditHistory,
  useUpstreamOAuthStatus,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import {
  TIME_PRESET_OPTIONS,
  TIME_PRESET_SECONDS,
} from '../../../lib/timePresets';
import type { UpstreamState } from '../../../lib/upstreamState';
import { HistoryStrips, HistoryStripsSkeleton } from '../../kit/HistoryStrips';
import { LimitList } from '../../kit/LimitsTable';
import { RangeControl } from '../../kit/RangeControl';
import { ValueRow } from '../../kit/ValueRow';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { Lane, LaneKey } from '../../ui/Lane';
import { PermissionState } from '../../ui/PermissionState';
import { Button, EmptyState, Notice, Skeleton } from '../../ui/primitives';
import { ResetCountdown } from '../../ui/RelativeTime';
import {
  CodexCreditSummary,
  reportsNoCredits,
  selectCodexCredits,
} from '../codexCredits';
import { LimitResetAction } from '../LimitResetAction';
import {
  isOverageActive,
  selectQuotaDetailState,
} from '../quotaWindowVisibility';
import { formatMinorUnits } from './money';
import { NoticeDetails } from './NoticeDetails';
import { useUpstreamsRange } from './search';
import { TopPrincipals } from './TopPrincipals';
import { useQuotaLatest } from './useQuotaLatest';

function LimitsSection({
  state,
  reading,
}: {
  state: UpstreamState;
  reading: UpstreamLatestSnapshots | undefined;
}) {
  const { upstream, limits, provider } = state;
  const { limitsPending, limitsError, limitsDenied } = useUpstreamStates();
  const oauth = useUpstreamOAuthStatus(upstream.id);
  // The oldest current reading: every figure is at least this fresh.
  const readAt = limits.reduce<number | null>(
    (oldest, limit) =>
      limit.observedAt === null || limit.verdict.kind === 'stale'
        ? oldest
        : Math.min(oldest ?? limit.observedAt, limit.observedAt),
    null,
  );
  const sources = new Set(
    limits
      .filter((limit) => limit.usedPct !== null)
      .map((limit) => limit.source),
  );
  const [source] = sources;
  const empty = selectQuotaDetailState({
    latestWindows: reading?.windows,
    cards: [],
    rawMeters: [],
    provider,
  });
  return (
    <DetailSection
      title="Limits"
      titleAddon={
        upstream.kind === 'xai_oauth' ? (
          <HelpIcon
            label="Grok limits and warm-up"
            text="Grok subscriptions count use over billing periods, not rolling 5-hour windows, so scheduled warm-up leaves them out."
          />
        ) : undefined
      }
      description={
        readAt === null
          ? undefined
          : [
              `read ${ago(Date.now() / 1000 - readAt)}`,
              // Mixed sources are listed one by one in Technical details.
              sources.size === 1 && source ? sourceWords(source) : null,
            ]
              .filter(Boolean)
              .join(' ')
      }
      action={
        <>
          {limits.some((limit) => limit.verdict.pacePct !== null) ? (
            <LaneKey
              className={
                capabilitiesOf(upstream.kind).limitReset ? 'mr-2' : undefined
              }
            />
          ) : null}
          {capabilitiesOf(upstream.kind).limitReset ? (
            <LimitResetAction
              key={upstream.id}
              upstream={upstream}
              credentialsStored={oauth.data?.has_credentials}
              quotaWindows={limitsError ? [] : (reading?.windows ?? [])}
            />
          ) : null}
        </>
      }
    >
      {limitsDenied ? (
        <PermissionState headingLevel={4} />
      ) : limitsPending ? (
        <div data-testid="quota-snapshot-grid" aria-hidden="true">
          {Array.from({ length: provider === 'anthropic' ? 3 : 2 }, (_, i) => (
            <div
              key={i}
              className="flex h-12 items-center gap-6 border-b border-row"
            >
              <Skeleton className="h-4 w-28" />
              <Skeleton className="h-1.5 flex-1" />
              <Skeleton className="h-4 w-24" />
            </div>
          ))}
        </div>
      ) : (
        <>
          {limitsError ? (
            <Notice
              tone={limits.length > 0 ? 'warning' : 'danger'}
              title={
                limits.length > 0
                  ? 'Could not refresh limits'
                  : 'Could not load limits'
              }
            >
              {limits.length > 0
                ? 'These are the last readings that loaded. Trying again automatically.'
                : 'Trying again automatically.'}
            </Notice>
          ) : null}
          {limits.length > 0 ? (
            <div data-testid="quota-snapshot-grid">
              <LimitList limits={limits} label={`Limits of ${upstream.name}`} />
            </div>
          ) : limitsError ? null : (
            <EmptyState
              headingLevel={4}
              title={
                empty === 'not-offered'
                  ? 'This plan has no limits to report'
                  : 'No limit reading yet'
              }
              description={
                empty === 'not-offered'
                  ? undefined
                  : 'Readings arrive with the first request or the next scheduled check.'
              }
            />
          )}
        </>
      )}
    </DetailSection>
  );
}

/** What is paid for beyond the plan. Nothing here is a limit of the plan. */
function CreditsSection({
  state,
  reading,
  maxStalenessSecs,
  clockOffsetMillis,
}: {
  state: UpstreamState;
  reading: UpstreamLatestSnapshots | undefined;
  maxStalenessSecs: number | undefined;
  clockOffsetMillis: number;
}) {
  const { upstream } = state;
  const metadata = useUpstreamSubscriptionMetadata(upstream.id);
  const windows = reading?.windows ?? [];
  const extra = windows.find((snap) => snap.window === 'overage');
  const cap = extra?.extra_usage_monthly_limit;
  const used = extra?.extra_usage_used_credits;
  const credits =
    upstream.kind === 'openai_oauth'
      ? selectCodexCredits(
          windows,
          maxStalenessSecs,
          Date.now() + clockOffsetMillis,
        )
      : null;
  const xai =
    state.provider === 'xai' ? metadata.data?.xai_credit_balances : null;
  const showExtra = extra != null && isOverageActive(extra);
  const xaiRows = xai ? xaiCreditRows(xai) : [];
  if (!showExtra && !credits && xaiRows.length === 0) return null;
  return (
    <DetailSection title="Credits" description="paid on top of the plan">
      <div>
        {showExtra && cap != null ? (
          <ValueRow
            label="Extra usage this month"
            value={
              used == null ? (
                'No reading'
              ) : (
                <MoneyLane label="Extra usage" used={used} cap={cap} />
              )
            }
            note={
              extra.resets_at_unix_secs != null ? (
                <ResetCountdown ts={extra.resets_at_unix_secs * 1000} />
              ) : undefined
            }
          />
        ) : null}
        {credits ? (
          <ValueRow
            label="Codex credits"
            value={<CodexCreditSummary facts={credits} />}
            note={credits.balanceStale ? 'from an older reading' : undefined}
          />
        ) : null}
        {xaiRows}
      </div>
    </DetailSection>
  );
}

function MoneyLane({
  label,
  used,
  cap,
}: {
  label: string;
  used: number;
  cap: number;
}) {
  const text = `${formatMinorUnits(used)} of ${formatMinorUnits(cap)}`;
  return (
    <span className="flex flex-wrap items-center gap-x-5 gap-y-1">
      <span className="w-48 max-w-full">
        <Lane
          usedPct={(used / cap) * 100}
          label={label}
          valueText={`${text} used`}
        />
      </span>
      <span className="tabular-nums">{text}</span>
    </span>
  );
}

function xaiCreditRows(balances: XaiCreditBalances) {
  const {
    prepaid_usd_cents: prepaid,
    on_demand_used_usd_cents: used,
    on_demand_cap_usd_cents: cap,
  } = balances;
  const rows = [];
  if (prepaid != null && prepaid > 0) {
    rows.push(
      <ValueRow
        key="prepaid"
        label="Prepaid balance"
        value={formatMinorUnits(prepaid)}
      />,
    );
  }
  if (used != null || cap != null) {
    rows.push(
      <ValueRow
        key="on-demand"
        label="Pay-as-you-go"
        value={
          used != null && cap != null && cap > 0 ? (
            <MoneyLane label="Pay-as-you-go" used={used} cap={cap} />
          ) : (
            formatMinorUnits(used ?? cap ?? 0)
          )
        }
        note={cap == null ? 'used' : used == null ? 'cap' : undefined}
      />,
    );
  }
  return rows;
}

function HistorySection({
  state,
  reading,
  maxStalenessSecs,
  clockOffsetMillis,
}: {
  state: UpstreamState;
  reading: UpstreamLatestSnapshots | undefined;
  maxStalenessSecs: number | undefined;
  clockOffsetMillis: number;
}) {
  const { upstream } = state;
  const { range, setRange } = useUpstreamsRange();
  const { limitsPending } = useUpstreamStates();
  const history = useUpstreamHistory(upstream.id, range);
  const isCodex = upstream.kind === 'openai_oauth';
  const creditQ = useCreditHistory(
    isCodex ? [upstream.id] : [],
    TIME_PRESET_SECONDS[range],
  );
  // An account that says it has no credits has no balance to chart. Missing
  // data is not that statement, so recorded history then stays.
  const hidden =
    !isCodex ||
    reportsNoCredits(
      reading?.windows ?? [],
      maxStalenessSecs,
      Date.now() + clockOffsetMillis,
    );
  const credits = useMemo(() => {
    if (hidden) return null;
    const points = (
      creditMiniData(creditQ.data).get(upstream.id)?.history.series ?? []
    ).map((point) => ({
      at: point.at_unix_millis / 1000,
      value: creditChartCoordinate(point.balance),
      text: point.balance == null ? null : formatCreditInteger(point.balance),
    }));
    return points.some((point) => point.value !== null)
      ? { label: 'Credit balance', points }
      : null;
  }, [creditQ.data, hidden, upstream.id]);
  const plot = useMemo(
    () => ({ start: history.start, end: history.end }),
    [history.start, history.end],
  );
  return (
    <DetailSection
      title="History"
      description="how much of each limit was used"
      action={
        <div data-testid="quota-history-range-control">
          <RangeControl
            ariaLabel="History range"
            value={range}
            onChange={(next) => {
              if (typeof next === 'string') setRange(next);
            }}
            presets={TIME_PRESET_OPTIONS}
          />
        </div>
      }
    >
      {isPermissionDenied(history.error) ? (
        <PermissionState headingLevel={4} />
      ) : history.isPending || limitsPending ? (
        <HistoryStripsSkeleton count={Math.max(2, state.limits.length)} />
      ) : (
        <>
          {history.isError ? (
            <Notice
              tone={history.series.length > 0 ? 'warning' : 'danger'}
              title={
                history.series.length > 0
                  ? 'Could not refresh history'
                  : 'Could not load history'
              }
              action={<Button onClick={history.refetch}>Retry</Button>}
            >
              <NoticeDetails code={history.error?.message} />
            </Notice>
          ) : null}
          {history.isError && history.series.length === 0 ? null : (
            <HistoryStrips
              series={history.series}
              range={plot}
              credits={credits}
              ariaLabel={`Limit history of ${upstream.name}`}
            />
          )}
        </>
      )}
    </DetailSection>
  );
}

/** The Usage tab of a subscription. */
export function SubscriptionUsage({ state }: { state: UpstreamState }) {
  const { byId, maxStalenessSecs, clockOffsetMillis } = useQuotaLatest();
  const shared = {
    state,
    reading: byId.get(state.upstream.id),
    maxStalenessSecs,
    clockOffsetMillis,
  };
  return (
    <>
      <LimitsSection state={state} reading={shared.reading} />
      <CreditsSection {...shared} />
      <TopPrincipals state={state} />
      {capabilitiesOf(state.upstream.kind).quotaHistory ? (
        <HistorySection {...shared} />
      ) : null}
    </>
  );
}
