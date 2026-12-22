import { type ReactNode, useState } from 'react';
import {
  HistoryStrips,
  HistoryStripsSkeleton,
} from '../../components/kit/HistoryStrips';
import { NeedsActionTray } from '../../components/kit/NeedsActionTray';
import { PoolStrip } from '../../components/kit/PoolStrip';
import { RangeControl } from '../../components/kit/RangeControl';
import { FirstRunChecklist } from '../../components/onboarding/FirstRunChecklist';
import { HelpIcon } from '../../components/ui/HelpIcon';
import { DocumentFrame } from '../../components/ui/PageFrame';
import { PermissionState } from '../../components/ui/PermissionState';
import {
  Button,
  Notice,
  Section,
  Skeleton,
} from '../../components/ui/primitives';
import { isPermissionDenied } from '../../lib/api';
import {
  type PoolHistory,
  usePoolHistory,
} from '../../lib/hooks/useLimitHistory';
import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import {
  useEffectiveProviders,
  usePreviewInstallation,
} from '../../lib/previewControls';
import { usePreviewVariant } from '../../lib/previewVariants';
import {
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
} from '../../lib/providers';
import { useSummary, useUpstreams } from '../../lib/queries';
import { TIME_PRESET_OPTIONS } from '../../lib/timePresets';
import type { UpstreamState } from '../../lib/upstreamState';
import {
  BillingNotice,
  billingDoubt,
  scopeBilling,
} from '../../overview/BillingNotice';
import { LatestRequests } from '../../overview/LatestRequests';
import { LimitsSection } from '../../overview/LimitsSection';
import { NEEDS_ACTION_ID, OpeningLine } from '../../overview/OpeningLine';
import { PoolColumns } from '../../overview/PoolColumns';
import { PoolCreditCell, PoolLimits } from '../../overview/PoolLimits';
import { PoolWeightingHelp } from '../../overview/PoolWeightingHelp';
import { PrincipalUsage } from '../../overview/PrincipalUsage';
import { ScopeTabs } from '../../overview/ScopeTabs';
import { TrafficSection } from '../../overview/TrafficSection';
import { RANGE_WORDS, useOverviewRange } from '../../overview/useOverviewRange';
import { type PoolCredits, usePoolExtras } from '../../overview/usePoolExtras';

/** Where each limit of one provider's pool stands. */
function ScopedPool({
  pool,
  states,
  credits,
  help,
}: {
  pool: PoolHistory;
  states: readonly UpstreamState[];
  credits: PoolCredits | null;
  help: ReactNode;
}) {
  const name = `${PROVIDER_LABELS[pool.provider]} pool`;
  const subscriptions = states.filter(
    ({ off, limits }) => !off && limits.length > 0,
  ).length;
  return (
    <Section
      title={name}
      titleAddon={help}
      subtitle={
        subscriptions > 1
          ? `${subscriptions} subscriptions counted together`
          : subscriptions === 1
            ? '1 subscription'
            : undefined
      }
    >
      {pool.isPending ? (
        <div role="status" aria-label={`Loading ${name}`}>
          <Skeleton className="h-16" />
        </div>
      ) : pool.isError && pool.current.length === 0 ? (
        <Notice
          tone="danger"
          title="Pool use could not be loaded"
          action={<Button onClick={pool.refetch}>Retry</Button>}
        />
      ) : (
        <PoolLimits pool={pool} states={states}>
          {credits ? <PoolCreditCell {...credits} /> : null}
        </PoolLimits>
      )}
    </Section>
  );
}

/** How the pool of one provider got there; always open on its own page. */
function ScopedPoolHistory({
  pool,
  credits,
  rangeWords,
}: {
  pool: PoolHistory;
  credits: PoolCredits | null;
  rangeWords: string;
}) {
  if (pool.isError && pool.series.length === 0) return null;
  return (
    <Section title="Pool history" subtitle={sentence(rangeWords)}>
      {pool.isPending ? (
        <HistoryStripsSkeleton count={2} />
      ) : (
        <HistoryStrips
          ariaLabel={`${PROVIDER_LABELS[pool.provider]} pool history`}
          series={pool.series}
          range={pool}
          credits={credits?.strip}
        />
      )}
    </Section>
  );
}

const sentence = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

