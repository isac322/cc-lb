import type { UpstreamStates } from '../hooks/useUpstreamStates';
import { classifyOAuthReconnect } from '../oauthReconnect';
import { isOAuthUpstreamKind } from '../providers';
import type { Upstream } from '../queries';
import {
  type LimitView,
  needsAction,
  upstreamFaults,
  upstreamState,
} from '../upstreamState';

/**
 * What `useUpstreamStates` answers for these upstreams, for tests that stub the
 * hook instead of polling. Faults come from the same rules as in the app.
 */
export function upstreamStatesOf(
  upstreams: readonly Upstream[] = [],
  {
    limits = {},
    canEdit = true,
  }: {
    limits?: Record<string, LimitView[]>;
    /** Whether the viewer may reconnect and check credentials. */
    canEdit?: boolean;
  } = {},
): UpstreamStates {
  const nowUnixSecs = Date.now() / 1000;
  const states = upstreams.map((upstream) =>
    upstreamState(
      upstream,
      upstreamFaults({
        upstream,
        nudge:
          upstream.oauth_reconnect && isOAuthUpstreamKind(upstream.kind)
            ? classifyOAuthReconnect(
                { ...upstream.oauth_reconnect, kind: upstream.kind },
                upstream.status.last_apply_error,
                nowUnixSecs,
              )
            : null,
        runtime: undefined,
        billingStop: null,
        canReconnect: canEdit,
        canCheck: canEdit,
        nowUnixSecs,
        formatMoment: String,
      }),
      limits[upstream.id] ?? [],
    ),
  );
  return {
    byId: new Map(states.map((state) => [state.upstream.id, state])),
    needsAction: states.filter(needsAction),
    settling: false,
    isPending: false,
    isError: false,
    limitsPending: false,
    limitsError: false,
    limitsDenied: false,
    awaited: { shared: false, billing: new Set() },
    billing: { pending: [], failed: [], denied: [], retry: () => {} },
  };
}
