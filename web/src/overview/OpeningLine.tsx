import { duration } from '../lib/numbers';
import {
  isNearLimit,
  NEAR_LIMIT_LABEL,
  needsAction,
  type UpstreamState,
} from '../lib/upstreamState';

export const NEEDS_ACTION_ID = 'needs-action';
export const LIMITS_ID = 'limits';

const JUMP_LINK =
  'touch-target rounded-sm font-medium text-text underline decoration-border-strong underline-offset-4 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

function jump(id: string) {
  const heading = document.getElementById(id);
  heading?.scrollIntoView({ block: 'start' });
  heading?.focus({ preventScroll: true });
}

/** "first in 10 min", or that one is already full. */
function urgency(states: readonly UpstreamState[]): string {
  const verdicts = states.flatMap(({ limits }) =>
    limits.map(({ verdict }) => verdict),
  );
  const full = states.filter(({ limits }) =>
    limits.some(({ verdict }) => verdict.kind === 'full'),
  ).length;
  if (full > 0) return `, ${full} full now`;
  const first = Math.min(
    ...verdicts.map(({ fullAtUnixSecs }) => fullAtUnixSecs ?? Infinity),
  );
  const left = first - Date.now() / 1000;
  return Number.isFinite(left) && left > 0
    ? `, first in ${duration(left)}`
    : '';
}

/**
 * What waits further down a phone page, in one line: the action list alone can
 * fill the first screen and hide a limit that runs out in minutes.
 */
export function OpeningLine({
  states,
  counting,
}: {
  states: readonly UpstreamState[];
  /** Billing answers are still due, so the action count is not final. */
  counting: boolean;
}) {
  const broken = states.filter(needsAction).length;
  const near = states.filter(isNearLimit);
  if (broken === 0 && near.length === 0) return null;
  return (
    <p className="text-body leading-7 text-text-muted md:hidden">
      {broken > 0 ? (
        <a
          href={`#${NEEDS_ACTION_ID}`}
          className={JUMP_LINK}
          onClick={(event) => {
            event.preventDefault();
            jump(NEEDS_ACTION_ID);
          }}
        >
          {counting
            ? 'Some need action'
            : `${broken} ${broken === 1 ? 'needs' : 'need'} action`}
        </a>
      ) : null}
      {broken > 0 && near.length > 0 ? ', ' : null}
      {near.length > 0 ? (
        <>
          <a
            href={`#${LIMITS_ID}`}
            className={JUMP_LINK}
            onClick={(event) => {
              event.preventDefault();
              jump(LIMITS_ID);
            }}
          >
            {`${near.length} ${NEAR_LIMIT_LABEL.toLowerCase()}`}
          </a>
          {urgency(near)}
        </>
      ) : null}
    </p>
  );
}
