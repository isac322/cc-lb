import { useQueryClient } from '@tanstack/react-query';
import { Link } from '@tanstack/react-router';
import { ChevronDown } from 'lucide-react';
import { useCallback, useId, useMemo, useRef, useState } from 'react';
import { type LimitsMode, LimitsTable } from '../components/kit/LimitsTable';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  Notice,
  Section,
  Skeleton,
} from '../components/ui/primitives';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../components/ui/Table';
import { UpstreamCouponAction } from '../components/upstreams/UpstreamCouponAction';
import { isPermissionDenied, type UsageBucket } from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import {
  type CouponInventory,
  useUpstreamCouponInventory,
} from '../lib/couponInventory';
import { formatCreditInteger } from '../lib/creditHistory';
import {
  type BillingChecks,
  useUpstreamStates,
} from '../lib/hooks/useUpstreamStates';
import { useNumbers } from '../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
  sumBucketPricing,
} from '../lib/pricingCompleteness';
import {
  capabilitiesOf,
  type ProviderFamily,
  upstreamKindLabel,
} from '../lib/providers';
import { useCreditHistory, useUsage } from '../lib/queries';
import { TIME_PRESET_SECONDS, type TimePreset } from '../lib/timePresets';
import { needsAction, type UpstreamState } from '../lib/upstreamState';
import { clearWords } from './BillingNotice';
import { LogsLink } from './LogsLink';
import { LIMITS_ID } from './OpeningLine';
import { RANGE_WORDS, stepFor } from './useOverviewRange';

/** "Use a limit reset, 2 left": opens the shared reset dialog. */
function LimitResetButton({
  state,
  inventory,
}: {
  state: UpstreamState;
  inventory: CouponInventory | undefined;
}) {
  const { upstream } = state;
  const trigger = useRef<HTMLButtonElement>(null);
  const [instance, setInstance] = useState(0);
  const isOpen = useRef(false);
  const onOpenChange = useCallback((open: boolean) => {
    isOpen.current = open;
  }, []);
  const left = inventory?.total ?? null;
  const groups = inventory?.groups
    .map((group) => `${group.label}: ${group.resets}`)
    .join(', ');
  const label =
    left !== null && left > 0
      ? `Use a limit reset, ${left} left`
      : 'Past limit resets';
  return (
    <>
      <button
        ref={trigger}
        type="button"
        aria-haspopup="dialog"
        aria-label={`${label}: ${upstream.name}`}
        title={groups || undefined}
        className="inline-flex min-h-11 items-center rounded-sm text-left text-body font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-6 lg:-my-0.5"
        onClick={() => {
          if (isOpen.current) return;
          isOpen.current = true;
          setInstance((previous) => previous + 1);
        }}
      >
        {label}
      </button>
      {instance > 0 && trigger.current ? (
        <UpstreamCouponAction
          key={instance}
          upstream={upstream}
          windows={state.windows}
          initialOwnedCount={left}
          returnFocus={trigger.current}
          onOpenChange={onOpenChange}
        />
      ) : null}
    </>
  );
}

interface KeyUsage {
  requests: number;
  costMicros: number;
  text: string | null;
  qualifier: string | undefined;
}

function sumUsage(buckets: readonly UsageBucket[]): KeyUsage {
  const pricing = sumBucketPricing(buckets);
  return {
    requests: pricing.request_count ?? 0,
    costMicros: buckets.reduce(
      (total, bucket) => total + bucket.virtual_cost_micros,
      0,
    ),
    text: isIndeterminatePricing(pricing.pricing_completeness) ? '—' : null,
    qualifier: pricingQualifier(pricing),
  };
}

const NO_USAGE: KeyUsage = {
  requests: 0,
  costMicros: 0,
  text: null,
  qualifier: undefined,
};

