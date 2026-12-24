import { TriangleAlert } from 'lucide-react';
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
import { cx } from '../ui/primitives';
import { ResetCountdown } from '../ui/RelativeTime';
import { WindowSwatch } from '../ui/WindowSwatch';

const ROW_CLASS =
  'grid grid-cols-2 gap-x-6 gap-y-1.5 @md:grid-cols-[8.5rem_minmax(0,1fr)_minmax(0,1fr)]';

/** The limit's name everywhere in the console; the wire label otherwise. */
function couponRowName(row: CouponEffectRow, provider: ProviderFamily): string {
  const window = windowOf(row);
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
  return null;
}

/** The provider's other key for the Fable week, as the console names it. */
function windowOf(row: CouponEffectRow): string {
  return row.window === '7d_overage_included' ? '7d_fable' : row.window;
}

function pageLimit(
  row: CouponEffectRow,
  limits: readonly LimitView[] | undefined,
): LimitView | undefined {
  const window = windowOf(row);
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

const TONE_TEXT = {
  neutral: 'text-text-muted',
  warn: 'text-warn-text',
  bad: 'text-danger-text',
} as const;

function LaneCell({
  heading,
  window,
  label,
  usedPct,
  pacePct,
  tone = 'neutral',
  words,
  note,
  strong = false,
}: {
  heading: string;
  window: string;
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
        window={window}
        valueText={words}
      />
      <span
        className={cx(
          'inline-flex items-center gap-1 text-body',
          strong ? 'font-medium text-text' : TONE_TEXT[tone],
        )}
      >
        {!strong && tone !== 'neutral' ? (
          <TriangleAlert
            aria-hidden="true"
            className="size-3.5 shrink-0"
            strokeWidth={1.75}
          />
        ) : null}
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
              <span className="col-span-2 flex items-baseline gap-2 text-body font-medium text-text @md:col-span-1">
                <WindowSwatch window={windowOf(row)} />
                <span className="min-w-0">{name}</span>
              </span>
              <LaneCell
                heading="Now"
                window={windowOf(row)}
                label={name}
                usedPct={used}
                pacePct={same?.verdict.pacePct}
                tone={same?.verdict.tone}
                words={used == null ? 'No reading' : nowWords(row)}
              />
              <LaneCell
                heading="After the reset"
                window={windowOf(row)}
                label={name}
                usedPct={after.usedPct}
                words={after.words}
                strong
                note={
                  row.effect === 'fable_weekly' ? (
                    <>
                      {row.schedule === 'unchanged' ? (
                        <>{resetNote(row)}. </>
                      ) : null}
                      Use by other models stays counted.
                    </>
                  ) : (
                    resetNote(row)
                  )
                }
              />
            </li>
          );
        })}
      </ul>
      {unchanged.length > 0 ? (
        <div className="border-t border-subtle pt-3 text-body-sm">
          <p className="text-text-muted">Stays as it is</p>
          <ul className="mt-1.5 flex flex-col gap-1.5">
            {unchanged.map((row) => (
              <li key={row.window} className="flex items-baseline gap-2">
                <WindowSwatch window={windowOf(row)} />
                <span className="min-w-0 flex-1 text-text">{nameOf(row)}</span>
                <span className="shrink-0 text-text-muted tabular-nums">
                  {nowWords(row)}
                </span>
              </li>
            ))}
          </ul>
        </div>
      ) : effects.otherLimitsUnchanged ? (
        <p className="border-t border-subtle pt-3 text-body-sm text-text-muted">
          Other model and feature limits stay as they are.
        </p>
      ) : null}
    </div>
  );
}
