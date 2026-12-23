import { Link } from '@tanstack/react-router';
import { ChevronRight } from 'lucide-react';
import { useMemo } from 'react';
import { QuotaPanel } from '../components/kit/QuotaPanel';
import { ProviderLogo } from '../components/ui/ProviderLogo';
import { cx } from '../components/ui/primitives';
import type { PoolHistory } from '../lib/hooks/useLimitHistory';
import { type PreviewVariant, usePreviewVariant } from '../lib/previewVariants';
import { PROVIDER_LABELS, type ProviderFamily } from '../lib/providers';
import type { UpstreamState } from '../lib/upstreamState';
import { poolRows } from './poolRows';
import type { PoolCredits } from './usePoolExtras';

/** In a panel the pools are its cells; only `plain` frames each of them. */
const CELL: Record<PreviewVariant<'sections'>, string> = {
  panels:
    '-mt-px -ml-px border-t border-l border-(--raise-line) px-4 pt-3 pb-3',
  bands: '',
  plain: 'rounded-md border border-subtle px-4 pt-3 pb-3',
};
const GRID: Record<PreviewVariant<'sections'>, string> = {
  panels: 'overflow-hidden rounded-b-[inherit]',
  bands: 'gap-x-12 gap-y-8',
  plain: 'gap-4',
};

function PoolCard({
  provider,
  pool,
  states,
  credits,
  wide,
  look,
}: {
  provider: ProviderFamily;
  pool: PoolHistory | undefined;
  states: readonly UpstreamState[];
  credits: PoolCredits | null;
  /** One provider per line: limits left, chart right. */
  wide: boolean;
  look: PreviewVariant<'sections'>;
}) {
  const limits = useMemo(
    () => (pool ? poolRows(pool, states) : []),
    [pool, states],
  );
  return (
    <li
      className={cx('flex min-w-0 flex-col gap-2', CELL[look])}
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
          credits={credits}
          history={pool}
          ariaLabel={`${PROVIDER_LABELS[provider]} pool history`}
          layout={wide ? 'side' : 'stack'}
        />
      ) : (
        <p className="py-2 text-body-sm text-text-muted">
          No subscription quota. Its API keys are billed per token.
        </p>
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
  layout,
}: {
  providers: readonly ProviderFamily[];
  pools: readonly PoolHistory[];
  states: readonly UpstreamState[];
  /** OpenAI's; no other provider has a balance. */
  credits: PoolCredits | null;
  layout: 'grid' | 'rows';
}) {
  const look = usePreviewVariant('sections');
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
        'grid min-w-0',
        GRID[look],
        layout === 'grid' && providers.length > 1 && 'md:grid-cols-2',
      )}
    >
      {providers.map((provider) => (
        <PoolCard
          key={provider}
          provider={provider}
          pool={pools.find((entry) => entry.provider === provider)}
          states={byProvider.get(provider) ?? NO_STATES}
          credits={provider === 'openai' ? credits : null}
          wide={layout === 'rows'}
          look={look}
        />
      ))}
    </ul>
  );
}

const NO_STATES: readonly UpstreamState[] = [];
