import { Link, useRouter } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Copy } from 'lucide-react';
import type { ReactNode } from 'react';
import { eventTime } from '../../lib/api';
import {
  getRequestOutcome,
  httpStatusTextClass,
  protocolLabel,
  type RequestOutcome,
  requestOutcomeTone,
  resolveRequestProtocol,
} from '../../lib/format';
import {
  effectiveObservedKind,
  harnessDetectionLabel,
  harnessLabel,
  identifiedHarness,
  logicalSessionScope,
} from '../../lib/harnessIdentity';
import { formatAbsolute, useLocale, useTimezone } from '../../lib/locale';
import { AUDIO_ACTIVITY_LABELS } from '../../lib/logRows';
import type { ProviderFamily } from '../../lib/providers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import {
  reasoningBadgeText,
  serviceTierBadgeText,
} from '../../lib/reasoningTier';
import {
  type ErrorCodeTarget,
  explainErrorCode,
  PRINCIPAL_LIMITS_ANCHOR,
  PRINCIPAL_ROUTER_ANCHOR,
} from '../../lib/requestErrorCodes';
import { useCopyButton } from '../../lib/useCopyButton';
import { HarnessLogo } from './HarnessLogo';
import { ProviderLogo } from './ProviderLogo';
import { Badge, cx, Hint, Skeleton, Spinner } from './primitives';
import { RelativeTime } from './RelativeTime';
import { RequestKindBadge } from './RequestKindBadge';
import { SessionChip } from './SessionChip';

const DASH = '—';

/**
 * A 12px copy glyph whose padding is pulled back by a matching negative
 * margin, so the hit area grows without moving the row: 24px on desktop,
 * 40px tall on phones (touch).
 */
export const COPY_BUTTON_CLASS =
  'shrink-0 -m-1.5 p-1.5 max-md:-my-3.5 max-md:py-3.5 rounded-sm text-text-faint hover:text-text focus-visible:outline-2 focus-visible:outline-accent';

const PRINCIPAL_KIND_LABEL: Record<string, string> = {
  human: 'Human',
  machine: 'Machine',
  admin: 'Admin',
  api_key: 'API key',
  o_auth_subject: 'OAuth subject',
  oauth_subject: 'OAuth subject',
  internal_key: 'Internal key',
};

/** Sentence-case label for a server enum value; unknown values keep their words. */
function enumLabel(value: string, labels?: Record<string, string>): string {
  const known = labels?.[value];
  if (known) return known;
  const words = value.replaceAll('_', ' ');
  return words.charAt(0).toUpperCase() + words.slice(1);
}

export function RequestOutcomeBadge({ outcome }: { outcome: RequestOutcome }) {
  if (outcome.type === 'partial') {
    return (
      <span className="inline-flex items-center gap-1.5 text-text-faint min-w-0 whitespace-normal text-right break-words">
        <span aria-hidden="true" className="flex shrink-0">
          <Spinner className="size-3 text-text-faint motion-reduce:animate-none" />
        </span>
        <span className="min-w-0 break-words">In progress</span>
      </span>
    );
  }
  if (outcome.type === 'client_disconnected') {
    return (
      <Badge
        tone="warn"
        className="min-w-0 whitespace-normal text-right break-words"
      >
        Client disconnected
      </Badge>
    );
  }
  if (outcome.type === 'ws_completed') {
    return (
      <Badge
        tone="ok"
        className="min-w-0 whitespace-normal text-right break-words"
      >
        Completed
      </Badge>
    );
  }
  if (outcome.type === 'semantic_error') {
    return (
      <Badge
        tone="danger"
        className="min-w-0 whitespace-normal text-right break-words"
      >
        {outcome.label}
      </Badge>
    );
  }
  return (
    <Badge
      tone={requestOutcomeTone(outcome)}
      className="min-w-0 whitespace-normal text-right break-words"
    >
      {outcome.status}
    </Badge>
  );
}

/** Absolute time in the configured timezone, with the relative age under it. */
function AbsoluteTime({ ts }: { ts: Date | null }) {
  const { effective: locale } = useLocale();
  const { effective: timezone } = useTimezone();
  if (ts == null) return <span className="text-text-faint">{DASH}</span>;
  return (
    <span className="flex flex-col items-end min-w-0">
      <span className="tabular-nums break-all">
        {formatAbsolute(ts, locale, timezone)}
      </span>
      <RelativeTime ts={ts} className="text-caption text-text-faint" />
    </span>
  );
}

