import { useMemo } from 'react';
import {
  isPermissionDenied,
  type QuotaSnapshot,
  type XaiCreditBalances,
} from '../../../lib/api';
import {
  creditChartCoordinate,
  creditMiniData,
  formatCreditInteger,
} from '../../../lib/creditHistory';
import { useUpstreamHistory } from '../../../lib/hooks/useLimitHistory';
import { usePageRange } from '../../../lib/hooks/usePageRange';
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { type Numbers, useNumbers } from '../../../lib/numbers';
import { capabilitiesOf } from '../../../lib/providers';
import {
  useCreditHistory,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import { limitSeverity } from '../../../lib/quotaSeverity';
import { TIME_PRESET_SECONDS } from '../../../lib/timePresets';
import type { UpstreamState } from '../../../lib/upstreamState';
import {
  type LimitRowData,
  LimitRows,
  LimitRowsSkeleton,
  limitRowOf,
} from '../../kit/LimitRows';
import { PresetRange } from '../../kit/PresetRange';
import { CreditChart, QuotaChartSkeleton } from '../../kit/QuotaChart';
import { QuotaPanel } from '../../kit/QuotaPanel';
import { ValueRow } from '../../kit/ValueRow';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { Lane } from '../../ui/Lane';
import { PermissionState } from '../../ui/PermissionState';
import { EmptyState, Notice } from '../../ui/primitives';
import {
  type CodexCreditFacts,
  reportsNoCredits,
  selectCodexCredits,
} from '../codexCredits';
import {
  isOverageActive,
  isSubscriptionInactive,
  selectQuotaDetailState,
} from '../quotaWindowVisibility';
import { LimitsNotice } from './LimitsNotice';
import { formatMinorUnits } from './money';
import { useQuotaLatest } from './useQuotaLatest';

/** Paid use on top of the plan, as one more row of the same panel. */
function extraUsageRow(
  windows: readonly QuotaSnapshot[],
  numbers: Numbers,
): LimitRowData | null {
  const extra = windows.find((snap) => snap.window === 'overage');
  const cap = extra?.extra_usage_monthly_limit;
  const used = extra?.extra_usage_used_credits;
  if (!extra || !isOverageActive(extra) || cap == null || cap <= 0) return null;
  return {
    window: 'overage',
    label: 'Extra usage',
    name: 'Extra usage this month, paid on top of the plan',
    usedPct: used == null ? null : (used / cap) * 100,
    pacePct: null,
    severity: limitSeverity(used == null ? null : (used / cap) * 100),
    resetsAt: extra.resets_at_unix_secs,
    ...(used == null
      ? { status: `No reading, ${formatMinorUnits(cap, numbers)} cap` }
      : {
          note: `${formatMinorUnits(used, numbers)} of ${formatMinorUnits(cap, numbers)}`,
        }),
  };
}

function creditRow({ balance, balanceStale, status }: CodexCreditFacts) {
  const known = balance !== null && !balanceStale;
  return {
    balance: known ? formatCreditInteger(balance) : status,
    note:
      balance !== null && balanceStale
        ? `Last known balance: ${formatCreditInteger(balance)}`
        : null,
  };
}

/** Every limit of a subscription and how it got there, in one panel. */
export function SubscriptionUsage({ state }: { state: UpstreamState }) {
  const numbers = useNumbers();
  const { upstream, limits, provider } = state;
  const { limitsPending, limitsDenied } = useUpstreamStates();
  const {
    byId,
    maxStalenessSecs,
    clockOffsetMillis,
    failed: limitsFailed,
  } = useQuotaLatest();
  const reading = byId.get(upstream.id);
  const windows = reading?.windows ?? [];
  const planInactive = !state.off && isSubscriptionInactive(windows);
  const { range, setRange } = usePageRange();
  const charted = capabilitiesOf(upstream.kind).quotaHistory;
  const history = useUpstreamHistory(upstream.id, range);
  const xai = useUpstreamSubscriptionMetadata(
    provider === 'xai' ? upstream.id : null,
  ).data?.xai_credit_balances;

  const isCodex = upstream.kind === 'openai_oauth';
  const now = Date.now() + clockOffsetMillis;
  const codex = isCodex
    ? selectCodexCredits(windows, maxStalenessSecs, now)
    : null;
  const creditQ = useCreditHistory(
    isCodex ? [upstream.id] : [],
    TIME_PRESET_SECONDS[range],
  );
  // An account that says it has no credits has no balance to chart. Missing
  // data is not that statement, so recorded history then stays.
  const noCredits =
    !isCodex || reportsNoCredits(windows, maxStalenessSecs, now);
  const creditHistory = useMemo(() => {
    if (noCredits) return null;
    const points = (
      creditMiniData(creditQ.data).get(upstream.id)?.history.series ?? []
    ).map((point) => ({
      at: point.at_unix_millis / 1000,
      value: creditChartCoordinate(point.balance),
      text: point.balance == null ? null : formatCreditInteger(point.balance),
    }));
    return points.some((point) => point.value !== null)
      ? { label: 'Credits', points }
      : null;
  }, [creditQ.data, noCredits, upstream.id]);

  const extra = extraUsageRow(windows, numbers);
  const rows = limits.map(limitRowOf);
  if (extra) rows.push(extra);
  const xaiRows = xai ? xaiCreditRows(xai, numbers) : [];
  const empty = selectQuotaDetailState({
    latestWindows: reading?.windows,
    cards: [],
    rawMeters: [],
    provider,
  });
  const credits = codex ? creditRow(codex) : null;
  return (
    <DetailSection
      id="upstream-limits"
      tabIndex={-1}
      className="scroll-mt-16 outline-none"
      title="Limits"
      titleAddon={
        upstream.kind === 'xai_oauth' ? (
          <HelpIcon
            label="Grok limits and warm-up"
            text="No scheduled warm-up: Grok limits follow billing periods."
          />
        ) : upstream.kind === 'muse_oauth' ? (
          <HelpIcon
            label="Muse Code subscription routing"
            text="Meta limits this subscription to Muse Code, so cc-lb routes only Muse Code requests here. Add a Muse API key for other clients. Warm-up is off until you turn it on, because cc-lb then sends its own small request."
          />
        ) : undefined
      }
      action={
        charted ? (
          <div data-testid="quota-history-range-control">
            <PresetRange
              ariaLabel="Chart range"
              range={range}
              onChange={setRange}
            />
          </div>
        ) : undefined
      }
    >
      {limitsDenied || isPermissionDenied(history.error) ? (
        <PermissionState headingLevel={4} />
      ) : limitsPending && !limitsFailed ? (
        <div data-testid="quota-snapshot-grid" className="flex flex-col gap-4">
          <LimitRowsSkeleton count={provider === 'anthropic' ? 3 : 2} />
          {charted ? <QuotaChartSkeleton /> : null}
        </div>
      ) : (
        <>
          <LimitsNotice
            stale={limits.length > 0}
            onRetry={charted ? history.refetch : undefined}
          />
          {planInactive ? (
            <Notice tone="warning" title="Plan inactive">
              Meta reports no active Muse Code plan for this account. New
              requests use another Muse upstream when one is available. Renew
              the plan with Meta.
            </Notice>
          ) : null}
          {limits.length === 0 && !limitsFailed && !planInactive ? (
            <EmptyState
              headingLevel={4}
              title={
                empty === 'not-offered'
                  ? 'This plan has no limits to report'
                  : 'No limit reading yet'
              }
            />
          ) : null}
          {charted && (rows.length > 0 || history.series.length > 0) ? (
            <div data-testid="quota-snapshot-grid">
              <QuotaPanel
                limits={rows}
                credits={credits}
                history={history}
                failureShown={limitsFailed}
                ariaLabel={`Limit history of ${upstream.name}`}
              />
            </div>
          ) : rows.length > 0 || credits ? (
            <LimitRows limits={rows} credits={credits} />
          ) : null}
          {creditHistory ? (
            <div>
              <h4 className="mb-1.5 text-body-sm text-text-muted">
                Credit balance
              </h4>
              <CreditChart
                credits={creditHistory}
                range={history}
                ariaLabel={`Credit history of ${upstream.name}`}
              />
            </div>
          ) : null}
          {xaiRows.length > 0 ? <div>{xaiRows}</div> : null}
        </>
      )}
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
  const numbers = useNumbers();
  const text = `${formatMinorUnits(used, numbers)} of ${formatMinorUnits(cap, numbers)}`;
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

function xaiCreditRows(balances: XaiCreditBalances, numbers: Numbers) {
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
        value={formatMinorUnits(prepaid, numbers)}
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
            formatMinorUnits(used ?? cap ?? 0, numbers)
          )
        }
        note={cap == null ? 'used' : used == null ? 'cap' : undefined}
      />,
    );
  }
  return rows;
}
