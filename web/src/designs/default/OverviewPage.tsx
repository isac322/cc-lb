import { useMemo } from 'react';
import { PageSection, SectionStack } from '../../components/kit/PageSection';
import { RangeControl } from '../../components/kit/RangeControl';
import { FirstRunChecklist } from '../../components/onboarding/FirstRunChecklist';
import { DocumentFrame } from '../../components/ui/PageFrame';
import { PermissionState } from '../../components/ui/PermissionState';
import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import { usePreviewInstallation } from '../../lib/previewControls';
import { usePreviewVariant } from '../../lib/previewVariants';
import { PROVIDER_FAMILIES } from '../../lib/providers';
import { useSummary } from '../../lib/queries';
import { TIME_PRESET_OPTIONS } from '../../lib/timePresets';
import { scopeBilling } from '../../overview/BillingNotice';
import { InventoryNotice } from '../../overview/InventoryNotice';
import { PoolCards } from '../../overview/PoolCards';
import { PrincipalProviders } from '../../overview/PrincipalProviders';
import { ProblemLine } from '../../overview/ProblemLine';
import { ProviderPage } from '../../overview/ProviderPage';
import { TrafficSection } from '../../overview/TrafficSection';
import { useOverviewRange } from '../../overview/useOverviewRange';
import { usePoolPage } from '../../overview/usePoolPage';

/**
 * How full every provider's pool is and how it got there, then who used it.
 * With one provider that is the provider's own page.
 */
export default function OverviewPage() {
  const { mode, providers } = usePreviewInstallation();
  const [only] = providers;
  if (mode === 'empty') {
    return (
      <DocumentFrame title="Overview" data-testid="overview">
        <FirstRunChecklist />
      </DocumentFrame>
    );
  }
  return mode === 'single' && only ? (
    <ProviderPage provider={only} title="Overview" />
  ) : (
    <Pools />
  );
}

function Pools() {
  const installation = usePreviewInstallation();
  const layout = usePreviewVariant('overview');
  const { byId, needsAction, billing, settling } = useUpstreamStates();
  const { range, setRange } = useOverviewRange();
  const known = installation.providers.length > 0;
  const providers = known ? installation.providers : PROVIDER_FAMILIES;
  const states = useMemo(() => [...byId.values()], [byId]);
  const { pools, credits, denied, help } = usePoolPage(range, providers);
  const totals = useSummary(range).data?.totals;
  const neverSucceeded =
    totals !== undefined && totals.request_count <= totals.error_count;
  // Without the upstream list the pools themselves say which providers exist.
  const shown = known ? providers : pools.map(({ provider }) => provider);
  return (
    <DocumentFrame title="Overview" data-testid="overview">
      <SectionStack>
        <InventoryNotice />
        <ProblemLine
          states={needsAction}
          billing={scopeBilling(billing, undefined, byId)}
          settling={settling}
        />
        <PageSection
          flush={!denied && shown.length > 0}
          title="Pool usage"
          titleAddon={denied ? undefined : help}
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
          ) : shown.length === 0 ? (
            <p className="text-body text-text-muted">No pool has a reading.</p>
          ) : (
            <PoolCards
              providers={shown}
              pools={pools}
              states={states}
              credits={credits}
              layout={layout}
            />
          )}
        </PageSection>
        {neverSucceeded ? <FirstRunChecklist /> : null}
        {known ? null : <TrafficSection range={range} />}
        <PrincipalProviders range={range} providers={providers} />
      </SectionStack>
    </DocumentFrame>
  );
}
