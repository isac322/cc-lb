import { providerPlanLabel } from '../../lib/providerPlan';
import { providerOf, upstreamAuthMode } from '../../lib/providers';
import type { Upstream } from '../../lib/queries';
import { CredentialIcon } from '../ui/ProviderLogo';

export function shortUpstreamAuthLabel(upstream: Upstream): string {
  if (upstream.credential_mode === 'wif') {
    if (upstream.kind === 'vertex_credential') return 'Vertex WIF';
    if (upstream.kind === 'gemini_api_key') return 'Gemini WIF';
    return 'WIF';
  }
  if (upstream.kind === 'vertex_api_key') {
    return upstream.vertex?.express ? 'Vertex Express' : 'Vertex key';
  }
  if (upstream.kind === 'vertex_credential') return 'Vertex cred';
  return 'API key';
}

/**
 * The upstream's provider plan/kind caption shared by list rows and search.
 */
export function UpstreamPlanCaption({
  upstream,
  mayReadAccount,
  showCredentialIcon = true,
}: {
  upstream: Upstream;
  mayReadAccount: boolean;
  showCredentialIcon?: boolean;
}) {
  const subscription = upstreamAuthMode(upstream.kind) === 'subscription';
  const plan =
    mayReadAccount && subscription
      ? providerPlanLabel(providerOf(upstream.kind), upstream.subscription_plan)
      : null;
  const credential = subscription
    ? 'subscription'
    : upstream.credential_mode === 'wif'
      ? 'wif'
      : 'api_key';
  return (
    <span className="inline-flex min-w-0 max-w-full items-center gap-1">
      {showCredentialIcon ? (
        <CredentialIcon
          credential={credential}
          className="shrink-0 text-text-muted"
        />
      ) : null}
      <span className="truncate">
        {subscription
          ? (plan ?? 'Subscription')
          : shortUpstreamAuthLabel(upstream)}
      </span>
    </span>
  );
}
