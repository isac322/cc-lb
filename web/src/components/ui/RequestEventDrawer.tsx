import { Link } from '@tanstack/react-router';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { Copy } from 'lucide-react';
import { useRef } from 'react';
import { type ApiKeyProvider, isPermissionDenied } from '../../lib/api';
import { useOrdinaryPermission } from '../../lib/authSession';
import { fmtBytes, fmtMs, fmtN } from '../../lib/format';
import { effectiveRequestEventKind } from '../../lib/logRows';
import { mediaUnitRows } from '../../lib/mediaUsage';
import {
  inferProviderFromModel,
  type ProviderFamily,
} from '../../lib/providers';
import { useRequestEventDetail } from '../../lib/queries';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { useCopyButton } from '../../lib/useCopyButton';
import { HelpIcon } from './HelpIcon';
import { LatencyTimeline } from './latency/LatencyTimeline';
import { PermissionState } from './PermissionState';
import { Badge, Drawer, Skeleton } from './primitives';
import {
  COPY_BUTTON_CLASS,
  DetailSection,
  KvRow,
  RequestEventIdentity,
} from './RequestEventIdentity';
import { CostBreakdown, TokenBreakdown } from './usage/UsageBreakdown';

const DASH = '—';

function formatServerSideToolName(tool: string): string {
  const normalized = tool
    .replace(/^SERVER_SIDE_TOOL_/i, '')
    .replaceAll('_', ' ')
    .trim()
    .toLowerCase();
  if (!normalized) return tool;
  if (normalized === 'mcp') return 'MCP';
  if (normalized === 'x search') return 'X search';
  return normalized.charAt(0).toUpperCase() + normalized.slice(1);
}

export function RequestEventDrawer({
  event,
  principalName,
  onClose,
  providerByUpstream,
  providerScope,
}: {
  event: RequestEventWithPhase | null;
  principalName: string | null;
  onClose: () => void;
  providerByUpstream?: ReadonlyMap<string, ProviderFamily>;
  providerScope?: ProviderFamily;
}) {
  return (
    <Drawer
      open={!!event}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title="Request detail"
      width="lg"
    >
      {event ? (
        <RequestDetail
          event={event}
          principalName={principalName}
          providerByUpstream={providerByUpstream}
          providerScope={providerScope}
        />
      ) : null}
    </Drawer>
  );
}

