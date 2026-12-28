import type { UpstreamState } from '../../../lib/upstreamState';
import { LatestRequests } from '../../../overview/LatestRequests';

/** Requests this upstream served, live. The stream runs while this is open. */
export function RequestsTab({ state }: { state: UpstreamState }) {
  return (
    <LatestRequests scope={state.provider} upstreamId={state.upstream.id} />
  );
}