export function RequestEventIdentity({
  event,
  principalLabel,
  isPartial,
  isDetailPending = false,
  provider,
}: {
  event: RequestEventWithPhase;
  principalLabel: string;
  isPartial: boolean;
  isDetailPending?: boolean;
  provider?: ProviderFamily;
}) {
  const { copy } = useCopyButton();
  const protocol = resolveRequestProtocol(event);
  const outcome = getRequestOutcome(
    isPartial,
    event._phase === 'final' ? event.status : 0,
    event._phase === 'final' ? event.error_code : undefined,
    event._phase === 'final' ? event.upstream_error_type : undefined,
    protocol,
  );
  const reasoningText = reasoningBadgeText(
    event.reasoning_effort,
    event.thinking_budget_tokens,
    event.thinking_tokens,
    event.thinking_level,
  );
  const serviceTier = serviceTierBadgeText(event.service_tier);
  const identity = event.harness_identity;
  const harness = identifiedHarness(event);
  const requestKind = effectiveObservedKind(event);
  const scope = logicalSessionScope(event);
  const distinctObservedSession =
    event.observed_session_id &&
    event.observed_session_id !== event.thread_id &&
    event.observed_session_id !== identity?.session_id &&
    event.observed_session_id !== identity?.thread_id &&
    event.observed_session_id !== identity?.api_session_id;
  const idRow = (label: string, id: string, colorKey?: string) => (
    <KvRow
      label={label}
      value={
        <span className="flex items-center gap-1 justify-end flex-wrap min-w-0">
          <SessionChip sessionId={id} colorKey={colorKey} />
          <SdkButton
            type="button"
            aria-label={`Copy ${label.toLowerCase()} id`}
            className={COPY_BUTTON_CLASS}
            onClick={() => void copy(id, `${label} ID`)}
          >
            <Copy className="w-3 h-3" />
          </SdkButton>
        </span>
      }
    />
  );
  const sourceRow = (label: string, source: string) => (
    <KvRow
      label={label}
      value={
        <span className="font-mono text-data break-all min-w-0">{source}</span>
      }
    />
  );

  return (
    <DetailSection title="Identity">
      <div className="space-y-1.5">
        <KvRow
          label="Timestamp"
          value={<AbsoluteTime ts={eventTime(event)} />}
        />
        <KvRow
          label="Principal"
          value={
            <div className="flex min-h-5 items-center gap-2 justify-end flex-wrap min-w-0">
              <span
                className="break-all min-w-0"
                title={event.principal_id ?? ''}
              >
                {principalLabel}
              </span>
              {event.principal_kind ? (
                <Badge className="shrink-0">
                  {enumLabel(event.principal_kind, PRINCIPAL_KIND_LABEL)}
                </Badge>
              ) : isDetailPending ? (
                <Skeleton className="h-5 w-14 shrink-0" />
              ) : null}
            </div>
          }
        />
        <KvRow
          label="Key ID"
          value={
            event.key_id ? (
              <span className="flex items-center gap-1 justify-end flex-wrap min-w-0">
                <Hint label={event.key_id}>
                  <span className="font-mono text-data break-all cursor-help min-w-0">
                    {truncateMid(event.key_id, 16)}
                  </span>
                </Hint>
                <SdkButton
                  type="button"
                  aria-label="Copy key id"
                  className={COPY_BUTTON_CLASS}
                  onClick={() => void copy(event.key_id ?? '', 'Key ID')}
                >
                  <Copy className="w-3 h-3" />
                </SdkButton>
              </span>
            ) : isDetailPending ? (
              <Skeleton className="ml-auto h-3 w-24" />
            ) : (
              DASH
            )
          }
        />
        <KvRow
          label="Upstream"
          value={
            <span className="flex min-w-0 items-center justify-end gap-2 break-all">
              {provider != null ? (
                <ProviderLogo provider={provider} size={16} />
              ) : null}
              <span className="min-w-0 break-all">
                {event.upstream_name ?? DASH}
              </span>
            </span>
          }
        />
        {identity ? (
          <>
            <KvRow
              label="Harness"
              value={
                <span className="flex min-w-0 flex-wrap justify-end gap-x-1.5 break-all">
                  <span className="inline-flex items-center gap-1.5">
                    {harness && <HarnessLogo harness={harness} />}
                    {harness ? harnessLabel(harness) : DASH}
                  </span>
                  {identity.version ? <span>{identity.version}</span> : null}
                </span>
              }
            />
            <KvRow
              label="Detection"
              value={harnessDetectionLabel(identity.detection)}
            />
            {identity.source
              ? sourceRow('Harness source', identity.source)
              : null}
            {identity.session_id
              ? idRow('Logical session', identity.session_id, scope?.key)
              : null}
            {identity.session_role ? (
              <KvRow
                label="Session role"
                value={enumLabel(identity.session_role)}
              />
            ) : null}
            {identity.thread_id
              ? idRow('Harness thread', identity.thread_id)
              : null}
            {identity.parent_thread_id
              ? idRow('Parent harness thread', identity.parent_thread_id)
              : null}
            {identity.api_session_id
              ? idRow('API session', identity.api_session_id)
              : null}
            {event.thread_id ? idRow('Raw thread', event.thread_id) : null}
          </>
        ) : event.thread_id ? (
          idRow('Session', event.thread_id)
        ) : (
          <KvRow label="Session" value={DASH} />
        )}
        <KvRow
          label={
            identity?.kind == null ? 'Request kind' : 'Observed request kind'
          }
          value={<RequestKindBadge requestKind={requestKind} />}
        />
        {event.audio_activity != null ? (
          <KvRow
            label="Audio use"
            value={AUDIO_ACTIVITY_LABELS[event.audio_activity]}
          />
        ) : null}
        {identity?.kind_source
          ? sourceRow('Request kind source', identity.kind_source)
          : null}
        {identity?.kind != null &&
        event.request_kind &&
        event.request_kind !== requestKind ? (
          <KvRow
            label="Policy request kind"
            value={<RequestKindBadge requestKind={event.request_kind} />}
          />
        ) : null}
        {distinctObservedSession && event.observed_session_id
          ? idRow('Observed session', event.observed_session_id)
          : null}
        {event.session_id_source != null
          ? sourceRow('Session source', event.session_id_source)
          : null}
        {event.parent_session_id != null && (
          <KvRow
            label="Parent session"
            value={
              <span className="flex items-center gap-1 justify-end flex-wrap min-w-0">
                <SessionChip sessionId={event.parent_session_id} />
                <SdkButton
                  type="button"
                  aria-label="Copy parent session id"
                  className={COPY_BUTTON_CLASS}
                  onClick={() => {
                    void copy(
                      event.parent_session_id ?? '',
                      'Parent session ID',
                    );
                  }}
                >
                  <Copy className="w-3 h-3" />
                </SdkButton>
              </span>
            }
          />
        )}
        {event.claude_agent_id != null && (
          <KvRow
            label="Agent"
            value={
              <span className="flex items-center gap-1 justify-end flex-wrap min-w-0">
                <span className="font-mono text-data break-all min-w-0">
                  {event.claude_agent_id}
                </span>
                <SdkButton
                  type="button"
                  aria-label="Copy agent id"
                  className={COPY_BUTTON_CLASS}
                  onClick={() => {
                    void copy(event.claude_agent_id ?? '', 'Agent ID');
                  }}
                >
                  <Copy className="w-3 h-3" />
                </SdkButton>
              </span>
            }
          />
        )}
        {event.claude_parent_agent_id != null && (
          <KvRow
            label="Parent agent"
            value={
              <span className="flex items-center gap-1 justify-end flex-wrap min-w-0">
                <span className="font-mono text-data break-all min-w-0">
                  {event.claude_parent_agent_id}
                </span>
                <SdkButton
                  type="button"
                  aria-label="Copy parent agent id"
                  className={COPY_BUTTON_CLASS}
                  onClick={() => {
                    void copy(
                      event.claude_parent_agent_id ?? '',
                      'Parent agent ID',
                    );
                  }}
                >
                  <Copy className="w-3 h-3" />
                </SdkButton>
              </span>
            }
          />
        )}
        {event.client_app != null && (
          <KvRow
            label="Client app"
            value={<Badge tone="mono">{event.client_app}</Badge>}
          />
        )}
        <KvRow
          label="Model"
          value={
            <span className="font-mono text-data break-all min-w-0">
              {event.model ?? DASH}
            </span>
          }
        />
        {reasoningText != null && (
          <KvRow
            label="Reasoning"
            value={<span className="break-all min-w-0">{reasoningText}</span>}
          />
        )}
        {serviceTier != null && (
          <KvRow
            label="Service tier"
            value={<span className="break-all min-w-0">{serviceTier}</span>}
          />
        )}
        {protocol != null ? (
          <KvRow label="Protocol" value={protocolLabel(protocol)} />
        ) : null}
        <KvRow
          label="Status"
          value={<RequestOutcomeBadge outcome={outcome} />}
        />
        {outcome.type === 'client_disconnected' &&
        outcome.protocol !== 'websocket' ? (
          <KvRow
            label="Status code"
            value={
              <span
                className={cx(
                  'tabular-nums break-all min-w-0',
                  httpStatusTextClass(outcome.status),
                )}
              >
                {outcome.status}
              </span>
            }
          />
        ) : null}
        {outcome.type === 'semantic_error' &&
        outcome.protocol !== 'websocket' ? (
          <KvRow
            label="HTTP status"
            value={
              <span
                className={cx(
                  'tabular-nums break-all min-w-0',
                  httpStatusTextClass(outcome.status),
                )}
              >
                {outcome.status}
              </span>
            }
          />
        ) : null}
        {event._phase === 'final' && event.error_code ? (
          // Prose reads left-aligned on its own full-width row under the key.
          <div className="flex min-w-0 flex-col gap-1">
            <span className="text-text-muted">Error</span>
            <ErrorExplanation
              code={event.error_code}
              status={event.status}
              warn={outcome.type === 'client_disconnected'}
              principalId={event.principal_id ?? null}
              upstreamId={event.upstream_id ?? null}
            />
          </div>
        ) : null}
      </div>
    </DetailSection>
  );
}

