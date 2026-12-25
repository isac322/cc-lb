import { X } from 'lucide-react';
import {
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react';
import type {
  CacheKeepaliveGap,
  CacheKeepaliveTurn,
} from '../../../lib/cacheKeepaliveApi';
import { useNumbers } from '../../../lib/numbers';
import { cx } from '../../ui/primitives';
import { fmtUsdPlain, fmtUsdSigned } from './money';
import {
  buildRailPoints,
  deltaLabel,
  fullTimestamp,
  inSentence,
  type RailPoint,
  railTime,
} from './sessionTimeline';

/** One mark per kind of moment; shape carries the meaning, not colour. */
function Mark({ kind, hit }: Pick<RailPoint, 'kind' | 'hit'>) {
  switch (kind) {
    case 'pulse':
      return hit === false ? (
        <span className="flex size-4 items-center justify-center rounded-full bg-bg text-warn-text">
          <X className="size-4" strokeWidth={2.25} />
        </span>
      ) : (
        <span className="h-3.5 w-1 rounded-xs bg-text" />
      );
    case 'end_hit':
      return <span className="size-3 rounded-full bg-text" />;
    case 'end_not_needed':
      return (
        <span className="size-3 rounded-full border-2 border-text bg-bg" />
      );
    case 'end_waiting':
      return (
        <span className="size-3 rounded-full border-2 border-text-muted border-dashed bg-bg" />
      );
    case 'end_unknown':
      return (
        <span className="flex size-4 items-center justify-center rounded-full bg-bg text-caption text-text-muted">
          ?
        </span>
      );
    case 'end_miss':
      return <span className="h-4 w-0.5 bg-text-muted" />;
    default:
      return <span className="size-2 rounded-full bg-text-muted" />;
  }
}

/** What the marks on these timelines mean, once above all of them. */
export function TimeRailKey({ gaps }: { gaps: readonly CacheKeepaliveGap[] }) {
  const pulses = gaps.flatMap((gap) => gap.pulses);
  const ends = new Set(gaps.map((gap) => gap.ending_kind));
  const all: [boolean, string, Pick<RailPoint, 'kind' | 'hit'>][] = [
    [
      pulses.some((pulse) => pulse.hit),
      'Renewal',
      { kind: 'pulse', hit: true },
    ],
    [
      pulses.some((pulse) => !pulse.hit),
      'Missed renewal',
      { kind: 'pulse', hit: false },
    ],
    [ends.has('followup_hit'), 'Next message', { kind: 'end_hit' }],
    [
      ends.has('followup_before_expiry'),
      'Next message, renewals not needed',
      { kind: 'end_not_needed' },
    ],
    [
      ends.has('capped_no_followup') || ends.has('ttl_expired_no_followup'),
      'No next message',
      { kind: 'end_miss' },
    ],
    [
      ends.has('scheduled_waiting') || ends.has('followup_pending'),
      'Waiting',
      { kind: 'end_waiting' },
    ],
    [ends.has('followup_unknown'), 'Unknown', { kind: 'end_unknown' }],
  ];
  const items = all.filter(([present]) => present);
  return (
    <ul className="flex flex-wrap gap-x-4 gap-y-1 text-caption text-text-muted">
      {items.map(([, label, mark]) => (
        <li key={label} className="flex items-center gap-1.5">
          <span
            aria-hidden="true"
            className="flex h-4 w-4 items-center justify-center"
          >
            <Mark {...mark} />
          </span>
          {label}
        </li>
      ))}
    </ul>
  );
}

function PointDetails({
  point,
  placeBelow,
  id,
}: {
  point: RailPoint;
  placeBelow: boolean;
  id: string;
}) {
  const numbers = useNumbers();
  const rows: [string, string][] = [
    ['Time', point.absTime],
    ['Since the last message', point.sinceUserReq],
    ['Since the last renewal', point.sinceLastRenewal],
  ];
  if (point.kind === 'pulse') {
    rows.push(
      [
        point.spendEstimated ? 'Spent (estimate)' : 'Spent',
        fmtUsdPlain(point.spent ?? null, numbers),
      ],
      ['Net', fmtUsdSigned(point.net ?? null, numbers)],
      ['Next message', point.followUp ?? 'Unknown'],
    );
  }
  if (point.naturalExpiry) {
    rows.push(['Original cache expiry', point.naturalExpiry]);
  }
  return (
    <div
      id={id}
      role="tooltip"
      style={{
        left: `clamp(0px, calc(${point.pct}% - 10rem), max(0px, 100% - 20rem))`,
      }}
      className={cx(
        'glass-strong absolute z-30 w-80 max-w-full rounded-md p-3 tabular-nums',
        placeBelow ? 'top-full' : 'bottom-full',
      )}
    >
      <div className="flex items-baseline justify-between gap-3 text-body-sm">
        <span className="font-medium text-text">{point.title}</span>
        <span
          className={cx(
            'shrink-0',
            point.hit === false ? 'text-warn-text' : 'text-text-muted',
          )}
        >
          {point.badgeText}
        </span>
      </div>
      <dl className="mt-2 flex flex-col gap-1 text-body-sm">
        {rows.map(([label, value]) => (
          <div
            key={label}
            className="flex flex-wrap items-baseline justify-between gap-x-3"
          >
            <dt className="text-text-muted">{label}</dt>
            <dd className="text-text">{value}</dd>
          </div>
        ))}
      </dl>
      {point.explanation ? (
        <p className="mt-2 text-body-sm text-text-muted">{point.explanation}</p>
      ) : null}
    </div>
  );
}

const outcomeOf = (gap: CacheKeepaliveGap, at: string) => {
  switch (gap.ending_kind) {
    case 'followup_hit':
      return `Next message ${at}`;
    case 'followup_before_expiry':
      return `Not needed, next message ${at}`;
    case 'followup_pending':
      return 'Waiting to confirm the next message';
    case 'scheduled_waiting':
      return 'Waiting for the next message';
    case 'followup_unknown':
      return `Next message unknown after ${at}`;
    default:
      return `No next message by ${at}`;
  }
};

/**
 * One pause of a session: when it went idle, each renewal, and how it ended.
 * One Tab stop; Left, Right, Home and End move along the rail.
 */
export function TimeRail({
  gap,
  title,
  showTokens,
  maxAttempts,
  renewalScheduled,
  placeDetailsBelow,
  turns,
  synthesized,
}: {
  gap: CacheKeepaliveGap;
  title: string;
  /** The cached size, left out while it equals the pause before. */
  showTokens: boolean;
  maxAttempts: number;
  renewalScheduled: boolean;
  placeDetailsBelow: boolean;
  turns: Array<CacheKeepaliveTurn | undefined>;
  synthesized: boolean;
}) {
  const numbers = useNumbers();
  const [hoveredId, setHoveredId] = useState<string | null>(null);
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const [pinnedId, setPinnedId] = useState<string | null>(null);
  const [stopId, setStopId] = useState('start');
  const railRef = useRef<HTMLDivElement>(null);
  const detailsId = useId();
  const points = buildRailPoints(gap, maxAttempts, numbers, turns, synthesized);
  const activeId = pinnedId ?? hoveredId ?? focusedId;
  const activePoint = points.find((point) => point.id === activeId) ?? null;
  const tabStop = points.some((point) => point.id === stopId)
    ? stopId
    : 'start';

  useEffect(() => {
    if (!activeId) return;
    const dismiss = () => {
      setPinnedId(null);
      setHoveredId(null);
      setFocusedId(null);
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (
        !(target instanceof Element) ||
        !railRef.current?.contains(target) ||
        !target.closest('[data-rail-point], [role="tooltip"]')
      ) {
        dismiss();
      }
    };
    // Escape closes the details first, the drawer second.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      dismiss();
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [activeId]);

  const onRailKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const buttons = Array.from(
      event.currentTarget.querySelectorAll<HTMLElement>('[data-rail-point]'),
    );
    const at = buttons.indexOf(event.target as HTMLElement);
    if (at < 0) return;
    const targets: Record<string, number> = {
      ArrowLeft: at - 1,
      ArrowRight: at + 1,
      Home: 0,
      End: buttons.length - 1,
    };
    const to = targets[event.key];
    if (to === undefined) return;
    event.preventDefault();
    setPinnedId(null);
    buttons[to]?.focus();
  };

  const count = gap.pulses.length;
  const length = deltaLabel(gap.total_duration_sec);
  return (
    <div className="tabular-nums">
      <div className="grid grid-cols-[minmax(0,1fr)_auto] items-baseline gap-x-4">
        <div className="flex flex-wrap items-baseline gap-x-2">
          <h4 className="text-body font-medium text-text">{title}</h4>
          <span className="text-body-sm text-text-muted">
            idle from {inSentence(railTime(gap.pause_at_ms, numbers))}
            {showTokens && gap.cached_tokens > 0
              ? `, ${numbers.compact(gap.cached_tokens)} tokens cached`
              : ''}
          </span>
        </div>
        <span className="text-body font-medium text-text">
          {fmtUsdSigned(gap.net_pnl_usd, numbers)}
        </span>
      </div>
      <div
        ref={railRef}
        className="relative mx-2 mt-1 flex h-8 items-center max-lg:h-11"
        onMouseLeave={() => setHoveredId(null)}
        onKeyDown={onRailKeyDown}
      >
        <div aria-hidden="true" className="h-0.5 w-full bg-progress-track" />
        {points.map((point, index) => {
          const active = activeId === point.id;
          const nearest = Math.min(
            index > 0 ? point.pct - points[index - 1].pct : 100,
            index < points.length - 1 ? points[index + 1].pct - point.pct : 100,
          );
          return (
            <button
              key={point.id}
              type="button"
              data-rail-point={point.id}
              tabIndex={point.id === tabStop ? 0 : -1}
              aria-label={`${point.title}, ${point.badgeText}, ${point.absTime}`}
              aria-pressed={pinnedId === point.id}
              aria-describedby={active ? detailsId : undefined}
              style={
                {
                  left: `${point.pct}%`,
                  '--rail-hit-width': `${nearest}%`,
                } as CSSProperties
              }
              onPointerEnter={(event) => {
                if (event.pointerType === 'mouse') setHoveredId(point.id);
              }}
              onFocus={() => {
                setStopId(point.id);
                setFocusedId(point.id);
              }}
              onBlur={() =>
                setFocusedId((current) =>
                  current === point.id ? null : current,
                )
              }
              onClick={() => {
                setPinnedId((current) =>
                  current === point.id ? null : point.id,
                );
                setHoveredId(null);
                setFocusedId(null);
              }}
              className={cx(
                'absolute flex h-6 w-6 -translate-x-1/2 items-center justify-center rounded-sm focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-accent max-lg:h-11 max-lg:w-[clamp(1.5rem,var(--rail-hit-width),2.75rem)]',
                active && 'bg-overlay-6',
              )}
            >
              <span aria-hidden="true" className="flex">
                <Mark kind={point.kind} hit={point.hit} />
              </span>
            </button>
          );
        })}
        {activePoint ? (
          <PointDetails
            point={activePoint}
            placeBelow={placeDetailsBelow}
            id={detailsId}
          />
        ) : null}
      </div>
      <div className="flex flex-wrap justify-between gap-x-4 gap-y-0.5 text-body-sm text-text-muted">
        <span>
          {count > 0
            ? `${count} ${count === 1 ? 'renewal' : 'renewals'}, ${fmtUsdPlain(gap.spent_usd, numbers)} spent`
            : renewalScheduled
              ? `Next renewal ${length} after the last message`
              : 'No renewals'}
        </span>
        <span>
          {outcomeOf(
            gap,
            inSentence(railTime(gap.ending_at_ms, numbers, gap.pause_at_ms)),
          )}
          {count > 0 || !renewalScheduled ? `, ${length} idle` : ''}
        </span>
      </div>
      {gap.ending_kind === 'followup_before_expiry' ? (
        <p className="mt-1 text-body-sm text-text-muted">
          The original cache was still warm
          {gap.natural_expiry_ms !== null ? (
            <>
              {' '}
              until{' '}
              <time dateTime={new Date(gap.natural_expiry_ms).toISOString()}>
                {inSentence(fullTimestamp(gap.natural_expiry_ms, numbers))}
              </time>
            </>
          ) : null}
        </p>
      ) : null}
    </div>
  );
}
