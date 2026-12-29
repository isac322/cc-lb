import { Link } from '@tanstack/react-router';
import { Ticket } from 'lucide-react';
import { type ReactNode, useCallback, useMemo, useRef, useState } from 'react';
import { LimitRows, LimitRowsSkeleton } from '../components/kit/LimitRows';
import { PageSection } from '../components/kit/PageSection';
import { Settled } from '../components/kit/Settled';
import { useElementWidth } from '../components/kit/useElementWidth';
import { HelpIcon } from '../components/ui/HelpIcon';
import { LoadFailure } from '../components/ui/LoadFailure';
import { PermissionState } from '../components/ui/PermissionState';
import {
  cx,
  Hint,
  SECTION_LINK_CLASS,
  Skeleton,
} from '../components/ui/primitives';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
  TableRowLink,
} from '../components/ui/Table';
import { UpstreamType } from '../components/ui/UpstreamType';
import { WindowSwatch } from '../components/ui/WindowSwatch';
import { LimitCell, limitRow } from '../components/upstreams/page/LimitCell';
import { LimitsNotice } from '../components/upstreams/page/LimitsNotice';
import {
  FaultMark,
  faultSentences,
} from '../components/upstreams/page/UpstreamRow';
import { useQuotaLatest } from '../components/upstreams/page/useQuotaLatest';
import { UpstreamCouponAction } from '../components/upstreams/UpstreamCouponAction';
import { windowLabel } from '../lib/api';
import { useOrdinaryPermission } from '../lib/authSession';
import {
  type CouponInventory,
  useCouponInventory,
  useUpstreamCouponInventory,
} from '../lib/couponInventory';
import { deriveCouponNudge, useCouponNow } from '../lib/couponNudge';
import { couponInventory } from '../lib/couponPresentation';
import { formatCreditInteger } from '../lib/creditHistory';
import { useShownRange } from '../lib/hooks/useShownRange';
import { useStatesAwaited } from '../lib/hooks/useStatesAwaited';
import { useUpstreamStates } from '../lib/hooks/useUpstreamStates';
import { isAwaited } from '../lib/isAwaited';
import { LIMIT_WINDOWS, limitName } from '../lib/limitNames';
import { loadPendingLimitResetOp } from '../lib/limitResets';
import { useNumbers } from '../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
  sumBucketPricing,
} from '../lib/pricingCompleteness';
import { capabilitiesOf, type ProviderFamily } from '../lib/providers';
import { useCreditHistory, useUsage } from '../lib/queries';
import { TIME_PRESET_SECONDS, type TimePreset } from '../lib/timePresets';
import { compareNames, type UpstreamState } from '../lib/upstreamState';
import { LogsLink } from './LogsLink';
import { RANGE_WORDS, stepFor } from './useOverviewRange';

const RESETS_HELP = 'Each clears a used-up limit once, before its own reset.';

/** One opening of the reset dialog, as things stood at the click. */
interface OpenReset {
  id: number;
  state: UpstreamState;
  left: number;
  trigger: HTMLButtonElement;
}

/** A saved reset that will expire unused unless it is used soon. */
function useExpiringReset(
  { upstream, windows }: UpstreamState,
  observation: CouponInventory['observation'],
): string | null {
  const now = useCouponNow();
  const { limitsPending, limitsError } = useUpstreamStates();
  const { momentLabel } = useNumbers();
  const resets = couponInventory(observation);
  if (!observation || !resets) return null;
  const unread = limitsPending || limitsError;
  if (unread && upstream.kind !== 'openai_oauth') return null;
  // A reset still being used says nothing about the others yet.
  const pending = loadPendingLimitResetOp(upstream.id);
  if (
    pending?.account_id === observation.account_id &&
    pending.organization_id === observation.organization_id
  ) {
    return null;
  }
  const { expiresSoonAt, beforeReset } = deriveCouponNudge(
    resets,
    unread ? [] : windows,
    now,
  );
  if (expiresSoonAt === null) return null;
  return `One expires unused ${momentLabel(expiresSoonAt / 1000)}${beforeReset ? ', before the limits reset by themselves' : ''}`;
}

