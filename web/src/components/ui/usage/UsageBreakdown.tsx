import { fmtN, formatCostMicros } from '../../../lib/format';
import { hasMediaUnits } from '../../../lib/mediaUsage';
import type { RequestEventWithPhase } from '../../../lib/RequestEventTypes';
import { StackedBar } from '../StackedBar';
import { USAGE_CATEGORIES, type UsageCategoryKey } from './sliceColors';

interface UsageRow {
  key: string;
  label: string;
  value: number;
  color: string;
  formatted: string;
}

/**
 * Request drawer breakdown: an 8px stacked bar over a value table (swatch,
 * label, value, share) with the total as the last row. Replaces the donut
 * charts, which spent 190px on a two-slice request.
 */
function UsageBreakdown({
  rows,
  total,
  ariaLabel,
  emptyMessage,
}: {
  rows: UsageRow[];
  total: string;
  ariaLabel: string;
  emptyMessage: string;
}) {
  const sum = rows.reduce((acc, row) => acc + row.value, 0);
  if (rows.length === 0 || sum <= 0) {
    return <p className="text-body-sm text-text-muted">{emptyMessage}</p>;
  }
  return (
    <div className="min-w-0 space-y-3">
      <StackedBar
        segments={rows}
        ariaLabel={`${ariaLabel}: ${rows
          .map((row) => `${row.label} ${row.formatted}`)
          .join(', ')}`}
      />
      <table className="w-full text-body-sm tabular-nums">
        <tbody>
          {rows.map((row) => (
            <tr key={row.key}>
              <td className="py-0.5 pr-2">
                <span className="flex min-w-0 items-center gap-2 text-text-muted">
                  <span
                    aria-hidden="true"
                    className="h-2 w-2 shrink-0 rounded-xs"
                    style={{ backgroundColor: row.color }}
                  />
                  <span className="truncate">{row.label}</span>
                </span>
              </td>
              <td className="py-0.5 text-right text-text whitespace-nowrap">
                {row.formatted}
              </td>
              <td className="w-10 py-0.5 text-right text-text-faint">
                {Math.round((row.value / sum) * 100)}%
              </td>
            </tr>
          ))}
          <tr className="border-t border-row">
            <td className="pt-1.5 pr-2 text-text-muted">Total</td>
            <td className="pt-1.5 text-right font-medium text-text whitespace-nowrap">
              {total}
            </td>
            <td className="w-10" />
          </tr>
        </tbody>
      </table>
    </div>
  );
}

export function TokenBreakdown({ event }: { event: RequestEventWithPhase }) {
  const tokens: Record<UsageCategoryKey, number> = {
    cache_read: event.cache_read_input_tokens ?? 0,
    cache_create_5m: event.cache_creation_input_tokens_5m ?? 0,
    cache_create_1h: event.cache_creation_input_tokens_1h ?? 0,
    cache_write_30m: event.cache_write_input_tokens_30m ?? 0,
    cache_write_12h: event.cache_write_input_tokens_12h ?? 0,
    input: event.input_tokens ?? 0,
    output: event.output_tokens ?? 0,
  };
  const residualCacheWrite = Math.max(
    0,
    (event.cache_write_input_tokens ?? 0) -
      tokens.cache_write_30m -
      tokens.cache_write_12h,
  );
  const rows = USAGE_CATEGORIES.map((category) => ({
    key: category.key as string,
    label: category.label as string,
    value: tokens[category.key],
    color: category.color as string,
  }))
    .filter((row) => row.value > 0)
    .map((row) => ({ ...row, formatted: fmtN(row.value) }));
  if (residualCacheWrite > 0) {
    const inputIdx = rows.findIndex((row) => row.key === 'input');
    const writeRow = {
      key: 'cache_write',
      label: 'Cache write',
      value: residualCacheWrite,
      color: 'var(--color-series-cache-create-5m)',
      formatted: fmtN(residualCacheWrite),
    };
    if (inputIdx >= 0) rows.splice(inputIdx, 0, writeRow);
    else rows.push(writeRow);
  }
  const toolPrompt = event.tool_use_prompt_tokens ?? 0;
  if (toolPrompt > 0) {
    const outputIndex = rows.findIndex((row) => row.key === 'output');
    rows.splice(outputIndex < 0 ? rows.length : outputIndex, 0, {
      key: 'tool_use_prompt',
      label: 'Tool-use prompt',
      color: 'var(--color-series-input)',
      value: toolPrompt,
      formatted: fmtN(toolPrompt),
    });
  }
  const totalTokens = rows.reduce((sum, row) => sum + row.value, 0);

  return (
    <UsageBreakdown
      rows={rows}
      total={fmtN(totalTokens)}
      ariaLabel="Token usage"
      emptyMessage="No token usage"
    />
  );
}