/** Upstreams without a provider limit: one line with their spend. */
function KeyUpstreams({
  states,
  range,
  providers,
}: {
  states: readonly UpstreamState[];
  range: TimePreset;
  providers: readonly ProviderFamily[] | undefined;
}) {
  const [open, setOpen] = useState(false);
  const listId = useId();
  const numbers = useNumbers();
  const usage = useUsage(
    range,
    stepFor(range),
    'upstream',
    undefined,
    'totals',
    {
      ...(providers ? { providers } : {}),
    },
  );
  const rows = useMemo(() => {
    const byKey = new Map(
      (usage.data?.series ?? []).map((series) => [
        series.key,
        sumUsage(series.buckets),
      ]),
    );
    return states
      .map((state) => ({
        state,
        usage:
          byKey.get(state.upstream.id) ??
          byKey.get(state.upstream.name) ??
          NO_USAGE,
      }))
      .sort(
        (a, b) =>
          Number(a.state.off) - Number(b.state.off) ||
          b.usage.costMicros - a.usage.costMicros ||
          a.state.upstream.name.localeCompare(b.state.upstream.name),
      );
  }, [states, usage.data]);
  if (states.length === 0) return null;
  const spend = rows.reduce((sum, row) => sum + row.usage.costMicros, 0);
  const off = states.filter((state) => state.off).length;
  const count = `${states.length} API-key ${states.length === 1 ? 'upstream' : 'upstreams'}`;
  return (
    <div className="mt-2">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <p className="text-body text-text-muted">
          <span className="font-medium text-text">{count}</span>
          {usage.data
            ? `, ${numbers.cost(spend)} in the ${RANGE_WORDS[range]}`
            : usage.isError
              ? ', spend could not be loaded'
              : ''}
          {off > 0 ? `, ${off} off` : ''}
          <span className="text-text-faint max-lg:hidden">
            . Billed per token, no provider limit to track.
          </span>
        </p>
        <Button
          variant="ghost"
          className="-mr-3 max-sm:-ml-[13px]"
          aria-expanded={open}
          aria-controls={open ? listId : undefined}
          onClick={() => setOpen(!open)}
          iconRight={
            <ChevronDown
              aria-hidden="true"
              strokeWidth={1.75}
              className={cx(
                'transition-transform motion-reduce:transition-none',
                open && 'rotate-180',
              )}
            />
          }
        >
          {open ? 'Hide API-key upstreams' : 'Show API-key upstreams'}
        </Button>
      </div>
      {open ? (
        <div id={listId} className="mt-1">
          <Table aria-label="API-key upstreams">
            <TableHead sticky={false}>
              <tr>
                <TableHeadCell>Upstream</TableHeadCell>
                <TableHeadCell className="max-sm:hidden">
                  Credential
                </TableHeadCell>
                <TableHeadCell numeric>Requests</TableHeadCell>
                <TableHeadCell numeric>Cost</TableHeadCell>
              </tr>
            </TableHead>
            <tbody>
              {rows.map(({ state, usage: row }) => (
                <TableRow key={state.upstream.id}>
                  <TableCell>
                    <Link
                      to="/upstreams"
                      search={{ selectedId: state.upstream.id }}
                      className={cx(
                        'touch-target rounded-sm font-medium wrap-break-word hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
                        state.off ? 'text-text-faint' : 'text-text',
                      )}
                    >
                      {state.upstream.name}
                    </Link>
                    {state.off ? (
                      <span className="text-text-faint"> Off</span>
                    ) : needsAction(state) ? (
                      <span className="text-text-faint"> Needs action</span>
                    ) : null}
                  </TableCell>
                  <TableCell className="text-text-muted max-sm:hidden">
                    {upstreamKindLabel(
                      state.upstream.kind,
                      state.upstream.credential_mode,
                    )}
                  </TableCell>
                  <TableCell numeric title={numbers.exact(row.requests)}>
                    <LogsLink
                      target={{ upstream: state.upstream.id, range }}
                      plain={numbers.compact(row.requests)}
                      label={`${numbers.exact(row.requests)} requests of ${state.upstream.name}, open in Logs`}
                      className="touch-target rounded-sm hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                    >
                      {numbers.compact(row.requests)}
                    </LogsLink>
                  </TableCell>
                  <TableCell numeric>
                    {row.text ?? numbers.cost(row.costMicros)}
                    {row.qualifier ? (
                      <span className="block text-caption text-text-faint">
                        {row.qualifier}
                      </span>
                    ) : null}
                  </TableCell>
                </TableRow>
              ))}
            </tbody>
          </Table>
        </div>
      ) : null}
    </div>
  );
}

function LimitsSkeleton({ rows }: { rows: number }) {
  return (
    <Section title="Limits">
      <div role="status" aria-label="Loading limits" aria-busy="true">
        {Array.from({ length: rows }, (_, index) => (
          <div
            key={index}
            className="grid h-12 grid-cols-[minmax(0,1fr)_minmax(0,1.4fr)_4rem] items-center gap-6 border-b border-subtle"
          >
            <Skeleton className="h-4 w-36 max-w-full" />
            <Skeleton className="h-2" />
            <Skeleton className="h-4" />
          </div>
        ))}
      </div>
    </Section>
  );
}

