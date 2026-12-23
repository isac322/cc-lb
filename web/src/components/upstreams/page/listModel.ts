import { providerPlanLabel } from '../../../lib/providerPlan';
import {
  isOAuthUpstreamKind,
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
  type UpstreamAuthFilter,
  upstreamKindLabel,
  upstreamMatchesAuthFilter,
} from '../../../lib/providers';
import {
  compareByClosestLimit,
  compareByFault,
  compareNames,
  isNearLimit,
  type LimitView,
  needsAction,
  type UpstreamState,
} from '../../../lib/upstreamState';
import { shortUpstreamAuthLabel } from '../UpstreamPlanCaption';
import type { UpstreamFacets, UpstreamSort } from './search';

/** The limit with the most of it used, whatever its pace. */
export function mostUsedLimit(state: UpstreamState): LimitView | null {
  let most: LimitView | null = null;
  for (const limit of state.limits) {
    if (limit.usedPct != null && limit.usedPct > (most?.usedPct ?? -1)) {
      most = limit;
    }
  }
  return most;
}

/** By provider; inside one, problems first and turned-off upstreams last. */
function compareByAttention(a: UpstreamState, b: UpstreamState): number {
  return (
    PROVIDER_FAMILIES.indexOf(a.provider) -
      PROVIDER_FAMILIES.indexOf(b.provider) ||
    Number(a.off) - Number(b.off) ||
    Number(needsAction(b)) - Number(needsAction(a)) ||
    (needsAction(a) ? compareByFault(a, b) : compareByClosestLimit(a, b))
  );
}

export const UPSTREAM_COMPARE: Record<
  UpstreamSort,
  (a: UpstreamState, b: UpstreamState) => number
> = {
  attention: compareByAttention,
  usage: (a, b) =>
    Number(a.off) - Number(b.off) ||
    (mostUsedLimit(b)?.usedPct ?? -1) - (mostUsedLimit(a)?.usedPct ?? -1) ||
    compareNames(a, b),
  name: (a, b) =>
    PROVIDER_FAMILIES.indexOf(a.provider) -
      PROVIDER_FAMILIES.indexOf(b.provider) || compareNames(a, b),
};

/** Labels of already sorted rows, or undefined where one flat list says more. */
export function groupLabels(
  visible: readonly UpstreamState[],
  sort: UpstreamSort,
): ((state: UpstreamState) => string) | undefined {
  if (sort === 'usage') return undefined;
  return new Set(visible.map((state) => state.provider)).size > 1
    ? (state) => PROVIDER_LABELS[state.provider]
    : undefined;
}

export function matchesFacets(
  state: UpstreamState,
  { status, auth, provider }: UpstreamFacets,
): boolean {
  const { upstream } = state;
  if (status === 'attention' && !needsAction(state)) return false;
  if (status === 'near_limit' && !isNearLimit(state)) return false;
  if (status === 'disabled' && !state.off) return false;
  if (
    auth !== 'all' &&
    !upstreamMatchesAuthFilter(upstream.kind, auth, upstream.credential_mode)
  ) {
    return false;
  }
  return provider === 'all' || state.provider === provider;
}

/** The subscription plan, or how the upstream signs in. */
export function planOrKind(
  { upstream, provider }: UpstreamState,
  mayReadAccount: boolean,
): string {
  if (!isOAuthUpstreamKind(upstream.kind)) {
    return shortUpstreamAuthLabel(upstream);
  }
  const plan = mayReadAccount
    ? providerPlanLabel(provider, upstream.subscription_plan)
    : null;
  return plan ?? 'Subscription';
}

export function upstreamSearchText(
  state: UpstreamState,
  mayReadAccount: boolean,
): (string | null | undefined)[] {
  const { upstream } = state;
  return [
    upstream.name,
    upstream.id,
    upstreamKindLabel(upstream.kind, upstream.credential_mode),
    upstream.wif_config?.identity_id,
    upstream.vertex?.project_id,
    upstream.openai_org_id,
    upstream.wif_principal?.organization?.name,
    upstream.wif_principal?.service_account?.name,
    planOrKind(state, mayReadAccount),
    ...(upstream.links ?? []).map((link) => link.peer_name),
  ];
}

export interface FacetCounts {
  action: number;
  near: number;
  off: number;
  auth: Record<UpstreamAuthFilter, number>;
  provider: Partial<Record<ProviderFamily, number>>;
}

export function facetCounts(states: readonly UpstreamState[]): FacetCounts {
  const counts: FacetCounts = {
    action: 0,
    near: 0,
    off: 0,
    auth: { oauth: 0, api_key: 0, credential: 0, wif: 0 },
    provider: {},
  };
  const auths = Object.keys(counts.auth) as UpstreamAuthFilter[];
  for (const state of states) {
    const { kind, credential_mode } = state.upstream;
    if (needsAction(state)) counts.action += 1;
    if (isNearLimit(state)) counts.near += 1;
    if (state.off) counts.off += 1;
    for (const auth of auths) {
      if (upstreamMatchesAuthFilter(kind, auth, credential_mode)) {
        counts.auth[auth] += 1;
      }
    }
    counts.provider[state.provider] =
      (counts.provider[state.provider] ?? 0) + 1;
  }
  return counts;
}