/** Asks for the dialog of limit resets; the count is what is left. */
function LimitResetButton({
  state,
  onOpen,
  inventory,
  column,
}: {
  state: UpstreamState;
  onOpen: (left: number, trigger: HTMLButtonElement) => void;
  inventory: CouponInventory | undefined;
  /** Under a column header; without one the button names itself. */
  column: boolean;
}) {
  const { upstream } = state;
  const expiring = useExpiringReset(state, inventory?.observation);
  const left = inventory?.total ?? null;
  const groups = inventory?.groups
    .map((group) => `${group.label}: ${group.resets}`)
    .join(', ');
  if (!left) {
    if (!column) return null;
    return (
      <EmptyValue
        label={left === 0 ? 'No limit resets left' : 'Limit resets not known'}
      />
    );
  }
  const count = left === 1 ? '1 limit reset left' : `${left} limit resets left`;
  return (
    <Hint
      label={
        <span className="block max-w-72 whitespace-normal">
          {groups ? `${count}. ${groups}.` : `${count}.`}
          {expiring ? ` ${expiring}.` : null}
        </span>
      }
    >
      <button
        type="button"
        aria-haspopup="dialog"
        aria-label={`${count} for ${upstream.name}, use one${expiring ? `. ${expiring}` : ''}`}
        className="press touch-target inline-flex h-8 items-center gap-1.5 rounded-sm border border-border-strong px-2.5 text-body font-medium text-text tabular-nums hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        onClick={(event) => onOpen(left, event.currentTarget)}
      >
        <span aria-hidden="true" className="relative">
          <Ticket className="size-4 text-text-muted" strokeWidth={1.75} />
          {expiring ? (
            <span
              data-slot="expires-soon"
              className="absolute -top-0.5 -right-0.5 size-1.5 rounded-full bg-warn forced-color-adjust-none"
            />
          ) : null}
        </span>
        {column ? left : count}
      </button>
    </Hint>
  );
}

/** Its page, on the tab that fixes what is wrong with it. */
function upstreamLink({ upstream, faults }: UpstreamState) {
  return {
    to: '/upstreams',
    search: { selectedId: upstream.id, view: faults[0]?.action?.search.view },
  } as const;
}

function UpstreamName({
  state,
  inRow = false,
}: {
  state: UpstreamState;
  /** Its table row is the link. */
  inRow?: boolean;
}) {
  const { upstream, faults, off } = state;
  const nameClass = cx(
    'touch-target inline-flex min-h-6 items-center rounded-sm font-medium wrap-anywhere hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
    off ? 'text-text-faint' : 'text-text',
  );
  return (
    <>
      {inRow ? (
        <TableRowLink className={nameClass}>{upstream.name}</TableRowLink>
      ) : (
        <Link {...upstreamLink(state)} className={nameClass}>
          {upstream.name}
        </Link>
      )}
      <UpstreamType upstream={upstream} />
      {off ? (
        <span className="block text-caption text-text-faint">Off</span>
      ) : null}
      {faults.length > 0 ? (
        <Hint label={faultSentences(state)} side="bottom">
          <span className="block w-fit text-caption">
            <FaultMark state={state} />
          </span>
        </Hint>
      ) : null}
    </>
  );
}

