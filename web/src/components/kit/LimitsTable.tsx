import { Link, useNavigate } from '@tanstack/react-router';
import { ChevronDown } from 'lucide-react';
import { type ReactNode, useMemo, useState } from 'react';
import type { LimitName } from '../../lib/limitNames';
import {
  VERDICT_COLUMN_LABEL,
  VERDICT_HELP,
  type VerdictKind,
} from '../../lib/limitVerdict';
import { duration, percent } from '../../lib/numbers';
import {
  PROVIDER_FAMILIES,
  PROVIDER_LABELS,
  type ProviderFamily,
} from '../../lib/providers';
import {
  compareByClosestLimit,
  isNearLimit,
  type LimitView,
  NEAR_LIMIT_LABEL,
  secondLimit,
  type UpstreamState,
} from '../../lib/upstreamState';
import { HelpIcon } from '../ui/HelpIcon';
import { Lane, LaneKey } from '../ui/Lane';
import { ProviderLogo } from '../ui/ProviderLogo';
import { Button, cx, Section, SegmentedControl } from '../ui/primitives';
import { LimitNameText } from './LimitNameText';
import { TONE_TEXT } from './StatusSentence';
import { useElementWidth } from './useElementWidth';
import { useRowNavigation } from './useRowNavigation';

export type LimitsMode = 'closest' | 'all';
/** Renders credits, limit resets left and similar facts of one upstream. */
export type LimitExtras = (state: UpstreamState) => ReactNode;

/** `wide`: every column. `medium`: the limit sits under the name. `phone`: three lines. */
type Layout = 'wide' | 'medium' | 'phone';

const FOLD_AFTER = 8;
const NAME_COLUMN = 216;
const LIMIT_COLUMN = 168;

const ROW_GRID: Record<Layout, string> = {
  wide: 'grid grid-cols-[minmax(12rem,22fr)_minmax(8rem,15fr)_minmax(8rem,25fr)_3rem_minmax(11rem,38fr)_4.5rem_2rem] items-center gap-x-5',
  medium:
    'grid grid-cols-[minmax(12rem,1.1fr)_minmax(5rem,0.7fr)_3rem_minmax(9rem,1.4fr)_4rem_2rem] items-center gap-x-4',
  phone: 'grid grid-cols-[minmax(0,1fr)_auto_2.75rem] items-center gap-x-2',
};

function layoutFor(width: number): Layout {
  if (width === 0 || width >= 900) return 'wide';
  return width >= 660 ? 'medium' : 'phone';
}

const nowSecs = () => Date.now() / 1000;

function resetText(limit: LimitView, now: number): string | null {
  if (limit.resetsAt === null) return null;
  return limit.resetsAt <= now ? 'passed' : duration(limit.resetsAt - now);
}

function laneText(limit: LimitView): string {
  const { verdict, usedPct } = limit;
  return [
    usedPct === null ? null : `${percent(usedPct)} used`,
    verdict.pacePct === null ? null : `even pace ${percent(verdict.pacePct)}`,
    verdict.title.toLowerCase(),
  ]
    .filter(Boolean)
    .join(', ');
}

function LimitLane({ limit, size }: { limit: LimitView; size?: 'sm' | 'md' }) {
  if (limit.usedPct === null) return null;
  return (
    <Lane
      usedPct={limit.usedPct}
      pacePct={limit.verdict.pacePct}
      tone={limit.verdict.tone}
      size={size}
      label={limit.name.full}
      valueText={laneText(limit)}
    />
  );
}

function UsedFigure({ limit }: { limit: LimitView }) {
  return (
    <span
      className={cx(
        'text-body font-medium tabular-nums',
        TONE_TEXT[limit.verdict.tone],
      )}
    >
      {limit.usedPct === null ? (
        <span className="font-normal text-text-faint">
          <span aria-hidden="true">–</span>
          <span className="sr-only">Not known</span>
        </span>
      ) : (
        percent(limit.usedPct)
      )}
    </span>
  );
}

