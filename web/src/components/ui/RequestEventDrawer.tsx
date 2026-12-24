import { ChevronDown, ChevronUp, ListFilter } from 'lucide-react';
import { type ReactNode, useEffect, useRef } from 'react';
import { eventTime, isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import {
  displayedSession,
  logicalSessionScope,
} from '../../lib/harnessIdentity';
import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import { mediaUnitRows } from '../../lib/mediaUsage';
import { type Numbers, useNumbers } from '../../lib/numbers';
import type { ProviderFamily } from '../../lib/providers';
import { useRequestEventDetail } from '../../lib/queries';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import {
  explainErrorCode,
  PRINCIPAL_LIMITS_ANCHOR,
  PRINCIPAL_ROUTER_ANCHOR,
} from '../../lib/requestErrorCodes';
import type { UpstreamState } from '../../lib/upstreamState';
import { useCopyButton } from '../../lib/useCopyButton';
import { Inspector, InspectorGroup } from '../kit/Inspector';
import { knownCost } from './CostCell';
import { HelpIcon } from './HelpIcon';
import {
  computeLatencyAttribution,
  RESPONSE_BODY_LABEL,
} from './latency/computeStageGroups';
import { LatencyTimeline } from './latency/LatencyTimeline';
import { PermissionState } from './PermissionState';
import { ProviderLogo } from './ProviderLogo';
import {
  Button,
  buttonClassName,
  cx,
  EmptyState,
  IconButton,
  Skeleton,
} from './primitives';
import {
  AppLink,
  type AppLinkTarget,
  ClientFacts,
  clientSummary,
  Fact,
  FactList,
  IdentifierFacts,
  RoutingFacts,
  TEXT_LINK_CLASS,
} from './RequestEventIdentity';
import type { OnRequestFilter, RequestFilterField } from './RequestEventsTable';
import {
  clientLeft,
  eventIdentity,
  hasProviderError,
  isProviderFailure,
  promptTokens,
  providerForEvent,
  providerName,
  RESULT_TONE_CLASS,
  type RequestResult,
  requestResult,
  sessionFilterOf,
  tookMs,
} from './requestResult';
import { SessionChip } from './SessionChip';
import { UpstreamType } from './UpstreamType';
import { CostBreakdown, TokenBreakdown } from './usage/UsageBreakdown';

/** Minutes either side of a request that "Show around" offers. */
const ANCHOR_MINUTES = [1, 5, 30] as const;

export interface RequestEventInspectorProps {
  event: RequestEventWithPhase | null;
  principalName: string | null;
  onClose: () => void;
  /** Up and Down, and the two buttons, move between the listed requests. */
  onStep?: (direction: 1 | -1) => void;
  canStep?: { previous: boolean; next: boolean };
  returnFocus?: () => HTMLElement | null | undefined;
  providerByUpstream?: ReadonlyMap<string, ProviderFamily>;
  providerScope?: ProviderFamily;
  /** Filters the page in place; without it the filters link to Logs. */
  onFilter?: OnRequestFilter;
  /** Narrows the page to the minutes around the request. */
  onAnchorRange?: (tsMs: number, radiusSecs: number) => void;
  /** The request was opened by ID and the list does not contain it. */
  outsideFilter?: boolean;
  /** Set while a request opened by ID has no event yet. */
  lookup?: {
    id: string;
    state: 'loading' | 'missing' | 'denied' | 'failed';
  } | null;
  onRetryLookup?: () => void;
  /** Never dock beside the feed, for feeds that share a page. */
  alwaysDrawer?: boolean;
  /** The feed; a function learns whether the inspector is docked beside it. */
  children?: ReactNode | ((docked: boolean) => ReactNode);
}

/**
 * A feed with the inspector of its open request: the outcome and what to do
 * about it first, then who, where and how much, then collapsed groups that
 * each show their value while closed.
 */
export function RequestEventInspector({
  event,
  principalName,
  onClose,
  onStep,
  canStep,
  returnFocus,
  providerByUpstream,
  providerScope,
  onFilter,
  onAnchorRange,
  outsideFilter = false,
  lookup = null,
  onRetryLookup,
  alwaysDrawer = false,
  children,
}: RequestEventInspectorProps) {
  // Stepping moves the selection from here, so the list follows it.
  const steppedRef = useRef(false);
  const shownId = event ? eventIdentity(event) : null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: runs once the stepped-to request is the shown one.
  useEffect(() => {
    if (!steppedRef.current) return;
    steppedRef.current = false;
    returnFocus?.()?.scrollIntoView({ block: 'nearest' });
  }, [shownId]);
  const step =
    onStep &&
    ((direction: 1 | -1) => {
      steppedRef.current = true;
      onStep(direction);
    });
  const provider = event
    ? providerForEvent(event, providerByUpstream, providerScope)
    : null;
  const result = event ? requestResult(event, provider) : null;
  return (
    <Inspector
      open={event != null || lookup != null}
      onClose={onClose}
      ariaLabel="Request details"
      title={
        result ? (
          <span className={RESULT_TONE_CLASS[result.tone]}>{result.label}</span>
        ) : (
          'Request'
        )
      }
      meta={result?.code}
      onStep={step}
      returnFocus={returnFocus}
      minMain={alwaysDrawer ? Number.POSITIVE_INFINITY : undefined}
      content={
        event && result ? (
          <RequestDetail
            event={event}
            result={result}
            provider={provider}
            principalName={principalName}
            onStep={step}
            canStep={canStep}
            onFilter={onFilter}
            onAnchorRange={onAnchorRange}
            outsideFilter={outsideFilter}
          />
        ) : lookup ? (
          <RequestLookup {...lookup} onRetry={onRetryLookup} />
        ) : null
      }
    >
      {children}
    </Inspector>
  );
}

function RequestLookup({
  id,
  state,
  onRetry,
}: NonNullable<RequestEventInspectorProps['lookup']> & {
  onRetry?: () => void;
}) {
  if (state === 'failed') {
    return (
      <EmptyState
        title="This request could not be loaded"
        action={<Button onClick={onRetry}>Retry</Button>}
      />
    );
  }
  if (state === 'denied') return <PermissionState headingLevel={3} />;
  if (state === 'missing') {
    return (
      <EmptyState
        title="No request with this ID"
        description={
          <>
            <span className="font-mono text-data [overflow-wrap:anywhere]">
              {id}
            </span>{' '}
            is not recorded. Check the ID; old requests are removed after the
            retention period.
          </>
        }
      />
    );
  }
  return (
    <div role="status" aria-label="Loading request" className="space-y-3 py-2">
      <Skeleton className="h-5 w-4/5" />
      <Skeleton className="h-5 w-3/5" />
      <Skeleton className="mt-6 h-40 w-full" />
    </div>
  );
}

const lowerFirst = (text: string) =>
  text.charAt(0).toLowerCase() + text.slice(1);

/** What happened, using only what the event records, and what to do next. */
function verdictText({
  event,
  result,
  who,
  principal,
  state,
  numbers: n,
}: {
  event: RequestEventWithPhase;
  result: RequestResult;
  who: string;
  principal: string;
  state: UpstreamState | undefined;
  numbers: Numbers;
}): string[] {
  const took = n.latency(tookMs(event));
  const upstream = event.upstream_name ?? who;
  switch (result.kind) {
    // The title, the upstream and the time stand right beside this text.
    case 'progress':
    case 'ok':
      return [];
    case 'cancelled':
      return [
        (event._phase === 'final' &&
          clientLeft(event) &&
          event.upstream_error_message) ||
          `The client closed the connection after ${took}.`,
      ];
    case 'rate-limited': {
      const closest = state?.closest;
      const reading =
        closest?.usedPct != null && closest.observedAt != null
          ? `${upstream} last read ${n.percent(closest.usedPct)} of its ${lowerFirst(closest.name.full)} at ${n.momentLabel(closest.observedAt)}.`
          : `No limit reading for ${upstream}.`;
      return [reading];
    }
    case 'overloaded':
      return ['Retry; if it repeats, check the provider’s status page.'];
    case 'cap':
      return [
        `Refused by a cap on ${principal}, not by the provider.`,
        'Wait for the cap’s window to reset, or raise the cap.',
      ];
    case 'error': {
      if (event._phase !== 'final') return [];
      if (isProviderFailure(event)) return [];
      if (!event.error_code) {
        return [`The request ended with HTTP ${event.status} after ${took}.`];
      }
      const { summary, nextStep } = explainErrorCode(
        event.error_code,
        event.status,
      );
      return [summary, nextStep].filter((text) => text != null);
    }
  }
}

/** Whether the upstream's sign-in or endpoint, not its usage, needs a look. */
function needsConnection(
  event: RequestEventWithPhase,
  result: RequestResult,
): boolean {
  return (
    (event._phase === 'final' &&
      (event.error_code === 'signer_failed' ||
        event.error_code === 'upstream_dispatch_failed')) ||
    result.short === 'Sign-in rejected'
  );
}

function fixLink(
  event: RequestEventWithPhase,
  result: RequestResult,
): { label: string; target: AppLinkTarget } | null {
  if (result.fix === 'principal-caps' || result.fix === 'principal-routing') {
    if (!event.principal_id) return null;
    const caps = result.fix === 'principal-caps';
    return {
      label: caps ? 'Open principal caps' : 'Open principal routing',
      target: {
        to: '/principals',
        search: { selectedId: event.principal_id, view: 'policy' },
        hash: caps ? PRINCIPAL_LIMITS_ANCHOR : PRINCIPAL_ROUTER_ANCHOR,
      },
    };
  }
  const providerSide =
    result.fix === 'upstream' || result.kind === 'rate-limited';
  if (!providerSide || !event.upstream_id) return null;
  return {
    label:
      result.kind === 'rate-limited' ? 'Open upstream limits' : 'Open upstream',
    target: {
      to: '/upstreams',
      search: {
        selectedId: event.upstream_id,
        ...(needsConnection(event, result) && { view: 'setup' as const }),
      },
    },
  };
}

/** The dominant share of the time in words: "all of it waiting for OpenAI". */
function tookNote(event: RequestEventWithPhase, who: string): string | null {
  if (event._phase !== 'final') return null;
  const { totalMs, responsibilities } = computeLatencyAttribution(event);
  if (totalMs <= 0 || responsibilities.length === 0) return null;
  const top = responsibilities.reduce((max, group) =>
    group.valueMs > max.valueMs ? group : max,
  );
  const recorded = responsibilities.reduce(
    (sum, group) => sum + group.valueMs,
    0,
  );
  // Parts that add up to more than the whole overlap, so no share is true.
  if (recorded > totalMs * 1.03) return null;
  const share = top.valueMs / totalMs;
  const where = {
    downstream: 'waiting for the client',
    'cc-lb': 'inside cc-lb',
    'upstream-net': `connecting to ${who}`,
    'upstream-wait': `waiting for ${who}`,
    'live-session': 'in the open session',
    renewal: 'one renewal cycle',
    unattributed:
      top.label === RESPONSE_BODY_LABEL ? 'receiving the response' : null,
  }[top.key];
  if (!where || share < 0.5) return null;
  if (share >= 0.97) return `all of it ${where}`;
  return `${Math.floor(share * 100)}% of it ${where}`;
}

function FilterAction({
  field,
  value,
  label,
  onFilter,
}: {
  field: RequestFilterField;
  value: string;
  label: string;
  onFilter?: OnRequestFilter;
}) {
  const name = `Filter by ${label}`;
  if (onFilter) {
    return (
      <IconButton
        label={name}
        title={name}
        className="-my-1.5 max-lg:-my-3"
        onClick={() => onFilter(field, value, label)}
      >
        <ListFilter aria-hidden="true" strokeWidth={1.75} />
      </IconButton>
    );
  }
  return (
    <AppLink
      target={{ to: '/logs', search: { [field]: value } }}
      aria-label={`${name} in Logs`}
      title={`${name} in Logs`}
      className={cx(
        buttonClassName('ghost'),
        '-my-1.5 w-8 px-0! max-lg:-my-3 max-lg:w-11',
      )}
    >
      <ListFilter aria-hidden="true" strokeWidth={1.75} />
    </AppLink>
  );
}

/**
 * The full event behind a list row. Lists carry only what they show, so the
 * single-item endpoint supplies the rest. Fields already on screen stay until
 * it answers, and never carry over to another request.
 */
function useFullEvent(event: RequestEventWithPhase) {
  const canReadDetail = useOrdinaryPermission()('request_events:get');
  const isPartial = event._phase === 'partial';
  const key = `${eventIdentity(event)}:${event.ts_ms ?? event.ts ?? 'unknown'}`;
  const lastKnown = useRef<{
    key: string;
    event: RequestEventWithPhase;
  } | null>(null);
  const detailId =
    isPartial || !canReadDetail ? null : eventIdentity(event) || null;
  const detail = useRequestEventDetail(detailId);
  const denied = !canReadDetail || isPermissionDenied(detail.error);

  const previous =
    !denied && lastKnown.current?.key === key ? lastKnown.current.event : null;
  const listed = previous
    ? ({ ...previous, ...event } as RequestEventWithPhase)
    : event;
  const full =
    !denied && detail.data
      ? ({
          ...listed,
          ...detail.data,
          _phase: 'final',
        } as RequestEventWithPhase)
      : listed;
  lastKnown.current = denied ? null : { key, event: full };
  return {
    event: full,
    denied,
    pending: Boolean(detailId) && detail.isPending,
    failed: !denied && detail.isError ? detail.refetch : null,
  };
}

function serverToolName(tool: string): string {
  const name = tool
    .replace(/^SERVER_SIDE_TOOL_/i, '')
    .replaceAll('_', ' ')
    .trim()
    .toLowerCase();
  if (!name) return tool;
  if (name === 'mcp') return 'MCP';
  return name.charAt(0).toUpperCase() + name.slice(1);
}

function RequestDetail({
  event: listed,
  result,
  provider,
  principalName,
  onStep,
  canStep,
  onFilter,
  onAnchorRange,
  outsideFilter,
}: {
  event: RequestEventWithPhase;
  result: RequestResult;
  provider: ProviderFamily | null;
  principalName: string | null;
  onStep?: (direction: 1 | -1) => void;
  canStep?: { previous: boolean; next: boolean };
  onFilter?: OnRequestFilter;
  onAnchorRange?: (tsMs: number, radiusSecs: number) => void;
  outsideFilter: boolean;
}) {
  const n = useNumbers();
  const { copied, copy } = useCopyButton();
  const { byId } = useUpstreamStates();
  const { event, denied, pending, failed } = useFullEvent(listed);
  const isPartial = event._phase === 'partial';
  const who = provider ? providerName(provider) : 'The upstream';
  const principal = principalName ?? event.principal_id ?? null;
  const at = eventTime(event);
  const atSecs = at == null ? null : at.getTime() / 1000;
  const took = tookMs(event);
  const note = tookNote(event, provider ? who : 'the upstream');
  const fix = fixLink(event, result);
  const sentences = verdictText({
    event,
    result,
    who,
    principal: principal ?? 'this principal',
    state: event.upstream_id ? byId.get(event.upstream_id) : undefined,
    numbers: n,
  });
  const session = displayedSession(event);
  const sessionFilter = sessionFilterOf(event);
  const tokens = promptTokens(event);
  const hasTokens = tokens.prompt + tokens.output > 0;
  const tools = Object.entries(event.server_side_tool_usage ?? {}).filter(
    ([, count]) => Number.isFinite(count) && count > 0,
  );
  const mediaUnits = mediaUnitRows(event.media_usage);
  const delegated = event.media_usage?.delegated === true;
  const hasMedia = mediaUnits.length > 0 || delegated;
  const cost = knownCost(event);
  const bodySizes =
    event._phase === 'final'
      ? [
          ...(event.request_body_bytes == null
            ? []
            : [`Request body ${n.bytesHuman(event.request_body_bytes)}`]),
          ...(event.body_bytes == null
            ? []
            : [`response body ${n.bytesHuman(event.body_bytes)}`]),
        ]
      : [];
  const errorCode = event._phase === 'final' ? event.error_code : null;

  return (
    <>
      {sentences.length > 0 || outsideFilter ? (
        <div className="mb-3 space-y-2">
          {sentences.map((sentence, index) => (
            <p
              key={sentence}
              className={cx(
                'm-0 text-body [overflow-wrap:anywhere]',
                index === 0 ? 'text-text' : 'text-text-muted',
              )}
            >
              {sentence}
            </p>
          ))}
          {outsideFilter ? (
            <p className="m-0 text-body-sm text-warn-text">
              Outside the current filter, so the list does not show it.
            </p>
          ) : null}
        </div>
      ) : null}

      <div className="flex flex-wrap items-center gap-1">
        {fix ? (
          <AppLink
            target={fix.target}
            className={cx(
              buttonClassName(result.tone === 'bad' ? 'primary' : 'secondary'),
              'mr-1',
            )}
          >
            {fix.label}
          </AppLink>
        ) : null}
        <Button
          variant={fix ? 'ghost' : 'secondary'}
          onClick={() =>
            void copy(
              `${window.location.origin}/logs?request=${encodeURIComponent(eventIdentity(event))}`,
              'Link',
            )
          }
        >
          {copied ? 'Copied' : 'Copy link'}
        </Button>
        {onStep ? (
          <span className="ml-auto flex">
            <IconButton
              label="Previous request in the list"
              title="Previous request (Up)"
              disabled={!canStep?.previous}
              onClick={() => onStep(-1)}
            >
              <ChevronUp aria-hidden="true" strokeWidth={1.75} />
            </IconButton>
            <IconButton
              label="Next request in the list"
              title="Next request (Down)"
              disabled={!canStep?.next}
              onClick={() => onStep(1)}
            >
              <ChevronDown aria-hidden="true" strokeWidth={1.75} />
            </IconButton>
          </span>
        ) : null}
      </div>

      <div className="mt-4 border-b border-subtle pb-4">
        <FactList>
          <Fact label="Principal">
            <Entity
              name={principal}
              none="No principal"
              link={
                event.principal_id
                  ? {
                      to: '/principals',
                      search: { selectedId: event.principal_id },
                    }
                  : null
              }
              action={
                event.principal_id ? (
                  <FilterAction
                    field="principal_id"
                    value={event.principal_id}
                    label={principal ?? event.principal_id}
                    onFilter={onFilter}
                  />
                ) : null
              }
            />
          </Fact>
          <Fact label="Upstream">
            <Entity
              name={event.upstream_name ?? event.upstream_id ?? null}
              none="No upstream"
              detail={
                event.upstream_id ? (
                  <UpstreamType upstream={event.upstream_id} />
                ) : null
              }
              link={
                event.upstream_id
                  ? {
                      to: '/upstreams',
                      search: { selectedId: event.upstream_id },
                    }
                  : null
              }
              action={
                event.upstream_id ? (
                  <FilterAction
                    field="upstream_id"
                    value={event.upstream_id}
                    label={event.upstream_name ?? event.upstream_id}
                    onFilter={onFilter}
                  />
                ) : null
              }
            />
          </Fact>
          <Fact label="Model">
            <Entity
              name={
                event.model ? (
                  <span className="inline-flex items-center gap-2 font-mono text-data">
                    {provider ? (
                      <ProviderLogo
                        provider={provider}
                        size={14}
                        className="shrink-0 text-text-muted"
                      />
                    ) : null}
                    {event.model}
                  </span>
                ) : null
              }
              none="No model"
              action={
                event.model ? (
                  <FilterAction
                    field="model"
                    value={event.model}
                    label={event.model}
                    onFilter={onFilter}
                  />
                ) : null
              }
            />
          </Fact>
          <Fact label="Session">
            <Entity
              name={
                session ? (
                  <SessionChip
                    sessionId={session}
                    colorKey={logicalSessionScope(event)?.key}
                  />
                ) : null
              }
              none="Not recorded"
              action={
                sessionFilter ? (
                  <FilterAction
                    {...sessionFilter}
                    label="this session"
                    onFilter={onFilter}
                  />
                ) : null
              }
            />
          </Fact>
          {event.thread_id && event.thread_id !== session ? (
            <Fact label="Thread">
              <Entity
                name={<SessionChip sessionId={event.thread_id} />}
                none="Not recorded"
                action={
                  <FilterAction
                    field="session"
                    value={event.thread_id}
                    label="this thread"
                    onFilter={onFilter}
                  />
                }
              />
            </Fact>
          ) : null}
          <Fact label="Time">
            {atSecs == null ? (
              'Not recorded'
            ) : (
              <>
                {n.dayLabel(atSecs)}, {n.clockTime(atSecs, { seconds: true })}{' '}
                <span className="text-text-faint">
                  ({n.ago(Math.max(0, Date.now() / 1000 - atSecs))})
                </span>
                {onAnchorRange ? (
                  <span className="mt-0.5 -ml-1.5 flex flex-wrap items-center">
                    {ANCHOR_MINUTES.map((minutes) => (
                      <Button
                        key={minutes}
                        variant="ghost"
                        size="sm"
                        className="px-1.5!"
                        aria-label={`Show ${minutes} min before and after this request`}
                        onClick={() =>
                          onAnchorRange(atSecs * 1000, minutes * 60)
                        }
                      >
                        {minutes === 1 ? 'Show ±1' : `±${minutes}`}
                        {minutes === 30 ? ' min' : ''}
                      </Button>
                    ))}
                  </span>
                ) : null}
              </>
            )}
          </Fact>
          <Fact label="Took">
            {took == null ? 'Not recorded' : n.latency(took)}
            {isPartial && took != null ? ' so far' : null}
            {note ? <span className="text-text-muted">, {note}</span> : null}
          </Fact>
          {event.first_meaningful_output_ms != null ? (
            <Fact label="First response">
              <span className="inline-flex items-center gap-1">
                {n.latency(event.first_meaningful_output_ms)}
                <HelpIcon
                  label="About first response"
                  text="From the first input to the first text, speech or transcript. Setup frames do not count."
                />
              </span>
            </Fact>
          ) : null}
          <Fact label={isPartial ? 'Estimated cost' : 'Cost'}>
            {cost === null ? (
              isPartial ? (
                'Not known yet'
              ) : (
                'Not recorded'
              )
            ) : cost.partial ? (
              <>
                +{n.requestCost(cost.micros)}
                <span className="text-text-muted">, partly priced</span>
              </>
            ) : (
              n.requestCost(cost.micros)
            )}
          </Fact>
          {errorCode && !hasProviderError(event) ? (
            <Fact label="Error code">
              <span
                className="font-mono text-data [overflow-wrap:anywhere]"
                data-testid="request-error-code"
              >
                {errorCode}
              </span>
            </Fact>
          ) : null}
        </FactList>
      </div>

      {event._phase === 'final' && hasProviderError(event) ? (
        <InspectorGroup
          title={`What ${provider ? who : 'the upstream'} said`}
          summary={event.upstream_error_type ?? event.upstream_error_code}
          defaultOpen
        >
          <div className="space-y-2">
            {event.upstream_error_message ? (
              <p className="m-0 whitespace-pre-wrap text-body text-text select-text [overflow-wrap:anywhere]">
                {event.upstream_error_message}
              </p>
            ) : (
              <p className="m-0 text-text-muted">No message was recorded.</p>
            )}
            <p className="m-0 font-mono text-data text-text-faint [overflow-wrap:anywhere]">
              {[
                ...new Set(
                  [
                    event.upstream_error_type,
                    event.upstream_error_code,
                    errorCode,
                  ].filter(Boolean),
                ),
              ].join(', ')}
            </p>
          </div>
        </InspectorGroup>
      ) : null}

      <InspectorGroup
        title="Timing"
        summary={
          took == null
            ? 'Not recorded'
            : isPartial
              ? 'Still running'
              : `cc-lb added ${n.latency(computeLatencyAttribution(event).ccLbMs)}`
        }
      >
        {bodySizes.length > 0 ? (
          <p className="m-0 mb-3 text-body-sm text-text-muted">
            {bodySizes.join(', ')}
          </p>
        ) : null}
        <LatencyTimeline
          event={event}
          isPartial={isPartial}
          isLoading={pending && !(took != null && took > 0)}
        />
      </InspectorGroup>

      <InspectorGroup
        title="Tokens and cost"
        summary={
          hasTokens
            ? [
                `${n.compact(tokens.prompt)} in`,
                `${n.compact(tokens.output)} out`,
                ...(tokens.cached == null
                  ? []
                  : [`${n.share(tokens.cached)} cached`]),
              ].join(', ')
            : mediaUnits.length > 0
              ? mediaUnits
                  .map((unit) => `${unit.label} ${unit.formatted}`)
                  .join(', ')
              : 'No token usage'
        }
      >
        <div className="space-y-6">
          {hasTokens || !hasMedia ? <TokenBreakdown event={event} /> : null}
          <CostBreakdown event={event} />
          {hasMedia ? (
            <div data-testid="media-usage">
              <h4 className="m-0 mb-2 text-body font-medium text-text">
                Billed units
              </h4>
              <FactList>
                {mediaUnits.map((unit) => (
                  <Fact key={unit.key} label={unit.label}>
                    <span className="tabular-nums">{unit.formatted}</span>
                  </Fact>
                ))}
                {delegated ? (
                  <Fact label="Delegated model usage">Not reported</Fact>
                ) : null}
              </FactList>
            </div>
          ) : null}
          {tools.length > 0 ? (
            <div data-testid="server-side-tool-usage">
              <h4 className="m-0 mb-2 text-body font-medium text-text">
                Server tools
              </h4>
              <FactList>
                {tools.map(([tool, count]) => (
                  <Fact key={tool} label={serverToolName(tool)}>
                    <span className="tabular-nums">{n.exact(count)}</span>
                  </Fact>
                ))}
              </FactList>
            </div>
          ) : null}
        </div>
      </InspectorGroup>

      <InspectorGroup title="Client" summary={clientSummary(event)}>
        <ClientFacts event={event} />
      </InspectorGroup>

      <InspectorGroup
        title="Routing"
        summary={
          event._phase === 'final' && event.route_ms != null
            ? `Chosen in ${n.latency(event.route_ms)}`
            : 'Not recorded'
        }
      >
        <RoutingFacts event={event} />
      </InspectorGroup>

      <InspectorGroup
        title="Identifiers"
        summary={
          <span className="font-mono text-data">
            {event.request_id.length > 13
              ? `${event.request_id.slice(0, 8)}…${event.request_id.slice(-4)}`
              : event.request_id}
          </span>
        }
      >
        <IdentifierFacts event={event} isDetailPending={pending} />
      </InspectorGroup>

      {denied ? (
        <div className="mt-4">
          <PermissionState headingLevel={3} />
        </div>
      ) : failed ? (
        <div className="mt-4 flex flex-wrap items-center gap-2 text-body text-danger-text">
          The full request could not be loaded.
          <Button onClick={() => void failed()}>Retry</Button>
        </div>
      ) : null}
    </>
  );
}

function Entity({
  name,
  none,
  link,
  detail,
  action,
}: {
  name: ReactNode;
  none: string;
  link?: AppLinkTarget | null;
  /** What the named thing is, under its name. */
  detail?: ReactNode;
  action: ReactNode;
}) {
  if (name == null) return <span className="text-text-faint">{none}</span>;
  return (
    <span className="flex min-w-0 items-start gap-1">
      <span className="min-w-0 flex-1">
        {link ? (
          <AppLink target={link} className={TEXT_LINK_CLASS}>
            {name}
          </AppLink>
        ) : (
          name
        )}
        {detail}
      </span>
      {action}
    </span>
  );
}
