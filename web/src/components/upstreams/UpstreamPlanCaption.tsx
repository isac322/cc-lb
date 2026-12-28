import { upstreamAuthMode } from '../../lib/providers';
import type { Upstream } from '../../lib/queries';
import { upstreamTypeWords } from '../../lib/upstreamType';
import { CredentialIcon } from '../ui/ProviderLogo';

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
        {upstreamTypeWords(upstream, mayReadAccount)}
      </span>
    </span>
  );
}