/** What stands under a verdict, then the other limit to know about. */
function VerdictCaption({
  limit: { verdict },
  lead,
}: {
  limit: LimitView;
  lead?: UpstreamState | undefined;
}) {
  const second = lead ? secondLimit(lead) : null;
  if (!verdict.caption && !second) return null;
  return (
    <span className="flex basis-full flex-wrap gap-x-3 text-caption text-text-faint">
      {verdict.caption ? <span>{verdict.caption}</span> : null}
      {second ? (
        <span>
          {verdict.caption ? <span className="sr-only">. </span> : null}
          <LimitNameText name={second.name} />
          {second.words}
        </span>
      ) : null}
    </span>
  );
}

function VerdictText({
  limit,
  lead,
}: {
  limit: LimitView;
  /** The upstream whose closest limit this is. */
  lead?: UpstreamState | undefined;
}) {
  const { verdict } = limit;
  return (
    <>
      <span
        className={cx('block text-body font-medium', TONE_TEXT[verdict.tone])}
      >
        {verdict.title}
      </span>
      <VerdictCaption limit={limit} lead={lead} />
    </>
  );
}

function ResetCell({ limit, now }: { limit: LimitView; now: number }) {
  const text = resetText(limit, now);
  return text === null ? (
    <span className="text-text-faint">
      <span aria-hidden="true">–</span>
      <span className="sr-only">Not reported</span>
    </span>
  ) : (
    text
  );
}

function UpstreamName({
  state,
  children,
}: {
  state: UpstreamState;
  children?: ReactNode;
}) {
  return (
    <span className="flex min-w-0 items-start gap-2.5">
      <span
        aria-hidden="true"
        className="mt-0.5 inline-flex shrink-0 text-text-muted"
      >
        <ProviderLogo provider={state.provider} size={16} />
      </span>
      <span className="min-w-0">
        <span
          className={cx(
            'block text-body font-medium [overflow-wrap:anywhere]',
            state.off ? 'text-text-faint' : 'text-text',
          )}
        >
          {state.upstream.name}
          {state.off ? <span className="font-normal"> Off</span> : null}
        </span>
        {children}
      </span>
    </span>
  );
}

/** Cells of one limit, shared by an upstream's row and its opened limits. */
function LimitCells({
  limit,
  layout,
  now,
  lead,
  trailing,
}: {
  limit: LimitView | null;
  layout: Layout;
  now: number;
  /** The upstream, or nothing for an opened limit. */
  lead?: UpstreamState;
  trailing?: ReactNode;
}) {
  const limitName = limit ? (
    <LimitNameText name={limit.name} />
  ) : (
    'No subscription limit'
  );
  if (layout === 'phone') {
    return (
      <>
        <div role="gridcell" className="min-w-0">
          {lead ? (
            <UpstreamName state={lead} />
          ) : (
            <span className="text-body text-text">{limitName}</span>
          )}
        </div>
        <div role="gridcell" className="text-right">
          {limit ? <UsedFigure limit={limit} /> : null}
        </div>
        <div role="gridcell" className="justify-self-end">
          {trailing}
        </div>
        {limit?.usedPct != null ? (
          <div role="gridcell" className="col-span-full py-1.5">
            <LimitLane limit={limit} />
          </div>
        ) : null}
        <div
          role="gridcell"
          className="col-span-full flex flex-wrap items-baseline justify-between gap-x-4 gap-y-0.5 text-body-sm text-text-muted"
        >
          <span>
            {lead ? limitName : null}
            {lead && limit ? ', ' : null}
            {limit ? (
              <span
                className={cx('font-medium', TONE_TEXT[limit.verdict.tone])}
              >
                {lead
                  ? limit.verdict.title.charAt(0).toLowerCase() +
                    limit.verdict.title.slice(1)
                  : limit.verdict.title}
              </span>
            ) : null}
          </span>
          {limit && limit.resetsAt !== null ? (
            <span className="tabular-nums">
              {limit.resetsAt <= now
                ? 'Reset time passed'
                : `Resets in ${resetText(limit, now)}`}
            </span>
          ) : null}
          {limit ? <VerdictCaption limit={limit} lead={lead} /> : null}
        </div>
      </>
    );
  }
  return (
    <>
      <div role="gridcell" className="min-w-0">
        {lead ? (
          <UpstreamName state={lead}>
            {layout === 'medium' ? (
              <span className="block text-caption text-text-faint">
                {limitName}
              </span>
            ) : null}
          </UpstreamName>
        ) : layout === 'medium' ? (
          <span className="block pl-6.5 text-body text-text-muted">
            {limitName}
          </span>
        ) : null}
      </div>
      {layout === 'wide' ? (
        <div role="gridcell" className="min-w-0 text-body text-text-muted">
          {limitName}
        </div>
      ) : null}
      <div role="gridcell" className="min-w-0">
        {limit ? <LimitLane limit={limit} /> : null}
      </div>
      <div role="gridcell" className="text-right">
        {limit ? <UsedFigure limit={limit} /> : null}
      </div>
      <div role="gridcell" className="min-w-0">
        {limit ? <VerdictText limit={limit} lead={lead} /> : null}
      </div>
      <div
        role="gridcell"
        className="text-right text-body text-text-muted tabular-nums"
      >
        {limit ? <ResetCell limit={limit} now={now} /> : null}
      </div>
      <div role="gridcell" className="justify-self-end">
        {trailing}
      </div>
    </>
  );
}

