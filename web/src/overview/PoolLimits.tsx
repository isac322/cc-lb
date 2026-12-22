import { Children, type ReactNode } from 'react';
import { LimitNameText } from '../components/kit/LimitNameText';
import { Lane } from '../components/ui/Lane';
import { cx } from '../components/ui/primitives';
import type { PoolHistory, PoolLimit } from '../lib/hooks/useLimitHistory';
import { duration, percent } from '../lib/numbers';
import { QUOTA_PACE_WARN_GAP } from '../lib/quotaSeverity';
import type { UpstreamState } from '../lib/upstreamState';

function paceWords(limit: PoolLimit): string | null {
  if (limit.usedPct == null || limit.pacePct == null) return null;
  const gap = Math.round(limit.usedPct - limit.pacePct);
  if (Math.abs(gap) < QUOTA_PACE_WARN_GAP) return 'Close to even pace';
  return `${Math.abs(gap)} points ${gap > 0 ? 'above' : 'below'} even pace`;
}

/** Upstreams whose last reading of this limit is old but still counted. */
function staleNames(limit: PoolLimit, states: readonly UpstreamState[]) {
  return states
    .filter(
      (state) =>
        !state.off &&
        state.limits.some(
          (entry) =>
            entry.window === limit.window && entry.verdict.kind === 'stale',
        ),
    )
    .map((state) => state.upstream.name);
}

function PoolLimitCell({
  limit,
  states,
  brief,
}: {
  limit: PoolLimit;
  states: readonly UpstreamState[];
  /** Name the pace only when it is a problem; the lane still draws it. */
  brief: boolean;
}) {
  const pace = paceWords(limit);
  const warn =
    limit.usedPct != null &&
    limit.pacePct != null &&
    limit.usedPct - limit.pacePct >= QUOTA_PACE_WARN_GAP;
  const old = staleNames(limit, states);
  const reset =
    limit.nextResetAt == null
      ? 'No pool reset reported'
      : `First reset in ${duration(Math.max(0, limit.nextResetAt - Date.now() / 1000))}`;
  return (
    <li className="@container min-w-0" data-window={limit.window}>
      <div className="flex items-baseline justify-between gap-3">
        <span className="min-w-0 text-body text-text-muted">
          <LimitNameText name={limit.name} fit="cell" />
        </span>
        <span
          className={cx(
            'text-body font-medium tabular-nums',
            warn
              ? 'text-warn-text'
              : limit.usedPct == null
                ? 'text-text-faint'
                : 'text-text',
          )}
        >
          {limit.usedPct == null ? 'No reading' : percent(limit.usedPct)}
        </span>
      </div>
      {limit.usedPct == null ? null : (
        <Lane
          className="mt-1.5"
          label={`Pool, ${limit.name.full}`}
          usedPct={limit.usedPct}
          pacePct={limit.pacePct}
          tone={warn ? 'warn' : 'neutral'}
          valueText={[
            `${percent(limit.usedPct)} used`,
            limit.pacePct == null
              ? null
              : `even pace ${percent(limit.pacePct)}`,
          ]
            .filter(Boolean)
            .join(', ')}
        />
      )}
      <p className="mt-1.5 text-caption text-text-faint">
        {pace && (warn || !brief) ? (
          <>
            <span className={cx(warn && 'text-warn-text', brief && 'block')}>
              {pace}
            </span>
            {brief ? null : ', '}
          </>
        ) : null}
        {pace && !brief
          ? reset.charAt(0).toLowerCase() + reset.slice(1)
          : reset}
        {old.length > 0 ? (
          <span className="block">{`Old reading: ${old.join(', ')}`}</span>
        ) : null}
      </p>
    </li>
  );
}

const COLUMNS: Record<number, string> = {
  2: '@md:grid-cols-2',
  3: '@2xl:grid-cols-3',
  4: '@md:grid-cols-2 @4xl:grid-cols-4',
};

/** Where each limit of one provider's pool stands now. */
export function PoolLimits({
  pool,
  states,
  stacked = false,
  children,
}: {
  pool: PoolHistory;
  states: readonly UpstreamState[];
  /** One limit under the other, for a narrow column. */
  stacked?: boolean;
  /** Extra cells, e.g. the credit balance. */
  children?: ReactNode;
}) {
  // Four limits are two families of two: never three beside a lone fourth.
  const cells = Math.min(4, pool.current.length + Children.count(children));
  const list = (
    <ul
      className={cx(
        'grid content-start gap-y-4',
        !stacked && 'gap-x-8',
        !stacked && COLUMNS[cells],
      )}
    >
      {pool.current.map((limit) => (
        <PoolLimitCell
          key={limit.window}
          limit={limit}
          states={states}
          brief={stacked}
        />
      ))}
      {children}
    </ul>
  );
  return stacked ? list : <div className="@container">{list}</div>;
}

/** The credit balance as one more cell of `PoolLimits`; it is not a limit. */
export function PoolCreditCell({
  balance,
  note,
}: {
  balance: string;
  note: string | null;
}) {
  return (
    <li className="min-w-0">
      <div className="flex items-baseline justify-between gap-3">
        <span className="text-body text-text-muted">Credit balance</span>
        <span className="text-body font-medium text-text tabular-nums">
          {balance}
        </span>
      </div>
      {note ? (
        <p className="mt-1.5 text-caption text-text-faint">{note}</p>
      ) : null}
    </li>
  );
}
