import type { LimitRowData } from '../components/kit/LimitRows';
import { windowLabel } from '../lib/api';
import type { PoolHistory } from '../lib/hooks/useLimitHistory';
import { limitSeverity } from '../lib/quotaSeverity';
import { isServing, type UpstreamState } from '../lib/upstreamState';

/** Serving upstreams whose last reading of a limit is old but still counts. */
function staleNames(window: string, states: readonly UpstreamState[]) {
  return states
    .filter(
      (state) =>
        isServing(state) !== false &&
        state.limits.some(
          (limit) => limit.window === window && limit.verdict.kind === 'stale',
        ),
    )
    .map(({ upstream }) => upstream.name);
}

/** The most rows a pool can have. Only OpenAI's has one for its credits. */
export function poolRowCount({ provider, windowCount }: PoolHistory): number {
  return windowCount + (provider === 'openai' ? 1 : 0);
}

/** Every limit of a pool, as rows. `states` are the provider's upstreams. */
export function poolRows(
  { current }: PoolHistory,
  states: readonly UpstreamState[],
): LimitRowData[] {
  return current.map((limit) => {
    const { window, name, usedPct, pacePct, note, oldReadings, status } = limit;
    const old = staleNames(window, states);
    const caveat = [
      note,
      old.length > 0
        ? `Old reading: ${old.join(', ')}`
        : oldReadings
          ? `${oldReadings} old ${oldReadings === 1 ? 'reading' : 'readings'}`
          : undefined,
    ].filter((part) => part !== undefined);
    return {
      window,
      label: windowLabel(window),
      name: name.full,
      usedPct,
      pacePct,
      severity: limitSeverity(usedPct),
      resetsAt: limit.nextResetAt,
      status: status ?? (usedPct === null ? 'No reading' : undefined),
      caveat: caveat.length > 0 ? `${caveat.join('. ')}.` : undefined,
    };
  });
}
