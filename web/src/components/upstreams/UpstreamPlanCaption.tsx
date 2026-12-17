import { providerPlanLabel } from '../../lib/providerPlan';
import {
  providerOf,
  upstreamAuthMode,
  upstreamTypeLabel,
} from '../../lib/providers';
import {
  type Upstream,
  useUpstreamSubscriptionMetadata,
} from '../../lib/queries';
import { CredentialIcon } from '../ui/ProviderLogo';
import { Skeleton } from '../ui/primitives';

/**
 * The upstream's provider plan/kind caption shared by list rows and search.
 */
export function UpstreamPlanCaption({
  upstream,
  showCredentialIcon = true,
}: {
  upstream: Upstream;
  showCredentialIcon?: boolean;
}) {
  const subscription = upstreamAuthMode(upstream.kind) === 'subscription';
  const meta = useUpstreamSubscriptionMetadata(
    subscription ? upstream.id : null,
  );
  if (!subscription) {
    return (
      <span className="inline-flex min-w-0 max-w-full items-center gap-1">
        {showCredentialIcon ? (
          <CredentialIcon
            credential="api_key"
            className="shrink-0 text-text-muted"
          />
        ) : null}
        <span className="truncate">
          {upstreamTypeLabel(upstream.kind, upstream.credential_mode)}
        </span>
      </span>
    );
  }
  if (meta.data === undefined && meta.isPending) {
    return <Skeleton as="span" className="inline-block h-3 w-24" />;
  }
  return (
    <span className="inline-flex min-w-0 max-w-full items-center gap-1">
      {showCredentialIcon ? (
        <CredentialIcon
          credential="subscription"
          className="shrink-0 text-text-muted"
        />
      ) : null}
      <span className="truncate">
        {providerPlanLabel(providerOf(upstream.kind), meta.data) ??
          'Subscription'}
      </span>
    </span>
  );
}
