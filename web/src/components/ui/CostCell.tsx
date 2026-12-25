import { hasMediaUnits } from '../../lib/mediaUsage';
import { useNumbers } from '../../lib/numbers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { BreakdownPopover } from './BreakdownPopover';
import { CostFigure } from './CostFigure';
import { EmptyMetricCell, MetricCell } from './MetricCell';
import {
  type CostComponentMicros,
  costCategorySegments,
  sumCostMicros,
} from './usage/costCategories';

type CostBreakdownT = {
  components: CostComponentMicros;
  residualCacheWrite: number;
  total: number;
};

function costBreakdown(e: RequestEventWithPhase): CostBreakdownT {
  const components: CostComponentMicros = {
    input: e.cost_input_micros ?? 0,
    output: e.cost_output_micros ?? 0,
    cache_create_5m: e.cost_cache_creation_5m_micros ?? 0,
    cache_create_1h: e.cost_cache_creation_1h_micros ?? 0,
    cache_read: e.cost_cache_read_micros ?? 0,
    cache_write_30m: e.cost_cache_write_30m_micros ?? 0,
    cache_write_12h: e.cost_cache_write_12h_micros ?? 0,
  };
  const residualCacheWrite = Math.max(
    0,
    (e.cost_cache_write_micros ?? 0) -
      components.cache_write_30m -
      components.cache_write_12h,
  );
  const total =
    e.cost_usd_micros ?? sumCostMicros(components) + residualCacheWrite;
  return { components, residualCacheWrite, total };
}

/**
 * What is known of a request's cost. Without a recorded total, positive
 * components are only a lower bound and zero ones prove nothing; neither may
 * read as the whole cost.
 */
export function knownCost(
  event: RequestEventWithPhase,
): { micros: number; partial: boolean } | null {
  const { total } = costBreakdown(event);
  const partial = event.cost_usd_micros == null;
  return partial && total === 0 ? null : { micros: total, partial };
}

/** The recorded cost by category, in the token bar's order. */
export function costSegments(event: RequestEventWithPhase) {
  const c = costBreakdown(event);
  const segments = costCategorySegments(c.components)
    .filter((segment) => segment.key !== 'unattributed' && segment.value > 0)
    .map((segment) => ({
      label: segment.label,
      color: segment.color,
      value: segment.value,
      key: segment.key as string,
    }));
  if (c.residualCacheWrite > 0) {
    const inputIdx = segments.findIndex((segment) => segment.key === 'input');
    const writeSegment = {
      key: 'cache_write',
      label: 'Cache write',
      color: 'var(--color-series-cache-create-5m)',
      value: c.residualCacheWrite,
    };
    if (inputIdx >= 0) {
      segments.splice(inputIdx, 0, writeSegment);
    } else {
      segments.push(writeSegment);
    }
  }
  return segments;
}

/**
 * Request cost over a bar of what it paid for, in the token bar's categories
 * and order (`USAGE_CATEGORIES`). Cost no category accounts for is left as
 * bare track. The figure is right-aligned on the column's edge, so every
 * row's cost ends where the header does.
 */
export function CostCell({
  event,
  isPartial,
  className,
}: {
  event: RequestEventWithPhase;
  isPartial?: boolean;
  className?: string;
}) {
  const { requestCost } = useNumbers();
  const c = costBreakdown(event);
  const segments = costSegments(event);
  const totalKnown = event.cost_usd_micros != null;
  if (!isPartial && knownCost(event) === null) {
    return <EmptyMetricCell label="No cost recorded" className={className} />;
  }
  const formatTotal = (micros: number) =>
    `${totalKnown ? '' : '+'}${requestCost(micros)}`;

  const popover = (
    <BreakdownPopover
      title={isPartial ? 'Estimated cost' : 'Cost'}
      isPartial={isPartial}
      rows={segments.map((segment) => ({
        label: segment.label,
        value: segment.value,
        color: segment.color,
        fmt: requestCost,
      }))}
      note={
        segments.length === 0
          ? !totalKnown
            ? 'Cost not known yet'
            : c.total === 0
              ? 'No billable cost'
              : event.cost_source === 'provider_total'
                ? 'Provider-reported total'
                : hasMediaUnits(event.media_usage)
                  ? 'Billed by unit, not by token'
                  : 'Per-category cost not recorded'
          : undefined
      }
      footer={{
        label: totalKnown ? 'Total' : 'Partly priced',
        value: c.total,
        fmt: formatTotal,
      }}
    />
  );
  // The row says "In progress"; its cell has no room to repeat "Est.".
  const amount = isPartial && c.total <= 0 ? '—' : formatTotal(c.total);

  return (
    <MetricCell
      className={className}
      label={`Cost ${isPartial ? 'Est. ' : ''}${amount}, show breakdown`}
      popover={popover}
      segments={segments}
      total={c.total}
    >
      <CostFigure text={amount} />
    </MetricCell>
  );
}
