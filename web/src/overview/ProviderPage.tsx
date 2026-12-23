import { useMemo } from 'react';
import { PageSection, SectionStack } from '../components/kit/PageSection';
import { QuotaPanel } from '../components/kit/QuotaPanel';
import { RangeControl } from '../components/kit/RangeControl';
import { PHONE_QUERY } from '../components/kit/useElementWidth';
import { useMediaQuery } from '../components/layout/useMediaQuery';
import { FirstRunChecklist } from '../components/onboarding/FirstRunChecklist';
import { DocumentFrame } from '../components/ui/PageFrame';
import { PermissionState } from '../components/ui/PermissionState';
import { useUpstreamStates } from '../lib/hooks/useUpstreamStates';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import { useSummary } from '../lib/queries';
import { TIME_PRESET_OPTIONS } from '../lib/timePresets';
import { scopeBilling } from './BillingNotice';
import { InventoryNotice } from './InventoryNotice';
import { LatestRequests } from './LatestRequests';
import { ProblemLine } from './ProblemLine';
import { poolRows } from './poolRows';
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
  const { byId, needsAction, billing } = useUpstreamStates();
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
  const totals = useSummary(range, { providers: scope }).data?.totals;
  const neverSucceeded =
    totals !== undefined && totals.request_count <= totals.error_count;
  return (
    <DocumentFrame title={title} data-testid="provider-overview">
      <SectionStack>
        <div className="flex min-w-0 flex-col gap-5">
          <InventoryNotice />
          <ProblemLine
            states={needsAction.filter((state) => state.provider === provider)}
            billing={scopeBilling(billing, provider, byId)}
          />
          <PageSection
            title="Pool usage"
            titleAddon={pool ? help : undefined}
            action={
              <RangeControl
                ariaLabel="Time range"
                presets={TIME_PRESET_OPTIONS}
                value={range}
                onChange={(next) => {
                  if (typeof next === 'string') setRange(next);
                }}
              />
            }
          >
            {denied ? (
              <PermissionState headingLevel={3} />
            ) : pool ? (
              <QuotaPanel
                limits={limits}
                credits={credits}
                history={pool}
                height={phone ? 200 : 300}
                ariaLabel={`${PROVIDER_LABELS[provider]} pool history`}
              />
            ) : (
              <p className="text-body text-text-muted">
                No subscription quota. Its API keys are billed per token.
              </p>
            )}
          </PageSection>
        </div>
        {neverSucceeded ? <FirstRunChecklist /> : null}
        <TrafficSection range={range} provider={provider} />
        <TopPrincipals range={range} provider={provider} />
        {states.length > 0 ? (
          <UpstreamLimits states={states} provider={provider} range={range} />
        ) : null}
        <LatestRequests scope={provider} />
      </SectionStack>
    </DocumentFrame>
  );
}
