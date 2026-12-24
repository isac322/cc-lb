/** How one pool figure is made from several upstreams. */
export function PoolWeightingHelp({
  planWeighted,
  unknownPlans,
}: {
  /** Whether plans count by size, as the server decides for Anthropic. */
  planWeighted: boolean;
  unknownPlans: number;
}) {
  return (
    <>
      {planWeighted ? (
        <span className="mb-2 block">
          Anthropic: each upstream counts by plan size (Pro 1×, Max 5× counts
          5×).
          {unknownPlans > 0
            ? ` ${unknownPlans} of unknown plan ${unknownPlans === 1 ? 'counts' : 'count'} as Pro.`
            : ''}
        </span>
      ) : null}
      <span className="block">
        Resets in: the next reset of any serving upstream.
      </span>
    </>
  );
}