const ROW_FOCUS =
  'focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/**
 * One upstream with its closest limit, or with every limit side by side.
 * An expandable row opens its other limits and extras under itself. Place
 * it in a `useRowNavigation` grid; `LimitsTable` does that.
 */
export function LimitRow({
  state,
  expandable = true,
  columns,
  expanded = false,
  onExpandedChange,
  extras,
  layout = 'wide',
  limitColumns,
}: {
  state: UpstreamState;
  expandable?: boolean;
  columns: LimitsMode;
  expanded?: boolean;
  onExpandedChange?: (expanded: boolean) => void;
  extras?: LimitExtras;
  layout?: Layout;
  /** Limit names in column order for `columns="all"`; null stacks them. */
  limitColumns?: readonly LimitName[] | null;
}) {
  const now = nowSecs();
  const { upstream, limits, closest } = state;
  const others = limits.filter((limit) => limit !== closest);
  const openLink = (
    <Link
      to="/upstreams"
      search={{ selectedId: upstream.id }}
      aria-label={`Open ${upstream.name}`}
      className={cx(
        'inline-flex min-h-11 items-center rounded-sm text-body font-medium text-accent-text hover:underline lg:min-h-8',
        ROW_FOCUS,
      )}
    >
      Open upstream
    </Link>
  );

  if (columns === 'all') {
    return (
      <AllLimitsRow
        state={state}
        limitColumns={limitColumns ?? null}
        extras={extras}
        now={now}
      />
    );
  }

  const toggle = () => onExpandedChange?.(!expanded);
  return (
    <>
      <div
        role="row"
        aria-level={1}
        aria-expanded={expandable ? expanded : undefined}
        data-nav-row={upstream.id}
        className={cx(
          ROW_GRID[layout],
          'min-h-12 rounded-xs border-b border-subtle py-1.5',
          layout === 'phone' && 'py-3',
          expandable && 'cursor-pointer hover:bg-hover-bg',
          ROW_FOCUS,
        )}
        onClick={
          expandable
            ? (event) => {
                if ((event.target as HTMLElement).closest('a, button')) return;
                toggle();
              }
            : undefined
        }
      >
        <LimitCells
          lead={state}
          limit={closest}
          layout={layout}
          now={now}
          trailing={
            expandable ? (
              <button
                type="button"
                aria-expanded={expanded}
                aria-label={`All limits of ${upstream.name}`}
                className={cx(
                  'inline-flex size-11 items-center justify-center rounded-sm text-text-muted hover:bg-overlay-5 hover:text-text lg:size-8',
                  layout === 'phone' && '-my-2',
                  ROW_FOCUS,
                )}
                onClick={toggle}
              >
                <ChevronDown
                  aria-hidden="true"
                  strokeWidth={1.75}
                  className={cx(
                    'size-4 transition-transform motion-reduce:transition-none',
                    expanded && 'rotate-180',
                  )}
                />
              </button>
            ) : (
              openLink
            )
          }
        />
      </div>
      {expandable && expanded ? (
        <>
          {others.map((limit) => (
            <div
              key={limit.window}
              role="row"
              aria-level={2}
              data-nav-row={`${upstream.id}/${limit.window}`}
              className={cx(
                ROW_GRID[layout],
                'min-h-11 rounded-xs border-b border-subtle py-1',
                layout === 'phone' && 'py-3 pl-6.5',
                ROW_FOCUS,
              )}
            >
              <LimitCells limit={limit} layout={layout} now={now} />
            </div>
          ))}
          <div
            role="row"
            aria-level={2}
            data-nav-row={`${upstream.id}/more`}
            className={cx('rounded-xs border-b border-subtle', ROW_FOCUS)}
          >
            <div
              role="gridcell"
              className="flex flex-wrap items-center gap-x-6 gap-y-1 py-1.5 pl-6.5 text-body text-text-muted"
            >
              {extras?.(state)}
              {openLink}
            </div>
          </div>
        </>
      ) : null}
    </>
  );
}

