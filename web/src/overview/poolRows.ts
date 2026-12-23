import { type LimitRowData, limitSeverity } from '../components/kit/LimitRows';
import { windowLabel } from '../lib/api';
import type { PoolHistory } from '../lib/hooks/useLimitHistory';
import type { UpstreamState } from '../lib/upstreamState';

/** Upstreams whose last reading of a limit is old but still counted. */
function staleNames(window: string, states: readonly UpstreamState[]) {
  return states
    .filter(
      ({ off, limits }) =>
        !off &&
        limits.some(
          (limit) => limit.window === window && limit.verdict.kind === 'stale',
        ),
    )
    .map(({ upstream }) => upstream.name);
}

/** Every limit of a pool, as rows. `states` are the provider's upstreams. */
export function poolRows(
  { current }: PoolHistory,
  states: readonly UpstreamState[],
): LimitRowData[] {
  return current.map(
    ({ window, name, usedPct, pacePct, nextResetAt, note, status }) => {
      const old = staleNames(window, states);
      const caveat = [
        note,
        old.length > 0 ? `Old reading: ${old.join(', ')}` : undefined,
      ].filter((part) => part !== undefined);
      return {
        window,
        label: windowLabel(window),
        name: name.full,
        usedPct,
        pacePct,
        severity: limitSeverity(usedPct, pacePct),
        resetsAt: nextResetAt,
        status: status ?? (usedPct === null ? 'No reading' : undefined),
        caveat: caveat.length > 0 ? `${caveat.join('. ')}.` : undefined,
      };
    },
  );
}
