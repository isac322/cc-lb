import type { Principal } from '../../../lib/queries';
import { isServing, type UpstreamState } from '../../../lib/upstreamState';

export interface ServingImpact {
  /** Other upstreams of the provider that are turned on, by what they do. */
  serving: UpstreamState[];
  notServing: UpstreamState[];
  /** On, but nothing proves whether requests get through. */
  unproven: UpstreamState[];
  /** Any other provider's upstream still serves, or may. */
  otherProviderServes: boolean;
  /** Principals left without any upstream that serves. */
  strandedPrincipals: Principal[];
  /** Principals that keep other providers but lose this one. */
  losingProvider: Principal[];
}

/** What is left for requests once one upstream stops serving. */
export function servingImpact(
  upstreamId: string,
  states: ReadonlyMap<string, UpstreamState>,
  principals: readonly Principal[],
  /** Upstreams whose billing state is not known, so a stop may be hidden. */
  billingUnknown: ReadonlySet<string>,
): ServingImpact {
  const serves = (state: UpstreamState) =>
    isServing(state) === true && billingUnknown.has(state.upstream.id)
      ? null
      : isServing(state);
  const provider = states.get(upstreamId)?.provider;
  const others = [...states.values()].filter(
    (state) => state.upstream.id !== upstreamId && !state.off,
  );
  const mates = others.filter((state) => state.provider === provider);
  const impact: ServingImpact = {
    serving: mates.filter((state) => serves(state) === true),
    notServing: mates.filter((state) => serves(state) === false),
    unproven: mates.filter((state) => serves(state) === null),
    otherProviderServes: others.some(
      (state) => state.provider !== provider && serves(state) !== false,
    ),
    strandedPrincipals: [],
    losingProvider: [],
  };
  for (const principal of principals) {
    const allowed = principal.allowed_upstreams;
    // Without a restriction a principal follows the whole pool.
    if (!principal.enabled || !allowed.includes(upstreamId)) continue;
    const left = allowed
      .filter((id) => id !== upstreamId)
      .map((id) => states.get(id))
      .filter((state) => state !== undefined && serves(state) !== false);
    if (left.length === 0) impact.strandedPrincipals.push(principal);
    else if (!left.some((state) => state?.provider === provider)) {
      impact.losingProvider.push(principal);
    }
  }
  return impact;
}
