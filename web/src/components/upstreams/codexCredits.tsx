import { memo, useMemo } from 'react';
import {
  Line,
  LineChart,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts';
import type { QuotaSnapshot } from '../../lib/api';
import {
  type CreditMiniData,
  creditChartCoordinate,
  formatCreditInteger,
} from '../../lib/creditHistory';
import { useTimezone } from '../../lib/locale';
import { formatInTimezone } from '../../lib/timezone';
import { CHART_CURSOR } from '../ui/charts';
import { Skeleton, StatusBadge } from '../ui/primitives';

export interface CodexCreditFacts {
  status:
    | 'Blocked'
    | 'Unavailable'
    | 'Stale'
    | 'Unlimited'
    | 'Available'
    | 'Unknown';
  tone: 'danger' | 'ok' | 'neutral';
  statusSource: string;
  balance: string | null;
  balanceStale: boolean;
  balanceSource: string | null;
  freshnessObservations: readonly Pick<
    QuotaSnapshot,
    'state' | 'observed_at_unix_millis'
  >[];
}

function sourceLabel(snapshot: QuotaSnapshot): string {
  const source =
    snapshot.source === 'header'
      ? 'Response headers'
      : snapshot.source === 'api'
        ? 'Usage API'
        : 'Provider';
  return `${source}${snapshot.state === 'stale' ? ' · stale' : ''}`;
}

function newest(
  snapshots: readonly QuotaSnapshot[],
): QuotaSnapshot | undefined {
  return snapshots.reduce<QuotaSnapshot | undefined>(
    (latest, snapshot) =>
      latest === undefined ||
      (snapshot.observed_at_unix_millis ?? -1) >
        (latest.observed_at_unix_millis ?? -1)
        ? snapshot
        : latest,
    undefined,
  );
}

function fieldSourceLabel(
  snapshot: QuotaSnapshot,
  field: 'balance' | 'has_credits' | 'unlimited' | 'limit_reached',
  nowUnixMillis: number,
  maxStalenessSecs: number,
): string {
  const observation = snapshot.credits?.observations?.[field];
  const source =
    observation?.source === 'header'
      ? 'Response headers'
      : observation?.source === 'api'
        ? 'Usage API'
        : snapshot.source === 'header'
          ? 'Response headers'
          : snapshot.source === 'api'
            ? 'Usage API'
            : 'Provider';
  const stale =
    observation != null
      ? Math.max(0, nowUnixMillis - observation.observed_at_unix_millis) >
        maxStalenessSecs * 1000
      : snapshot.state === 'stale';
  return `${source}${stale ? ' · stale' : ''}`;
}

type CreditField = 'balance' | 'has_credits' | 'unlimited' | 'limit_reached';

interface CreditFieldEvidence {
  snapshot: QuotaSnapshot;
  observedAt: number;
  requestOrder?: { publisher: string; sequence: number };
}

function compareCreditEvidence(
  left: CreditFieldEvidence,
  right: CreditFieldEvidence,
): number {
  const leftOrder = left.requestOrder;
  const rightOrder = right.requestOrder;
  if (
    leftOrder != null &&
    rightOrder != null &&
    leftOrder.publisher === rightOrder.publisher &&
    leftOrder.sequence !== rightOrder.sequence
  ) {
    return leftOrder.sequence - rightOrder.sequence;
  }
  return left.observedAt - right.observedAt;
}

function newestCreditField(
  snapshots: readonly QuotaSnapshot[],
  field: CreditField,
): CreditFieldEvidence | undefined {
  return snapshots.reduce<CreditFieldEvidence | undefined>(
    (latest, snapshot) => {
      if (snapshot.credits == null || snapshot.credits[field] == null)
        return latest;
      const observation = snapshot.credits.observations?.[field];
      const candidate = {
        snapshot,
        observedAt:
          observation?.observed_at_unix_millis ??
          snapshot.observed_at_unix_millis ??
          -1,
        requestOrder: observation?.request_order,
      };
      const ordering =
        latest == null ? 1 : compareCreditEvidence(candidate, latest);
      if (latest == null || ordering > 0) return candidate;
      if (ordering < 0) return latest;
      const candidateValue = snapshot.credits[field];
      const latestValue = latest.snapshot.credits?.[field];
      if (
        (field === 'has_credits' &&
          candidateValue === false &&
          latestValue === true) ||
        (field === 'limit_reached' &&
          candidateValue === true &&
          latestValue === false) ||
        (field === 'unlimited' &&
          candidateValue === false &&
          latestValue === true)
      ) {
        return candidate;
      }
      return latest;
    },
    undefined,
  );
}

function creditFieldIsFresh(
  evidence: CreditFieldEvidence | undefined,
  field: Exclude<CreditField, 'balance'>,
  nowUnixMillis: number,
  maxStalenessSecs: number,
): boolean {
  if (evidence == null) return false;
  const observation = evidence.snapshot.credits?.observations?.[field];
  return observation != null
    ? Math.max(0, nowUnixMillis - observation.observed_at_unix_millis) <=
        maxStalenessSecs * 1000
    : evidence.snapshot.state === 'fresh';
}

function creditFreshnessObservation(
  snapshot: QuotaSnapshot,
  field: CreditField | undefined,
  nowUnixMillis: number,
  maxStalenessSecs: number,
): Pick<QuotaSnapshot, 'state' | 'observed_at_unix_millis'> {
  const observation =
    field == null ? undefined : snapshot.credits?.observations?.[field];
  if (observation == null) return snapshot;
  return {
    state:
      Math.max(0, nowUnixMillis - observation.observed_at_unix_millis) >
      maxStalenessSecs * 1000
        ? 'stale'
        : 'fresh',
    observed_at_unix_millis: observation.observed_at_unix_millis,
  };
}

/**
 * Milliseconds to add to the browser clock to read `/latest`'s server clock:
 * the response's `now_unix_secs` minus the moment the browser received it.
 * Credit freshness is judged on that clock, so a skewed browser neither keeps
 * an expired balance current nor hides a newly reported one.
 */
export function serverClockOffsetMillis(
  latest: { now_unix_secs: number } | undefined,
  receivedAtMillis: number,
): number {
  return latest == null || receivedAtMillis === 0
    ? 0
    : latest.now_unix_secs * 1000 - receivedAtMillis;
}

const ZERO_DECIMAL = /^[+-]?0+(?:\.0+)?$/;

/** A reported balance other than zero; null or unparsable balances count as none. */
function hasNonZeroCreditBalance(raw: string | null | undefined): boolean {
  return (
    raw != null &&
    /^[+-]?[0-9]+(?:\.[0-9]+)?$/.test(raw) &&
    !ZERO_DECIMAL.test(raw)
  );
}

type CodexCreditEvaluation =
  | { noCredits: true }
  | { noCredits: false; facts: CodexCreditFacts };

/** Keep each fact attached to its own observation; a fresh balance is not a fresh availability flag. */
export function selectCodexCredits(
  windows: readonly QuotaSnapshot[],
  maxStalenessSecs = 300,
  nowUnixMillis = Date.now(),
): CodexCreditFacts | null {
  const evaluation = evaluateCodexCredits(
    windows,
    maxStalenessSecs,
    nowUnixMillis,
  );
  return evaluation == null || evaluation.noCredits ? null : evaluation.facts;
}

/**
 * The latest observation explicitly reports no credits. Unlike a null
 * `selectCodexCredits`, missing or loading data is not "no credits": recorded
 * history stays visible until the account says it has nothing to show.
 */
export function reportsNoCredits(
  windows: readonly QuotaSnapshot[],
  maxStalenessSecs = 300,
  nowUnixMillis = Date.now(),
): boolean {
  return (
    evaluateCodexCredits(windows, maxStalenessSecs, nowUnixMillis)
      ?.noCredits === true
  );
}

function evaluateCodexCredits(
  windows: readonly QuotaSnapshot[],
  maxStalenessSecs: number,
  nowUnixMillis: number,
): CodexCreditEvaluation | null {
  const observations = windows.filter(
    (snapshot) =>
      (snapshot.window === 'overage' || snapshot.window === 'unified') &&
      snapshot.state !== 'absent' &&
      snapshot.state !== 'unobserved',
  );
  const creditObservations = observations.filter(
    (snapshot) => snapshot.credits != null,
  );
  if (creditObservations.length === 0) return null;

  const limitEvidence = newestCreditField(creditObservations, 'limit_reached');
  const limit =
    limitEvidence?.snapshot.credits?.limit_reached === true
      ? limitEvidence
      : undefined;
  const unavailable = newest(
    observations.filter((snapshot) => snapshot.fallback_available === false),
  );
  const hasCredits = newestCreditField(creditObservations, 'has_credits');
  const unlimited = newestCreditField(creditObservations, 'unlimited');
  const latestAvailability = [hasCredits, unlimited]
    .filter((evidence): evidence is CreditFieldEvidence => evidence != null)
    .sort((left, right) => compareCreditEvidence(right, left))[0];
  const hasCreditsFresh = creditFieldIsFresh(
    hasCredits,
    'has_credits',
    nowUnixMillis,
    maxStalenessSecs,
  );
  const unlimitedFresh = creditFieldIsFresh(
    unlimited,
    'unlimited',
    nowUnixMillis,
    maxStalenessSecs,
  );
  const availabilityStatus =
    unlimitedFresh && unlimited?.snapshot.credits?.unlimited === true
      ? 'Unlimited'
      : hasCreditsFresh && hasCredits?.snapshot.credits?.has_credits === true
        ? 'Available'
        : hasCreditsFresh && hasCredits?.snapshot.credits?.has_credits === false
          ? 'Unavailable'
          : latestAvailability != null
            ? 'Stale'
            : 'Unknown';
  const freshPositiveAvailability =
    (unlimitedFresh && unlimited?.snapshot.credits?.unlimited === true) ||
    (hasCreditsFresh && hasCredits?.snapshot.credits?.has_credits === true);
  const fallbackUnavailable =
    unavailable != null &&
    (unavailable.credits == null ||
      (!freshPositiveAvailability &&
        (latestAvailability == null ||
          (unavailable.observed_at_unix_millis ?? -1) >=
            latestAvailability.observedAt)));
  // Availability is not simply the newest field: a fresh positive unlimited
  // or has-credits flag can win over a newer negative sibling.
  const availabilityEvidence =
    availabilityStatus === 'Unlimited'
      ? unlimited
      : availabilityStatus === 'Available' ||
          availabilityStatus === 'Unavailable'
        ? hasCredits
        : latestAvailability;
  const statusEvidence =
    limit ?? (fallbackUnavailable ? undefined : availabilityEvidence);
  const statusObservation =
    limit?.snapshot ??
    (fallbackUnavailable ? unavailable : undefined) ??
    statusEvidence?.snapshot ??
    newest(creditObservations);
  const status = limit
    ? 'Blocked'
    : fallbackUnavailable
      ? 'Unavailable'
      : availabilityStatus;
  // An account that reports no credits (fresh `has_credits: false`, not
  // unlimited, not at its limit, no non-zero balance) has nothing to show:
  // Team members never see the workspace balance, and Free/Pro accounts
  // without purchased credits report 0. Hide the field instead of labelling it
  // Unavailable. `fallback_available: false` on a snapshot that carries credit
  // fields is derived from that same `has_credits: false`, so only a
  // restriction from a snapshot without credit fields keeps the field.
  if (
    limit == null &&
    hasCreditsFresh &&
    hasCredits?.snapshot.credits?.has_credits === false &&
    !(unlimitedFresh && unlimited?.snapshot.credits?.unlimited === true) &&
    !(fallbackUnavailable && unavailable?.credits == null) &&
    !hasNonZeroCreditBalance(
      newestCreditField(creditObservations, 'balance')?.snapshot.credits
        ?.balance,
    )
  ) {
    return { noCredits: true };
  }
  const statusSource =
    fallbackUnavailable && unavailable != null
      ? sourceLabel(unavailable)
      : limit != null
        ? fieldSourceLabel(
            limit.snapshot,
            'limit_reached',
            nowUnixMillis,
            maxStalenessSecs,
          )
        : statusEvidence != null
          ? fieldSourceLabel(
              statusEvidence.snapshot,
              statusEvidence === unlimited
                ? 'unlimited'
                : statusEvidence === hasCredits
                  ? 'has_credits'
                  : 'has_credits',
              nowUnixMillis,
              maxStalenessSecs,
            )
          : statusObservation
            ? sourceLabel(statusObservation)
            : 'Provider';
  const balanceObservation = newestCreditField(creditObservations, 'balance');
  // The card caption describes the two facts actually displayed, not every
  // retained API/header envelope that participated in choosing those facts.
  const statusField: CreditField | undefined = limit
    ? 'limit_reached'
    : fallbackUnavailable
      ? undefined
      : statusEvidence === unlimited
        ? 'unlimited'
        : statusEvidence === hasCredits
          ? 'has_credits'
          : undefined;
  const freshnessObservations = [];
  if (statusObservation != null) {
    freshnessObservations.push(
      creditFreshnessObservation(
        statusObservation,
        statusField,
        nowUnixMillis,
        maxStalenessSecs,
      ),
    );
  }
  const balanceFreshness = balanceObservation
    ? creditFreshnessObservation(
        balanceObservation.snapshot,
        'balance',
        nowUnixMillis,
        maxStalenessSecs,
      )
    : null;
  if (balanceFreshness != null) freshnessObservations.push(balanceFreshness);
  return {
    noCredits: false,
    facts: {
      status,
      tone:
        status === 'Blocked'
          ? 'danger'
          : status === 'Available' || status === 'Unlimited'
            ? 'ok'
            : 'neutral',
      statusSource,
      freshnessObservations,
      balance: balanceObservation?.snapshot.credits?.balance ?? null,
      balanceStale: balanceFreshness?.state === 'stale',
      balanceSource: balanceObservation
        ? fieldSourceLabel(
            balanceObservation.snapshot,
            'balance',
            nowUnixMillis,
            maxStalenessSecs,
          )
        : null,
    },
  };
}

/** A current value needs no availability label or source caption. */
export function CodexCreditSummary({ facts }: { facts: CodexCreditFacts }) {
  const value = formatCreditInteger(facts.balance);
  const reading = !facts.balanceStale && value !== '—';
  // A reported restriction (Blocked, Unavailable, Unlimited, Stale state)
  // outranks a stale balance; balance staleness only replaces the quiet
  // Available / Unknown states.
  const status =
    facts.balanceStale &&
    (facts.status === 'Available' || facts.status === 'Unknown')
      ? 'Stale'
      : facts.status;
  return (
    <span
      className="break-all text-body tabular-nums"
      data-testid="codex-credit-facts"
    >
      {reading ? (
        value
      ) : status !== 'Available' && status !== 'Unknown' ? (
        <StatusBadge
          tone={status === 'Stale' ? 'neutral' : facts.tone}
          label={status}
        />
      ) : (
        <span className="text-text-faint">
          <span aria-hidden="true">—</span>
          <span className="sr-only">No reading</span>
        </span>
      )}
    </span>
  );
}

/** History and the current balance for the Overview credits column. */
export const CodexCreditMini = memo(function CodexCreditMini({
  data,
  pending = false,
  balance = null,
}: {
  data?: CreditMiniData;
  pending?: boolean;
  balance?: string | null;
}) {
  const { effective: timeZone } = useTimezone();
  const points = useMemo(
    () =>
      data?.history?.series?.map((point) => ({
        unix: point.at_unix_millis / 1000,
        value: creditChartCoordinate(point.balance),
        raw: point.balance,
        observed: point.observed_at_unix_millis,
      })) ?? [],
    [data],
  );
  const latest = data?.history?.latest;
  const current =
    latest == null ? balance : latest.state === 'fresh' ? latest.balance : null;
  const value = formatCreditInteger(current);
  const observed = latest?.observed_at_unix_millis;
  const title =
    value !== '—'
      ? `Credits: ${value}${observed == null ? '' : ` · ${formatInTimezone(observed, timeZone)}`}`
      : latest?.state === 'stale'
        ? 'Stale credit reading'
        : 'No credit balance reading';
  const numericPoints = points.filter((point) => point.value != null).length;
  return (
    <span
      className="inline-flex max-w-full min-w-0 items-center justify-end gap-2 text-caption tabular-nums text-text-muted"
      data-testid="codex-credit-mini"
      title={title}
    >
      <span className="inline-block h-6 w-12 shrink-0">
        {numericPoints > 0 ? (
          <ResponsiveContainer
            width="100%"
            height="100%"
            minWidth={48}
            minHeight={24}
          >
            <LineChart
              data={points}
              margin={{ top: 3, right: 2, bottom: 3, left: 2 }}
              accessibilityLayer={false}
            >
              <XAxis
                hide
                dataKey="unix"
                type="number"
                domain={[data?.start ?? 0, data?.end ?? 0]}
                allowDataOverflow
              />
              <YAxis hide domain={['auto', 'auto']} />
              <Tooltip
                cursor={CHART_CURSOR}
                content={({ active, payload, label }) =>
                  active && payload?.length ? (
                    <span className="glass-strong inline-block whitespace-nowrap rounded-md px-3 py-2 text-caption text-text">
                      <span className="block text-text-muted">
                        {formatInTimezone(Number(label) * 1000, timeZone)}
                      </span>
                      Credits: {formatCreditInteger(payload[0].payload.raw)}
                    </span>
                  ) : null
                }
              />
              <Line
                type="stepAfter"
                dataKey="value"
                stroke="var(--color-text-muted)"
                strokeWidth={1.25}
                dot={numericPoints === 1 ? { r: 1.5 } : false}
                activeDot={false}
                connectNulls={false}
                isAnimationActive={false}
              />
            </LineChart>
          </ResponsiveContainer>
        ) : null}
      </span>
      {pending && data == null && balance == null ? (
        <Skeleton as="span" className="inline-block h-3 w-8" />
      ) : (
        <span
          className="max-w-[10ch] truncate text-right"
          aria-label={value === '—' ? title : `Credits: ${value}`}
        >
          {value}
        </span>
      )}
    </span>
  );
});
