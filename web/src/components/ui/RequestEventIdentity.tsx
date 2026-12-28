import { Link, useRouter } from '@tanstack/react-router';
import { Copy } from 'lucide-react';
import type { ReactNode } from 'react';
import { getSessionColor } from '../../lib/colors';
import { protocolLabel, resolveRequestProtocol } from '../../lib/format';
import {
  effectiveObservedKind,
  harnessDetectionLabel,
  harnessLabel,
  identifiedHarness,
  logicalSessionScope,
} from '../../lib/harnessIdentity';
import { AUDIO_ACTIVITY_LABELS } from '../../lib/logRows';
import { useNumbers } from '../../lib/numbers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import {
  reasoningBadgeText,
  serviceTierBadgeText,
} from '../../lib/reasoningTier';
import { useCopyButton } from '../../lib/useCopyButton';
import { HarnessLogo } from './HarnessLogo';
import { cx, IconButton, Skeleton } from './primitives';
import { requestKindLabel } from './requestResult';

const PRINCIPAL_KIND_LABEL: Record<string, string> = {
  human: 'Person',
  machine: 'Service',
  admin: 'Admin client',
  api_key: 'API key',
  o_auth_subject: 'OAuth subject',
  oauth_subject: 'OAuth subject',
  internal_key: 'Internal key',
};

/** Sentence-case label for a server enum value; unknown values keep their words. */
function enumLabel(value: string, labels?: Record<string, string>): string {
  const words = value.replaceAll('_', ' ');
  return labels?.[value] ?? words.charAt(0).toUpperCase() + words.slice(1);
}

export function FactList({ children }: { children: ReactNode }) {
  return <dl className="m-0 flex flex-col gap-2">{children}</dl>;
}

export function Fact({
  label,
  children,
}: {
  label: string;
  children: ReactNode;
}) {
  return (
    // The value moves under its label when large text leaves it no room.
    <div className="flex flex-wrap gap-x-3 text-body">
      <dt className="w-30 max-w-full text-text-faint">{label}</dt>
      <dd className="m-0 min-w-0 flex-1 basis-36 text-text [overflow-wrap:anywhere]">
        {children}
      </dd>
    </div>
  );
}

/** A machine string shown whole, with its own copy button. */
function CopyFact({
  label,
  value,
  sessionKey,
  note,
}: {
  label: string;
  value: string;
  /** Marks a session with its colour; the key decides which one. */
  sessionKey?: string;
  note?: string;
}) {
  const { copy } = useCopyButton();
  return (
    <Fact label={label}>
      <span className="flex min-w-0 items-start gap-1">
        <span className="min-w-0 flex-1">
          {sessionKey ? (
            <span
              aria-hidden="true"
              className="mr-1.5 inline-block size-2 rounded-full forced-color-adjust-none"
              style={{ backgroundColor: getSessionColor(sessionKey).mark }}
            />
          ) : null}
          <span className="font-mono text-data">{value}</span>
          {note ? (
            <span className="block text-caption text-text-faint">{note}</span>
          ) : null}
        </span>
        <IconButton
          label={`Copy ${label}`}
          className="-my-1.5 max-lg:-my-3"
          onClick={() => void copy(value, label)}
        >
          <Copy aria-hidden="true" strokeWidth={1.75} />
        </IconButton>
      </span>
    </Fact>
  );
}

/** What sent the request: "Claude Code 1.27.0, main". */
export function clientSummary(event: RequestEventWithPhase): string {
  const harness = identifiedHarness(event);
  const kind = effectiveObservedKind(event);
  const client = harness
    ? [harnessLabel(harness), event.harness_identity?.version]
        .filter(Boolean)
        .join(' ')
    : (event.client_app ?? 'Unknown client');
  return kind ? `${client}, ${requestKindLabel(kind).toLowerCase()}` : client;
}

export function ClientFacts({ event }: { event: RequestEventWithPhase }) {
  const identity = event.harness_identity;
  const harness = identifiedHarness(event);
  const kind = effectiveObservedKind(event);
  const protocol = resolveRequestProtocol(event);
  const { context } = useNumbers();
  const reasoning = reasoningBadgeText(
    event.reasoning_effort,
    event.thinking_budget_tokens,
    event.thinking_tokens,
    event.thinking_level,
    context,
  );
  const tier = serviceTierBadgeText(event.service_tier);
  return (
    <FactList>
      <Fact label="Client">
        {harness ? (
          <span className="inline-flex items-center gap-2">
            <HarnessLogo harness={harness} />
            {harnessLabel(harness)} {identity?.version}
          </span>
        ) : (
          'Not identified'
        )}
      </Fact>
      {identity ? (
        <Fact label="Detection">
          {harnessDetectionLabel(identity.detection)}
          {identity.source ? (
            <span className="text-text-faint"> from {identity.source}</span>
          ) : null}
        </Fact>
      ) : null}
      {event.client_app ? (
        <Fact label="Client app">{event.client_app}</Fact>
      ) : null}
      {kind ? (
        <Fact label="Request kind">
          {requestKindLabel(kind)}
          {identity?.kind_source ? (
            <span className="text-text-faint">
              {' '}
              from {identity.kind_source}
            </span>
          ) : null}
        </Fact>
      ) : null}
      {event.audio_activity ? (
        <Fact label="Audio use">
          {AUDIO_ACTIVITY_LABELS[event.audio_activity]}
        </Fact>
      ) : null}
      {identity?.kind != null &&
      event.request_kind &&
      event.request_kind !== kind ? (
        <Fact label="Kind for policy">
          {requestKindLabel(event.request_kind)}
        </Fact>
      ) : null}
      {identity?.session_role && identity.session_role !== kind ? (
        <Fact label="Session role">{enumLabel(identity.session_role)}</Fact>
      ) : null}
      {reasoning ? <Fact label="Reasoning">{reasoning}</Fact> : null}
      {tier ? <Fact label="Service tier">{enumLabel(tier)}</Fact> : null}
      {protocol ? (
        <Fact label="Protocol">{protocolLabel(protocol)}</Fact>
      ) : null}
    </FactList>
  );
}

