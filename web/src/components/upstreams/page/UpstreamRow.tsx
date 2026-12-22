import type { LimitName } from '../../../lib/limitNames';
import { soonerLimit } from '../../../lib/limitVerdict';
import { percent } from '../../../lib/numbers';
import { isOAuthUpstreamKind } from '../../../lib/providers';
import type { LimitView, UpstreamState } from '../../../lib/upstreamState';
import { TONE_TEXT } from '../../kit/StatusSentence';
import type { EntityListRowContent } from '../../ui/EntityList';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { cx, Skeleton } from '../../ui/primitives';
import { shortUpstreamAuthLabel } from '../UpstreamPlanCaption';
import { lowerFirst } from './listModel';

/** Every fault in words; the tone is the worst one's. */
export function FaultText({ state }: { state: UpstreamState }) {
  const [worst] = state.faults;
  if (!worst) return null;
  return (
    <span className={TONE_TEXT[worst.severity]}>
      {state.faults
        .map(({ cause, effect }) => (effect ? `${cause}. ${effect}` : cause))
        .join('. ')}
    </span>
  );
}

/** The short name on screen, the full one in the tooltip and read aloud. */
function ShortLimitName({ name }: { name: LimitName }) {
  if (name.short === name.full) return name.full;
  return (
    <>
      <span aria-hidden="true" title={name.full}>
        {name.short}
      </span>
      <span className="sr-only">{name.full}</span>
    </>
  );
}

/** One upstream in the list: its name with one figure, then what it means. */
export function upstreamRow(
  state: UpstreamState,
  {
    limit,
    limitsPending,
    spend,
  }: {
    /** The limit this sort is about; null without one. */
    limit: LimitView | null;
    limitsPending: boolean;
    /** Formatted cost of the last 7 days, for API keys. */
    spend: string | undefined;
  },
): EntityListRowContent {
  const { upstream, provider, off, faults } = state;
  const base = {
    name: upstream.name,
    title: upstream.name,
    leading: (
      <ProviderLogo
        provider={provider}
        size={16}
        className={off ? 'opacity-50' : undefined}
      />
    ),
    muted: off,
  };
  const subscription = isOAuthUpstreamKind(upstream.kind);
  if (off) {
    return {
      ...base,
      trailing: <span className="font-normal text-text-faint">Off</span>,
      caption: subscription ? 'Subscription' : shortUpstreamAuthLabel(upstream),
    };
  }
  // The figure always belongs to the limit named under it, so a row that
  // spells out a fault instead shows none.
  if (faults.length > 0) {
    return { ...base, caption: <FaultText state={state} /> };
  }
  if (!subscription) {
    return {
      ...base,
      trailing: spend,
      caption: `${shortUpstreamAuthLabel(upstream)}${spend ? ', last 7 days' : ''}`,
    };
  }
  if (limitsPending) {
    return {
      ...base,
      trailing: <Skeleton as="span" className="inline-block h-4 w-8" />,
      caption: <Skeleton as="span" className="inline-block h-3.5 w-36" />,
    };
  }
  if (!limit) return { ...base, caption: 'Subscription, no limit reading' };
  const { verdict } = limit;
  const sooner =
    limit === state.closest ? soonerLimit(state.limits, limit) : null;
  return {
    ...base,
    trailing:
      limit.usedPct == null ? undefined : (
        <span className={TONE_TEXT[verdict.tone]}>
          {percent(limit.usedPct)}
          <span className="sr-only"> used</span>
        </span>
      ),
    caption: (
      <>
        <ShortLimitName name={limit.name} />,{' '}
        <span
          className={cx(
            // Moves to the next line whole.
            'inline-block',
            verdict.tone !== 'neutral' && TONE_TEXT[verdict.tone],
          )}
        >
          {lowerFirst(verdict.title)}
        </span>
        {sooner ? (
          <span className="block">
            <ShortLimitName name={sooner.name} />{' '}
            <span className="inline-block">{sooner.verdict.fullWords}</span>
          </span>
        ) : null}
      </>
    ),
  };
}