function AllLimitsRow({
  state,
  limitColumns,
  extras,
  now,
}: {
  state: UpstreamState;
  limitColumns: readonly LimitName[] | null;
  extras?: LimitExtras;
  now: number;
}) {
  const { upstream, limits } = state;
  const extra = extras?.(state);
  const name = (
    <Link
      to="/upstreams"
      search={{ selectedId: upstream.id }}
      className={cx(
        'touch-target block rounded-sm no-underline hover:underline',
        ROW_FOCUS,
      )}
    >
      <UpstreamName state={state} />
    </Link>
  );
  if (limitColumns === null) {
    return (
      <div
        role="row"
        data-nav-row={upstream.id}
        className={cx('rounded-xs border-b border-subtle py-4', ROW_FOCUS)}
      >
        <div role="rowheader">{name}</div>
        {limits.length === 0 ? (
          <div role="gridcell" className="mt-1 text-body-sm text-text-muted">
            No limit reported
          </div>
        ) : null}
        {limits.map((limit) => (
          <div key={limit.window} role="gridcell" className="mt-3">
            <div className={ROW_GRID.phone}>
              <span className="text-body text-text-muted">
                {limit.name.full}
              </span>
              <span className="col-span-2 text-right">
                <UsedFigure limit={limit} />
              </span>
              {limit.usedPct !== null ? (
                <span className="col-span-full py-1">
                  <LimitLane limit={limit} />
                </span>
              ) : null}
              <LimitFacts limit={limit} now={now} />
            </div>
          </div>
        ))}
        {extra ? (
          <div role="gridcell" className="mt-3 text-body-sm text-text-muted">
            {extra}
          </div>
        ) : null}
      </div>
    );
  }
  return (
    <div
      role="row"
      data-nav-row={upstream.id}
      className={cx(
        'grid items-start gap-x-6 rounded-xs border-b border-subtle py-3',
        ROW_FOCUS,
      )}
      style={{ gridTemplateColumns: allLimitsTemplate(limitColumns, !!extras) }}
    >
      <div role="rowheader" className="min-w-0">
        {name}
      </div>
      {limitColumns.map((column) => {
        const limit = limits.find((entry) => entry.name.full === column.full);
        return (
          <div key={column.full} role="gridcell" className="min-w-0">
            {limit ? (
              <>
                <div className="flex h-5 items-center gap-2.5">
                  <div className="min-w-0 flex-1">
                    <LimitLane limit={limit} size="sm" />
                  </div>
                  <span className="shrink-0">
                    <UsedFigure limit={limit} />
                  </span>
                </div>
                <div className="mt-1">
                  <LimitFacts limit={limit} now={now} />
                </div>
              </>
            ) : (
              <>
                <span className="block text-body text-text-faint">
                  Not reported
                </span>
                <span className="mt-1 block text-caption text-text-faint">
                  Not estimated from the other limits
                </span>
              </>
            )}
          </div>
        );
      })}
      {extras ? (
        <div role="gridcell" className="min-w-0 text-body-sm text-text-muted">
          {extra}
        </div>
      ) : null}
    </div>
  );
}

