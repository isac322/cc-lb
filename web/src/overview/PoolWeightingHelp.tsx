import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';

/** How one pool figure is made from several upstreams. */
export function PoolWeightingHelp({
  providers,
  planWeighted,
  unknownPlans,
}: {
  providers: readonly ProviderFamily[];
  /** Whether Anthropic plans count by size; the server decides. */
  planWeighted: boolean;
  unknownPlans: number;
}) {
  const byPlan = planWeighted && providers.includes('anthropic');
  const equal = providers.filter(
    (provider) => !byPlan || provider !== 'anthropic',
  );
  return (
    <>
      {byPlan ? (
        <span className="block">
          Anthropic: each upstream counts by plan size (Pro 1×, Max 5× counts
          5×). Unknown plans count as Pro.
          {unknownPlans > 0
            ? ` The plan of ${unknownPlans} ${unknownPlans === 1 ? 'upstream' : 'upstreams'} is unknown.`
            : ''}
        </span>
      ) : null}
      {equal.length > 0 ? (
        <span className={byPlan ? 'mt-2 block' : 'block'}>
          {`${equal.map((provider) => PROVIDER_LABELS[provider]).join(', ')}: each upstream counts equally.`}
        </span>
      ) : null}
      <span className="mt-2 block">
        This changes the figure only, never which upstream is chosen.
      </span>
      <span className="mt-2 block">
        Resets in: the next reset of any serving upstream in the pool.
      </span>
    </>
  );
}