function RequestDetail({
  event,
  principalName,
  providerByUpstream,
  providerScope,
}: {
  event: RequestEventWithPhase;
  principalName: string | null;
  providerByUpstream?: ReadonlyMap<string, ProviderFamily>;
  providerScope?: ProviderFamily;
}) {
  const { copy } = useCopyButton();
  const canReadDetail = useOrdinaryPermission()('request_events:get');
  const isPartial = event._phase === 'partial';
  const snapshotKey =
    event.event_id ??
    `${event.request_id}:${event.ts_ms ?? event.ts ?? 'unknown'}`;
  const lastKnownEventRef = useRef<{
    key: string;
    event: RequestEventWithPhase;
  } | null>(null);

  // The list view only carries the fields it displays (see RequestEventListItem
  // in cc-lb-storage-api); fetch the full payload here, on the single-item
  // detail path, so latency/body/error diagnostics render for finalized rows
  // regardless of whether this row came from a slim list page or an
  // already-complete live-tail update.
  const detailId =
    isPartial || !canReadDetail
      ? null
      : (event.event_id ?? (event.request_id || null));
  const detail = useRequestEventDetail(detailId);
  const detailDenied = !canReadDetail || isPermissionDenied(detail.error);

  // Partial and slim final list payloads describe the same request
  // incrementally. Preserve fields already shown for that identity until the
  // detail payload arrives, but reset immediately when the drawer switches to
  // another request or loses detail-read permission.
  const previousEvent =
    !detailDenied && lastKnownEventRef.current?.key === snapshotKey
      ? lastKnownEventRef.current.event
      : null;
  const listEvent = previousEvent
    ? ({ ...previousEvent, ...event } as RequestEventWithPhase)
    : event;

  const merged: RequestEventWithPhase =
    !detailDenied && detail.data
      ? ({
          ...listEvent,
          ...detail.data,
          _phase: 'final',
        } as RequestEventWithPhase)
      : listEvent;
  lastKnownEventRef.current = detailDenied
    ? null
    : { key: snapshotKey, event: merged };

  const isDetailPending = Boolean(detailId) && detail.isPending;
  const hasLatencyTimelineData = isPartial
    ? (merged.elapsed_ms ?? 0) > 0
    : merged._phase === 'final' && merged.duration_ms > 0;
  // The connection to the client ended first, so nothing failed upstream.
  const endedEarly = merged.upstream_error_type === 'client_closed_request';
  const hasUpstreamFailure =
    !endedEarly &&
    Boolean(
      merged.upstream_error_type ||
        merged.upstream_error_code ||
        merged.upstream_error_message,
    );

  const hasAnyToken =
    (merged.input_tokens ?? 0) > 0 ||
    (merged.output_tokens ?? 0) > 0 ||
    (merged.tool_use_prompt_tokens ?? 0) > 0 ||
    (merged.cache_creation_input_tokens ?? 0) > 0 ||
    (merged.cache_write_input_tokens ?? 0) > 0 ||
    (merged.cache_write_input_tokens_30m ?? 0) > 0 ||
    (merged.cache_write_input_tokens_12h ?? 0) > 0 ||
    (merged.cache_read_input_tokens ?? 0) > 0;

  const serverSideTools = Object.entries(
    merged.server_side_tool_usage ?? {},
  ).filter(([, count]) => Number.isFinite(count) && count > 0);
  const mediaUnits = mediaUnitRows(merged.media_usage);
  const delegated = merged.media_usage?.delegated === true;
  const hasMediaUsage = mediaUnits.length > 0 || delegated;
  const hasCostSection =
    hasAnyToken ||
    merged.cost_usd_micros != null ||
    serverSideTools.length > 0 ||
    hasMediaUsage;

  const principalLabel = principalName ?? merged.principal_id ?? DASH;
  const upstreamProvider =
    (merged.upstream_id == null
      ? undefined
      : providerByUpstream?.get(merged.upstream_id)) ??
    providerScope ??
    (merged.provider === 'google' ||
    merged.provider === 'gemini' ||
    /^(?:gemini|imagen|veo)_/.test(merged.event_kind ?? '')
      ? 'gemini'
      : undefined);
  // Legacy rows without provider metadata still get endpoint-specific timing hints.
  let latencyProvider: ApiKeyProvider | undefined = upstreamProvider;
  if (latencyProvider === undefined) {
    const modelProvider = inferProviderFromModel(merged.model);
    switch (effectiveRequestEventKind(merged)) {
      case 'messages':
        latencyProvider = modelProvider === 'muse' ? 'muse' : 'anthropic';
        break;
      case 'openai_responses':
      case 'chat_completions':
      case 'images':
      case 'audio':
        latencyProvider =
          modelProvider === 'xai' || modelProvider === 'muse'
            ? modelProvider
            : 'openai';
        break;
    }
  }

  const costSection = (
    <DetailSection title={isPartial ? 'Estimated cost' : 'Cost'}>
      <CostBreakdown event={merged} />
      {hasMediaUsage ? (
        <div
          className="mt-3 pt-3 border-t border-row space-y-1.5"
          data-testid="media-usage"
        >
          <div className="text-caption text-text-faint">Billed units</div>
          {mediaUnits.map((row) => (
            <KvRow
              key={row.key}
              label={row.label}
              value={<span className="tabular-nums">{row.formatted}</span>}
            />
          ))}
          {delegated ? (
            <KvRow label="Delegated model usage" value="Not reported" />
          ) : null}
        </div>
      ) : null}
      {serverSideTools.length > 0 ? (
        <div
          className="mt-3 pt-3 border-t border-row space-y-1.5"
          data-testid="server-side-tool-usage"
        >
          <div className="text-caption text-text-faint">Server tools</div>
          {serverSideTools.map(([tool, count]) => (
            <KvRow
              key={tool}
              label={formatServerSideToolName(tool)}
              value={<span className="tabular-nums">{fmtN(count)}</span>}
            />
          ))}
        </div>
      ) : null}
    </DetailSection>
  );

  return (
    <>
      <div className="px-4 py-3 border-b border-row min-w-0">
        <div className="text-body text-text truncate">
          {principalLabel} →{' '}
          {merged.upstream_id && merged.upstream_name ? (
            <Link
              to="/upstreams"
              search={{ selectedId: merged.upstream_id }}
              className="text-accent-text underline underline-offset-2 hover:text-text"
            >
              {merged.upstream_name}
            </Link>
          ) : (
            (merged.upstream_name ?? DASH)
          )}
        </div>
        <div className="mt-1 flex items-center gap-1.5 flex-wrap min-w-0">
          <span
            className="font-mono text-data text-text-faint break-all min-w-0"
            title={merged.request_id}
          >
            {merged.request_id}
          </span>
          <SdkButton
            type="button"
            aria-label="Copy request id"
            className={COPY_BUTTON_CLASS}
            onClick={() => void copy(merged.request_id, 'Request ID')}
          >
            <Copy className="w-3 h-3" />
          </SdkButton>
          {isPartial && (
            <Badge tone="neutral" className="animate-pulse shrink-0">
              Live
            </Badge>
          )}
        </div>
      </div>
      <div className="overflow-x-hidden p-4 pb-8 space-y-6 text-body min-w-0">
        <RequestEventIdentity
          event={merged}
          principalLabel={principalLabel}
          isPartial={isPartial}
          isDetailPending={isDetailPending}
          provider={upstreamProvider}
        />

        {merged._phase === 'final' &&
        endedEarly &&
        merged.upstream_error_message ? (
          <DetailSection title="Session ended early">
            <p className="min-w-0 whitespace-pre-wrap break-words text-text-muted select-text">
              {merged.upstream_error_message}
            </p>
          </DetailSection>
        ) : null}

        {merged._phase === 'final' && hasUpstreamFailure ? (
          <DetailSection title="Upstream failure">
            <div className="rounded-sm bg-danger/8 p-3 space-y-2 min-w-0">
              {merged.upstream_error_type ? (
                <div className="font-mono text-data text-danger-text break-all min-w-0">
                  {merged.upstream_error_type}
                </div>
              ) : null}
              {merged.upstream_error_code &&
              merged.upstream_error_code !== merged.upstream_error_type ? (
                <div className="font-mono text-data text-danger-text break-all min-w-0">
                  {merged.upstream_error_code}
                </div>
              ) : null}
              {merged.upstream_error_message ? (
                <div className="text-text-muted whitespace-pre-wrap break-words select-text min-w-0">
                  {merged.upstream_error_message}
                </div>
              ) : null}
            </div>
          </DetailSection>
        ) : null}

        {hasAnyToken ? (
          <div className="grid grid-cols-1 min-[420px]:grid-cols-2 gap-x-6 gap-y-6 min-w-0">
            <DetailSection title="Tokens">
              <TokenBreakdown event={merged} />
            </DetailSection>
            {costSection}
          </div>
        ) : hasCostSection ? (
          costSection
        ) : null}

        <DetailSection title="Latency">
          <div className="space-y-1.5 mb-3">
            <KvRow
              label="Total"
              value={
                <span className="tabular-nums">
                  {isPartial
                    ? merged.elapsed_ms != null
                      ? fmtMs(merged.elapsed_ms)
                      : DASH
                    : merged._phase === 'final'
                      ? fmtMs(merged.duration_ms)
                      : DASH}
                </span>
              }
            />
            {merged.first_meaningful_output_ms != null ? (
              <KvRow
                label="First response"
                value={
                  <span className="inline-flex items-center gap-1 tabular-nums">
                    {fmtMs(merged.first_meaningful_output_ms)}
                    <HelpIcon
                      label="About first response"
                      text="Time from the first input to the first text, speech or transcript. Connection setup frames do not count."
                    />
                  </span>
                }
              />
            ) : null}
            {merged._phase === 'final' &&
            (merged.body_bytes != null || isDetailPending) ? (
              <KvRow
                label="Body bytes"
                value={
                  merged.body_bytes != null ? (
                    <span className="tabular-nums">
                      {fmtBytes(merged.body_bytes)}
                    </span>
                  ) : (
                    <Skeleton className="ml-auto h-3 w-20" />
                  )
                }
              />
            ) : null}
          </div>
          <LatencyTimeline
            event={merged}
            isPartial={isPartial}
            isLoading={isDetailPending && !hasLatencyTimelineData}
            provider={latencyProvider}
          />
        </DetailSection>

        {/* The list row is all a reader without `request_events:get` gets;
            say the full detail is withheld instead of showing it as complete. */}
        {detailDenied ? (
          <DetailSection title="Full request detail">
            <PermissionState headingLevel={3} />
          </DetailSection>
        ) : null}
      </div>
    </>
  );
}