/** Every upstream of one provider with all of its limits, or what it spent. */
export function UpstreamLimits({
  states,
  provider,
  range,
  children,
}: {
  states: readonly UpstreamState[];
  provider: ProviderFamily;
  range: TimePreset;
  /** The sections below, which wait for the length of this one. */
  children?: ReactNode;
}) {
  const numbers = useNumbers();
  // Owned here, not by a row: polls may drop the row or its last reset while a
  // reset runs, and its outcome must still show.
  const [reset, setReset] = useState<OpenReset | null>(null);
  const resetIsOpen = useRef(false);
  const onResetOpenChange = useCallback((open: boolean) => {
    resetIsOpen.current = open;
  }, []);
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLDivElement>();
  const { limitsPending, limitsDenied } = useUpstreamStates();
  const statesAwaited = useStatesAwaited(provider);
  const { failed: limitsFailed } = useQuotaLatest();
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
  const shownRange = useShownRange(range, usage.isPlaceholderData);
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
  // Only its progress; `inventories` holds the answer.
  const resets = useCouponInventory(hasResets);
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
  const resetOf = (state: UpstreamState, column: boolean) =>
    hasResets &&
    !state.off &&
    capabilitiesOf(state.upstream.kind).limitReset ? (
      <LimitResetButton
        state={state}
        onOpen={(left, trigger) => {
          if (resetIsOpen.current) return;
          resetIsOpen.current = true;
          setReset((last) => ({
            id: (last?.id ?? 0) + 1,
            state,
            left,
            trigger,
          }));
        }}
        inventory={inventories.get(state.upstream.id)}
        column={column}
      />
    ) : null;
  const spendOf = ({ upstream }: UpstreamState) => {
    const use = spend.get(upstream.id) ?? spend.get(upstream.name);
    const words = `in the ${RANGE_WORDS[shownRange]}`;
    const text = !usage.data
      ? usage.isError
        ? 'Could not load spend'
        : 'Loading spend'
      : use && isIndeterminatePricing(use.pricing_completeness)
        ? pricingQualifier(use)
        : [
            `${numbers.cost(use?.costMicros ?? 0)} ${words}`,
            use?.pricing_completeness === 'partial'
              ? pricingQualifier(use)?.toLowerCase()
              : null,
          ]
            .filter(Boolean)
            .join(', ');
    return (
      <LogsLink
        target={{ upstream: upstream.id, range: shownRange }}
        plain={<span className="text-text tabular-nums">{text}</span>}
        label={`${text}, requests of ${upstream.name} in Logs`}
        className="touch-target inline-flex min-h-6 items-center rounded-sm text-text tabular-nums underline decoration-border-strong underline-offset-4 hover:decoration-current focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
      >
        {text}
      </LogsLink>
    );
  };

  const width = frameWidth / scale;
  const fits = (count: number) => width >= 200 + count * 150;
  const wide = fits(columns.length);
  const loading = limitsPending && !limitsFailed && subscriptions.length > 0;
  let body = null;
  if (limitsDenied && subscriptions.length > 0) {
    body = <PermissionState headingLevel={3} />;
  } else if (loading) {
    const usual = Math.min(3, LIMIT_WINDOWS[provider].length);
    body = fits(usual) ? (
      <div role="status" aria-label="Loading limits" aria-busy="true">
        <div className="h-8 border-b border-border" />
        {sorted.map(({ upstream }) => (
          <div
            key={upstream.id}
            className="grid h-18 grid-cols-[1fr_2fr] items-center gap-6 border-b border-row"
          >
            <Skeleton className="h-4 w-36 max-w-full" />
            <Skeleton className="h-2" />
          </div>
        ))}
      </div>
    ) : (
      <div role="status" aria-label="Loading limits" aria-busy="true">
        {sorted.map((state) => (
          <div
            key={state.upstream.id}
            className="flex flex-col gap-1.5 border-b border-row py-3"
          >
            <Skeleton className="h-10 w-36 max-w-full" />
            {isKey(state) ? (
              <Skeleton className="h-5 w-48 max-w-full" />
            ) : (
              <LimitRowsSkeleton count={usual} />
            )}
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
              <TableHeadCell className="w-32">
                <span className="inline-flex items-center gap-1 whitespace-nowrap">
                  Limit resets
                  <HelpIcon label="About limit resets" text={RESETS_HELP} />
                </span>
              </TableHeadCell>
            ) : null}
          </tr>
        </TableHead>
        <tbody>
          {sorted.map((state) => (
            <TableRow key={state.upstream.id} link={upstreamLink(state)}>
              <TableCell className="py-3 align-top">
                <UpstreamName state={state} inRow />
              </TableCell>
              {isKey(state) ? (
                <TableCell
                  colSpan={span}
                  className="py-3 align-top text-text-faint"
                >
                  {spendOf(state)}
                </TableCell>
              ) : (
                <>
                  {columns.map((window) => (
                    <TableCell key={window} className="py-3 align-top">
                      <LimitCell limits={state.limits} window={window} />
                    </TableCell>
                  ))}
                  {hasCredits ? (
                    <TableCell numeric className="py-3 align-top">
                      {balanceOf(state) ?? (
                        <span className="text-text-faint">Not reported</span>
                      )}
                    </TableCell>
                  ) : null}
                  {hasResets ? (
                    <TableCell className="py-3 align-top">
                      {resetOf(state, true)}
                    </TableCell>
                  ) : null}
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
              className="flex flex-col gap-1.5 border-b border-row py-3 text-body last:border-b-0"
            >
              <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1">
                <div className="min-w-0">
                  <UpstreamName state={state} />
                </div>
                {resetOf(state, false)}
              </div>
              {isKey(state) ? (
                <p className="text-body-sm text-text-faint">{spendOf(state)}</p>
              ) : (
                <LimitRows
                  legend={false}
                  limits={state.limits.map((limit) =>
                    limitRow(limit, state.limits),
                  )}
                  credits={balance === null ? null : { balance }}
                />
              )}
            </li>
          );
        })}
      </ul>
    );
  }
  // All that adds a line to a row or a column to the table.
  const settled =
    !statesAwaited &&
    !isAwaited(resets) &&
    !isAwaited(credits) &&
    !isAwaited(usage);
  return (
    <>
      <PageSection
        title="Upstreams"
        subtitle={numbers.exact(states.length)}
        action={
          <Link
            to="/upstreams"
            search={{ providerFilter: provider }}
            className={SECTION_LINK_CLASS}
          >
            Manage upstreams
          </Link>
        }
      >
        <LimitsNotice stale={states.some(({ limits }) => limits.length > 0)} />
        {credits.isError ? (
          <LoadFailure
            what="credit balances"
            error={credits.error}
            onRetry={() => void credits.refetch()}
            stale={credits.data !== undefined}
          />
        ) : null}
        <div ref={frameRef}>{body}</div>
        {reset ? (
          <UpstreamCouponAction
            key={reset.id}
            upstream={reset.state.upstream}
            windows={
              states.find(
                ({ upstream }) => upstream.id === reset.state.upstream.id,
              )?.windows ?? reset.state.windows
            }
            initialOwnedCount={reset.left}
            returnFocus={reset.trigger}
            onOpenChange={onResetOpenChange}
          />
        ) : null}
      </PageSection>
      {children ? <Settled when={settled}>{children}</Settled> : null}
    </>
  );
}

function isKey({ upstream }: UpstreamState): boolean {
  return !capabilitiesOf(upstream.kind).subscriptionQuota;
}
