import { Link } from '@tanstack/react-router';
import { ArrowUpRight } from 'lucide-react';
import { logsLink } from '../../../lib/links';
import { isGenerationRequestKind } from '../../../lib/logRows';
import { requestEventKindsForProvider } from '../../../lib/providers';
import { usePrincipalNameMap } from '../../../lib/queries';
import type { UpstreamState } from '../../../lib/upstreamState';
import { useRequestEventsFeed } from '../../../lib/useRequestEventsFeed';
import { DetailSection } from '../../ui/DetailPane';
import { SECTION_LINK_CLASS } from '../../ui/primitives';
import { FeedLiveStatus, RequestEventsFeed } from '../../ui/RequestEventsFeed';
import { useUpstreamsRange } from './search';

/** Requests this upstream served, live. The stream runs while this is open. */
export function RequestsTab({ state }: { state: UpstreamState }) {
  const { upstream, provider } = state;
  const { range } = useUpstreamsRange();
  const principalNameMap = usePrincipalNameMap();
  const feed = useRequestEventsFeed({
    filters: {
      upstream_id: upstream.id,
      event_kind_set: requestEventKindsForProvider(provider).filter(
        isGenerationRequestKind,
      ),
    },
    providers: [provider],
    mode: 'infinite',
    initialHistoryLimit: 500,
    pageSize: 10,
    maxRetained: 500,
  });
  return (
    <DetailSection
      data-testid="recent-requests-card"
      title="Requests"
      titleAddon={<FeedLiveStatus feed={feed} />}
      action={
        <Link
          {...logsLink({ upstream: upstream.id, range })}
          className={SECTION_LINK_CLASS}
        >
          Open in Logs
          <ArrowUpRight aria-hidden="true" className="size-4" />
        </Link>
      }
    >
      <RequestEventsFeed
        compact
        feed={feed}
        principalNameMap={principalNameMap}
        providerScope={provider}
        columns={{ upstream: false }}
        emptyTitle="No requests yet"
        emptyDescription="Requests show up here as soon as this upstream serves one."
        emptyHeadingLevel={4}
      />
    </DetailSection>
  );
}
