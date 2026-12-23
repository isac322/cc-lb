import { Link } from '@tanstack/react-router';
import { ArrowRight } from 'lucide-react';
import { type ReactNode, useMemo } from 'react';
import { FaultIcon } from '../components/kit/FaultIcon';
import { linePath } from '../components/kit/historyGeometry';
import { LimitNameText } from '../components/kit/LimitNameText';
import { TONE_TEXT } from '../components/kit/StatusSentence';
import { useElementWidth } from '../components/kit/useElementWidth';
import { ProviderLogo } from '../components/ui/ProviderLogo';
import { cx, SECTION_LINK_CLASS, Skeleton } from '../components/ui/primitives';
import type { PoolHistory } from '../lib/hooks/useLimitHistory';
import type { BillingChecks } from '../lib/hooks/useUpstreamStates';
import { percent, useNumbers } from '../lib/numbers';
import { isIndeterminatePricing } from '../lib/pricingCompleteness';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import { useUsage } from '../lib/queries';
import type { TimePreset } from '../lib/timePresets';
import {
  compareByClosestLimit,
  compareByFault,
  needsAction,
  secondLimit,
  type UpstreamState,
} from '../lib/upstreamState';
import { billingDoubt, scopeBilling } from './BillingNotice';
import { LogsLink } from './LogsLink';
import { PoolCreditCell, PoolLimits } from './PoolLimits';
import { sumTraffic } from './trafficModel';
import { RANGE_WORDS, stepFor } from './useOverviewRange';
import type { PoolCredits } from './usePoolExtras';

const TREND_HEIGHT = 40;
const NAME_LINK =
  'touch-target rounded-sm font-medium text-text wrap-break-word hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

function PoolTrend({ pool, range }: { pool: PoolHistory; range: TimePreset }) {
  const [ref, width] = useElementWidth<HTMLDivElement>();
  const { start, end, limiting } = pool;
  const points = pool.series.find(
    ({ window }) => window === limiting?.window,
  )?.points;
  const path = useMemo(() => {
    if (!points || width === 0) return '';
    const span = Math.max(1, end - start);
    return linePath(
      points.map(({ at, usedPct }) => ({ at, value: usedPct })),
      (at) => ((Math.min(end, Math.max(start, at)) - start) / span) * width,
      (value) =>
        1 + (TREND_HEIGHT - 2) * (1 - Math.min(100, Math.max(0, value)) / 100),
    );
  }, [points, start, end, width]);
  return (
    <div>
      <div ref={ref} style={{ height: TREND_HEIGHT }}>
        <svg
          aria-hidden="true"
          width={width}
          height={TREND_HEIGHT}
          className="block"
        >
          <path
            d={`M0 .5H${width}M0 ${TREND_HEIGHT - 0.5}H${width}`}
            className="stroke-border"
            shapeRendering="crispEdges"
          />
          <path
            d={path}
            fill="none"
            className="stroke-text-muted"
            strokeWidth={1.5}
            strokeLinejoin="round"
            strokeLinecap="round"
          />
        </svg>
      </div>
      <p className="mt-1.5 text-caption text-text-faint">
        {path === '' && points === undefined ? (
          `No readings in the ${RANGE_WORDS[range]}`
        ) : limiting ? (
          <>
            <LimitNameText name={limiting.name} />
            {`, 0 to 100%, ${RANGE_WORDS[range]}`}
          </>
        ) : (
          'No reading'
        )}
      </p>
    </div>
  );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div>
      <h3 className="text-caption text-text-faint">{label}</h3>
      <div className="mt-0.5 text-body">{children}</div>
    </div>
  );
}

function ClosestUpstream({ states }: { states: readonly UpstreamState[] }) {
  const state = states
    .filter(({ off, closest }) => !off && closest !== null)
    .sort(compareByClosestLimit)[0];
  if (!state?.closest) return <span className="text-text-muted">None</span>;
  const { name, usedPct, verdict } = state.closest;
  const second = secondLimit(state);
  return (
    <>
      <Link
        to="/upstreams"
        search={{ selectedId: state.upstream.id }}
        className={NAME_LINK}
      >
        {state.upstream.name}
      </Link>
      <span className="block text-body-sm text-text-muted">
        <LimitNameText name={name} />
        {usedPct === null ? null : `, ${percent(usedPct)} used`}
      </span>
      <span className={cx('block text-body-sm', TONE_TEXT[verdict.tone])}>
        {verdict.title}
      </span>
      {second ? (
        <span className="block text-caption text-text-faint">
          <LimitNameText name={second.name} />
          {second.words}
        </span>
      ) : null}
    </>
  );
}

function NeedsActionLine({
  states,
  billing,
}: {
  states: readonly UpstreamState[];
  billing: BillingChecks;
}) {
  const doubt = billingDoubt(billing);
  const broken = states.filter(needsAction).sort(compareByFault);
  if (broken.length === 0) {
    return <span className="text-text-muted">{doubt ?? 'Nothing'}</span>;
  }
  return (
    <ul className="flex flex-col gap-2">
      {broken.map(({ upstream, faults }) => {
        const action = faults.find((fault) => fault.action)?.action;
        const [fault] = faults;
        return (
          <li key={upstream.id} className="flex items-start gap-2">
            <FaultIcon faults={faults} className="mt-0.5" />
            <div className="min-w-0">
              <Link
                to="/upstreams"
                search={{ selectedId: upstream.id }}
                className={NAME_LINK}
              >
                {upstream.name}
              </Link>
              {fault ? (
                <span className="block text-body-sm text-text-muted">
                  {`${fault.cause}.${fault.effect ? ` ${fault.effect}.` : ''}${fault.ask ? ` ${fault.ask}.` : ''}`}
                </span>
              ) : null}
              {action ? (
                <Link
                  to={action.to}
                  search={action.search}
                  aria-label={`${action.label}: ${upstream.name}`}
                  className={SECTION_LINK_CLASS}
                >
                  {action.label}
                </Link>
              ) : null}
            </div>
          </li>
        );
      })}
      {doubt ? <li className="text-body-sm text-text-muted">{doubt}</li> : null}
    </ul>
  );
}