/** Which upstream cc-lb used; the event records no reason for the choice. */
export function RoutingFacts({ event }: { event: RequestEventWithPhase }) {
  const numbers = useNumbers();
  const routingError =
    event._phase === 'final' && event.error_code?.startsWith('rout')
      ? event.error_code
      : null;
  return (
    <FactList>
      <Fact label="Routing took">
        {event._phase === 'final' && event.route_ms != null
          ? numbers.latency(event.route_ms)
          : 'Not recorded'}
      </Fact>
      {event._phase === 'final' && event.retry_overhead_ms ? (
        <Fact label="Earlier attempts">
          {numbers.latency(event.retry_overhead_ms)}
        </Fact>
      ) : null}
      {routingError ? (
        <Fact label="Routing error">
          <span className="font-mono text-data text-danger-text">
            {routingError}
          </span>
        </Fact>
      ) : null}
    </FactList>
  );
}

/**
 * Every ID the event records. Clients often reuse one ID for several roles, so
 * equal values share a row that names them all.
 */
export function IdentifierFacts({
  event,
  isDetailPending,
}: {
  event: RequestEventWithPhase;
  isDetailPending: boolean;
}) {
  const identity = event.harness_identity;
  const sessions = new Map<string, string[]>();
  for (const [label, id] of [
    ['Session', identity?.session_id],
    ['Thread', identity?.thread_id],
    ['Parent thread', identity?.parent_thread_id],
    ['API session', identity?.api_session_id],
    [identity?.session_id ? 'Raw thread' : 'Session', event.thread_id],
    ['Observed session', event.observed_session_id],
    ['Parent session', event.parent_session_id],
  ] as const) {
    if (!id) continue;
    const labels = sessions.get(id);
    if (labels) labels.push(label);
    else sessions.set(id, [label]);
  }
  const logicalKey = logicalSessionScope(event)?.key;
  return (
    <FactList>
      <CopyFact label="Request ID" value={event.request_id} />
      {event.event_id && event.event_id !== event.request_id ? (
        <CopyFact label="Event ID" value={event.event_id} />
      ) : null}
      {event.principal_id ? (
        <CopyFact label="Principal ID" value={event.principal_id} />
      ) : null}
      {event.principal_kind ? (
        <Fact label="Principal kind">
          {enumLabel(event.principal_kind, PRINCIPAL_KIND_LABEL)}
        </Fact>
      ) : isDetailPending ? (
        <Fact label="Principal kind">
          <Skeleton className="h-4 w-20" />
        </Fact>
      ) : null}
      {event.key_id ? (
        <CopyFact label="Key ID" value={event.key_id} />
      ) : isDetailPending ? (
        <Fact label="Key ID">
          <Skeleton className="h-4 w-40" />
        </Fact>
      ) : null}
      {[...sessions].map(([id, [first, ...others]]) => (
        <CopyFact
          key={id}
          label={first}
          value={id}
          sessionKey={
            id === identity?.session_id && logicalKey ? logicalKey : id
          }
          note={
            others.length > 0
              ? `Also ${others.map((label) => label.toLowerCase()).join(', ')}`
              : undefined
          }
        />
      ))}
      {event.session_id_source ? (
        <Fact label="Session source">{event.session_id_source}</Fact>
      ) : null}
      {event.claude_agent_id ? (
        <CopyFact label="Agent ID" value={event.claude_agent_id} />
      ) : null}
      {event.claude_parent_agent_id ? (
        <CopyFact
          label="Parent agent ID"
          value={event.claude_parent_agent_id}
        />
      ) : null}
    </FactList>
  );
}

export interface AppLinkTarget {
  to: '/upstreams' | '/principals' | '/logs';
  search: Record<string, string>;
  hash?: string;
}

/**
 * In-app link that also renders outside a router (the table can be mounted on
 * its own): falls back to a plain anchor with the same href.
 */
export function AppLink({
  target: { to, search, hash },
  className,
  children,
  ...rest
}: {
  target: AppLinkTarget;
  className?: string;
  children: ReactNode;
  'aria-label'?: string;
  title?: string;
}) {
  const router = useRouter({ warn: false });
  if (!router) {
    const query = new URLSearchParams(search).toString();
    return (
      <a
        href={`${to}?${query}${hash ? `#${hash}` : ''}`}
        className={className}
        {...rest}
      >
        {children}
      </a>
    );
  }
  return (
    <Link
      to={to}
      search={search as never}
      hash={hash}
      className={className}
      {...rest}
    >
      {children}
    </Link>
  );
}

export const TEXT_LINK_CLASS = cx(
  'rounded-xs text-accent-text underline underline-offset-2 hover:text-text',
  'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2',
);