const TARGET_LABEL: Record<ErrorCodeTarget, string> = {
  'principal-router': 'Open principal router',
  'principal-limits': 'Open principal limits',
  upstream: 'Open upstream',
};

function ErrorExplanation({
  code,
  status,
  warn,
  principalId,
  upstreamId,
}: {
  code: string;
  status: number | null;
  warn: boolean;
  principalId: string | null;
  upstreamId: string | null;
}) {
  const explanation = explainErrorCode(code, status);
  const target = explanation.target;
  const link =
    target === 'upstream'
      ? upstreamId
        ? { to: '/upstreams' as const, search: { selectedId: upstreamId } }
        : null
      : target && principalId
        ? {
            to: '/principals' as const,
            search: { selectedId: principalId },
            hash:
              target === 'principal-router'
                ? PRINCIPAL_ROUTER_ANCHOR
                : PRINCIPAL_LIMITS_ANCHOR,
          }
        : null;
  return (
    <span className="flex flex-col items-start gap-0.5 min-w-0 text-left">
      <span
        className={cx(
          'break-words min-w-0',
          warn ? 'text-warn-text' : 'text-danger-text',
        )}
      >
        {explanation.summary}
      </span>
      {explanation.nextStep ? (
        <span className="text-text-muted break-words min-w-0">
          {explanation.nextStep}
        </span>
      ) : null}
      {link && target ? (
        <ConfigLink {...link}>{TARGET_LABEL[target]}</ConfigLink>
      ) : null}
      <span
        className="font-mono text-data text-text-faint break-all min-w-0"
        data-testid="request-error-code"
      >
        {code}
      </span>
    </span>
  );
}

