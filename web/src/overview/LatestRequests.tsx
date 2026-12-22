import { Link } from '@tanstack/react-router';
import { useMemo } from 'react';
import { SECTION_LINK_CLASS, Section } from '../components/ui/primitives';
import {
  FeedLiveStatus,
  RequestEventsFeed,
} from '../components/ui/RequestEventsFeed';
import type { RequestEventKind } from '../lib/api';
import { useUpstreamStates } from '../lib/hooks/useUpstreamStates';
import { logsLink } from '../lib/links';
import {
  PROVIDER_FAMILIES,
  type ProviderFamily,
  requestEventKindsForProvider,
} from '../lib/providers';
import { usePrincipalNameMap } from '../lib/queries';
import { useRequestEventsFeed } from '../lib/useRequestEventsFeed';

const VISIBLE_ROWS = 8;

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

/** The newest requests of the scope, whatever the time range says. */
export function LatestRequests({
  scope,
}: {
  scope: ProviderFamily | undefined;
}) {
  const names = usePrincipalNameMap();
  const { byId } = useUpstreamStates();
  const providerByUpstream = useMemo(
    () => new Map([...byId].map(([id, state]) => [id, state.provider])),
    [byId],
  );
  const feed = useRequestEventsFeed({
    filters: { event_kind_set: overviewEventKinds(scope) },
    ...(scope ? { providers: [scope] } : {}),
    mode: 'infinite',
    initialHistoryLimit: 50,
    pageSize: VISIBLE_ROWS,
    maxRetained: 500,
    live: true,
  });
  return (
    <Section
      title="Latest requests"
      titleAddon={<FeedLiveStatus feed={feed} />}
      action={
        <Link {...logsLink({ provider: scope })} className={SECTION_LINK_CLASS}>
          Open logs
        </Link>
      }
    >
      <RequestEventsFeed
        feed={feed}
        compact
        principalNameMap={names}
        providerByUpstream={providerByUpstream}
        {...(scope ? { providerScope: scope } : {})}
        emptyTitle="No requests yet"
        emptyDescription="Requests show here as soon as a client sends them."
        emptyHeadingLevel={3}
      />
    </Section>
  );
}
