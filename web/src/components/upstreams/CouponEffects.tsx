import type { ReactNode } from 'react';
import type {
  CouponEffectRow,
  CouponEffects as Effects,
} from '../../lib/couponPresentation';
import { useUpstreamStates } from '../../lib/hooks/useUpstreamStates';
import { limitName } from '../../lib/limitNames';
import type { ProviderFamily } from '../../lib/providers';
import { formatQuotaPercent } from '../../lib/quotaSeverity';
import type { LimitView } from '../../lib/upstreamState';
import { Lane } from '../ui/Lane';
import { ResetCountdown } from '../ui/RelativeTime';

const ROW_CLASS =
  'grid grid-cols-2 gap-x-6 gap-y-1.5 @md:grid-cols-[8.5rem_minmax(0,1fr)_minmax(0,1fr)]';

/** The limit's name everywhere in the console; the wire label otherwise. */
export function couponRowName(
  row: CouponEffectRow,
  provider: ProviderFamily,
): string {
  const window = row.window === '7d_overage_included' ? '7d_fable' : row.window;
  const { full } = limitName(provider, window);
  return full === window ? row.label : full;
}

function resetNote(row: CouponEffectRow): ReactNode {
  if (row.schedule === 'unchanged') {
    return row.resetsAtUnixSecs != null ? (
      <>
        <ResetCountdown ts={row.resetsAtUnixSecs * 1000} />, as before
      </>
    ) : (
      'Reset time stays the same'
    );
  }
  return 'New reset time known after use';
}

function pageLimit(
  row: CouponEffectRow,
  limits: readonly LimitView[] | undefined,
): LimitView | undefined {
  const window = row.window === '7d_overage_included' ? '7d_fable' : row.window;
  return limits?.find(
    (limit) =>
      limit.window === window &&
      limit.usedPct != null &&
      limit.verdict.kind !== 'stale',
  );
}

/**
 * The reset offer carries its own figures, read at another moment. While the
 * page has a current reading of the same limit, use that one, so one limit
 * never shows two percentages and the advice matches what is on screen.
 */
export function withPageReadings(
  effects: Effects,
  limits: readonly LimitView[] | undefined,
): Effects {
  return {
    ...effects,
    rows: effects.rows.map((row) => {
      const usedPct = pageLimit(row, limits)?.usedPct;
      return usedPct == null
        ? row
        : {
            ...row,
            current: {
              ...row.current,
              percentUsed: usedPct,
              state: 'fresh',
              source: 'quota',
            },
          };
    }),
  };
}

function LaneCell({
  heading,
  label,
  usedPct,
  pacePct,
  tone,
  words,
  note,
  strong = false,
}: {
  heading: string;
  label: string;
  usedPct: number | null;
  pacePct?: number | null;
  tone?: 'neutral' | 'warn' | 'bad';
  words: string;
  note?: ReactNode;
  strong?: boolean;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <span className="text-caption text-text-faint @md:sr-only">
        {heading}
      </span>
      <Lane
        size="sm"
        label={`${label}, ${heading.toLowerCase()}`}
        usedPct={usedPct}
        pacePct={pacePct}
        tone={tone}
        valueText={words}
      />
      <span
        className={
          strong
            ? 'text-body font-medium text-text'
            : 'text-body text-text-muted'
        }
      >
        {words}
      </span>
      {note ? (
        <span className="text-caption text-text-faint">{note}</span>
      ) : null}
    </div>
  );
}

/** Every limit before and after a reset. Expected, never an optimistic update. */
export function CouponEffects({
  effects,
  upstreamId,
  provider,
}: {
  effects: Effects;
  upstreamId: string;
  provider: ProviderFamily;
}) {
  const { byId } = useUpstreamStates();
  const limits = byId.get(upstreamId)?.limits;
  if (effects.rows.length === 0) {
    return (
      <p className="text-body text-text-muted">
        The provider does not say which limits this reset empties.
      </p>
    );
  }

  const nameOf = (row: CouponEffectRow) => couponRowName(row, provider);
  const nowWords = (row: CouponEffectRow) => {
    const used = row.current.percentUsed;
    if (used == null) return 'no reading';
    return row.current.state === 'stale'
      ? `${formatQuotaPercent(used)} when last read`
      : `${formatQuotaPercent(used)} used`;
  };
  const changed = effects.rows.filter((row) => row.effect !== 'unchanged');
  const unchanged = effects.rows.filter((row) => row.effect === 'unchanged');

  return (
    <div className="@container">
      <div
        aria-hidden="true"
        className={`${ROW_CLASS} hidden border-b border-subtle pb-2 text-caption text-text-faint @md:grid`}
      >
        <span>Limit</span>
        <span>Now</span>
        <span>After the reset</span>
      </div>
      <ul className="divide-y divide-border-row">
        {changed.map((row) => {
          const name = nameOf(row);
          const same = pageLimit(row, limits);
          const used = row.current.percentUsed;
          const after =
            row.effect === 'reset'
              ? { usedPct: 0, words: '0% used' }
              : { usedPct: null, words: 'Fable share given back' };
          return (
            <li key={row.window} className={`${ROW_CLASS} py-3`}>
              <span className="col-span-2 text-body font-medium text-text @md:col-span-1">
                {name}
              </span>
              <LaneCell
                heading="Now"
                label={name}
                usedPct={used}
                pacePct={same?.verdict.pacePct}
                tone={same?.verdict.tone}
                words={used == null ? 'No reading' : nowWords(row)}
              />
              <LaneCell
                heading="After the reset"
                label={name}
                usedPct={after.usedPct}
                words={after.words}
                strong
                note={
                  <>
                    {resetNote(row)}
                    {row.effect === 'fable_weekly'
                      ? '. Use by other models stays counted.'
                      : null}
                  </>
                }
              />
            </li>
          );
        })}
      </ul>
      {unchanged.length > 0 || effects.otherLimitsUnchanged ? (
        <p className="border-t border-subtle pt-3 text-body-sm text-text-muted">
          {unchanged.length > 0
            ? `Stays as it is: ${unchanged
                .map((row) => `${nameOf(row)} (${nowWords(row)})`)
                .join('; ')}.`
            : 'Other model and feature limits stay as they are.'}
        </p>
      ) : null}
    </div>
  );
}