/**
 * In-app link that also renders outside a router (component tests mount the
 * drawer bare): falls back to a plain anchor with the same href.
 */
function ConfigLink({
  to,
  search,
  hash,
  children,
}: {
  to: '/upstreams' | '/principals';
  search: { selectedId: string };
  hash?: string;
  children: ReactNode;
}) {
  const router = useRouter({ warn: false });
  const className =
    'text-text underline decoration-border-strong underline-offset-2 hover:decoration-accent focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 rounded-sm';
  if (!router) {
    const href = `${to}?selectedId=${encodeURIComponent(search.selectedId)}${hash ? `#${hash}` : ''}`;
    return (
      <a href={href} className={className}>
        {children}
      </a>
    );
  }
  return (
    <Link to={to} search={search} hash={hash} className={className}>
      {children}
    </Link>
  );
}

export function DetailSection({
  title,
  children,
}: {
  title: string;
  children: ReactNode;
}) {
  return (
    <div className="min-w-0">
      <h3 className="text-title-card text-text mb-3 truncate">{title}</h3>
      {children}
    </div>
  );
}

export function KvRow({ label, value }: { label: string; value: ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-3 min-h-5 min-w-0">
      <span className="text-text-muted shrink-0">{label}</span>
      <div className="text-right flex-1 min-w-0 break-words">{value}</div>
    </div>
  );
}

function truncateMid(s: string, max: number): string {
  if (s.length <= max) return s;
  const half = Math.floor((max - 1) / 2);
  return `${s.slice(0, half)}…${s.slice(-half)}`;
}