function LimitFacts({ limit, now }: { limit: LimitView; now: number }) {
  const reset = resetText(limit, now);
  return (
    <span className="col-span-full block text-caption text-text-faint">
      <span className={cx('font-medium', TONE_TEXT[limit.verdict.tone])}>
        {limit.verdict.title}
      </span>
      {limit.verdict.caption ? `, ${lowerFirst(limit.verdict.caption)}` : null}
      {reset === null ? null : (
        <span className="block tabular-nums">
          {reset === 'passed' ? 'Reset time passed' : `Resets in ${reset}`}
        </span>
      )}
    </span>
  );
}

const lowerFirst = (text: string) =>
  text.charAt(0).toLowerCase() + text.slice(1);

function allLimitsTemplate(columns: readonly LimitName[], extras: boolean) {
  return `minmax(${NAME_COLUMN - 40}px, 1.1fr) repeat(${columns.length}, minmax(0, 1fr))${extras ? ' minmax(0, .8fr)' : ''}`;
}

/** Limit names of a provider's upstreams in the order the API lists them. */
function limitColumnsOf(states: readonly UpstreamState[]): LimitName[] {
  const names = new Map<string, LimitName>();
  // The upstream with most limits sets the order.
  for (const state of [...states].sort(
    (a, b) => b.limits.length - a.limits.length,
  )) {
    for (const limit of state.limits) names.set(limit.name.full, limit.name);
  }
  return [...names.values()];
}

function AllLimitsGrid({
  provider,
  states,
  extras: renderExtras,
  width,
  heading,
}: {
  provider: ProviderFamily;
  states: readonly UpstreamState[];
  extras?: LimitExtras;
  width: number;
  heading: boolean;
}) {
  const navigate = useNavigate();
  const nav = useRowNavigation({
    onActivate: (id) =>
      void navigate({ to: '/upstreams', search: { selectedId: id } }),
  });
  const columns = useMemo(() => limitColumnsOf(states), [states]);
  // No column for a provider that has nothing to put in it.
  const extras =
    renderExtras && states.some((state) => renderExtras(state) != null)
      ? renderExtras
      : undefined;
  const cells = columns.length + (extras ? 1 : 0);
  const fits = width === 0 || width >= NAME_COLUMN + cells * LIMIT_COLUMN;
  const label = PROVIDER_LABELS[provider];
  return (
    <div>
      {heading ? (
        <h3 className="mb-1 text-body font-medium text-text">{label}</h3>
      ) : null}
      <div {...nav} role="grid" aria-label={`${label}, all limits`}>
        {fits ? (
          <div
            role="row"
            className="grid items-end gap-x-6 border-b border-subtle py-2 text-caption font-medium text-text-faint"
            style={{
              gridTemplateColumns: allLimitsTemplate(columns, !!extras),
            }}
          >
            <span role="columnheader">Upstream</span>
            {columns.map((column) => (
              <span
                key={column.full}
                role="columnheader"
                className="@container min-w-0"
              >
                <LimitNameText name={column} fit="column" />
              </span>
            ))}
            {extras ? (
              <span role="columnheader">Credits and resets</span>
            ) : null}
          </div>
        ) : null}
        {states.map((state) => (
          <LimitRow
            key={state.upstream.id}
            state={state}
            columns="all"
            limitColumns={fits ? columns : null}
            extras={extras}
          />
        ))}
      </div>
    </div>
  );
}

