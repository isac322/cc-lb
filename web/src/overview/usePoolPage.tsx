import { HelpIcon } from '../components/ui/HelpIcon';
import { isPermissionDenied } from '../lib/api';
import { usePoolHistory } from '../lib/hooks/useLimitHistory';
import type { ProviderFamily } from '../lib/providers';
import type { TimePreset } from '../lib/timePresets';
import { PoolWeightingHelp } from './PoolWeightingHelp';
import { usePoolExtras } from './usePoolExtras';

/** The pools of `providers`, their credits, and how their figures are made. */
export function usePoolPage(
  range: TimePreset,
  providers: readonly ProviderFamily[],
) {
  const { pools } = usePoolHistory(range, providers);
  const { credits, unknownPlans, planWeighted } = usePoolExtras(
    range,
    pools.map((pool) => pool.provider),
  );
  return {
    pools,
    credits,
    denied: pools.some((pool) => isPermissionDenied(pool.error)),
    help: (
      <HelpIcon
        label="How pool figures are weighted"
        text={
          <PoolWeightingHelp
            planWeighted={
              planWeighted &&
              pools.some(({ provider }) => provider === 'anthropic')
            }
            unknownPlans={unknownPlans}
          />
        }
      />
    ),
  };
}
