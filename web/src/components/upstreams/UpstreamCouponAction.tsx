import type { QuotaSnapshot } from '../../lib/api';
import { type Upstream, useUpstreamOAuthStatus } from '../../lib/queries';
import { LimitResetAction } from './LimitResetAction';

/** One table-level owner survives row reordering and collapsed-list changes. */
export function UpstreamCouponAction({
  upstream,
  windows,
  onOpenChange,
  initialOwnedCount,
  returnFocus,
}: {
  upstream: Upstream;
  windows: readonly QuotaSnapshot[];
  onOpenChange: (open: boolean) => void;
  initialOwnedCount: number | null;
  returnFocus: HTMLButtonElement;
}) {
  const credential = useUpstreamOAuthStatus(upstream.id);
  return (
    <LimitResetAction
      upstream={upstream}
      credentialsStored={credential.data?.has_credentials}
      quotaWindows={windows}
      defaultOpen
      initialOwnedCount={initialOwnedCount}
      returnFocus={returnFocus}
      onOpenChange={onOpenChange}
      renderTrigger={() => null}
    />
  );
}
