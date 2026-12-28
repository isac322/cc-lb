import { useCallback, useMemo } from 'react';
import { useOrdinaryPermission } from './authSession';
import { providerPlanLabel } from './providerPlan';
import { isOAuthUpstreamKind, providerOf } from './providers';
import { type Upstream, useUpstreams } from './queries';

/**
 * What an upstream is, in the few words that stand under its name everywhere:
 * the subscription's plan, or how it signs in. A plan that is unknown or not
 * visible to this role reads "Subscription", never a guess.
 */
export function upstreamTypeWords(
  upstream: Upstream,
  mayReadAccount: boolean,
): string {
  const { kind, credential_mode: mode } = upstream;
  if (isOAuthUpstreamKind(kind)) {
    const plan = mayReadAccount
      ? providerPlanLabel(providerOf(kind), upstream.subscription_plan)
      : null;
    return plan ?? 'Subscription';
  }
  if (mode === 'wif') {
    if (kind === 'vertex_credential') return 'Vertex workload identity';
    return 'Workload identity';
  }
  if (kind === 'vertex_api_key') {
    return upstream.vertex?.express ? 'Vertex Express key' : 'Vertex API key';
  }
  return kind === 'vertex_credential' ? 'Vertex credential' : 'API key';
}

/**
 * The words for an upstream or its id, as plain text for options, tooltips and
 * accessible names. Null for an id that is not in the inventory.
 */
export function useUpstreamType(): (
  upstream: Upstream | string,
) => string | null {
  const can = useOrdinaryPermission();
  const mayReadAccount = can('upstreams:read') && can('upstreams:read_account');
  const upstreams = useUpstreams().data?.upstreams;
  const byId = useMemo(
    () => new Map(upstreams?.map((upstream) => [upstream.id, upstream])),
    [upstreams],
  );
  return useCallback(
    (upstream) => {
      const known =
        typeof upstream === 'string' ? byId.get(upstream) : upstream;
      return known ? upstreamTypeWords(known, mayReadAccount) : null;
    },
    [byId, mayReadAccount],
  );
}
