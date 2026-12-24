import { ChevronRight } from 'lucide-react';
import type { ReactNode } from 'react';
import {
  isPermissionDenied,
  type UpstreamOAuthStatusResponse,
} from '../../../lib/api';
import type { FaultNote } from '../../../lib/faultNote';
import { capabilitiesOf, isOAuthUpstreamKind } from '../../../lib/providers';
import { type Upstream, useUpstreamOAuthStatus } from '../../../lib/queries';
import { cx, Skeleton } from '../../ui/primitives';
import { credentialHealth, signInHealth } from '../connectionHealth';
import { endpointWords } from '../EndpointRow';
import type { linkingOf } from '../UpstreamLinksSection';
import { useWarmupStatus } from '../warmup/WarmupCardMinimal';
import type { SetupView } from './search';

interface State {
  tone?: FaultNote['tone'] | 'ok';
  words: string;
}

const UNKNOWN: State = { tone: 'neutral', words: 'Unknown' };

function Item({
  label,
  states,
  onOpen,
}: {
  label: string;
  /** Null while it is read. */
  states: readonly State[] | null;
  onOpen: () => void;
}) {
  return (
    <button
      type="button"
      aria-haspopup="dialog"
      className="group/item flex min-h-11 min-w-0 items-start justify-between gap-2 rounded-xs px-3 py-2 text-left transition-colors hover:bg-hover-bg focus-visible:outline-2 focus-visible:outline-accent focus-visible:-outline-offset-2"
      onClick={onOpen}
    >
      <span className="flex min-w-0 flex-col gap-0.5">
        <span className="text-label text-text-faint">{label}</span>
        {states === null ? (
          <Skeleton as="span" className="h-5 w-20" />
        ) : (
          states.map(({ tone, words }) => (
            <span
              key={words}
              className="flex min-w-0 gap-1.5 text-body font-medium text-text wrap-anywhere"
            >
              {tone ? (
                <span
                  aria-hidden="true"
                  className="flex h-lh shrink-0 items-center"
                >
                  <span className={cx('status-dot', tone)} />
                </span>
              ) : null}
              <span className="min-w-0">{words}</span>
            </span>
          ))
        )}
      </span>
      <ChevronRight
        aria-hidden="true"
        strokeWidth={1.75}
        className="mt-0.5 size-3.5 shrink-0 text-text-faint group-hover/item:text-text"
      />
    </button>
  );
}

function signInStates(
  data: UpstreamOAuthStatusResponse | undefined,
  pending: boolean,
): State[] | null {
  if (!data) return pending ? null : [UNKNOWN];
  const { tone, label } = signInHealth(data, Date.now() / 1000);
  return [{ tone, words: label }];
}

function ConnectionItem({
  upstream,
  applyError,
  faults,
  onOpen,
}: {
  upstream: Upstream;
  applyError: string | null;
  faults: readonly State[];
  onOpen: () => void;
}) {
  const isOAuth = isOAuthUpstreamKind(upstream.kind);
  const oauth = useUpstreamOAuthStatus(isOAuth ? upstream.id : null);
  let states: readonly State[] | null = faults;
  if (faults.length === 0) {
    if (isOAuth) {
      states = signInStates(
        oauth.data,
        oauth.isPending && !isPermissionDenied(oauth.error),
      );
    } else {
      const { tone, label } = credentialHealth(upstream, applyError);
      states = [{ tone, words: label }];
    }
  }
  return <Item label="Connection" states={states} onOpen={onOpen} />;
}

function WarmupItem({
  upstream,
  credentialNoticeShown,
  onOpen,
}: {
  upstream: Upstream;
  credentialNoticeShown: boolean;
  onOpen: () => void;
}) {
  const { status, summaryQ } = useWarmupStatus(upstream, credentialNoticeShown);
  return (
    <Item
      label="Warm-up"
      states={
        status
          ? [{ tone: status.tone, words: status.label }]
          : summaryQ.isPending
            ? null
            : [UNKNOWN]
      }
      onOpen={onOpen}
    />
  );
}

/** What is set up, a few words each; every one opens its full content. */
export function SetupStrip({
  upstream,
  applyError,
  faults,
  credentialNoticeShown,
  linking,
  onOpen,
}: {
  upstream: Upstream;
  applyError: string | null;
  /** What is wrong with the connection; told here instead of the header. */
  faults: readonly State[];
  credentialNoticeShown: boolean;
  linking: ReturnType<typeof linkingOf>;
  onOpen: (view: SetupView) => void;
}): ReactNode {
  const { links } = linking;
  return (
    <div className="border-y border-subtle py-1">
      <div className="-mx-3 grid grid-cols-2 gap-1 @2xl/detail:auto-cols-fr @2xl/detail:grid-flow-col @2xl/detail:grid-cols-none">
        <ConnectionItem
          upstream={upstream}
          applyError={applyError}
          faults={faults}
          onOpen={() => onOpen('setup')}
        />
        {capabilitiesOf(upstream.kind).warmup ? (
          <WarmupItem
            upstream={upstream}
            credentialNoticeShown={credentialNoticeShown}
            onOpen={() => onOpen('warmup')}
          />
        ) : null}
        {linking.applies ? (
          <Item
            label="Linked upstreams"
            states={[
              {
                words:
                  links.length === 0
                    ? 'None'
                    : links.length === 1
                      ? (links[0]?.peer_name ?? '')
                      : `${links.length} upstreams`,
              },
            ]}
            onOpen={() => onOpen('links')}
          />
        ) : null}
        <Item
          label="Endpoint"
          states={[{ words: endpointWords(upstream) }]}
          onOpen={() => onOpen('endpoint')}
        />
      </div>
    </div>
  );
}
