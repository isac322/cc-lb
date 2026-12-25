import { useCallback, useMemo, useState } from 'react';
import { PageSection } from '../components/kit/PageSection';
import { PresetRange } from '../components/kit/PresetRange';
import { QuotaPanel } from '../components/kit/QuotaPanel';
import { Settled } from '../components/kit/Settled';
import { PHONE_QUERY } from '../components/kit/useElementWidth';
import { useMediaQuery } from '../components/layout/useMediaQuery';
import { FirstRunChecklist } from '../components/onboarding/FirstRunChecklist';
import { DocumentFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import { useUpstreamStates } from '../lib/hooks/useUpstreamStates';
import { isAwaited } from '../lib/isAwaited';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import { useSummary } from '../lib/queries';
import { scopeBilling } from './BillingNotice';
import { InventoryNotice } from './InventoryNotice';
import { LatestRequests } from './LatestRequests';
import { ProblemLine, useProblemsSettled } from './ProblemLine';
import { poolRowCount, poolRows } from './poolRows';
import { TopPrincipals } from './TopPrincipals';
import { TrafficSection } from './TrafficSection';
import { UpstreamLimits } from './UpstreamLimits';
import { useOverviewRange } from './useOverviewRange';
import { usePoolPage } from './usePoolPage';

/** One provider: its pool first, then who and what used it. */
export function ProviderPage({
  provider,
  title,
}: {
  provider: ProviderFamily;
  /** The page's name; the only provider's page is the Overview itself. */
  title: string;
}) {
  const { byId, needsAction, billing, settling } = useUpstreamStates();
  const { range, setRange } = useOverviewRange();
  const phone = useMediaQuery(PHONE_QUERY);
  const scope = useMemo(() => [provider], [provider]);
  const states = useMemo(
    () => [...byId.values()].filter((state) => state.provider === provider),
    [byId, provider],
  );
  const { pools, credits, denied, help } = usePoolPage(range, scope);
  const [pool] = pools;
  const limits = useMemo(
    () => (pool ? poolRows(pool, states) : []),
    [pool, states],
  );
  // The same answer as in the Traffic section.
  const summary = useSummary(range, { providers: scope });
  const totals = summary.data?.totals;
  const neverSucceeded =
    totals !== undefined && totals.request_count <= totals.error_count;
  const checks = scopeBilling(billing, provider, byId);
  const problemsSettled = useProblemsSettled(provider);
  // Asked only while nothing ever succeeded; what follows waits for its steps.
  const [stepsKnown, setStepsKnown] = useState(false);
  const onStepsKnown = useCallback(() => setStepsKnown(true), []);
  const requests = <LatestRequests scope={provider} />;
  return (
    <DocumentFrame title={title} data-testid="provider-overview">
      <ProblemLine
        states={needsAction.filter((state) => state.provider === provider)}
        billing={checks}
        settling={settling}
      />
      <Settled when={problemsSettled}>
        <InventoryNotice />
        <PageSection
          title="Pool usage"
          subtitle={
            title === PROVIDER_LABELS[provider]
              ? undefined
              : PROVIDER_LABELS[provider]
          }
          titleAddon={pool ? help : undefined}
          action={<PresetRange range={range} onChange={setRange} />}
        >
          {denied ? (
            <PermissionState headingLevel={3} />
          ) : pool ? (
            <QuotaPanel
              limits={limits}
              credits={credits}
              history={pool}
              rows={poolRowCount(pool)}
              height={phone ? 200 : 300}
              ariaLabel={`${PROVIDER_LABELS[provider]} pool history`}
            />
          ) : (
            <p className="text-body text-text-muted">
              {states.length > 0
                ? 'Billed per token'
                : 'This pool has no reading.'}
            </p>
          )}
        </PageSection>
        <TrafficSection range={range} provider={provider} />
        {neverSucceeded ? <FirstRunChecklist onSettled={onStepsKnown} /> : null}
        <Settled when={!isAwaited(summary) && (!neverSucceeded || stepsKnown)}>
          <TopPrincipals range={range} provider={provider}>
            {states.length > 0 ? (
              <UpstreamLimits states={states} provider={provider} range={range}>
                {requests}
              </UpstreamLimits>
            ) : (
              requests
            )}
          </TopPrincipals>
        </Settled>
      </Settled>
    </DocumentFrame>
  );
}
