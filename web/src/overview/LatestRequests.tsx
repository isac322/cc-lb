import { useMemo, useState } from 'react';
import { PageSection } from '../components/kit/PageSection';
import { DetailSection } from '../components/ui/DetailPane';
import { SECTION_LINK_CLASS } from '../components/ui/primitives';
import {
  FeedLiveStatus,
  RequestEventsFeed,
} from '../components/ui/RequestEventsFeed';
import type { RequestEventKind } from '../lib/api';
import { useUpstreamStates } from '../lib/hooks/useUpstreamStates';
import {
  PROVIDER_FAMILIES,
  type ProviderFamily,
  requestEventKindsForProvider,
} from '../lib/providers';
import { usePrincipalNameMap } from '../lib/queries';
import { useRequestEventsFeed } from '../lib/useRequestEventsFeed';
import { LogsLink } from './LogsLink';

const PAGE_ROWS = 25;

/** Kinds the feed asks the server for: everything but token counting. */
export function overviewEventKinds(
  provider?: ProviderFamily,
): readonly RequestEventKind[] {
  const providers = provider === undefined ? PROVIDER_FAMILIES : [provider];
  return [
    ...new Set(
      providers.flatMap((family) =>
        requestEventKindsForProvider(family).filter(
          (kind) => !kind.endsWith('count_tokens'),
        ),
      ),
    ),
  ];
}

/**
 * The newest requests of a provider, or of one of its upstreams, whatever the
 * time range says.
 */
export function LatestRequests({
  scope,
  upstreamId,
}: {
  scope: ProviderFamily;
  upstreamId?: string;
}) {
  const names = usePrincipalNameMap();
  const [held, setHeld] = useState(false);
  const { byId } = useUpstreamStates();
  const providerByUpstream = useMemo(
    () => new Map([...byId].map(([id, state]) => [id, state.provider])),
    [byId],
  );
  const ofUpstream = upstreamId !== undefined;
  const feed = useRequestEventsFeed({
    filters: {
      upstream_id: upstreamId,
      event_kind_set: overviewEventKinds(scope),
    },
    providers: [scope],
    mode: 'infinite',
    initialHistoryLimit: 50,
    pageSize: PAGE_ROWS,
    maxRetained: 500,
    live: true,
  });
  const target = ofUpstream ? { upstream: upstreamId } : { provider: scope };
  const Section = ofUpstream ? DetailSection : PageSection;
  return (
    <Section
      title={ofUpstream ? 'Requests' : 'Latest requests'}
      titleAddon={<FeedLiveStatus feed={feed} held={held} />}
      action={
        <LogsLink target={target} className={SECTION_LINK_CLASS}>
          Open in Logs
        </LogsLink>
      }
    >
      <RequestEventsFeed
        feed={feed}
        onHeldChange={setHeld}
        label={ofUpstream ? 'Requests' : 'Latest requests'}
        compact
        boxed
        olderLink={
          <LogsLink target={target} className={SECTION_LINK_CLASS}>
            Older requests in Logs
          </LogsLink>
        }
        reservedRowCount={11}
        principalNameMap={names}
        providerByUpstream={providerByUpstream}
        providerScope={scope}
        columns={ofUpstream ? { upstream: false } : undefined}
        emptyTitle="No requests yet"
        emptyHeadingLevel={ofUpstream ? 4 : 3}
      />
    </Section>
  );
}