/** Every subscription by the limit it will reach first, then the API keys. */
export function LimitsSection({
  states,
  scope,
  range,
  billing,
}: {
  states: readonly UpstreamState[];
  scope: ProviderFamily | undefined;
  range: TimePreset;
  /** The billing checks of this scope. */
  billing: BillingChecks;
}) {
  const { limitsPending, limitsError, limitsDenied, recentError } =
    useUpstreamStates();
  const [mode, setMode] = useState<LimitsMode>(scope ? 'all' : 'closest');
  const can = useOrdinaryPermission();
  const queryClient = useQueryClient();
  const subscriptions = useMemo(
    () =>
      states.filter(
        ({ upstream }) => capabilitiesOf(upstream.kind).subscriptionQuota,
      ),
    [states],
  );
  const keys = useMemo(
    () => states.filter((state) => !subscriptions.includes(state)),
    [states, subscriptions],
  );
  const upstreams = useMemo(
    () => subscriptions.map((state) => state.upstream),
    [subscriptions],
  );
  const resets = useUpstreamCouponInventory(upstreams);
  const creditIds = useMemo(
    () =>
      upstreams
        .filter(({ kind, enabled }) => kind === 'openai_oauth' && enabled)
        .map(({ id }) => id),
    [upstreams],
  );
  const credits = useCreditHistory(creditIds, TIME_PRESET_SECONDS[range]);
  const canReset = can('upstreams:read_account');

  const extras = useCallback(
    (state: UpstreamState) => {
      const { upstream } = state;
      const credit = credits.data?.upstreams.find(
        (entry) => entry.upstream_id === upstream.id,
      )?.latest;
      const hasReset =
        canReset && !state.off && capabilitiesOf(upstream.kind).limitReset;
      const balance =
        credit?.state === 'unlimited'
          ? 'Unlimited credits'
          : credit?.balance != null
            ? `${formatCreditInteger(credit.balance)} credits${credit.state === 'stale' ? ', old reading' : ''}`
            : null;
      if (!hasReset && balance === null) return null;
      return (
        <span className="inline-flex flex-wrap items-center gap-x-6 gap-y-0.5">
          {balance ? <span className="tabular-nums">{balance}</span> : null}
          {hasReset ? (
            <LimitResetButton
              state={state}
              inventory={resets.inventories.get(upstream.id)}
            />
          ) : null}
        </span>
      );
    },
    [credits.data, canReset, resets.inventories],
  );

  if (limitsDenied) {
    return (
      <Section title="Limits">
        <PermissionState headingLevel={3} />
      </Section>
    );
  }
  if (limitsPending) return <LimitsSkeleton rows={subscriptions.length || 4} />;

  const keyLine = (
    <KeyUpstreams
      states={keys}
      range={range}
      providers={scope ? [scope] : undefined}
    />
  );
  if (subscriptions.length === 0) {
    return (
      <Section title="Limits" subtitle="No subscription in this scope.">
        {keyLine}
      </Section>
    );
  }
  const retry = (
    <Button
      onClick={() =>
        void queryClient.refetchQueries({ queryKey: ['subscription-quota'] })
      }
    >
      Retry
    </Button>
  );
  if (limitsError && subscriptions.every(({ limits }) => limits.length === 0)) {
    return (
      <Section title="Limits">
        <Notice
          tone="danger"
          title="Limit readings could not be loaded"
          action={retry}
        />
        {keyLine}
      </Section>
    );
  }
  const creditsFailed = credits.isError && !isPermissionDenied(credits.error);
  const missing = recentError
    ? `Recent use ${creditsFailed ? 'and credit balances ' : ''}could not be loaded`
    : creditsFailed
      ? 'Credit balances could not be loaded'
      : null;
  return (
    <div className="flex flex-col gap-4">
      {limitsError ? (
        <Notice
          tone="warning"
          title="Limit readings could not be refreshed"
          action={retry}
        >
          The table shows the last readings that arrived.
        </Notice>
      ) : missing ? (
        <Notice tone="warning" title={missing} action={retry}>
          {recentError
            ? 'Until then, estimates follow the average pace only.'
            : null}
        </Notice>
      ) : null}
      <LimitsTable
        states={subscriptions}
        mode={mode}
        onModeChange={setMode}
        extras={extras}
        id={LIMITS_ID}
        lead={states.some(needsAction) ? undefined : clearWords(billing)}
      >
        {keyLine}
      </LimitsTable>
    </div>
  );
}