function ClosestLimitGrid({
  states,
  extras,
  width,
}: {
  states: readonly UpstreamState[];
  extras?: LimitExtras;
  width: number;
}) {
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set());
  const [unfolded, setUnfolded] = useState(false);
  const setExpanded = (id: string, expanded: boolean) =>
    setOpen((previous) => {
      const next = new Set(previous);
      if (expanded) next.add(id);
      else next.delete(id);
      return next;
    });
  const navigate = useNavigate();
  const nav = useRowNavigation({
    onActivate: (id) => {
      const [upstreamId = id, limit] = id.split('/');
      if (limit === undefined) setExpanded(id, !open.has(id));
      else {
        void navigate({ to: '/upstreams', search: { selectedId: upstreamId } });
      }
    },
    onExpand: (id, expanded) => setExpanded(id, expanded),
  });
  const layout = layoutFor(width);
  // Only healthy rows past the fold wait behind "Show more".
  const foldable = states.filter(
    (state, index) => index >= FOLD_AFTER && !isNearLimit(state),
  );
  const hidden =
    unfolded || foldable.length < 2
      ? new Set<UpstreamState>()
      : new Set(foldable);
  const header = 'text-caption font-medium text-text-faint';
  return (
    <>
      <div {...nav} role="treegrid" aria-label="Closest limit of each upstream">
        {layout === 'phone' ? null : (
          <div
            role="row"
            className={cx(
              ROW_GRID[layout],
              header,
              'min-h-8 border-b border-subtle',
            )}
          >
            <span role="columnheader">Upstream</span>
            {layout === 'wide' ? (
              <span role="columnheader">Closest limit</span>
            ) : null}
            <span role="columnheader" className="col-span-2">
              Used
            </span>
            <span role="columnheader" className="flex items-center gap-1.5">
              {VERDICT_COLUMN_LABEL}
              <HelpIcon label="About the estimate" text={VERDICT_HELP} />
            </span>
            <span role="columnheader" className="text-right">
              Resets in
            </span>
            <span role="columnheader">
              <span className="sr-only">All limits</span>
            </span>
          </div>
        )}
        {states.map((state) =>
          hidden.has(state) ? null : (
            <LimitRow
              key={state.upstream.id}
              state={state}
              columns="closest"
              layout={layout}
              expanded={open.has(state.upstream.id)}
              onExpandedChange={(expanded) =>
                setExpanded(state.upstream.id, expanded)
              }
              extras={extras}
            />
          ),
        )}
      </div>
      {hidden.size > 0 || (unfolded && foldable.length > 1) ? (
        <Button
          variant="ghost"
          className="-ml-3 mt-1 self-start"
          aria-expanded={unfolded}
          onClick={() => setUnfolded((shown) => !shown)}
        >
          {unfolded ? 'Show fewer' : `Show ${hidden.size} more`}
        </Button>
      ) : null}
    </>
  );
}

const NO_FORECAST: readonly VerdictKind[] = [
  'no_reading',
  'stale',
  'waiting',
  'no_forecast',
];

/** "3 of 8 upstreams full or filling early, 2 without a forecast". */
export function limitsSentence(states: readonly UpstreamState[]): string {
  const on = states.filter((state) => !state.off);
  const total = `${on.length} ${on.length === 1 ? 'upstream' : 'upstreams'}`;
  const near = on.filter(isNearLimit).length;
  const unknown = on.filter(
    ({ closest }) =>
      closest === null || NO_FORECAST.includes(closest.verdict.kind),
  ).length;
  const [first, ...rest] = [
    near > 0 ? [near, NEAR_LIMIT_LABEL.toLowerCase()] : null,
    unknown > 0 ? [unknown, 'without a forecast'] : null,
  ].filter((part) => part !== null);
  if (!first) {
    return `${total}, ${on.length === 1 ? '' : 'all '}projected to last to reset`;
  }
  if (on.length === 1) return `${total}, ${first[1]}`;
  return [
    `${first[0]} of ${total} ${first[1]}`,
    ...rest.map((part) => part.join(' ')),
  ].join(', ');
}

/**
 * The Limits section: every given upstream by its closest limit, or all
 * limits side by side per provider. Pass subscription upstreams only.
 */
