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
import { useUpstreamStates } from '../../../lib/hooks/useUpstreamStates';
import { sourceWords } from '../../../lib/limitNames';
import { ago } from '../../../lib/numbers';
import { capabilitiesOf } from '../../../lib/providers';
import {
  useCreditHistory,
  useUpstreamSubscriptionMetadata,
} from '../../../lib/queries';
import { limitSeverity } from '../../../lib/quotaSeverity';
import {
  TIME_PRESET_OPTIONS,
  TIME_PRESET_SECONDS,
} from '../../../lib/timePresets';
import type { LimitView, UpstreamState } from '../../../lib/upstreamState';
import {
  type LimitRowData,
  LimitRows,
  LimitRowsSkeleton,
  limitRowOf,
} from '../../kit/LimitRows';
import { CreditChart, QuotaChartSkeleton } from '../../kit/QuotaChart';
import { QuotaPanel } from '../../kit/QuotaPanel';
import { RangeControl } from '../../kit/RangeControl';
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
  selectQuotaDetailState,
} from '../quotaWindowVisibility';
import { formatMinorUnits } from './money';
import { useUpstreamsRange } from './search';
import { useQuotaLatest } from './useQuotaLatest';

/** Paid use on top of the plan, as one more row of the same panel. */
function extraUsageRow(windows: readonly QuotaSnapshot[]): LimitRowData | null {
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
    severity: limitSeverity(used == null ? null : (used / cap) * 100, null),
    resetsAt: extra.resets_at_unix_secs,
    ...(used == null
      ? { status: `No reading, ${formatMinorUnits(cap)} cap` }
      : { note: `${formatMinorUnits(used)} of ${formatMinorUnits(cap)}` }),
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

/** "read 2 min ago from the usage API" */
function readingWords(limits: readonly LimitView[]): string | undefined {
  // The oldest current reading: every figure is at least this fresh.
  const readAt = limits.reduce<number | null>(
    (oldest, limit) =>
      limit.observedAt === null || limit.verdict.kind === 'stale'
        ? oldest
        : Math.min(oldest ?? limit.observedAt, limit.observedAt),
    null,
  );
  if (readAt === null) return undefined;
  const sources = new Set(
    limits
      .filter((limit) => limit.usedPct !== null)
      .map((limit) => limit.source),
  );
  const [source] = sources;
  return [
    `read ${ago(Date.now() / 1000 - readAt)}`,
    // Mixed sources are listed one by one in Technical details.
    sources.size === 1 && source ? sourceWords(source) : null,
  ]
    .filter(Boolean)
    .join(' ');
}

/** Every limit of a subscription and how it got there, in one panel. */
export function SubscriptionUsage({ state }: { state: UpstreamState }) {
  const { upstream, limits, provider } = state;
  const { limitsPending, limitsError, limitsDenied } = useUpstreamStates();
  const { byId, maxStalenessSecs, clockOffsetMillis } = useQuotaLatest();
  const reading = byId.get(upstream.id);
  const windows = reading?.windows ?? [];
  const { range, setRange } = useUpstreamsRange();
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

  const extra = extraUsageRow(windows);
  const rows = limits.map(limitRowOf);
  if (extra) rows.push(extra);
  const xaiRows = xai ? xaiCreditRows(xai) : [];
  const empty = selectQuotaDetailState({
    latestWindows: reading?.windows,
    cards: [],
    rawMeters: [],
    provider,
  });
  const credits = codex ? creditRow(codex) : null;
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
      description={readingWords(limits)}
      action={
        charted ? (
          <div data-testid="quota-history-range-control">
            <RangeControl
              ariaLabel="Chart range"
              value={range}
              onChange={(next) => {
                if (typeof next === 'string') setRange(next);
              }}
              presets={TIME_PRESET_OPTIONS}
            />
          </div>
        ) : undefined
      }
    >
      {limitsDenied || isPermissionDenied(history.error) ? (
        <PermissionState headingLevel={4} />
      ) : limitsPending ? (
        <div data-testid="quota-snapshot-grid" className="flex flex-col gap-4">
          <LimitRowsSkeleton count={provider === 'anthropic' ? 3 : 2} />
          {charted ? <QuotaChartSkeleton /> : null}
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
          {limits.length === 0 && !limitsError ? (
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
          ) : null}
          {charted && (rows.length > 0 || history.series.length > 0) ? (
            <div data-testid="quota-snapshot-grid">
              <QuotaPanel
                limits={rows}
                credits={credits}
                history={history}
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