/**
 * The `pools` alternative: one column per provider that answers "how full,
 * who is closest, what needs me, what did it cost" from top to bottom. Rows
 * line up across the columns through a subgrid.
 */
export function PoolColumns({
  providers,
  pools,
  states,
  range,
  credits,
  billing,
  help,
}: {
  providers: readonly ProviderFamily[];
  pools: readonly PoolHistory[];
  states: readonly UpstreamState[];
  range: TimePreset;
  credits: PoolCredits | null;
  billing: BillingChecks;
  help: ReactNode;
}) {
  const numbers = useNumbers();
  const [ref, frameWidth, scale] = useElementWidth<HTMLElement>();
  const width = frameWidth / scale;
  const usage = useUsage(
    range,
    stepFor(range),
    'provider',
    undefined,
    'totals',
    {
      providers,
    },
  );
  const byId = useMemo(
    () => new Map(states.map((state) => [state.upstream.id, state])),
    [states],
  );
  const costs = useMemo(
    () =>
      new Map(
        (usage.data?.series ?? []).map(({ key, buckets }) => [
          key,
          sumTraffic(buckets),
        ]),
      ),
    [usage.data],
  );
  const perRow =
    width === 0 || width >= providers.length * 220
      ? providers.length
      : width >= 520
        ? 2
        : 1;
  return (
    <section ref={ref} aria-label="Pools">
      <ul
        className="grid gap-y-5"
        style={{ gridTemplateColumns: `repeat(${perRow}, minmax(0, 1fr))` }}
      >
        {providers.map((provider, index) => {
          const pool = pools.find((entry) => entry.provider === provider);
          const own = states.filter((state) => state.provider === provider);
          const totals = costs.get(provider);
          const column = index % perRow;
          const cost =
            !usage.data || isIndeterminatePricing(totals?.pricing_completeness)
              ? 'Unknown'
              : numbers.cost(totals?.costMicros ?? 0);
          return (
            <li
              key={provider}
              data-provider={provider}
              className={cx(
                'row-span-6 grid min-w-0 grid-cols-[minmax(0,1fr)] grid-rows-subgrid gap-y-5',
                column > 0 && 'border-l border-subtle pl-6',
                column < perRow - 1 && 'pr-6',
              )}
            >
              <h2 className="text-title-section">
                <Link
                  to="/providers/$provider"
                  params={{ provider }}
                  className="touch-target inline-flex items-center gap-2 rounded-sm text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
                >
                  <span
                    aria-hidden="true"
                    className="inline-flex text-text-muted"
                  >
                    <ProviderLogo provider={provider} size={16} />
                  </span>
                  {PROVIDER_LABELS[provider]}
                  <ArrowRight
                    aria-hidden="true"
                    strokeWidth={1.75}
                    className="size-3.5 text-text-faint"
                  />
                </Link>
              </h2>
              {pool === undefined ? (
                <p className="text-body text-text-muted">
                  No subscription limit
                </p>
              ) : pool.isPending ? (
                <div
                  role="status"
                  aria-label="Loading pool"
                  className="space-y-4"
                >
                  <Skeleton className="h-12" />
                  <Skeleton className="h-12" />
                </div>
              ) : pool.isError && pool.current.length === 0 ? (
                <p className="text-body text-danger-text">
                  Pool use could not be loaded.{' '}
                  <button
                    type="button"
                    className={SECTION_LINK_CLASS}
                    onClick={pool.refetch}
                  >
                    Retry
                  </button>
                </p>
              ) : (
                <PoolLimits pool={pool} states={own} stacked>
                  {provider === 'openai' && credits ? (
                    <PoolCreditCell {...credits} />
                  ) : null}
                </PoolLimits>
              )}
              <Fact label="Closest to a limit">
                <ClosestUpstream states={own} />
              </Fact>
              <Fact label="Needs action">
                <NeedsActionLine
                  states={own}
                  billing={scopeBilling(billing, provider, byId)}
                />
              </Fact>
              {pool && !pool.isPending ? (
                <PoolTrend pool={pool} range={range} />
              ) : (
                <span />
              )}
              <Fact label="API-equivalent cost">
                {usage.isPending ? (
                  <Skeleton className="h-5 w-20" />
                ) : (
                  <LogsLink
                    target={{ provider, range }}
                    className={cx(NAME_LINK, 'tabular-nums')}
                    plain={
                      <span className="font-medium text-text tabular-nums">
                        {cost}
                      </span>
                    }
                  >
                    {cost}
                  </LogsLink>
                )}
              </Fact>
            </li>
          );
        })}
      </ul>
      <p className="mt-5 inline-flex items-center gap-1 text-caption text-text-faint">
        Pool figures average all upstreams of a provider
        {help}
      </p>
    </section>
  );
}
