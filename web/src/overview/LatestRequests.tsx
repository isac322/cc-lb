import { useMemo, useState } from 'react';
import { PageSection } from '../components/kit/PageSection';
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

/** The newest requests of a provider, whatever the time range says. */
export function LatestRequests({ scope }: { scope: ProviderFamily }) {
  const names = usePrincipalNameMap();
  const [held, setHeld] = useState(false);
  const { byId } = useUpstreamStates();
  const providerByUpstream = useMemo(
    () => new Map([...byId].map(([id, state]) => [id, state.provider])),
    [byId],
  );
  const feed = useRequestEventsFeed({
    filters: { event_kind_set: overviewEventKinds(scope) },
    providers: [scope],
    mode: 'infinite',
    initialHistoryLimit: 50,
    pageSize: PAGE_ROWS,
    maxRetained: 500,
    live: true,
  });
  return (
    <PageSection
      title="Latest requests"
      titleAddon={<FeedLiveStatus feed={feed} held={held} />}
      action={
        <LogsLink target={{ provider: scope }} className={SECTION_LINK_CLASS}>
          Open logs
        </LogsLink>
      }
    >
      <RequestEventsFeed
        feed={feed}
        onHeldChange={setHeld}
        compact
        boxed
        olderLink={
          <LogsLink target={{ provider: scope }} className={SECTION_LINK_CLASS}>
            Older requests in Logs
          </LogsLink>
        }
        reservedRowCount={11}
        principalNameMap={names}
        providerByUpstream={providerByUpstream}
        providerScope={scope}
        emptyTitle="No requests yet"
        emptyHeadingLevel={3}
      />
    </PageSection>
  );
}
