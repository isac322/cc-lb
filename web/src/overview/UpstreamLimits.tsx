import { Link } from '@tanstack/react-router';
import { useCallback, useMemo, useRef, useState } from 'react';
import {
  LimitRows,
  limitRowOf,
  UsedPercent,
} from '../components/kit/LimitRows';
import { TONE_TEXT } from '../components/kit/StatusSentence';
import { useElementWidth } from '../components/kit/useElementWidth';
import { HelpIcon } from '../components/ui/HelpIcon';
import { Lane } from '../components/ui/Lane';
import { PermissionState } from '../components/ui/PermissionState';
import {
  Button,
  cx,
  Notice,
  SECTION_LINK_CLASS,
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
import { WindowSwatch } from '../components/ui/WindowSwatch';
import { UpstreamCouponAction } from '../components/upstreams/UpstreamCouponAction';
import { windowLabel } from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import {
  type CouponInventory,
  useUpstreamCouponInventory,
} from '../lib/couponInventory';
import { formatCreditInteger } from '../lib/creditHistory';
import { useUpstreamStates } from '../lib/hooks/useUpstreamStates';
import { limitName } from '../lib/limitNames';
import { duration, useNumbers } from '../lib/numbers';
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
import {
  compareNames,
  type LimitView,
  type UpstreamState,
} from '../lib/upstreamState';
import { LogsLink } from './LogsLink';
import { RANGE_WORDS, stepFor } from './useOverviewRange';

/** Opens the shared dialog of limit resets; the count is what is left. */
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
    left !== null && left > 0 ? `Use, ${left} left` : 'Past limit resets';
  return (
    <>
      <button
        ref={trigger}
        type="button"
        aria-haspopup="dialog"
        aria-label={`${left ? `Use a limit reset, ${left} left` : label}: ${upstream.name}`}
        title={groups || undefined}
        className="touch-target rounded-sm text-left text-body font-medium text-accent-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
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

function LimitCell({ limit }: { limit: LimitView | undefined }) {
  const row = limit ? limitRowOf(limit) : undefined;
  const { momentLabel } = useNumbers();
  if (!row || row.status || row.usedPct === null) {
    return (
      <span className="text-text-faint">{row?.status ?? 'Not reported'}</span>
    );
  }
  const now = Date.now() / 1000;
  return (
    <>
      <UsedPercent usedPct={row.usedPct} severity={row.severity} />
      <Lane
        size="sm"
        className="mt-0.5"
        window={row.window}
        usedPct={row.usedPct}
        pacePct={row.pacePct}
        label={row.name}
        valueText={`${Math.round(row.usedPct)}% used`}
      />
      <span
        className="mt-0.5 block text-caption text-text-faint"
        title={
          row.resetsAt === null
            ? undefined
            : `Resets ${momentLabel(row.resetsAt)}`
        }
      >
        {row.note ??
          (row.resetsAt === null
            ? 'No reset reported'
            : row.resetsAt <= now
              ? 'Reset time passed'
              : `Resets in ${duration(row.resetsAt - now)}`)}
      </span>
    </>
  );
}

function UpstreamName({ state }: { state: UpstreamState }) {
  const { upstream, faults, off } = state;
  return (
    <>
      <Link
        to="/upstreams"
        search={{ selectedId: upstream.id }}
        className={cx(
          'touch-target rounded-sm font-medium wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
          off ? 'text-text-faint' : 'text-text',
        )}
      >
        {upstream.name}
      </Link>
      {off ? (
        <span className="block text-caption text-text-faint">Off</span>
      ) : null}
      {faults.map(({ code, cause, severity }) => (
        <span
          key={code}
          className={cx('block text-caption', TONE_TEXT[severity])}
        >
          {cause}
        </span>
      ))}
    </>
  );
}

const NO_LIMITS: readonly LimitView[] = [];

/** Every upstream of one provider with all of its limits, or what it spent. */
export function UpstreamLimits({
  states,
  provider,
  range,
}: {
  states: readonly UpstreamState[];
  provider: ProviderFamily;
  range: TimePreset;
}) {
  const numbers = useNumbers();
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLDivElement>();
  const { limitsPending, limitsError, limitsDenied } = useUpstreamStates();
  const canReset = useOrdinaryPermission()('upstreams:read_account');
  const sorted = useMemo(
    () =>
      [...states].sort(
        (a, b) =>
          Number(isKey(a)) - Number(isKey(b)) ||
          Number(a.off) - Number(b.off) ||
          compareNames(a, b),
      ),
    [states],
  );
  const subscriptions = useMemo(
    () =>
      sorted.filter((state) => !isKey(state)).map(({ upstream }) => upstream),
    [sorted],
  );
  const { inventories } = useUpstreamCouponInventory(subscriptions);
  const credits = useCreditHistory(
    useMemo(
      () =>
        subscriptions
          .filter(({ kind, enabled }) => kind === 'openai_oauth' && enabled)
          .map(({ id }) => id),
      [subscriptions],
    ),
    TIME_PRESET_SECONDS[range],
  );
  const usage = useUsage(
    range,
    stepFor(range),
    'upstream',
    undefined,
    'totals',
    {
      providers: [provider],
    },
  );
  const spend = useMemo(
    () =>
      new Map(
        (usage.data?.series ?? []).map((series) => [
          series.key,
          {
            ...sumBucketPricing(series.buckets),
            costMicros: series.buckets.reduce(
              (sum, bucket) => sum + bucket.virtual_cost_micros,
              0,
            ),
          },
        ]),
      ),
    [usage.data],
  );

  // The upstream with most limits sets the columns and their order.
  const columns = useMemo(() => {
    const windows = new Set<string>();
    for (const { limits } of [...states].sort(
      (a, b) => b.limits.length - a.limits.length,
    )) {
      for (const { window } of limits) windows.add(window);
    }
    return [...windows];
  }, [states]);
  const hasResets =
    canReset &&
    subscriptions.some(({ kind }) => capabilitiesOf(kind).limitReset);
  const balanceOf = (state: UpstreamState): string | null => {
    const latest = credits.data?.upstreams.find(
      ({ upstream_id }) => upstream_id === state.upstream.id,
    )?.latest;
    return latest?.state === 'unlimited'
      ? 'Unlimited'
      : latest?.balance != null
        ? `${formatCreditInteger(latest.balance)}${latest.state === 'stale' ? ', old reading' : ''}`
        : null;
  };
  const hasCredits = sorted.some((state) => balanceOf(state) !== null);
  const resetOf = (state: UpstreamState) =>
    hasResets &&
    !state.off &&
    capabilitiesOf(state.upstream.kind).limitReset ? (
      <LimitResetButton
        state={state}
        inventory={inventories.get(state.upstream.id)}
      />
    ) : null;
  const spendOf = ({ upstream }: UpstreamState) => {
    const use = spend.get(upstream.id) ?? spend.get(upstream.name);
    const words = `in the ${RANGE_WORDS[range]}`;
    const text = !usage.data
      ? usage.isError
        ? 'Spend could not be loaded'
        : 'Loading spend'
      : use && isIndeterminatePricing(use.pricing_completeness)
        ? pricingQualifier(use)
        : `${numbers.cost(use?.costMicros ?? 0)} ${words}`;
    return (
      <>
        {`${upstreamKindLabel(upstream.kind, upstream.credential_mode)}, no subscription quota. `}
        <LogsLink
          target={{ upstream: upstream.id, range }}
          plain={<span className="text-text tabular-nums">{text}</span>}
          label={`${text}, requests of ${upstream.name} in Logs`}
          className="touch-target rounded-sm text-text tabular-nums underline decoration-border-strong underline-offset-4 hover:decoration-current focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        >
          {text}
        </LogsLink>
      </>
    );
  };

  const width = frameWidth / scale;
  const wide = width >= 200 + columns.length * 150;
  let body = null;
  if (limitsDenied && subscriptions.length > 0) {
    body = <PermissionState headingLevel={3} />;
  } else if (limitsPending && subscriptions.length > 0) {
    body = (
      <div role="status" aria-label="Loading limits" aria-busy="true">
        {sorted.map(({ upstream }) => (
          <div
            key={upstream.id}
            className="grid h-16 grid-cols-[1fr_2fr] items-center gap-6 border-b border-row"
          >
            <Skeleton className="h-4 w-36 max-w-full" />
            <Skeleton className="h-2" />
          </div>
        ))}
      </div>
    );
  } else if (frameWidth > 0 && wide) {
    const span = columns.length + Number(hasCredits) + Number(hasResets);
    body = (
      <Table className="table-fixed" aria-label="Limits of each upstream">
        <TableHead sticky={false}>
          <tr>
            <TableHeadCell className="w-[22%]">Upstream</TableHeadCell>
            {columns.map((window) => (
              <TableHeadCell
                key={window}
                title={limitName(provider, window).full}
              >
                <span className="inline-flex items-center gap-2">
                  <WindowSwatch window={window} />
                  {windowLabel(window)}
                </span>
              </TableHeadCell>
            ))}
            {hasCredits ? (
              <TableHeadCell numeric className="w-28">
                Credits
              </TableHeadCell>
            ) : null}
            {hasResets ? (
              <TableHeadCell className="w-40">Limit resets</TableHeadCell>
            ) : null}
          </tr>
        </TableHead>
        <tbody>
          {sorted.map((state) => (
            <TableRow key={state.upstream.id} className="h-16">
              <TableCell>
                <UpstreamName state={state} />
              </TableCell>
              {isKey(state) ? (
                <TableCell colSpan={span} className="text-text-faint">
                  {spendOf(state)}
                </TableCell>
              ) : (
                <>
                  {columns.map((window) => (
                    <TableCell key={window}>
                      <LimitCell
                        limit={state.limits.find(
                          (limit) => limit.window === window,
                        )}
                      />
                    </TableCell>
                  ))}
                  {hasCredits ? (
                    <TableCell numeric>
                      {balanceOf(state) ?? (
                        <span className="text-text-faint">Not reported</span>
                      )}
                    </TableCell>
                  ) : null}
                  {hasResets ? <TableCell>{resetOf(state)}</TableCell> : null}
                </>
              )}
            </TableRow>
          ))}
        </tbody>
      </Table>
    );
  } else if (frameWidth > 0) {
    body = (
      <ul>
        {sorted.map((state) => {
          const balance = balanceOf(state);
          return (
            <li
              key={state.upstream.id}
              className="flex flex-col gap-1.5 border-b border-row py-3 text-body"
            >
              <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
                <div className="min-w-0">
                  <UpstreamName state={state} />
                </div>
                {resetOf(state)}
              </div>
              {isKey(state) ? (
                <p className="text-body-sm text-text-faint">{spendOf(state)}</p>
              ) : (
                <LimitRows
                  limits={(state.limits ?? NO_LIMITS).map(limitRowOf)}
                  credits={balance === null ? null : { balance }}
                />
              )}
            </li>
          );
        })}
      </ul>
    );
  }
  return (
    <Section
      title="Upstreams"
      titleAddon={
        <HelpIcon
          label="About these figures"
          text="Each limit as it was last read, whatever the time range above says. The upright mark is even pace."
        />
      }
      subtitle={numbers.exact(states.length)}
      action={
        <Link to="/upstreams" className={SECTION_LINK_CLASS}>
          Manage upstreams
        </Link>
      }
    >
      {limitsError ? (
        <Notice tone="warning" title="Limit readings could not be refreshed">
          The table shows the last readings that arrived.
        </Notice>
      ) : null}
      {credits.isError ? (
        <Notice
          tone="warning"
          title="Credit balances could not be loaded"
          action={<Button onClick={() => void credits.refetch()}>Retry</Button>}
        />
      ) : null}
      <div ref={frameRef}>{body}</div>
    </Section>
  );
}

function isKey({ upstream }: UpstreamState): boolean {
  return !capabilitiesOf(upstream.kind).subscriptionQuota;
}
