import { Link } from '@tanstack/react-router';
import { ChevronRight } from 'lucide-react';
import { useMemo } from 'react';
import { QuotaPanel } from '../components/kit/QuotaPanel';
import { ProviderLogo } from '../components/ui/ProviderLogo';
import { cx } from '../components/ui/primitives';
import type { PoolHistory } from '../lib/hooks/useLimitHistory';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import type { UpstreamState } from '../lib/upstreamState';
import { poolRowCount, poolRows } from './poolRows';
import type { PoolCredits } from './usePoolExtras';

function PoolCard({
  provider,
  legend,
  pool,
  states,
  credits,
}: {
  provider: ProviderFamily;
  /** Names the pace mark, once for all cards. */
  legend: boolean;
  pool: PoolHistory | undefined;
  states: readonly UpstreamState[];
  credits: PoolCredits | null;
}) {
  const limits = useMemo(
    () => (pool ? poolRows(pool, states) : []),
    [pool, states],
  );
  return (
    <li
      className="flex min-w-0 flex-col gap-2"
      data-testid={`provider-pool-${provider}`}
    >
      <h3 className="text-title-section">
        <Link
          to="/providers/$provider"
          params={{ provider }}
          className="touch-target inline-flex items-center gap-2 rounded-sm text-text hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        >
          <span aria-hidden="true" className="inline-flex text-text-muted">
            <ProviderLogo provider={provider} size={18} />
          </span>
          {PROVIDER_LABELS[provider]}
          <ChevronRight
            aria-hidden="true"
            strokeWidth={1.75}
            className="size-4 text-text-faint"
          />
        </Link>
      </h3>
      {pool ? (
        <QuotaPanel
          limits={limits}
          legend={legend}
          credits={credits}
          history={pool}
          rows={poolRowCount(pool)}
          ariaLabel={`${PROVIDER_LABELS[provider]} pool history`}
        />
      ) : (
        <p className="py-2 text-body-sm text-text-muted">Billed per token</p>
      )}
    </li>
  );
}

/** Every provider's limits and their history, all of them at once. */
export function PoolCards({
  providers,
  pools,
  states,
  credits,
}: {
  providers: readonly ProviderFamily[];
  pools: readonly PoolHistory[];
  states: readonly UpstreamState[];
  /** OpenAI's; no other provider has a balance. */
  credits: PoolCredits | null;
}) {
  const byProvider = useMemo(() => {
    const groups = new Map<ProviderFamily, UpstreamState[]>();
    for (const state of states) {
      const group = groups.get(state.provider);
      if (group) group.push(state);
      else groups.set(state.provider, [state]);
    }
    return groups;
  }, [states]);
  return (
    <ul
      className={cx(
        'grid min-w-0 gap-x-12 gap-y-8',
        providers.length > 1 && 'md:grid-cols-2',
      )}
    >
      {providers.map((provider, index) => (
        <PoolCard
          key={provider}
          legend={index === 0}
          provider={provider}
          pool={pools.find((entry) => entry.provider === provider)}
          states={byProvider.get(provider) ?? NO_STATES}
          credits={provider === 'openai' ? credits : null}
        />
      ))}
    </ul>
  );
}

const NO_STATES: readonly UpstreamState[] = [];
