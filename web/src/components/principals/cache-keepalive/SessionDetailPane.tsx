import { ArrowLeft, Check, Copy } from 'lucide-react';
import { type ReactNode, useEffect, useRef } from 'react';
import { ApiError } from '../../../lib/api';
import type {
  CacheKeepaliveHorizon,
  CacheKeepaliveRow,
  CacheKeepaliveTurn,
} from '../../../lib/cacheKeepaliveApi';
import { useNumbers } from '../../../lib/numbers';
import { useCacheKeepaliveSessionDetail } from '../../../lib/queries';
import { useCopyButton } from '../../../lib/useCopyButton';
import { LoadFailure } from '../../ui/LoadFailure';
import {
  Button,
  cx,
  IconButton,
  Notice,
  Skeleton,
  StatusBadge,
} from '../../ui/primitives';
import { RelativeTime } from '../../ui/RelativeTime';
import {
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../../ui/Table';
import {
  fmtUsdPlain,
  fmtUsdSigned,
  savedBreakdown,
  savedHeadline,
} from './money';
import { sessionReason, sessionStateDisplay } from './sessionStateDisplay';
import {
  followUpLabel,
  fullTimestamp,
  matchGapTurns,
  railTime,
  shortThreadDisplay,
  synthesizeGapsFromTurns,
} from './sessionTimeline';
import { TimeRail, TimeRailKey } from './TimeRail';

interface Props {
  principalId: string;
  sessionId: string;
  horizon?: CacheKeepaliveHorizon;
  rowFingerprint?: string | null;
  rowLifecycle?: Pick<CacheKeepaliveRow, 'generation' | 'state' | 'is_active'>;
  onClose: () => void;
  /** The detail replaced the list: its title takes focus once it is there. */
  takeFocus?: boolean;
}

/** The way back where the detail replaced the list; not beside it. */
export function BackToSessions({
  onClick,
  className,
}: {
  onClick: () => void;
  className?: string;
}) {
  return (
    <Button
      variant="ghost"
      className={cx('md:hidden', className)}
      iconLeft={<ArrowLeft aria-hidden="true" strokeWidth={1.75} />}
      onClick={onClick}
    >
      Back to sessions
    </Button>
  );
}

const TTL_LABEL = {
  '5m': '5-minute cache',
  '30m': '30-minute cache',
  '1h': '1-hour cache',
  '12h': '12-hour retention',
} as const;

const renewed = (turn: CacheKeepaliveTurn) => turn.renewals > 0;

function RenewalTable({
  label,
  turns,
}: {
  label: string;
  turns: CacheKeepaliveTurn[];
}) {
  const numbers = useNumbers();
  const ordered = [...turns].sort((a, b) => a.time_ms - b.time_ms);
  return (
    <div className="min-w-0 tabular-nums">
      <h4 className="text-body font-medium text-text">{label}</h4>
      <Table aria-label={`${label} renewals`}>
        <TableHead sticky={false}>
          <tr>
            <TableHeadCell>Renewal</TableHeadCell>
            <TableHeadCell>Time</TableHeadCell>
            <TableHeadCell>Next message</TableHeadCell>
            <TableHeadCell numeric>Net</TableHeadCell>
          </tr>
        </TableHead>
        <tbody>
          {ordered.map((turn) => (
            <TableRow key={`${turn.turn_number}-${turn.time_ms}`} dense>
              <TableCell>
                #{turn.turn_number}{' '}
                <span
                  className={
                    renewed(turn) ? 'text-text-muted' : 'text-warn-text'
                  }
                >
                  {renewed(turn) ? 'renewed' : 'missed'}
                </span>
              </TableCell>
              <TableCell>
                <time dateTime={new Date(turn.time_ms).toISOString()}>
                  {railTime(turn.time_ms, numbers, ordered[0]?.time_ms)}
                </time>
              </TableCell>
              <TableCell>{followUpLabel(turn)}</TableCell>
              <TableCell numeric>{fmtUsdSigned(turn.pnl, numbers)}</TableCell>
            </TableRow>
          ))}
        </tbody>
      </Table>
    </div>
  );
}

export function SessionDetailPane({
  principalId,
  sessionId,
  horizon,
  rowFingerprint,
  rowLifecycle,
  onClose,
  takeFocus = false,
}: Props) {
  const titleRef = useRef<HTMLHeadingElement>(null);
  const query = useCacheKeepaliveSessionDetail(
    principalId,
    sessionId,
    horizon ?? 'all',
    rowFingerprint,
    rowLifecycle,
  );
  const numbers = useNumbers();
  const { copied, copy } = useCopyButton();
  const loaded = query.data !== undefined;
  useEffect(() => {
    if (takeFocus && loaded) titleRef.current?.focus();
  }, [takeFocus, loaded]);

  if (query.isLoading) {
    return (
      <section
        className="min-w-0 px-4 py-4 md:px-6"
        data-testid="session-detail-loading"
        aria-label="Session detail"
        aria-busy="true"
      >
        <span className="sr-only" role="status">
          Loading session detail
        </span>
        <BackToSessions onClick={onClose} className="mb-2 -ml-3" />
        <Skeleton className="h-5 w-64 max-w-full" />
        <Skeleton className="mt-3 h-4 w-48" />
        <Skeleton className="mt-2 h-4 w-72 max-w-full" />
        {[0, 1].map((row) => (
          <div key={row} className="mt-8 flex flex-col gap-3">
            <Skeleton className="h-4 w-56" />
            <Skeleton className="h-1 w-full" />
            <Skeleton className="h-4 w-40" />
          </div>
        ))}
      </section>
    );
  }

  if (
    !query.data ||
    (query.error instanceof ApiError && query.error.status === 404)
  ) {
    const gone = query.error instanceof ApiError && query.error.status === 404;
    return (
      <section
        className="min-w-0 px-4 py-4 md:px-6"
        data-testid="session-detail-error"
        aria-label="Session detail"
        aria-busy="false"
      >
        <BackToSessions onClick={onClose} className="mb-2 -ml-3" />
        {gone ? (
          <>
            <div role="alert">
              <p className="text-title-card text-text">
                This session is no longer available
              </p>
              <p className="mt-1 text-body text-text-muted">
                Its record was removed.
              </p>
            </div>
            <Button className="mt-3" onClick={() => query.refetch()}>
              Check again
            </Button>
          </>
        ) : (
          <LoadFailure
            what="the session"
            error={query.error}
            onRetry={query.refetch}
          />
        )}
      </section>
    );
  }

  const session = query.data;
  const synthesized = !session.gaps?.length;
  const railGaps =
    session.ttl === '12h'
      ? []
      : session.gaps && session.gaps.length > 0
        ? session.gaps
        : synthesizeGapsFromTurns(session);
  const railTurns = matchGapTurns(railGaps, session.turns, synthesized);
  const matched = new Set(
    railTurns.flat().filter((turn) => turn !== undefined),
  );
  const unmatched = session.turns.filter((turn) => !matched.has(turn));

  const labels = new Map<string, string>();
  const labelOf = (cycleId: string | null) => {
    if (cycleId === null) return 'Pause';
    const label = labels.get(cycleId) ?? `Pause ${labels.size + 1}`;
    labels.set(cycleId, label);
    return label;
  };
  for (const gap of railGaps) labelOf(gap.cycle_id);
  const turnsByCycle = new Map<string | null, CacheKeepaliveTurn[]>();
  for (const turn of [...session.turns].sort((a, b) => a.time_ms - b.time_ms)) {
    labelOf(turn.cycle_id);
    const turns = turnsByCycle.get(turn.cycle_id) ?? [];
    turns.push(turn);
    turnsByCycle.set(turn.cycle_id, turns);
  }
  const tableCycles = [...labels.keys(), null].filter((id) =>
    turnsByCycle.has(id),
  );

  const state = sessionStateDisplay(session.state);
  const outcomes = session.follow_up_outcomes;
  const followUps = (
    [
      [outcomes.observed, 'seen'],
      [outcomes.not_needed, 'before a renewal was needed'],
      [outcomes.no_follow_up, 'never came'],
      [outcomes.unknown, 'unknown'],
      [outcomes.pending, 'still awaited'],
    ] as const
  ).filter(([count]) => count > 0);

  const notes: { id: string; text: ReactNode; testId?: string }[] = [];
  if (session.state === 'in_request') {
    notes.push({
      id: 'in-request',
      text: 'Waits for the running request.',
    });
  } else if (
    session.reason &&
    ((session.state === 'cancelled' && session.cancel_reason) ||
      session.state === 'expired' ||
      (railGaps.length === 0 && session.state !== 'cancelled'))
  ) {
    notes.push({ id: 'reason', text: sessionReason(session) });
  }
  if (session.ttl === '12h') {
    notes.push({
      id: 'retention',
      testId: 'cache-keepalive-12h-retention',
      text: 'Kept 12 hours by the provider, never renewed.',
    });
  }

  return (
    <section
      className="min-w-0 px-4 py-4 md:px-6"
      data-testid="session-detail-content"
      aria-label="Session detail"
      aria-busy="false"
    >
      <BackToSessions onClick={onClose} className="mb-2 -ml-3" />
      <header className="tabular-nums">
        <div className="flex items-start justify-between gap-2">
          <h3
            ref={titleRef}
            tabIndex={-1}
            className="min-w-0 rounded-xs text-title-section text-text [overflow-wrap:anywhere] focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
          >
            {savedHeadline(session.net_pnl, numbers, fmtUsdPlain)}
          </h3>
          <span className="flex min-h-6 shrink-0 items-center">
            <StatusBadge
              tone={session.error !== null ? 'danger' : state.tone}
              label={state.label}
            />
          </span>
        </div>
        <p className="mt-0.5 max-w-[65ch] text-body text-text-muted">
          {savedBreakdown(
            session.total_avoided,
            session.total_spent,
            numbers,
            fmtUsdPlain,
          )}
        </p>
        <p className="mt-2 text-body-sm text-text-muted">
          Last request <RelativeTime ts={session.last_message_at_ms} />
          {session.upstream ? ` on ${session.upstream}` : ''}
          {session.ttl ? `, ${TTL_LABEL[session.ttl]}` : ''}
        </p>
        {followUps.length > 0 ? (
          <p className="text-body-sm text-text-muted">
            Next messages:{' '}
            {followUps.map(([count, label]) => `${count} ${label}`).join(', ')}
          </p>
        ) : null}
        <div className="mt-1 flex items-center gap-1">
          <span className="min-w-0 font-mono text-data text-text-muted [overflow-wrap:anywhere]">
            {shortThreadDisplay(session.id)}
          </span>
          <IconButton
            label="Copy session ID"
            onClick={() => void copy(session.id, 'Session ID')}
          >
            {copied ? (
              <Check aria-hidden="true" strokeWidth={1.75} />
            ) : (
              <Copy aria-hidden="true" strokeWidth={1.75} />
            )}
          </IconButton>
        </div>
      </header>

      <div className="mt-4 flex flex-col gap-6">
        {query.isError ? (
          <LoadFailure
            stale
            what="the session"
            error={query.error}
            onRetry={query.refetch}
          />
        ) : null}
        {session.error !== null ? (
          <Notice tone="danger" title="The last renewal failed">
            <span className="[overflow-wrap:anywhere]">{session.error}</span>
          </Notice>
        ) : null}
        {notes.map((note) => (
          <p
            key={note.id}
            data-testid={note.testId}
            className="max-w-[65ch] text-body text-text"
          >
            {note.text}
          </p>
        ))}

        {railGaps.length > 0 ? (
          <div data-testid="session-detail-time-rail" key={sessionId}>
            <TimeRailKey gaps={railGaps} />
            <div className="mt-3 flex flex-col divide-y divide-subtle border-t border-subtle">
              {railGaps.map((gap, index) => {
                const title = labelOf(gap.cycle_id);
                return (
                  <section
                    key={gap.cycle_id ?? `${gap.pause_at_ms}-${index}`}
                    aria-label={`${title} timeline`}
                    className="py-4"
                  >
                    <TimeRail
                      gap={gap}
                      showTokens={
                        index === 0 ||
                        gap.cached_tokens !== railGaps[index - 1].cached_tokens
                      }
                      title={title}
                      turns={railTurns[index]}
                      synthesized={synthesized}
                      maxAttempts={session.max_attempts}
                      renewalScheduled={
                        session.is_active &&
                        (session.state === 'scheduled' ||
                          session.state === 'renewed') &&
                        gap.ending_kind === 'scheduled_waiting'
                      }
                      placeDetailsBelow={index === 0}
                    />
                  </section>
                );
              })}
            </div>
          </div>
        ) : null}

        {railGaps.length === 0 && tableCycles.length > 0 ? (
          <section
            aria-label="Renewals by pause"
            className="flex flex-col gap-6"
          >
            {tableCycles.map((cycleId) => (
              <RenewalTable
                key={cycleId ?? 'unknown-cycle'}
                label={labelOf(cycleId)}
                turns={turnsByCycle.get(cycleId) ?? []}
              />
            ))}
          </section>
        ) : null}

        {railGaps.length > 0 && unmatched.length > 0 ? (
          <section
            aria-label="Additional renewal evidence"
            className="tabular-nums"
          >
            <h4 className="text-body font-medium text-text">Other renewals</h4>
            <ul className="mt-2 divide-y divide-subtle border-t border-subtle text-body-sm">
              {unmatched.map((turn) => (
                <li
                  key={`${turn.cycle_id}-${turn.turn_number}-${turn.time_ms}`}
                  className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 py-2"
                >
                  <span className="text-text">
                    Renewal #{turn.turn_number}{' '}
                    <span
                      className={
                        renewed(turn) ? 'text-text-muted' : 'text-warn-text'
                      }
                    >
                      {renewed(turn) ? 'renewed' : 'missed'}
                    </span>
                  </span>
                  <time
                    dateTime={new Date(turn.time_ms).toISOString()}
                    className="text-text-muted"
                  >
                    {fullTimestamp(turn.time_ms, numbers)}
                  </time>
                  <span className="text-text-muted">
                    Next message: {followUpLabel(turn).toLowerCase()}
                  </span>
                  <span className="text-text">
                    {fmtUsdSigned(turn.pnl, numbers)}
                  </span>
                </li>
              ))}
            </ul>
          </section>
        ) : null}
      </div>
    </section>
  );
}
