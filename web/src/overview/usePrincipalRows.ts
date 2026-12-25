import { useMemo } from 'react';
import { isPermissionDenied } from '../lib/api';
import { useShownRange } from '../lib/hooks/useShownRange';
import { isAwaited } from '../lib/isAwaited';
import type { ProviderFamily } from '../lib/providers';
import {
  usePrincipalNameMap,
  usePrincipals,
  usePrincipalTotalsByProvider,
} from '../lib/queries';
import type { TimePreset } from '../lib/timePresets';
import { mergePrincipalProviderUsage } from './principalMerge';
import { stepFor } from './useOverviewRange';

/** Every principal with requests in the range, with its use per provider. */
export function usePrincipalRows(
  range: TimePreset,
  providers: readonly ProviderFamily[],
) {
  const names = usePrincipalNameMap();
  // Without the names no row is final, and nobody would seem to exist.
  const naming = isAwaited(usePrincipals());
  const usage = usePrincipalTotalsByProvider(range, stepFor(range), providers);
  const shownRange = useShownRange(range, usage.isPlaceholderData);
  const results = usage.data?.providers;
  const { failed, denied } = useMemo(
    () => ({
      failed: results
        ? providers.filter((provider) => {
            const result = results[provider];
            return !result || 'error' in result;
          })
        : [],
      denied: providers.some((provider) => {
        const result = results?.[provider];
        return result && 'status' in result && result.status === 403;
      }),
    }),
    [providers, results],
  );
  const rows = useMemo(
    () =>
      mergePrincipalProviderUsage(
        Object.fromEntries(
          Object.entries(results ?? {}).flatMap(([provider, result]) =>
            result && 'data' in result
              ? [[provider, result.data] as const]
              : [],
          ),
        ),
        names,
      ),
    [results, names],
  );
  return {
    rows,
    /** The range the rows belong to; the old one while a new one loads. */
    range: shownRange,
    /** Providers whose figures are missing from the rows. */
    failed,
    denied: denied || isPermissionDenied(usage.error),
    isError:
      (usage.isError && !results) ||
      (failed.length > 0 && failed.length === providers.length),
    isPending: (!results && !usage.isError) || naming,
    /** Whether the rows may still change their number. */
    settled: !naming && !isAwaited(usage),
    /** Principals that exist, with or without requests. */
    known: names.size,
    error: usage.error,
    refetch: () => void usage.refetch(),
  };
}
