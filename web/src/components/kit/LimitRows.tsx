import { Coins, TriangleAlert } from 'lucide-react';
import { type ReactNode, useMemo } from 'react';
import { windowLabel } from '../../lib/api';
import { resetText } from '../../lib/limitVerdict';
import { useNumbers } from '../../lib/numbers';
import {
  formatQuotaPercent,
  limitSeverity,
  QUOTA_SEVERITY_TEXT_CLASS,
  type QuotaSeverity,
} from '../../lib/quotaSeverity';
import type { LimitView } from '../../lib/upstreamState';
import { HelpIcon } from '../ui/HelpIcon';
import { Lane } from '../ui/Lane';
import { cx, Hint, Skeleton } from '../ui/primitives';
import { WindowSwatch } from '../ui/WindowSwatch';

export interface LimitRowData {
  /** Decides the colour. */
  window: string;
  /** "7d (Fable)". */
  label: string;
  /** "Weekly limit, Fable only": title and accessible name. */
  name: string;
  usedPct: number | null;
  /** Even pace, 0 to 100. */
  pacePct: number | null;
  severity: QuotaSeverity;
  /** Unix seconds. */
  resetsAt: number | null;
  /** Stands in for the figures of a limit without a reading. */
  status?: string | undefined;
  /** What to know about the figure, behind a help icon. */
  caveat?: ReactNode;
  /** A line under the meter, e.g. "$68.26 of $200.00". */
  note?: ReactNode;
}

/** The row of one limit of one upstream. */
export function limitRowOf(limit: LimitView): LimitRowData {
  const { window, name, usedPct, resetsAt, verdict } = limit;
  const unread =
    verdict.kind === 'not_reported' || verdict.kind === 'no_reading';
  const stale = verdict.kind === 'stale';
  return {
    window,
    label: window.startsWith('period_unknown')
      ? name.short
      : windowLabel(window),
    name: name.full,
    usedPct: unread ? null : usedPct,
    pacePct: verdict.pacePct,
    severity: limitSeverity(unread || stale ? null : usedPct),
    // A window that has not opened has no reset, whatever the provider says.
    resetsAt: verdict.kind === 'not_started' ? null : resetsAt,
    ...(unread ? { status: verdict.title } : {}),
    ...(stale ? { note: verdict.title } : {}),
  };
}

/** A used share in severity ink; an icon says the same without colour. */
export function UsedPercent({
  usedPct,
  severity,
  className,
}: {
  usedPct: number | null;
  severity: QuotaSeverity;
  className?: string;
}) {
  const words =
    usedPct !== null && usedPct >= 100
      ? 'used up'
      : severity === 'warn'
        ? 'nearly full'
        : undefined;
  return (
    <span
      className={cx(
        'inline-flex items-center justify-end gap-1 font-medium whitespace-nowrap tabular-nums',
        QUOTA_SEVERITY_TEXT_CLASS[severity],
        className,
      )}
      title={
        words ? `${words.charAt(0).toUpperCase()}${words.slice(1)}` : undefined
      }
    >
      {words ? (
        <TriangleAlert
          aria-hidden="true"
          className="size-3.5"
          strokeWidth={2}
        />
      ) : null}
      {formatQuotaPercent(usedPct)}
      <span className="sr-only">{` used${words ? `, ${words}` : ''}`}</span>
    </span>
  );
}

/**
 * Columns from 18rem; on less room (a small phone, enlarged text) each limit
 * wraps, with its meter on a line of its own.
 */
const ROW =
  'flex flex-wrap items-center gap-x-3 @min-[18rem]:col-span-full @min-[18rem]:grid @min-[18rem]:grid-cols-subgrid';
const COLUMNS_ONLY = 'hidden @min-[18rem]:block';

