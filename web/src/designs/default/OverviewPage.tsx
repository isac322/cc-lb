import { useCallback, useMemo, useState } from 'react';
import { PageSection } from '../../components/kit/PageSection';
import { PresetRange } from '../../components/kit/PresetRange';
import { Settled } from '../../components/kit/Settled';
import { FirstRunChecklist } from '../../components/onboarding/FirstRunChecklist';
import { LoadFailure } from '../../components/ui/LoadFailure';
import { DocumentFrame } from '../../components/ui/PageFrame';
import { PermissionState } from '../../components/ui/PermissionState';
import { Skeleton } from '../../components/ui/primitives';
import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import { isAwaited } from '../../lib/isAwaited';
import { usePreviewInstallation } from '../../lib/previewControls';
import { PROVIDER_FAMILIES } from '../../lib/providers';
import { useSummary } from '../../lib/queries';
import { scopeBilling } from '../../overview/BillingNotice';
import { InventoryNotice } from '../../overview/InventoryNotice';
import { PoolCards } from '../../overview/PoolCards';
import { PrincipalProviders } from '../../overview/PrincipalProviders';
import { ProblemLine, useProblemsSettled } from '../../overview/ProblemLine';
import { ProviderPage } from '../../overview/ProviderPage';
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
  const { byId, needsAction, billing, settling } = useUpstreamStates();
  const { range, setRange } = useOverviewRange();
  const known = installation.providers.length > 0;
  const providers = known ? installation.providers : PROVIDER_FAMILIES;
  const states = useMemo(() => [...byId.values()], [byId]);
  const { pools, credits, denied, help } = usePoolPage(range, providers);
  const summary = useSummary(range);
  const totals = summary.data?.totals;
  const neverSucceeded =
    totals !== undefined && totals.request_count <= totals.error_count;
  const checks = scopeBilling(billing, undefined, byId);
  const problemsSettled = useProblemsSettled();
  // Asked only while nothing ever succeeded; what follows waits for its steps.
  const [stepsKnown, setStepsKnown] = useState(false);
  const onStepsKnown = useCallback(() => setStepsKnown(true), []);
  // Without the upstream list only a pool with limits proves that its provider
  // is set up; one that failed or is still loading does not.
  const shown = known
    ? providers
    : pools
        .filter(({ current }) => current.length > 0)
        .map(({ provider }) => provider);
  const loading = !known && pools.some(({ isPending }) => isPending);
  const failed = known ? [] : pools.filter(({ isError }) => isError);
  return (
    <DocumentFrame title="Overview" data-testid="overview">
      <ProblemLine states={needsAction} billing={checks} settling={settling} />
      <Settled when={problemsSettled}>
        <InventoryNotice />
        <PageSection
          title="Pool usage"
          titleAddon={denied ? undefined : help}
          action={<PresetRange range={range} onChange={setRange} />}
        >
          {denied ? (
            <PermissionState headingLevel={3} />
          ) : (
            <>
              {failed.length > 0 ? (
                <LoadFailure
                  what={shown.length > 0 ? 'the other pools' : 'pool usage'}
                  error={failed[0]?.error}
                  onRetry={() => {
                    for (const pool of failed) pool.refetch();
                  }}
                />
              ) : null}
              {shown.length > 0 ? (
                <PoolCards
                  providers={shown}
                  pools={pools}
                  states={states}
                  credits={credits}
                />
              ) : loading ? (
                <div role="status" aria-label="Loading pool usage">
                  <Skeleton className="h-96" />
                </div>
              ) : failed.length === 0 ? (
                <p className="text-body text-text-muted">
                  No pool has a reading.
                </p>
              ) : null}
            </>
          )}
        </PageSection>
        {neverSucceeded ? <FirstRunChecklist onSettled={onStepsKnown} /> : null}
        <Settled when={!isAwaited(summary) && (!neverSucceeded || stepsKnown)}>
          <PrincipalProviders
            range={range}
            providers={providers}
            listed={known}
          />
        </Settled>
      </Settled>
    </DocumentFrame>
  );
}