export function CostBreakdown({ event }: { event: RequestEventWithPhase }) {
  const micros: Record<UsageCategoryKey, number> = {
    cache_read: event.cost_cache_read_micros ?? 0,
    cache_create_5m: event.cost_cache_creation_5m_micros ?? 0,
    cache_create_1h: event.cost_cache_creation_1h_micros ?? 0,
    cache_write_30m: event.cost_cache_write_30m_micros ?? 0,
    cache_write_12h: event.cost_cache_write_12h_micros ?? 0,
    input: event.cost_input_micros ?? 0,
    output: event.cost_output_micros ?? 0,
  };
  const residualCacheWrite = Math.max(
    0,
    (event.cost_cache_write_micros ?? 0) -
      micros.cache_write_30m -
      micros.cache_write_12h,
  );
  const rows = USAGE_CATEGORIES.map((category) => ({
    key: category.key as string,
    label: category.label as string,
    value: micros[category.key],
    color: category.color as string,
  }))
    .filter((row) => row.value > 0)
    .map((row) => ({ ...row, formatted: formatCostMicros(row.value) }));
  if (residualCacheWrite > 0) {
    const inputIdx = rows.findIndex((row) => row.key === 'input');
    const writeRow = {
      key: 'cache_write',
      label: 'Cache write',
      value: residualCacheWrite,
      color: 'var(--color-series-cache-create-5m)',
      formatted: formatCostMicros(residualCacheWrite),
    };
    if (inputIdx >= 0) rows.splice(inputIdx, 0, writeRow);
    else rows.push(writeRow);
  }
  const totalMicros =
    event.cost_usd_micros ?? rows.reduce((sum, row) => sum + row.value, 0);
  const billedByUnit = hasMediaUnits(event.media_usage);
  if (billedByUnit && rows.length > 0) {
    // Images, media seconds and searches are priced outside the token rows.
    const unitMicros =
      totalMicros - rows.reduce((sum, row) => sum + row.value, 0);
    if (unitMicros > 0) {
      rows.push({
        key: 'media_units',
        label: 'Media and tools',
        value: unitMicros,
        color: 'var(--color-neutral)',
        formatted: formatCostMicros(unitMicros),
      });
    }
  }
  if (rows.length === 0) {
    if (event.cost_usd_micros == null) {
      return (
        <p className="text-body-sm text-text-muted">List price unavailable</p>
      );
    }
    if (event.cost_usd_micros === 0) {
      return <p className="text-body-sm text-text-muted">No cost</p>;
    }
    return (
      <div className="min-w-0 space-y-3">
        <dl className="flex flex-wrap justify-between gap-2 text-body-sm tabular-nums">
          <dt className="text-text-muted">Total</dt>
          <dd className="font-medium text-text">
            {formatCostMicros(event.cost_usd_micros)}
          </dd>
        </dl>
        <p className="text-body-sm text-text-muted">
          {event.cost_source === 'provider_total'
            ? 'Provider-reported total'
            : billedByUnit
              ? 'Billed by unit, not by token'
              : 'Per-category cost not recorded'}
        </p>
      </div>
    );
  }

  return (
    <UsageBreakdown
      rows={rows}
      total={formatCostMicros(totalMicros)}
      ariaLabel="Cost breakdown"
      emptyMessage="No cost"
    />
  );
}