/** The time left; the exact moment on hover, focus or a tap when `at` is set. */
function ResetTime({
  at,
  children,
}: {
  at: string | null;
  children: ReactNode;
}) {
  const className = 'text-right whitespace-nowrap text-text-muted';
  if (at === null) return <span className={className}>{children}</span>;
  return (
    <Hint label={at} openOnActivate>
      <button
        type="button"
        className={cx(
          className,
          'cursor-help rounded-xs focus-visible:outline-2 focus-visible:outline-accent max-lg:min-h-11',
        )}
      >
        {children}
      </button>
    </Hint>
  );
}

/**
 * Where every limit of one pool or upstream stands. The rows are the legend
 * of the chart beside them: pressing a row makes its line stand out, and
 * Escape or a second press puts all lines back.
 */
export function LimitRows({
  limits,
  credits,
  isolated = null,
  onIsolate,
  legend = true,
  className,
}: {
  limits: readonly LimitRowData[];
  /** A balance is no limit: it has a figure, but no meter. */
  credits?: { balance: string; note?: string | null } | null | undefined;
  isolated?: string | null;
  onIsolate?: (window: string | null) => void;
  /** Names the pace mark; one place per page does. */
  legend?: boolean;
  className?: string;
}) {
  const { momentLabel } = useNumbers();
  const now = Date.now() / 1000;
  // As in the rows: an old reading's reset is left out.
  const timed = limits.some(
    ({ status, note, resetsAt }) =>
      !status && !(note && resetsAt !== null && resetsAt <= now),
  );
  const paced = useMemo(
    () => legend && limits.some(({ pacePct }) => pacePct !== null),
    [legend, limits],
  );
  return (
    <div className={cx('@container', className)}>
      <div className="flex flex-col gap-x-3 text-body-sm tabular-nums @max-[18rem]:gap-y-2 @min-[18rem]:grid @min-[18rem]:grid-cols-[fit-content(38%)_minmax(4rem,1fr)_max-content_max-content]">
        <div
          aria-hidden="true"
          className={cx(ROW, 'h-5 text-caption text-text-faint')}
        >
          <span className={COLUMNS_ONLY} />
          <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
            {paced ? (
              <>
                <span className="inline-block h-2.5 w-0.5 bg-text" />
                Even pace
              </>
            ) : null}
          </span>
          <span className={cx(COLUMNS_ONLY, 'text-right')}>Used</span>
          <span className={cx(COLUMNS_ONLY, 'text-right')}>
            {timed ? 'Resets in' : null}
          </span>
        </div>
        <ul
          className="contents"
          onKeyDown={(event) => {
            if (event.key !== 'Escape' || !onIsolate || isolated === null) {
              return;
            }
            event.stopPropagation();
            onIsolate(null);
          }}
        >
          {limits.map((limit) => {
            const { window, label, name, usedPct, pacePct, resetsAt } = limit;
            const chosen = isolated === window;
            const resets =
              limit.status ||
              resetsAt === null ||
              (limit.note && resetsAt <= now)
                ? null
                : `Resets ${momentLabel(resetsAt)}`;
            const title = (
              <>
                <WindowSwatch window={window} />
                <span
                  aria-hidden="true"
                  className="min-w-0 text-left wrap-anywhere"
                >
                  {label}
                </span>
                <span className="sr-only">{name}</span>
              </>
            );
            return (
              <li
                key={window}
                className={cx(
                  ROW,
                  'group/limit relative min-h-[1.625rem]',
                  onIsolate && 'max-lg:min-h-11',
                )}
                data-window={window}
              >
                <span className="mr-auto inline-flex items-center gap-1.5 @min-[18rem]:mr-0">
                  {onIsolate ? (
                    <Hint
                      // A tap shows it too: the exact reset is only here.
                      openOnActivate
                      label={
                        <>
                          {name}
                          {resets ? (
                            <span className="block">{resets}</span>
                          ) : null}
                          <span className="block text-text-muted">
                            {chosen
                              ? 'Show all limits alike'
                              : 'Highlight in the chart'}
                          </span>
                        </>
                      }
                    >
                      <button
                        type="button"
                        aria-pressed={chosen}
                        onClick={() => onIsolate(chosen ? null : window)}
                        className={cx(
                          // The whole row answers.
                          'inline-flex items-center gap-2 rounded-xs text-text-muted after:absolute after:inset-0 after:z-1 group-hover/limit:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 group-active/limit:text-text lg:min-h-6',
                          'underline decoration-text-faint underline-offset-4 group-hover/limit:decoration-solid',
                          chosen
                            ? 'font-medium text-text decoration-solid'
                            : 'decoration-dotted',
                        )}
                      >
                        {title}
                      </button>
                    </Hint>
                  ) : (
                    <span
                      title={name}
                      className="inline-flex items-center gap-2 text-text-muted"
                    >
                      {title}
                    </span>
                  )}
                  {limit.caveat ? (
                    <span className="relative z-2 inline-flex">
                      <HelpIcon
                        label={`${name}, about this figure`}
                        text={limit.caveat}
                      />
                    </span>
                  ) : null}
                </span>
                {limit.status ? (
                  <span className="text-text-faint @min-[18rem]:col-span-3">
                    {limit.status}
                  </span>
                ) : (
                  <>
                    <Lane
                      size="sm"
                      className="order-1 @min-[18rem]:order-none"
                      window={window}
                      usedPct={usedPct}
                      pacePct={pacePct}
                      label={name}
                      valueText={[
                        `${formatQuotaPercent(usedPct)} used`,
                        pacePct === null
                          ? null
                          : `even pace ${formatQuotaPercent(pacePct)}`,
                      ]
                        .filter(Boolean)
                        .join(', ')}
                    />
                    <UsedPercent usedPct={usedPct} severity={limit.severity} />
                    <ResetTime at={onIsolate ? null : resets}>
                      {resetsAt !== null && resetsAt > now ? (
                        <span className="@min-[18rem]:sr-only">resets in </span>
                      ) : null}
                      {/* The note already says the reading is old. */}
                      {limit.note && resetsAt !== null && resetsAt <= now
                        ? null
                        : resetText(limit, now)}
                    </ResetTime>
                  </>
                )}
                {limit.note ? (
                  <span className="order-1 basis-full text-caption text-text-faint @min-[18rem]:order-none @min-[18rem]:col-span-3 @min-[18rem]:col-start-2 @min-[18rem]:-mt-0.5 @min-[18rem]:pb-1">
                    {limit.note}
                  </span>
                ) : null}
              </li>
            );
          })}
          {credits ? (
            <li className={cx(ROW, 'min-h-[1.625rem]')} data-slot="credits">
              <span className="mr-auto inline-flex items-center gap-2 text-text-muted @min-[18rem]:mr-0">
                <Coins
                  aria-hidden="true"
                  className="size-2.5 shrink-0"
                  strokeWidth={2}
                />
                Credits
                {credits.note ? (
                  <HelpIcon
                    label="About the credit balance"
                    text={credits.note}
                  />
                ) : null}
              </span>
              <span className={COLUMNS_ONLY} />
              <span className="text-right font-medium text-text">
                {credits.balance}
              </span>
              <span className={COLUMNS_ONLY} />
            </li>
          ) : null}
        </ul>
      </div>
    </div>
  );
}

/** Keeps the height of `count` rows while their readings load. */
export function LimitRowsSkeleton({ count = 3 }: { count?: number }) {
  return (
    <div aria-hidden="true" className="flex flex-col">
      <div className="h-5" />
      {Array.from({ length: count }, (_, index) => (
        <div
          key={index}
          className="flex h-[1.625rem] max-lg:h-11 items-center gap-3"
        >
          <Skeleton className="h-3.5 w-12" />
          <Skeleton className="h-1 flex-1" />
          <Skeleton className="h-3.5 w-20" />
        </div>
      ))}
    </div>
  );
}
