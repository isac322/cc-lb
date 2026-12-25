import { popover } from '@ui-sdk/core/popover';
import { portalTarget, renderedAt } from '@ui-sdk/core/renderer';
import { Button as SdkButton } from '@ui-sdk/react/button';
import { usePart, usePrimitive } from '@ui-sdk/react/primitive';
import { ChevronRight, Star, Triangle } from 'lucide-react';
import {
  type ReactElement,
  type ReactNode,
  useCallback,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import {
  type RequestProtocol,
  resolveRequestProtocol,
} from '../../../lib/format';
import {
  bytesHuman as bytes,
  type Numbers,
  share,
  useNumbers,
} from '../../../lib/numbers';
import type { RequestEventWithPhase } from '../../../lib/RequestEventTypes';
import { cx, Skeleton } from '../primitives';
import {
  CACHE_SETUP_TIMING_STAGES,
  computeLatencyAttribution,
  computeStageGroups,
  deriveOtherSetup,
  deriveSetupOverhead,
  hasSetupTimingBreakdown,
  type LatencyAttribution,
  latencyResponsibilityDescription,
  responseBodyDuration,
} from './computeStageGroups';

// -----------------------------------------------------------------------------
// Group / stage taxonomy
// -----------------------------------------------------------------------------

type StageGroup =
  'renewal' | 'internal_pre' | 'wait' | 'upstream' | 'body' | 'internal_post';

const GROUP_META: Record<
  StageGroup,
  { label: string; hue: number; chroma: number }
> = {
  // OKLCH hues: internal stages take the cc-lb blue, upstream stages the
  // upstream-wait teal, wait stages a lime and the body a magenta; finalize
  // stays neutral. Stages in one group spread in lightness and hue around the
  // group's base (`STAGE_SHADE_OFFSETS`), keeping at least OKLab ΔE 0.09 from
  // the accent, warn and danger tokens so brand and severity keep their
  // meaning inside the timeline.
  renewal: { label: 'Renewal', hue: 259, chroma: 0.1 },
  internal_pre: { label: 'Before sending', hue: 259, chroma: 0.1 },
  wait: { label: 'Retries, queue and DNS', hue: 128, chroma: 0.1 },
  upstream: { label: 'Provider', hue: 193, chroma: 0.08 },
  body: { label: 'Response body', hue: 335, chroma: 0.11 },
  internal_post: { label: 'Finishing', hue: 260, chroma: 0.012 },
};

const PROXY_GROUP_ORDER: StageGroup[] = [
  'internal_pre',
  'wait',
  'upstream',
  'body',
  'internal_post',
];
const RENEWAL_GROUP_ORDER: StageGroup[] = ['renewal'];

const UNACCOUNTED_BG =
  'bg-overlay-6 bg-[repeating-linear-gradient(45deg,_transparent_0_4px,_var(--color-border-strong)_4px_8px)]';

/** Only where the stage name alone would be misread. */
const STAGE_DESCRIPTIONS: Record<string, string> = {
  other_setup: 'On a WebSocket, also waiting for a turn or a connection',
  retry_overhead: 'All earlier attempts together',
  bulkhead_wait: 'Waiting for a free upstream slot',
  connect: 'None when the connection is reused',
  upstream_wait: 'Provider and network together',
};

const UNACCOUNTED_DESCRIPTION = 'Time no stage accounts for';

// -----------------------------------------------------------------------------
// Data model
// -----------------------------------------------------------------------------

interface Stage {
  key: string;
  label: string;
  group: StageGroup;
  ms: number;
  setupTiming?: boolean;
  detail?: string;
}

interface StageDetail extends Stage {
  index: number;
  fill: string;
}

/**
 * Per-stage [lightness, hue°] offsets from a group's base shade, in
 * farthest-point order: each stage sits as far (OKLab) from every earlier
 * stage as the ±0.13 lightness × ±30° hue grid allows, so any prefix is
 * spread and chronological neighbours differ by at least ΔE 0.13 through
 * twelve stages (0.08 through sixteen). A plain lightness ramp left eleven
 * internal stages about ΔE 0.03 apart.
 */
const STAGE_SHADE_OFFSETS: ReadonlyArray<readonly [number, number]> = [
  [0, 0],
  [-0.13, 30],
  [0.13, -30],
  [-0.13, -30],
  [0.13, 30],
  [-0.065, -30],
  [0.065, 30],
  [-0.065, 15],
  [0.065, -30],
  [-0.13, 0],
  [0.13, 0],
  [0, 30],
  [0, -30],
  [0.065, 0],
  [-0.13, -15],
  [0.13, 15],
];

/** Night centres on lightness 0.71, day on 0.53: each shade holds its contrast on the ground. */
function stageShade(group: StageGroup, index: number): string {
  const { hue, chroma } = GROUP_META[group];
  const [lightness, hueShift] = STAGE_SHADE_OFFSETS[
    index % STAGE_SHADE_OFFSETS.length
  ] ?? [0, 0];
  const h = hue + hueShift;
  const night = (0.71 + lightness).toFixed(3);
  const day = (0.53 + lightness).toFixed(3);
  return `light-dark(oklch(${day} ${chroma} ${h}), oklch(${night} ${chroma} ${h}))`;
}

function formatStageMs(stage: Stage, numbers: Numbers): string {
  return numbers.millis(stage.ms, { fine: stage.setupTiming === true });
}

export function buildStageDetails(
  e: RequestEventWithPhase,
  bytesHuman: Numbers['bytesHuman'] = bytes,
): StageDetail[] {
  const raw: Stage[] = [];
  const push = (
    key: string,
    label: string,
    group: StageGroup,
    ms: number | null | undefined,
    detail?: string,
  ) => {
    if (ms && ms > 0) raw.push({ key, label, group, ms, detail });
  };
  const pushRecorded = (
    key: string,
    label: string,
    group: StageGroup,
    ms: number | null | undefined,
    detail?: string,
  ) => {
    if (ms != null && ms >= 0) raw.push({ key, label, group, ms, detail });
  };
  const pushMeasured = (
    key: string,
    label: string,
    group: StageGroup,
    ms: number | null | undefined,
  ) => {
    if (ms != null && ms >= 0)
      raw.push({ key, label, group, ms, setupTiming: true });
  };

  if (e._phase === 'final' && e.source_kind === 'renewal') {
    pushRecorded('renewal_cycle', 'Renewal cycle', 'renewal', e.duration_ms);
  } else {
    push('auth', 'Auth', 'internal_pre', e.auth_ms);
    const requestBodyDetail =
      e.request_body_bytes != null
        ? `Ingress body: ${bytesHuman(e.request_body_bytes)}`
        : undefined;
    pushRecorded(
      'request_body_read',
      'Request body read',
      'internal_pre',
      e.request_body_read_ms,
      requestBodyDetail,
    );

    if (hasSetupTimingBreakdown(e)) {
      for (const [field, label] of CACHE_SETUP_TIMING_STAGES) {
        pushMeasured(field, label, 'internal_pre', e[field]);
      }
      push('route', 'Route', 'internal_pre', e.route_ms);
      push(
        'limit_reserve',
        'Limit reserve',
        'internal_pre',
        e.limit_reserve_ms,
      );
      pushMeasured(
        'prepare_signer_ms',
        'Prepare signer',
        'internal_pre',
        e.prepare_signer_ms,
      );
      if (e._phase === 'final' && e.proxy_setup_ms != null) {
        pushMeasured(
          'other_setup',
          'Other setup',
          'internal_pre',
          deriveOtherSetup(e),
        );
      }
    } else {
      push('route', 'Route', 'internal_pre', e.route_ms);
      push(
        'limit_reserve',
        'Limit reserve',
        'internal_pre',
        e.limit_reserve_ms,
      );
      push(
        'setup_overhead',
        'Setup overhead',
        'internal_pre',
        deriveSetupOverhead(e),
      );
    }
    push('retry_overhead', 'Retry overhead', 'wait', e.retry_overhead_ms);
    push('shape', 'Shape', 'internal_pre', e.shape_ms);
    push('sign', 'Sign', 'internal_pre', e.sign_ms);
    push('bulkhead_wait', 'Bulkhead wait', 'wait', e.bulkhead_wait_ms);
    push('dns', 'DNS', 'wait', e.dns_ms);
    push('connect', 'Connect (TCP+TLS)', 'upstream', e.connect_ms);
    if (e.upstream_ttfb_ms != null) {
      const upstreamWait = Math.max(
        0,
        e.upstream_ttfb_ms -
          (e.bulkhead_wait_ms ?? 0) -
          (e.dns_ms ?? 0) -
          (e.connect_ms ?? 0),
      );
      push(
        'upstream_wait',
        resolveRequestProtocol(e) === 'websocket'
          ? 'First frame wait'
          : 'Upstream wait',
        'upstream',
        upstreamWait,
      );
    }

    if (e._phase === 'final') {
      const protocol = resolveRequestProtocol(e);
      const isWebsocket = protocol === 'websocket';
      const bodyMs = responseBodyDuration(e);
      const hasIncompleteStream =
        e.status === 499 ||
        (e.stream_total_ms == null &&
          ((e.sse_event_count ?? 0) > 0 ||
            e.stream_message_start_ms != null ||
            e.stream_last_chunk_ms != null ||
            (isWebsocket &&
              ((e.body_chunk_count ?? 0) > 0 ||
                e.stream_first_output_ms != null))));
      if (hasIncompleteStream) {
        pushRecorded(
          'partial_stream',
          e.status === 499
            ? 'Partial stream (client cancelled)'
            : 'Partial stream',
          'body',
          e.upstream_body_ms,
        );
      } else if (e.stream_total_ms != null) {
        pushRecorded(
          'stream_relay',
          isWebsocket ? 'WebSocket relay' : 'Stream relay',
          'body',
          bodyMs,
        );
      } else {
        pushRecorded(
          'body_collect',
          'Body collect',
          'body',
          e.upstream_body_ms,
        );
      }

      pushRecorded('finalize', 'Finalize', 'internal_post', e.finalize_ms);
    }
  }

  const seen = new Map<StageGroup, number>();
  return raw.map((s) => {
    const index = seen.get(s.group) ?? 0;
    seen.set(s.group, index + 1);
    return {
      ...s,
      index,
      fill: stageShade(s.group, index),
    };
  });
}

function markerHeading(protocol: RequestProtocol | null): string {
  if (protocol === 'websocket') return 'WebSocket markers';
  if (protocol === 'http_stream') return 'Stream markers';
  return 'SSE markers';
}

function markerDetailsHeading(protocol: RequestProtocol | null): string {
  if (protocol === 'websocket') return 'WebSocket marker details';
  if (protocol === 'http_stream') return 'Stream marker details';
  return 'SSE marker details';
}

interface SseMarker {
  key: string;
  label: string;
  relayMs: number;
  absMs: number;
  color: string;
  starred?: boolean;
}

export function buildSseMarkers(e: RequestEventWithPhase): SseMarker[] {
  if (e.source_kind === 'renewal' || e.protocol === 'http') return [];

  const protocol = resolveRequestProtocol(e);
  const isWebsocket = protocol === 'websocket';
  const isGeminiLive =
    isWebsocket && e.event_kind === 'gemini_generate_content';
  const isLegacyWebsocketStream =
    isWebsocket &&
    e._phase === 'final' &&
    e.upstream_ttfb_ms == null &&
    e.stream_total_ms != null &&
    e.duration_ms != null &&
    e.stream_total_ms >= e.duration_ms * 0.95;

  const relayStart = isLegacyWebsocketStream
    ? 0
    : (e.request_body_read_ms ?? 0) +
      (e.auth_ms ?? 0) +
      (e.route_ms ?? 0) +
      (e.limit_reserve_ms ?? 0) +
      deriveSetupOverhead(e) +
      (e.retry_overhead_ms ?? 0) +
      (e.shape_ms ?? 0) +
      (e.sign_ms ?? 0) +
      (e.upstream_ttfb_ms ?? 0);

  const defs: Array<{
    key: string;
    label: string;
    ms: number | undefined;
    color: string;
    starred?: boolean;
  }> = [
    {
      key: 'message_start',
      label: isWebsocket ? 'Response created' : 'Message start',
      ms: e._phase === 'final' ? e.stream_message_start_ms : undefined,
      color: 'text-text-muted',
    },
    {
      key: 'content_block_start',
      label: isWebsocket ? 'Output started' : 'Content block start',
      ms: e._phase === 'final' ? e.stream_content_block_start_ms : undefined,
      color: 'text-text-muted',
    },
    {
      key: 'first_delta',
      label: 'First content delta (TTFT)',
      ms: e._phase === 'final' ? e.stream_first_content_delta_ms : undefined,
      color: 'text-text',
      starred: true,
    },
    ...(isWebsocket &&
    e._phase === 'final' &&
    e.stream_first_content_delta_ms == null &&
    e.stream_first_output_ms != null
      ? [
          {
            key: 'first_output',
            // Gemini Live opens with a setup acknowledgement, not output.
            label: isGeminiLive ? 'First frame' : 'First output frame',
            ms: e.stream_first_output_ms,
            color: isGeminiLive ? 'text-text-muted' : 'text-text',
            starred: !isGeminiLive,
          },
        ]
      : []),
    {
      key: 'last_delta',
      label: 'Last content delta',
      ms: e._phase === 'final' ? e.stream_last_content_delta_ms : undefined,
      color: 'text-text-muted',
    },
    {
      key: 'message_stop',
      label: isWebsocket ? 'Response completed' : 'Message stop',
      ms: e._phase === 'final' ? e.stream_message_stop_ms : undefined,
      color: 'text-text-muted',
    },
    {
      key: 'last_chunk',
      label: isWebsocket ? 'Last frame' : 'Last chunk',
      ms: e._phase === 'final' ? e.stream_last_chunk_ms : undefined,
      color: 'text-text-faint',
    },
  ];

  return defs
    .filter((d) => d.ms != null && d.ms >= 0)
    .map((d) => ({
      key: d.key,
      label: d.label,
      relayMs: d.ms as number,
      absMs: relayStart + (d.ms as number),
      color: d.color,
      starred: d.starred,
    }));
}

interface StaggeredMarker extends SseMarker {
  track: number;
}

export function computeMarkerTracks(
  markers: SseMarker[],
  total: number,
  minSpacePct = 6,
): StaggeredMarker[] {
  const sorted = [...markers].sort((a, b) => a.absMs - b.absMs);
  const trackEnds: number[] = [];
  const result: StaggeredMarker[] = [];
  for (const m of sorted) {
    const leftPct = total > 0 ? (m.absMs / total) * 100 : 0;
    let track = 0;
    while (
      track < trackEnds.length &&
      leftPct - trackEnds[track] < minSpacePct
    ) {
      track++;
    }
    trackEnds[track] = leftPct;
    result.push({ ...m, track });
  }
  return result;
}

// -----------------------------------------------------------------------------
// Bidirectional highlight state
// -----------------------------------------------------------------------------

interface ActiveKeyApi {
  activeKey: string | null;
  stickyKey: string | null;
  isActive: (key: string) => boolean;
  isSticky: (key: string) => boolean;
  bind: (key: string) => {
    onMouseEnter: () => void;
    onMouseLeave: () => void;
    onFocus: () => void;
    onBlur: () => void;
    onClick: () => void;
  };
}

function useActiveKey(): ActiveKeyApi {
  const [hoverKey, setHoverKey] = useState<string | null>(null);
  const [stickyKey, setStickyKey] = useState<string | null>(null);
  const activeKey = hoverKey ?? stickyKey;

  const bind = useCallback(
    (key: string) => ({
      onMouseEnter: () => setHoverKey(key),
      onMouseLeave: () => setHoverKey(null),
      onFocus: () => setHoverKey(key),
      onBlur: () => setHoverKey(null),
      onClick: () =>
        setStickyKey((prev: string | null) => (prev === key ? null : key)),
    }),
    [],
  );

  return {
    activeKey,
    stickyKey,
    isActive: (key) => activeKey === key,
    isSticky: (key) => stickyKey === key,
    bind,
  };
}

// -----------------------------------------------------------------------------
// Popover helper
// -----------------------------------------------------------------------------

function InfoPopover({
  content,
  side = 'top',
  children,
}: {
  content: ReactNode;
  side?: 'top' | 'right' | 'bottom' | 'left';
  children: ReactElement;
}) {
  const hoveredAt = useRef<number | undefined>(undefined);
  const lastPointer = useRef<PointerEvent | undefined>(undefined);
  const anchor = useRef<HTMLButtonElement>(null);
  const [hoverEnabled, setHoverEnabled] = useState(false);
  const handle = usePrimitive(popover, {
    openOnHover: hoverEnabled,
    delay: 60,
    closeDelay: 80,
    onOpenChange(next, details) {
      const preview = next && details.reason === 'trigger-hover';
      // A drawer can move the trigger under a stationary pointer. Only the
      // SDK's hover intent started by an actual move may open the preview.
      if (preview && details.event?.type !== 'pointermove') {
        details.cancel();
        return;
      }
      lastPointer.current = undefined;
      hoveredAt.current = preview ? performance.now() : undefined;
      if (!preview) setHoverEnabled(false);
    },
  });

  const { api } = handle;
  // The React popover can veto a pointer-enter preview, but cannot restart
  // SDK hover intent on pointer movement. A controller open would lose the
  // hover-to-press transition and the pointer bridge to the panel.
  const startHover = useCallback(
    (event: PointerEvent) => {
      const key = api.internal.firstTrigger();
      if (key !== undefined && !api.isOpen()) {
        api.internal.hover.enter(event, key);
      }
    },
    [api],
  );
  const linkPopup = useCallback((element: HTMLDivElement | null) => {
    if (element) renderedAt(element, () => anchor.current);
  }, []);

  useLayoutEffect(() => {
    // Start the first rest delay after the SDK commits openOnHover.
    const event = lastPointer.current;
    if (hoverEnabled && event?.type === 'pointermove') startHover(event);
  }, [hoverEnabled, startHover]);

  const trigger = usePart(
    handle,
    'trigger',
    {},
    {
      ref: anchor,
      render: children,
      onPointerEnter: (event) => {
        if (event.pointerType !== 'touch' && !api.isOpen()) {
          lastPointer.current = event.nativeEvent;
        }
      },
      onPointerMove: ({ nativeEvent: event }) => {
        const previous = lastPointer.current;
        if (!previous || event.pointerId !== previous.pointerId) return;
        if (
          !event.movementX &&
          !event.movementY &&
          event.clientX === previous.clientX &&
          event.clientY === previous.clientY
        ) {
          return;
        }
        lastPointer.current = event;
        if (hoverEnabled) startHover(event);
        else setHoverEnabled(true);
      },
      onPointerLeave: () => {
        lastPointer.current = undefined;
        if (!api.isOpen()) setHoverEnabled(false);
      },
      onClick: (event) => {
        const at = hoveredAt.current;
        hoveredAt.current = undefined;
        // A quick press pins the preview; a late first press dismisses it.
        if (at !== undefined && performance.now() - at >= 500) {
          event.preventDefault();
          api.close({
            reason: 'trigger-press',
            event: event.nativeEvent,
          });
        }
      },
    },
    'button',
  );
  const popup = usePart(
    handle,
    'content',
    { side, sideOffset: 6, align: 'center', collisionPadding: 5 },
    {
      ref: linkPopup,
      className:
        'z-[60] px-2.5 py-1.5 text-caption rounded-md bg-bg-sub border border-subtle-strong text-text shadow-overlay max-w-[280px]',
      children: content,
    },
    'div',
  );
  const target =
    popup && typeof document !== 'undefined' && portalTarget(document.body);
  return (
    <>
      {trigger}
      {target ? createPortal(popup, target) : popup}
    </>
  );
}

function ResponsibilityOverview({
  attribution,
  event,
}: {
  attribution: LatencyAttribution;
  event: RequestEventWithPhase;
}) {
  const numbers = useNumbers();
  const groups = attribution.isFinalRenewal
    ? attribution.responsibilities
    : attribution.responsibilities.filter(
        (group) =>
          group.key !== 'unattributed' || group.observed || group.valueMs > 0,
      );
  const visibleGroups =
    event._phase === 'partial'
      ? groups.filter((group) => group.observed || group.valueMs > 0)
      : groups;
  const barGroups = visibleGroups.filter((group) => group.valueMs > 0);
  const barSum = barGroups.reduce((total, group) => total + group.valueMs, 0);
  const barTotal = Math.max(barSum, attribution.totalMs);

  return (
    <section
      aria-label="Latency by responsibility"
      className="@container space-y-1.5"
    >
      <div className="flex items-center justify-between">
        <span className="text-body-sm font-medium text-text">
          Where the time went
        </span>
        <span className="text-caption text-text-faint">Share of total</span>
      </div>
      <div
        aria-label="Responsibility distribution"
        className="flex h-2 w-full gap-px overflow-hidden rounded-xs bg-progress-track"
        role="img"
      >
        {barGroups.map((group) => (
          <span
            aria-hidden
            className={cx('h-full min-w-[2px]', group.color)}
            data-ms={group.valueMs}
            data-responsibility={group.key}
            key={group.key}
            style={{
              width: `${clampPct((group.valueMs / barTotal) * 100)}%`,
            }}
          />
        ))}
      </div>
      <div className="grid grid-cols-1 gap-1 @lg:grid-cols-2">
        {visibleGroups.map((group) => {
          const note = latencyResponsibilityDescription(group.key, attribution);
          const reused =
            group.key === 'upstream-net' && event.connection_reused === true
              ? resolveRequestProtocol(event) === 'websocket'
                ? 'Reused socket'
                : 'Warm pool'
              : null;
          const row = {
            'aria-label': `${group.label}${
              reused ? `, ${reused.toLowerCase()}` : ''
            }, ${
              group.observed
                ? `${numbers.millis(group.valueMs)}, ${pct(group.valueMs, attribution.totalMs)} of total`
                : 'not recorded, no timing recorded'
            }`,
            'data-ms': group.observed ? group.valueMs : undefined,
            'data-responsibility': group.key,
            children: (
              <>
                <span
                  aria-hidden
                  className={cx('h-2 w-2 shrink-0 rounded-xs', group.color)}
                />
                <span className="min-w-0 flex-1 truncate pb-px text-text">
                  <span
                    className={cx(
                      note && 'border-b border-dashed border-text-faint/60',
                    )}
                  >
                    {group.label}
                  </span>
                  {reused ? (
                    <span className="ml-1 rounded-sm bg-ok/12 px-1 py-0.5 text-caption leading-none text-success-text">
                      {reused}
                    </span>
                  ) : null}
                </span>
                <span className="shrink-0 tabular-nums text-text-muted">
                  {group.observed ? numbers.millis(group.valueMs) : '—'}
                </span>
                <span className="w-8 shrink-0 text-right tabular-nums text-text-faint">
                  {group.observed
                    ? pct(group.valueMs, attribution.totalMs)
                    : '—'}
                </span>
              </>
            ),
          };
          const rowClass =
            'flex min-w-0 items-center gap-2 rounded-sm px-1.5 py-1 max-lg:min-h-11 text-left text-caption';
          if (!note) {
            return (
              <div key={group.key} role="group" {...row} className={rowClass} />
            );
          }
          return (
            <InfoPopover
              key={group.key}
              content={
                <div className="leading-snug text-text-muted">{note}</div>
              }
            >
              <button
                {...row}
                type="button"
                className={cx(
                  rowClass,
                  'transition-colors hover:bg-overlay-2 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent',
                )}
              />
            </InfoPopover>
          );
        })}
      </div>
    </section>
  );
}

// -----------------------------------------------------------------------------
// Popover content
// -----------------------------------------------------------------------------

function StageInfo({
  stage,
  overview,
  total,
  groupLabel,
}: {
  stage: StageDetail;
  overview: StageDetail[];
  total: number;
  groupLabel: string;
}) {
  const numbers = useNumbers();
  const overviewTotal = overview.reduce((a, s) => a + s.ms, 0);
  const description = STAGE_DESCRIPTIONS[stage.key];
  const multi = overview.length > 1 && overviewTotal > 0;

  return (
    <div className="flex flex-col gap-1.5 min-w-[240px]">
      <div className="text-label text-text-muted">
        {groupLabel}
        {overview.length > 1 ? ` · ${overview.length} stages` : ''}
      </div>
      {multi ? (
        <>
          <div className="flex h-2 gap-px rounded-xs overflow-hidden bg-progress-track">
            {overview.map((s) => {
              const isActive = s.key === stage.key;
              return (
                <div
                  key={s.key}
                  className={cx(
                    'h-full transition-opacity',
                    isActive
                      ? 'z-10 outline-2 -outline-offset-2 outline-text/70'
                      : 'opacity-60',
                  )}
                  style={{
                    width: `${(s.ms / overviewTotal) * 100}%`,
                    backgroundColor: s.fill,
                    minWidth: '3px',
                  }}
                  title={`${s.label} · ${formatStageMs(s, numbers)}`}
                />
              );
            })}
          </div>
          <div className="flex flex-col gap-0.5">
            {overview.map((s) => {
              const isActive = s.key === stage.key;
              return (
                <div
                  key={s.key}
                  className={cx(
                    'flex items-center gap-1.5 text-caption px-1 py-0.5 rounded-sm transition',
                    isActive
                      ? 'bg-overlay-6 text-text font-medium'
                      : 'text-text-muted',
                  )}
                >
                  <span
                    aria-hidden
                    className="inline-block h-2 w-2 rounded-sm shrink-0"
                    style={{ backgroundColor: s.fill }}
                  />
                  <span className="flex-1 truncate">{s.label}</span>
                  <span className="tabular-nums shrink-0 w-12 text-right">
                    {formatStageMs(s, numbers)}
                  </span>
                  <span
                    className={cx(
                      'tabular-nums shrink-0 w-8 text-right',
                      isActive ? 'text-text-muted' : 'text-text-faint',
                    )}
                  >
                    {pct(s.ms, total)}
                  </span>
                </div>
              );
            })}
          </div>
        </>
      ) : (
        <div className="flex flex-col gap-0.5">
          <div className="flex items-baseline gap-1.5">
            <span
              aria-hidden
              className="inline-block h-2 w-2 rounded-sm shrink-0"
              style={{ backgroundColor: stage.fill }}
            />
            <span className="text-text font-medium">{stage.label}</span>
          </div>
          <div className="flex items-center gap-2 tabular-nums text-text-muted">
            <span>{formatStageMs(stage, numbers)}</span>
            <span className="text-text-faint">·</span>
            <span>{pct(stage.ms, total)} of timeline</span>
          </div>
        </div>
      )}
      {stage.detail ? (
        <div className="text-text-muted leading-snug">{stage.detail}</div>
      ) : null}
      {description ? (
        <div className="text-text-faint leading-snug border-t border-subtle/40 pt-1.5">
          {description}
        </div>
      ) : null}
    </div>
  );
}

function UnaccountedInfo({ ms, total }: { ms: number; total: number }) {
  const numbers = useNumbers();
  return (
    <div className="flex flex-col gap-0.5 min-w-[220px]">
      <div className="flex items-center gap-1.5">
        <span
          aria-hidden
          className={cx(UNACCOUNTED_BG, 'inline-block h-2 w-2 rounded-sm')}
        />
        <span className="text-text">Unaccounted</span>
      </div>
      <div className="flex items-center gap-2 tabular-nums text-text-muted">
        <span>{numbers.millis(ms)}</span>
        <span className="text-text-faint">·</span>
        <span>{pct(ms, total)} of request</span>
      </div>
      <div className="text-text-faint">{UNACCOUNTED_DESCRIPTION}</div>
    </div>
  );
}

/** Starred markers are the headline SSE moments; the rest are plain triangles. */
function MarkerIcon({ starred }: { starred?: boolean }) {
  const Icon = starred ? Star : Triangle;
  return (
    <Icon size={12} strokeWidth={1.75} fill="currentColor" aria-hidden="true" />
  );
}

function MarkerInfo({
  marker,
  protocol,
}: {
  marker: SseMarker;
  protocol?: RequestProtocol | null;
}) {
  const numbers = useNumbers();
  return (
    <div className="flex flex-col gap-1 min-w-[220px]">
      <div className="flex items-center gap-1.5">
        <span
          className={cx(
            marker.color,
            'inline-flex w-3 shrink-0 items-center justify-center',
          )}
        >
          <MarkerIcon starred={marker.starred} />
        </span>
        <span className="text-text font-medium">{marker.label}</span>
      </div>
      <div className="flex items-center gap-2 tabular-nums text-text-muted">
        <span>{numbers.millis(marker.absMs)}</span>
        <span className="text-text-faint">from request start</span>
      </div>
      <div className="flex items-center gap-2 tabular-nums text-text-faint">
        <span>+{numbers.millis(marker.relayMs)}</span>
        <span>
          {protocol === 'websocket' ? 'from first frame' : 'from relay start'}
        </span>
      </div>
    </div>
  );
}

// -----------------------------------------------------------------------------
// Building blocks
// -----------------------------------------------------------------------------

function SegmentButton({
  stage,
  startMs,
  total,
  active,
  overview,
  groupLabel,
}: {
  stage: StageDetail;
  startMs: number;
  total: number;
  active: ActiveKeyApi;
  overview: StageDetail[];
  groupLabel: string;
}) {
  const numbers = useNumbers();
  const isActive = active.isActive(stage.key);
  const isSticky = active.isSticky(stage.key);

  const style: React.CSSProperties = {
    backgroundColor: stage.fill,
    width: `${(stage.ms / total) * 100}%`,
    left: `${(startMs / total) * 100}%`,
    minWidth: '2px',
  };

  return (
    <InfoPopover
      content={
        <StageInfo
          stage={stage}
          overview={overview}
          total={total}
          groupLabel={groupLabel}
        />
      }
    >
      <button
        type="button"
        // The list below holds the same facts at a reachable size.
        tabIndex={-1}
        {...active.bind(stage.key)}
        data-testid={`latency-segment-${stage.key}`}
        aria-label={`${stage.label} ${formatStageMs(stage, numbers)}${stage.detail ? `, ${stage.detail}` : ''}`}
        className={cx(
          'absolute top-0 h-full cursor-pointer -outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent',
          isSticky
            ? 'z-10 outline-2 outline-text'
            : isActive
              ? 'z-10 outline-2 outline-text/70'
              : 'hover:outline-2 hover:outline-text/40',
        )}
        style={style}
      />
    </InfoPopover>
  );
}

function UnaccountedRow({
  ms,
  startMs,
  total,
  active,
}: {
  ms: number;
  startMs: number;
  total: number;
  active: ActiveKeyApi;
}) {
  const numbers = useNumbers();
  const isActive = active.isActive('unaccounted');
  return (
    <div>
      <div className="flex items-center justify-between text-caption mb-0.5">
        <span
          className={cx('text-text-muted', isActive && 'text-text font-medium')}
        >
          Unaccounted
        </span>
        <span className="text-text-muted tabular-nums">
          {numbers.millis(ms)} · {pct(ms, total)}
        </span>
      </div>
      <div className="relative h-3 w-full overflow-hidden rounded-xs bg-progress-track">
        <InfoPopover content={<UnaccountedInfo ms={ms} total={total} />}>
          <button
            type="button"
            tabIndex={-1}
            {...active.bind('unaccounted')}
            className={cx(
              UNACCOUNTED_BG,
              'absolute top-0 h-full cursor-pointer -outline-offset-2 focus-visible:outline-2 focus-visible:outline-accent',
              isActive
                ? 'z-10 outline-2 outline-text/70'
                : 'hover:outline-2 hover:outline-text/40',
            )}
            style={{
              left: `${(startMs / total) * 100}%`,
              width: `${(ms / total) * 100}%`,
            }}
            aria-label={`Unaccounted ${numbers.millis(ms)}`}
          />
        </InfoPopover>
      </div>
    </div>
  );
}

function MarkerDot({
  marker,
  total,
  active,
  axisTop,
  dotTop,
  protocol,
}: {
  marker: StaggeredMarker;
  total: number;
  active: ActiveKeyApi;
  axisTop: number;
  dotTop: number;
  protocol?: RequestProtocol | null;
}) {
  const numbers = useNumbers();
  const leftPct = clampPct((marker.absMs / total) * 100);
  const isActive = active.isActive(marker.key);
  const isSticky = active.isSticky(marker.key);
  const stemHeight = Math.max(0, dotTop - axisTop);
  return (
    <>
      {stemHeight > 0 && (
        <div
          aria-hidden
          className="absolute w-0.5 bg-[color:var(--color-text-faint)]/60 pointer-events-none -translate-x-1/2"
          style={{
            left: `${leftPct}%`,
            top: `${axisTop}px`,
            height: `${stemHeight}px`,
          }}
        />
      )}
      <InfoPopover content={<MarkerInfo marker={marker} protocol={protocol} />}>
        <button
          type="button"
          // The list below holds the same facts at a reachable size.
          tabIndex={-1}
          {...active.bind(marker.key)}
          aria-label={`${marker.label} ${numbers.millis(marker.absMs)}`}
          className={cx(
            'absolute -translate-x-1/2 -translate-y-1/2 h-5 w-5 flex items-center justify-center outline-none cursor-pointer transition-transform',
            isActive ? 'scale-[1.4] z-10' : 'hover:scale-125',
            isSticky && !isActive ? 'scale-125' : '',
          )}
          style={{ left: `${leftPct}%`, top: `${dotTop}px` }}
        >
          <span aria-hidden className={cx(marker.color, 'inline-flex')}>
            <MarkerIcon starred={marker.starred} />
          </span>
        </button>
      </InfoPopover>
    </>
  );
}

const NICE_TICK_INTERVALS_MS = [
  500, 1000, 2000, 5000, 10000, 15000, 30000, 60000, 120000, 300000, 600000,
  900000, 1800000, 3600000, 7200000, 21600000,
];

interface TimeAxisTick {
  leftPct: number;
  label: string;
}

export function pickTimeAxisTicks(
  totalMs: number,
  tsMs: number | null | undefined,
): { ticks: TimeAxisTick[] } {
  if (!totalMs || totalMs <= 0) return { ticks: [] };
  const targetTicks = 5;
  const rawInterval = totalMs / (targetTicks - 1);
  const interval =
    NICE_TICK_INTERVALS_MS.find((n) => n >= rawInterval) ??
    NICE_TICK_INTERVALS_MS[NICE_TICK_INTERVALS_MS.length - 1];
  const wallClock = tsMs != null;
  const format: 'HMS' | 'HM' = interval < 60000 ? 'HMS' : 'HM';
  const push = (ms: number): TimeAxisTick => ({
    leftPct: (ms / totalMs) * 100,
    label: wallClock
      ? formatWallClock((tsMs as number) + ms, format)
      : formatRelative(ms, format),
  });
  const minGapToEndpointFraction = 0.8;
  const interiorCutoffMs = totalMs - interval * minGapToEndpointFraction;
  const ticks: TimeAxisTick[] = [];
  for (let ms = 0; ms <= interiorCutoffMs; ms += interval) {
    ticks.push(push(ms));
  }
  ticks.push(push(totalMs));
  return { ticks };
}

function formatWallClock(ms: number, format: 'HMS' | 'HM'): string {
  const d = new Date(ms);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  const ss = String(d.getSeconds()).padStart(2, '0');
  return format === 'HMS' ? `${hh}:${mm}:${ss}` : `${hh}:${mm}`;
}

function formatRelative(ms: number, format: 'HMS' | 'HM'): string {
  const totalSec = Math.round(ms / 1000);
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  if (format === 'HMS') {
    if (h)
      return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
    return `${m}:${String(s).padStart(2, '0')}`;
  }
  if (h) return `${h}:${String(m).padStart(2, '0')}`;
  return `${m}m`;
}

function TimeAxisTicks({
  totalMs,
  tsMs,
}: {
  totalMs: number;
  tsMs: number | null | undefined;
}) {
  const { ticks } = useMemo(
    () => pickTimeAxisTicks(totalMs, tsMs),
    [totalMs, tsMs],
  );
  if (ticks.length === 0) return null;
  const last = ticks.length - 1;
  return (
    <div className="relative h-3 mt-1 mx-1.5" aria-hidden>
      {ticks.map((t, i) => {
        const isFirst = i === 0;
        const isLast = i === last;
        const anchor = isFirst
          ? 'left-0'
          : isLast
            ? 'right-0'
            : '-translate-x-1/2';
        const style = isFirst || isLast ? undefined : { left: `${t.leftPct}%` };
        return (
          <span
            key={`${t.leftPct}-${i}`}
            className={cx(
              'absolute top-0 text-caption text-text-faint tabular-nums whitespace-nowrap',
              anchor,
            )}
            style={style}
          >
            {t.label}
          </span>
        );
      })}
    </div>
  );
}

function SseLane({
  markers,
  total,
  active,
  event,
}: {
  markers: SseMarker[];
  total: number;
  active: ActiveKeyApi;
  event: RequestEventWithPhase;
}) {
  const staggered = useMemo(
    () => computeMarkerTracks(markers, total, 6),
    [markers, total],
  );
  const maxTrack = staggered.reduce((mx, m) => Math.max(mx, m.track), 0);
  const axisTop = 6;
  const trackStep = 10;
  const dotY = (track: number) => axisTop + 8 + track * trackStep;
  const laneHeight = dotY(maxTrack) + 8;

  const protocol = resolveRequestProtocol(event);
  return (
    <div>
      <div className="flex items-center justify-between mb-1">
        <span className="text-label text-text-muted">
          {markerHeading(protocol)}
        </span>
        <span className="text-caption text-text-faint">Request axis</span>
      </div>
      {/* Inset by half a marker so one at 0% or 100% is never clipped by the
      drawer edge; the tick row below shares the inset. */}
      <div className="relative mx-1.5" style={{ height: `${laneHeight}px` }}>
        <div
          className="absolute inset-x-0 h-px bg-[color:var(--color-text-faint)]/40"
          style={{ top: `${axisTop}px` }}
        />
        {staggered.map((m) => (
          <MarkerDot
            key={m.key}
            marker={m}
            total={total}
            active={active}
            axisTop={axisTop}
            dotTop={dotY(m.track)}
            protocol={protocol}
          />
        ))}
      </div>
      <TimeAxisTicks totalMs={total} tsMs={event.ts_ms} />
      <StreamCounters event={event} />
    </div>
  );
}

function StreamCounters({ event }: { event: RequestEventWithPhase }) {
  const numbers = useNumbers();
  const protocol = resolveRequestProtocol(event);
  const isWebsocket = protocol === 'websocket';
  return (
    <div className="mt-2 flex flex-wrap gap-x-3 gap-y-0.5 text-caption text-text-muted">
      {!isWebsocket && protocol !== 'http_stream' && protocol !== 'http' && (
        <CounterPill
          label="SSE"
          value={event._phase === 'final' ? event.sse_event_count : undefined}
        />
      )}
      <CounterPill
        label="deltas"
        value={event._phase === 'final' ? event.content_delta_count : undefined}
      />
      <CounterPill
        label="pings"
        value={event._phase === 'final' ? event.ping_count : undefined}
      />
      <CounterPill
        label={isWebsocket ? 'frames' : 'chunks'}
        value={event._phase === 'final' ? event.body_chunk_count : undefined}
      />
      <CounterPill
        label="avg gap"
        value={
          event._phase === 'final' && event.inter_token_avg_ms != null
            ? numbers.millis(event.inter_token_avg_ms)
            : undefined
        }
      />
    </div>
  );
}

function CounterPill({
  label,
  value,
}: {
  label: string;
  value: number | string | null | undefined;
}) {
  const numbers = useNumbers();
  if (value == null || value === '') return null;
  return (
    <span>
      <span className="text-text-faint">{label}: </span>
      <span className="text-text tabular-nums">
        {typeof value === 'number' ? numbers.exact(value) : value}
      </span>
    </span>
  );
}

function CollapsibleSummary({
  suggested,
  children,
}: {
  suggested: boolean;
  children: ReactNode;
}) {
  return (
    <summary
      className={cx(
        'text-label cursor-pointer select-none flex items-center gap-2 px-1.5 py-1 max-lg:min-h-11 rounded-sm transition [&::-webkit-details-marker]:hidden list-none',
        suggested ? 'bg-overlay-5 text-text' : 'text-text-muted',
      )}
    >
      <ChevronRight
        aria-hidden
        className="h-3 w-3 shrink-0 transition-transform group-open/details:rotate-90"
      />
      {children}
    </summary>
  );
}

function StageDetailsList({
  stages,
  total,
  unaccounted,
  active,
}: {
  stages: StageDetail[];
  total: number;
  unaccounted: number;
  active: ActiveKeyApi;
}) {
  const [open, setOpen] = useState(false);
  const count = stages.length + (unaccounted > 0 ? 1 : 0);
  const activeKey = active.activeKey;
  const isStageActive =
    activeKey != null &&
    (stages.some((s) => s.key === activeKey) || activeKey === 'unaccounted');
  const suggested = isStageActive && !open;

  return (
    <details
      open={open}
      onToggle={(e) => setOpen((e.currentTarget as HTMLDetailsElement).open)}
      className={cx(
        'group/details border-t border-row pt-1.5 transition',
        suggested ? 'rounded-sm' : '',
      )}
    >
      <CollapsibleSummary suggested={suggested}>
        Stage details ({count})
      </CollapsibleSummary>
      <div className="mt-2 space-y-0.5">
        {stages.map((s) => (
          <DetailRow
            key={s.key}
            stateKey={s.key}
            active={active}
            leading={
              <span
                aria-hidden
                className="inline-block h-2 w-2 rounded-sm shrink-0"
                style={{ backgroundColor: s.fill }}
              />
            }
            label={s.label}
            ms={s.ms}
            setupTiming={s.setupTiming}
            total={total}
            hint={GROUP_META[s.group].label}
            description={STAGE_DESCRIPTIONS[s.key]}
            detail={s.detail}
          />
        ))}
        {unaccounted > 0 && (
          <DetailRow
            stateKey="unaccounted"
            active={active}
            leading={
              <span
                aria-hidden
                className={cx(
                  UNACCOUNTED_BG,
                  'inline-block h-2 w-2 rounded-sm shrink-0',
                )}
              />
            }
            label="Unaccounted"
            ms={unaccounted}
            total={total}
            description={UNACCOUNTED_DESCRIPTION}
          />
        )}
      </div>
    </details>
  );
}

function SseDetailsList({
  markers,
  active,
  protocol,
}: {
  markers: SseMarker[];
  active: ActiveKeyApi;
  protocol?: RequestProtocol | null;
}) {
  const numbers = useNumbers();
  const [open, setOpen] = useState(false);
  const activeKey = active.activeKey;
  const isMarkerActive =
    activeKey != null && markers.some((m) => m.key === activeKey);
  const suggested = isMarkerActive && !open;

  return (
    <details
      open={open}
      onToggle={(e) => setOpen((e.currentTarget as HTMLDetailsElement).open)}
      className={cx(
        'group/details border-t border-row pt-1.5 transition',
        suggested ? 'rounded-sm' : '',
      )}
    >
      <CollapsibleSummary suggested={suggested}>
        {markerDetailsHeading(protocol ?? null)} ({markers.length})
      </CollapsibleSummary>
      <div className="mt-2 space-y-0.5">
        {markers.map((m) => {
          const isActive = active.isActive(m.key);
          const isSticky = active.isSticky(m.key);
          const button = (
            <button
              type="button"
              {...active.bind(m.key)}
              className={cx(
                'flex items-center gap-2 text-caption w-full px-1.5 py-1 max-lg:min-h-11 rounded-sm transition-colors text-left cursor-pointer focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent',
                isSticky
                  ? 'bg-selected text-text'
                  : isActive
                    ? 'bg-overlay-2 text-text'
                    : 'text-text-muted hover:bg-overlay-2 hover:text-text',
              )}
            >
              <span
                className={cx(
                  m.color,
                  'inline-flex w-3 shrink-0 items-center justify-center',
                )}
              >
                <MarkerIcon starred={m.starred} />
              </span>
              <span className="flex-1 truncate">{m.label}</span>
              <span className="tabular-nums shrink-0 w-16 text-right">
                {numbers.millis(m.absMs)}
              </span>
              <span className="tabular-nums shrink-0 w-20 text-right text-text-faint">
                +{numbers.millis(m.relayMs)}
              </span>
            </button>
          );
          return (
            <InfoPopover
              key={m.key}
              side="left"
              content={<MarkerInfo marker={m} protocol={protocol} />}
            >
              {button}
            </InfoPopover>
          );
        })}
      </div>
    </details>
  );
}

function DetailRow({
  stateKey,
  active,
  leading,
  label,
  ms,
  total,
  hint,
  detail,
  description,
  setupTiming,
}: {
  stateKey: string;
  active: ActiveKeyApi;
  leading: ReactNode;
  label: string;
  ms: number;
  total: number;
  hint?: string;
  detail?: string;
  description?: string;
  setupTiming?: boolean;
}) {
  const numbers = useNumbers();
  const isActive = active.isActive(stateKey);
  const isSticky = active.isSticky(stateKey);
  const Trigger = description ? 'button' : SdkButton;
  const button = (
    <Trigger
      type="button"
      {...active.bind(stateKey)}
      className={cx(
        'flex items-center gap-2 text-caption w-full px-1.5 py-1 max-lg:min-h-11 rounded-sm transition-colors text-left cursor-pointer focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent',
        isSticky
          ? 'bg-selected text-text'
          : isActive
            ? 'bg-overlay-2 text-text'
            : 'text-text-muted hover:bg-overlay-2 hover:text-text',
      )}
    >
      {leading}
      <span className="flex-1 truncate">{label}</span>
      {hint ? <span className="text-text-faint shrink-0">· {hint}</span> : null}
      {detail ? (
        <span className="text-text-faint shrink-0">· {detail}</span>
      ) : null}
      <span className="tabular-nums shrink-0 w-16 text-right">
        {numbers.millis(ms, { fine: setupTiming === true })}
      </span>
      <span className="tabular-nums shrink-0 w-8 text-right text-text-faint">
        {pct(ms, total)}
      </span>
    </Trigger>
  );
  if (!description) return button;
  return (
    <InfoPopover
      side="left"
      content={
        <div className="flex flex-col gap-1 min-w-[220px]">
          <div className="flex items-center gap-1.5">
            <span className="text-text font-medium">{label}</span>
            {hint ? (
              <span className="text-text-faint text-caption">· {hint}</span>
            ) : null}
          </div>
          <div className="flex items-center gap-2 tabular-nums text-text-muted">
            <span>{numbers.millis(ms, { fine: setupTiming === true })}</span>
            <span className="text-text-faint">·</span>
            <span>{pct(ms, total)} of timeline</span>
          </div>
          {detail ? (
            <div className="text-text-muted leading-snug">{detail}</div>
          ) : null}
          <div className="text-text-faint leading-snug">{description}</div>
        </div>
      }
    >
      {button}
    </InfoPopover>
  );
}

// -----------------------------------------------------------------------------
// Utils
// -----------------------------------------------------------------------------

/** Whole percent of the total; a positive part never reads as 0%. */
function pct(v: number, total: number): string {
  return share(total > 0 ? Math.max(0, v) / total : 0);
}

function clampPct(v: number): number {
  if (!Number.isFinite(v)) return 0;
  return Math.min(100, Math.max(0, v));
}

// -----------------------------------------------------------------------------
// Entry component
// -----------------------------------------------------------------------------

const LATENCY_LAYOUT_CLASS = 'space-y-4';

/** Below this total the responsibility and timeline bars are not drawn. */
export const MIN_CHARTABLE_LATENCY_MS = 5;

export function LatencyTimeline({
  event,
  isPartial,
  isLoading = false,
}: {
  event: RequestEventWithPhase;
  isPartial?: boolean;
  isLoading?: boolean;
}) {
  const numbers = useNumbers();
  const attribution = useMemo(() => computeLatencyAttribution(event), [event]);
  const total = attribution.totalMs;
  const stages = useMemo(
    () => buildStageDetails(event, numbers.bytesHuman),
    [event, numbers],
  );
  const groups = computeStageGroups(event);
  const markers = useMemo(() => buildSseMarkers(event), [event]);
  const isFinalRenewal =
    event._phase === 'final' && event.source_kind === 'renewal';
  const groupOrder = isFinalRenewal ? RENEWAL_GROUP_ORDER : PROXY_GROUP_ORDER;
  const hasMeasuredRenewalCycle =
    isFinalRenewal && event.duration_ms != null && event.duration_ms >= 0;
  const positioned = useMemo(() => {
    let cursor = 0;
    const out = stages.map((s) => {
      const startMs = cursor;
      cursor += s.ms;
      return { ...s, startMs };
    });
    return { positioned: out, unaccountedStartMs: cursor };
  }, [stages]);
  const active = useActiveKey();
  if (isLoading) {
    return (
      <div
        role="status"
        aria-busy="true"
        aria-label="Loading latency detail"
        className={LATENCY_LAYOUT_CLASS}
        data-testid="latency-timeline-region"
      >
        <div className="space-y-2" aria-hidden="true">
          {groupOrder.map((group) => (
            <div key={group}>
              <div className="flex items-center justify-between mb-0.5">
                <Skeleton className="h-2.5 w-16" />
                <Skeleton className="h-2.5 w-20" />
              </div>
              <Skeleton className="h-4 w-full" />
            </div>
          ))}
        </div>
        <div aria-hidden="true">
          <div className="flex items-center justify-between mb-1">
            <Skeleton className="h-2.5 w-20" />
            <Skeleton className="h-2.5 w-16" />
          </div>
          <Skeleton className="h-6 w-full" />
          <Skeleton className="mt-1 h-3 w-full" />
          <div className="mt-2 flex gap-3">
            <Skeleton className="h-2.5 w-12" />
            <Skeleton className="h-2.5 w-14" />
            <Skeleton className="h-2.5 w-12" />
          </div>
        </div>
        <div className="border-t border-subtle pt-1.5" aria-hidden="true">
          <Skeleton className="h-5 w-32" />
        </div>
        <div className="border-t border-subtle pt-1.5" aria-hidden="true">
          <Skeleton className="h-5 w-40" />
        </div>
      </div>
    );
  }

  if (total <= 0 && !hasMeasuredRenewalCycle) {
    return (
      <div
        className="min-h-80 text-body text-text-muted"
        data-testid="latency-timeline-region"
      >
        No latency data recorded.
      </div>
    );
  }

  const unaccounted = groups.unaccounted;
  const protocol = resolveRequestProtocol(event);
  const showStreamLane =
    markers.length > 0 && !isPartial && protocol !== 'http';
  // Under a few milliseconds the proportional bars are noise: every stage
  // rounds to a sliver, so only the itemized stage list stays.
  const tooFastToChart =
    !isPartial && total > 0 && total < MIN_CHARTABLE_LATENCY_MS;

  return (
    <div
      className={LATENCY_LAYOUT_CLASS}
      data-testid="latency-timeline-region"
      data-accounted-ms={groups.accounted}
      data-raw-residual-ms={groups.rawResidual}
      data-downstream-ms={attribution.downstreamMs}
      data-cc-lb-ms={attribution.ccLbMs}
      data-upstream-net-ms={attribution.upstreamNetMs}
      data-upstream-wait-ms={attribution.upstreamWaitMs}
      data-unattributed-ms={attribution.unattributedMs}
    >
      {tooFastToChart ? (
        <p className="text-text-faint" data-testid="latency-too-fast">
          Under {MIN_CHARTABLE_LATENCY_MS} ms, too fast to break down
        </p>
      ) : (
        <>
          <ResponsibilityOverview attribution={attribution} event={event} />
          <section
            aria-label="Chronological request stages"
            className="space-y-2"
          >
            <div className="flex items-center justify-between">
              <span className="text-body-sm font-medium text-text">
                Request timeline
              </span>
            </div>
            <div className="space-y-2" data-testid="latency-stage-groups">
              {groupOrder.map((g) => {
                const items = positioned.positioned.filter(
                  (p) => p.group === g,
                );
                if (items.length === 0) return null;
                const groupSum = items.reduce((a, s) => a + s.ms, 0);
                const groupTotal =
                  g === 'internal_pre' ? groups.internalPre : groupSum;
                const interactiveItems = items.filter(
                  (item) =>
                    item.ms > 0 &&
                    (!item.setupTiming || item.ms / total >= 0.001),
                );
                const anyActive = items.some((it) => active.isActive(it.key));
                const groupItems = stages.filter((s) => s.group === g);
                const groupLabel = GROUP_META[g].label;
                return (
                  <div key={g}>
                    <div className="flex items-center justify-between text-caption mb-0.5">
                      <span
                        className={cx(
                          'flex items-center gap-1.5',
                          anyActive
                            ? 'font-medium text-text'
                            : 'text-text-muted',
                        )}
                      >
                        <span
                          aria-hidden
                          className="h-2 w-2 shrink-0 rounded-sm"
                          style={{
                            backgroundColor: stageShade(g, 0),
                          }}
                        />
                        {groupLabel}
                      </span>
                      <span className="text-text-muted tabular-nums">
                        {numbers.millis(groupTotal)} · {pct(groupTotal, total)}
                      </span>
                    </div>
                    <div className="relative h-3 w-full overflow-hidden rounded-xs bg-progress-track">
                      {interactiveItems.map((it) => (
                        <SegmentButton
                          key={it.key}
                          stage={it}
                          startMs={it.startMs}
                          total={total}
                          active={active}
                          overview={groupItems}
                          groupLabel={groupLabel}
                        />
                      ))}
                    </div>
                  </div>
                );
              })}
              {unaccounted > 0 && (
                <UnaccountedRow
                  ms={unaccounted}
                  startMs={positioned.unaccountedStartMs}
                  total={total}
                  active={active}
                />
              )}
            </div>
          </section>

          {showStreamLane && (
            <SseLane
              markers={markers}
              total={total}
              active={active}
              event={event}
            />
          )}
        </>
      )}

      <StageDetailsList
        stages={stages}
        total={total}
        unaccounted={unaccounted}
        active={active}
      />
      {showStreamLane && (
        <SseDetailsList markers={markers} active={active} protocol={protocol} />
      )}
    </div>
  );
}
