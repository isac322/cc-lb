import type { LimitRowData } from '../components/kit/LimitRows';
import { windowLabel } from '../lib/api';
import type { PoolHistory } from '../lib/hooks/useLimitHistory';
import { limitSeverity } from '../lib/quotaSeverity';
import { isServing, type UpstreamState } from '../lib/upstreamState';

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

/**
 * The next reset of any serving upstream: one that sends no requests frees
 * nothing. Without readings per upstream the server's own answer has to do.
 */
function nextReset(
  { window, nextResetAt }: PoolHistory['current'][number],
  states: readonly UpstreamState[],
): number | null {
  if (!states.some(({ limits }) => limits.length > 0)) return nextResetAt;
  const now = Date.now() / 1000;
  let next: number | null = null;
  // Just after a reset the last readings still carry the old time.
  let passed: number | null = null;
  for (const state of states) {
    if (isServing(state) === false) continue;
    for (const limit of state.limits) {
      const { resetsAt, verdict } = limit;
      if (
        limit.window !== window ||
        verdict.kind === 'not_started' ||
        resetsAt === null
      ) {
        continue;
      }
      if (resetsAt <= now) passed = Math.max(passed ?? 0, resetsAt);
      else next = Math.min(next ?? resetsAt, resetsAt);
    }
  }
  return next ?? passed;
}

/** Every limit of a pool, as rows. `states` are the provider's upstreams. */
export function poolRows(
  { current }: PoolHistory,
  states: readonly UpstreamState[],
): LimitRowData[] {
  return current.map((limit) => {
    const { window, name, usedPct, pacePct, note, status } = limit;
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
      resetsAt: nextReset(limit, states),
      status: status ?? (usedPct === null ? 'No reading' : undefined),
      caveat: caveat.length > 0 ? `${caveat.join('. ')}.` : undefined,
    };
  });
}
