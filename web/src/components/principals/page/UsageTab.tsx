import { useDesign } from '../../../designs/registry';
import type { Principal } from '../../../lib/queries';
import { CacheKeepaliveCard } from '../cache-keepalive/CacheKeepaliveCard';

export function UsageTab({
  principal,
  supportsKeepalive,
}: {
  principal: Principal;
  supportsKeepalive: boolean;
}) {
  const { PrincipalsActivity } = useDesign();
  return (
    <>
      {PrincipalsActivity ? (
        <PrincipalsActivity principalId={principal.id} />
      ) : null}
      {supportsKeepalive ? <CacheKeepaliveCard principal={principal} /> : null}
    </>
  );
}
