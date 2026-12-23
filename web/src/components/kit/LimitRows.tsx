import { CircleAlert, Coins, TriangleAlert } from 'lucide-react';
import { type ReactNode, useMemo } from 'react';
import { windowLabel } from '../../lib/api';
import { duration, useNumbers } from '../../lib/numbers';
import {
  formatQuotaPercent,
  QUOTA_SEVERITY_TEXT_CLASS,
  type QuotaSeverity,
  quotaSeverity,
} from '../../lib/quotaSeverity';
import type { LimitView } from '../../lib/upstreamState';
import { HelpIcon } from '../ui/HelpIcon';
import { Lane } from '../ui/Lane';
import { cx, Skeleton } from '../ui/primitives';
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
  /** What to know about the figure, behind a warning icon. */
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
    severity: limitSeverity(unread || stale ? null : usedPct, verdict.pacePct),
    resetsAt,
    ...(unread ? { status: verdict.title } : {}),
    ...(stale ? { note: verdict.title } : {}),
  };
}

/** Far ahead of even pace, or used up. */
export function limitSeverity(
  usedPct: number | null,
  pacePct: number | null,
): QuotaSeverity {
  return usedPct !== null && usedPct >= 100
    ? 'danger'
    : quotaSeverity(usedPct, pacePct);
}

const SEVERITY_WORDS: Partial<Record<QuotaSeverity, string>> = {
  warn: 'ahead of even pace',
  danger: 'far ahead of even pace',
};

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
    usedPct !== null && usedPct >= 100 ? 'used up' : SEVERITY_WORDS[severity];
  const Icon = severity === 'danger' ? CircleAlert : TriangleAlert;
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
        <Icon aria-hidden="true" className="size-3.5" strokeWidth={2} />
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

/**
 * Where every limit of one pool or upstream stands. The rows are the legend
 * of the chart beside them: pressing a name makes its line stand out.
 */
export function LimitRows({
  limits,
  credits,
  isolated = null,
  onIsolate,
  className,
}: {
  limits: readonly LimitRowData[];
  /** A balance is no limit: it has a figure, but no meter. */
  credits?: { balance: string; note?: string | null } | null | undefined;
  isolated?: string | null;
  onIsolate?: (window: string | null) => void;
  className?: string;
}) {
  const { momentLabel } = useNumbers();
  const now = Date.now() / 1000;
  const paced = useMemo(
    () => limits.some(({ pacePct }) => pacePct !== null),
    [limits],
  );
  return (
    <div className={cx('@container', className)}>
      <div className="flex flex-col gap-x-3 text-body-sm tabular-nums @max-[18rem]:gap-y-2 @min-[18rem]:grid @min-[18rem]:grid-cols-[max-content_minmax(2.5rem,1fr)_max-content_max-content]">
        <div
          aria-hidden="true"
          className={cx(ROW, 'h-5 text-caption text-text-faint')}
        >
          <span className={COLUMNS_ONLY} />
          <span className="inline-flex items-center gap-1.5">
            {paced ? (
              <>
                <span className="inline-block h-2.5 w-0.5 bg-text" />
                Even pace
              </>
            ) : null}
          </span>
          <span className={cx(COLUMNS_ONLY, 'text-right')}>Used</span>
          <span className={cx(COLUMNS_ONLY, 'text-right')}>Resets in</span>
        </div>
        <ul className="contents">
          {limits.map((limit) => {
            const { window, label, name, usedPct, pacePct, resetsAt } = limit;
            const chosen = isolated === window;
            const title = (
              <>
                <WindowSwatch window={window} />
                <span aria-hidden="true" className="whitespace-nowrap">
                  {label}
                </span>
                <span className="sr-only">{name}</span>
              </>
            );
            return (
              <li
                key={window}
                className={cx(ROW, 'min-h-[1.625rem]')}
                data-window={window}
              >
                <span className="mr-auto inline-flex items-center gap-1.5 @min-[18rem]:mr-0">
                  {onIsolate ? (
                    <button
                      type="button"
                      aria-pressed={chosen}
                      title={
                        chosen
                          ? 'Show all limits alike'
                          : `${name}. Press to pick out its line`
                      }
                      onClick={() => onIsolate(chosen ? null : window)}
                      className={cx(
                        'touch-target inline-flex items-center gap-2 rounded-xs text-text-muted hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-6',
                        chosen &&
                          'font-medium text-text underline underline-offset-4',
                      )}
                    >
                      {title}
                    </button>
                  ) : (
                    <span
                      title={name}
                      className="inline-flex items-center gap-2 text-text-muted"
                    >
                      {title}
                    </span>
                  )}
                  {limit.caveat ? (
                    <HelpIcon
                      tone="warn"
                      label={`${name}, about this figure`}
                      text={limit.caveat}
                    />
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
                    <span
                      className="text-right whitespace-nowrap text-text-muted"
                      title={
                        resetsAt === null
                          ? 'No reset reported'
                          : `Resets ${momentLabel(resetsAt)}`
                      }
                    >
                      {resetsAt === null ? (
                        <>
                          <span aria-hidden="true">—</span>
                          <span className="sr-only">no reset reported</span>
                        </>
                      ) : resetsAt <= now ? (
                        'passed'
                      ) : (
                        <>
                          <span className="@min-[18rem]:sr-only">
                            resets in{' '}
                          </span>
                          {duration(resetsAt - now)}
                        </>
                      )}
                    </span>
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
                    tone="warn"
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
        <div key={index} className="flex h-[1.625rem] items-center gap-3">
          <Skeleton className="h-3.5 w-12" />
          <Skeleton className="h-1 flex-1" />
          <Skeleton className="h-3.5 w-20" />
        </div>
      ))}
    </div>
  );
}
