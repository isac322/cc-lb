import { windowLabel } from '../../../lib/api';
import { faultNote } from '../../../lib/faultNote';
import type { LimitName } from '../../../lib/limitNames';
import { isOAuthUpstreamKind } from '../../../lib/providers';
import { formatQuotaPercent } from '../../../lib/quotaSeverity';
import type { LimitView, UpstreamState } from '../../../lib/upstreamState';
import { limitRowOf, UsedPercent } from '../../kit/LimitRows';
import type { EntityListRowContent } from '../../ui/EntityList';
import { ProviderLogo } from '../../ui/ProviderLogo';
import { cx, Skeleton } from '../../ui/primitives';
import { WindowSwatch } from '../../ui/WindowSwatch';
import { mostUsedLimit } from './listModel';

const TONE_ORDER = { danger: 0, warn: 1, neutral: 2 } as const;

/** The faults in short words, the one that costs most first. */
export function faultNotes({ faults, upstream }: UpstreamState) {
  return faults
    .map((fault) => ({ code: fault.code, ...faultNote(fault, upstream) }))
    .sort((a, b) => TONE_ORDER[a.tone] - TONE_ORDER[b.tone]);
}

/** Every fault in full, for a hint. */
export const faultSentences = ({ faults }: UpstreamState): string =>
  faults
    .flatMap(({ cause, effect }) => (effect ? [cause, effect] : [cause]))
    .map((sentence) => `${sentence}.`)
    .join(' ');

/** The worst fault as a dot and two or three words. */
export function FaultMark({ state }: { state: UpstreamState }) {
  const [worst] = faultNotes(state);
  if (!worst) return null;
  return (
    <span className="flex items-center gap-1.5 whitespace-nowrap text-text-muted">
      <span aria-hidden="true" className={cx('status-dot', worst.tone)} />
      {worst.words}
    </span>
  );
}

/** What is used, with the severity in ink and as an icon. */
function Used({ limit }: { limit: LimitView }) {
  const { usedPct, severity } = limitRowOf(limit);
  return <UsedPercent usedPct={usedPct} severity={severity} />;
}

/** Every limit of one subscription: colour, short name and what is used. */
function WindowFigures({ limits }: { limits: readonly LimitView[] }) {
  return (
    <span className="flex flex-wrap gap-x-3 gap-y-0.5 tabular-nums">
      {limits.map((limit) => {
        const { window, name, usedPct } = limit;
        return (
          <span
            key={window}
            title={name.full}
            className="inline-flex items-center gap-1.5 whitespace-nowrap"
          >
            <WindowSwatch window={window} />
            <span aria-hidden="true">{shortName(window, name)}</span>
            <span className="sr-only">{name.full}</span>
            {usedPct === null ? (
              <span>no reading</span>
            ) : (
              <Used limit={limit} />
            )}
          </span>
        );
      })}
    </span>
  );
}

/** "7d (Fable)" as on the charts; unnamed Gemini meters keep their own name. */
export function shortName(window: string, name: LimitName): string {
  return window.startsWith('period_unknown:')
    ? name.short
    : windowLabel(window);
}

/** One upstream in the list: every limit of a subscription, or what a key spent. */
export function upstreamRow(
  state: UpstreamState,
  {
    type,
    limitsPending,
    spend,
    credits,
  }: {
    /** From `upstreamTypeWords`: the plan, or how it signs in. */
    type: string;
    limitsPending: boolean;
    /** Formatted cost of the last 7 days, for API keys. */
    spend: string | undefined;
    /** Credits left on top of the plan, in words. */
    credits: string | null;
  },
): EntityListRowContent {
  const { upstream, provider, off, faults, limits } = state;
  const subscription = isOAuthUpstreamKind(upstream.kind);
  const payer = (upstream.links ?? []).find(
    (link) => link.direction === 'incoming',
  );
  const most = subscription ? mostUsedLimit(state) : null;
  const facts = [
    type,
    credits,
    payer ? `credits from ${payer.peer_name}` : null,
  ].filter(Boolean);
  return {
    name: upstream.name,
    title: upstream.name,
    hint: off || faults.length === 0 ? undefined : faultSentences(state),
    leading: (
      <ProviderLogo
        provider={provider}
        size={16}
        className={off ? 'opacity-50' : undefined}
      />
    ),
    muted: off,
    trailing: off ? (
      <span className="font-normal text-text-faint">Off</span>
    ) : !subscription ? (
      spend && (
        <span title="Cost at list price, last 7 days">
          {spend}
          <span className="sr-only"> in the last 7 days</span>
        </span>
      )
    ) : limitsPending ? (
      <Skeleton as="span" className="inline-block h-4 w-8" />
    ) : most ? (
      // The window below carries the mark of a nearly full limit.
      <>
        {formatQuotaPercent(most.usedPct)}
        <span className="sr-only"> used</span>
      </>
    ) : undefined,
    caption: (
      <span className="flex flex-col gap-0.5">
        <span className="wrap-anywhere">{facts.join(', ')}</span>
        {off ? null : <FaultMark state={state} />}
        {!subscription ? null : limitsPending ? (
          <Skeleton as="span" className="inline-block h-3.5 w-36" />
        ) : limits.length > 0 ? (
          <WindowFigures limits={limits} />
        ) : (
          <span>No limit reading</span>
        )}
      </span>
    ),
  };
}