/** Will the pool keep serving, and if not, what do I do? */
export default function OverviewPage({
  provider,
}: {
  provider?: ProviderFamily;
}) {
  const installation = usePreviewInstallation();
  const inventory = useUpstreams();
  const { byId, needsAction: broken, billing } = useUpstreamStates();
  const { range, setRange } = useOverviewRange();
  const variant = usePreviewVariant('overview');
  const [historyOpen, setHistoryOpen] = useState(false);

  // With one provider the unscoped page and its scope are the same page.
  const scope =
    provider ??
    (installation.mode === 'single' ? installation.providers[0] : undefined);
  const effective = useEffectiveProviders(scope ? [scope] : undefined);
  const providers = scope
    ? [scope]
    : installation.providers.length > 0
      ? installation.providers
      : (effective ?? PROVIDER_FAMILIES);
  const inScope = (state: UpstreamState) =>
    scope === undefined || state.provider === scope;
  const states = [...byId.values()].filter(inScope);
  const billingHere = scopeBilling(billing, scope, byId);
  // A count that grows as billing answers arrive would be wrong twice.
  const counting = billingHere.pending.length > 0;
  const { pools } = usePoolHistory(range, scope ? [scope] : undefined);
  const { credits, unknownPlans, planWeighted } = usePoolExtras(
    range,
    pools.map((pool) => pool.provider),
  );
  const totals = useSummary(range).data?.totals;
  const neverSucceeded =
    totals !== undefined && totals.request_count <= totals.error_count;
  const poolsDenied = pools.some((pool) => isPermissionDenied(pool.error));
  const empty = installation.mode === 'empty';
  const help = (
    <HelpIcon
      label="How pool figures are weighted"
      text={
        <PoolWeightingHelp
          providers={pools.map((pool) => pool.provider)}
          planWeighted={planWeighted}
          unknownPlans={unknownPlans}
        />
      }
    />
  );
  const columns =
    variant === 'pools' && installation.providers.length > 1 && !scope;
  const scopedPool = scope ? pools[0] : undefined;

  return (
    <DocumentFrame title="Overview" data-testid="overview">
      {empty ? null : (
        <div className="flex min-w-0 flex-col gap-6">
          <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
            <ScopeTabs providers={installation.providers} scope={provider} />
            <RangeControl
              ariaLabel="Time range"
              presets={TIME_PRESET_OPTIONS}
              value={range}
              onChange={(next) => {
                if (typeof next === 'string') setRange(next);
              }}
            />
          </div>
          {inventory.isError ? (
            isPermissionDenied(inventory.error) ? (
              <Section title="Limits">
                <PermissionState headingLevel={3} />
              </Section>
            ) : (
              <Notice
                tone="danger"
                title="Upstreams could not be loaded"
                action={
                  <Button onClick={() => void inventory.refetch()}>
                    Retry
                  </Button>
                }
              >
                {inventory.data
                  ? 'This page shows the last list that arrived.'
                  : 'Limits and faults are unknown until this works.'}
              </Notice>
            )
          ) : null}
          <BillingNotice billing={billingHere} />
          {columns ? null : (
            <>
              <OpeningLine states={states} counting={counting} />
              <NeedsActionTray
                id={NEEDS_ACTION_ID}
                states={broken.filter(inScope)}
                counting={counting}
                note={counting ? billingDoubt(billingHere) : undefined}
              />
            </>
          )}
          {poolsDenied || scope ? null : columns ? (
            <PoolColumns
              providers={installation.providers}
              pools={pools}
              states={states}
              range={range}
              credits={credits}
              billing={billing}
              help={help}
            />
          ) : (
            <PoolStrip
              className="mt-1"
              pools={pools}
              rangeLabel={RANGE_WORDS[range]}
              expanded={historyOpen}
              onExpandedChange={setHistoryOpen}
              onRetry={() => {
                for (const pool of pools) if (pool.isError) pool.refetch();
              }}
              help={help}
              {...(credits ? { credits: { openai: credits.strip } } : {})}
              renderCurrent={(pool) => (
                <div className="mb-6">
                  <PoolLimits
                    pool={pool}
                    states={states.filter(
                      (state) => state.provider === pool.provider,
                    )}
                  >
                    {pool.provider === 'openai' && credits ? (
                      <PoolCreditCell {...credits} />
                    ) : null}
                  </PoolLimits>
                </div>
              )}
            />
          )}
        </div>
      )}
      {neverSucceeded || empty ? <FirstRunChecklist /> : null}
      {scopedPool && !poolsDenied ? (
        <ScopedPool
          pool={scopedPool}
          states={states}
          credits={credits}
          help={help}
        />
      ) : null}
      {empty ? null : (
        <>
          {byId.size > 0 ? (
            <LimitsSection
              key={scope ?? 'all'}
              states={states}
              scope={scope}
              range={range}
              billing={billingHere}
            />
          ) : null}
          {scopedPool && !poolsDenied ? (
            <ScopedPoolHistory
              pool={scopedPool}
              credits={credits}
              rangeWords={RANGE_WORDS[range]}
            />
          ) : null}
          <TrafficSection range={range} scope={scope} providers={providers} />
          <PrincipalUsage range={range} scope={scope} providers={providers} />
          <LatestRequests scope={scope} />
        </>
      )}
    </DocumentFrame>
  );
}