export function LimitsTable({
  states,
  mode,
  onModeChange,
  extras,
  lead,
  title = 'Limits',
  children,
  className,
  id,
}: {
  states: readonly UpstreamState[];
  mode: LimitsMode;
  onModeChange: (mode: LimitsMode) => void;
  extras?: LimitExtras;
  /** Opens the context sentence, e.g. "No upstream needs action". */
  lead?: string;
  title?: string;
  /** Lets a link on the page jump to the title. */
  id?: string;
  /** Below the rows: the API-key summary line. */
  children?: ReactNode;
  className?: string;
}) {
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLDivElement>();
  const width = frameWidth / scale;
  const sorted = useMemo(
    () => [...states].sort(compareByClosestLimit),
    [states],
  );
  const providers = PROVIDER_FAMILIES.filter((provider) =>
    sorted.some((state) => state.provider === provider),
  );
  const sentence =
    states.length === 0 ? null : (
      <>
        {lead ? `${lead}. ` : null}
        {limitsSentence(states)}
      </>
    );
  return (
    <Section
      title={
        id ? (
          <span
            id={id}
            tabIndex={-1}
            className="scroll-mt-[calc(var(--shell-top)+1rem)] outline-none"
          >
            {title}
          </span>
        ) : (
          title
        )
      }
      subtitle={sentence}
      className={className}
      action={
        states.length === 0 ? undefined : (
          <div className="flex flex-wrap items-center gap-x-5 gap-y-2">
            {width >= 640 ? <LaneKey /> : null}
            <SegmentedControl<LimitsMode>
              ariaLabel="Limits shown"
              value={mode}
              onChange={onModeChange}
              options={[
                { value: 'closest', label: 'Closest limit' },
                { value: 'all', label: 'All limits' },
              ]}
            />
          </div>
        )
      }
    >
      <div ref={frameRef} className="flex min-w-0 flex-col">
        {states.length > 0 && width > 0 && width < 640 ? (
          <LaneKey className="mb-1 flex-wrap" />
        ) : null}
        {states.length === 0 ? (
          <p className="py-3 text-body text-text-muted">
            No subscription upstream is turned on.
          </p>
        ) : mode === 'all' ? (
          <div className="flex flex-col gap-8">
            {providers.map((provider) => (
              <AllLimitsGrid
                key={provider}
                provider={provider}
                states={sorted.filter((state) => state.provider === provider)}
                extras={extras}
                width={width}
                heading={providers.length > 1}
              />
            ))}
          </div>
        ) : (
          <ClosestLimitGrid states={sorted} extras={extras} width={width} />
        )}
        {children}
      </div>
    </Section>
  );
}

/** Every limit of one upstream as plain rows, for its detail page. */
export function LimitList({
  limits,
  label,
}: {
  limits: readonly LimitView[];
  /** E.g. "Limits of claude-max-platform". */
  label: string;
}) {
  const [frameRef, frameWidth, scale] = useElementWidth<HTMLUListElement>();
  const width = frameWidth / scale;
  const now = nowSecs();
  const phone = width > 0 && width < 560;
  return (
    <ul ref={frameRef} aria-label={label}>
      {limits.map((limit) => {
        const reset = resetText(limit, now);
        const resetWords =
          reset === null
            ? 'No reset time'
            : reset === 'passed'
              ? 'Reset time passed'
              : `Resets in ${reset}`;
        return (
          <li
            key={limit.window}
            className={cx(
              'grid min-h-12 items-center border-b border-subtle py-2',
              phone
                ? 'grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-1.5 py-3'
                : 'grid-cols-[minmax(0,1.1fr)_minmax(0,1.6fr)_3rem_minmax(0,1.2fr)_7.5rem] gap-x-5',
            )}
          >
            <span className="text-body text-text">{limit.name.full}</span>
            <span className={phone ? 'order-3 col-span-full' : undefined}>
              <LimitLane limit={limit} />
            </span>
            <span className={cx('text-right', phone && 'order-2')}>
              <UsedFigure limit={limit} />
            </span>
            <span className={phone ? 'order-4' : undefined}>
              <VerdictText limit={limit} />
            </span>
            <span
              className={cx(
                'text-right text-body-sm text-text-muted tabular-nums',
                phone && 'order-5 self-start',
              )}
            >
              {resetWords}
            </span>
          </li>
        );
      })}
    </ul>
  );
}
