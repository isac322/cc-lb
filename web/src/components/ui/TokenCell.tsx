import { useNumbers } from '../../lib/numbers';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { BreakdownPopover } from './BreakdownPopover';
import { EmptyMetricCell, MetricCell } from './MetricCell';
import { cx } from './primitives';
import { promptTokens } from './requestResult';
import { USAGE_CATEGORIES, type UsageCategoryKey } from './usage/sliceColors';

type TokenBreakdown = Record<UsageCategoryKey, number>;

function tokenBreakdown(e: RequestEventWithPhase): TokenBreakdown {
  return {
    cache_read: e.cache_read_input_tokens ?? 0,
    cache_create_5m: e.cache_creation_input_tokens_5m ?? 0,
    cache_create_1h: e.cache_creation_input_tokens_1h ?? 0,
    cache_write_30m: e.cache_write_input_tokens_30m ?? 0,
    cache_write_12h: e.cache_write_input_tokens_12h ?? 0,
    input: e.input_tokens ?? 0,
    output: e.output_tokens ?? 0,
  };
}

/** The request's tokens by category, in the order every bar draws them. */
export function tokenSegments(event: RequestEventWithPhase) {
  const b = tokenBreakdown(event);
  const nativeWrite = event.cache_write_input_tokens ?? 0;
  const toolPrompt = Math.max(0, event.tool_use_prompt_tokens ?? 0);
  const segments = USAGE_CATEGORIES.map((category) => ({
    label: category.label as string,
    color: category.color as string,
    value: b[category.key],
  }));
  if (toolPrompt > 0) {
    segments.splice(segments.length - 1, 0, {
      label: 'Tool-use prompt',
      color: 'var(--color-series-input)',
      value: toolPrompt,
    });
  }
  const residualWrite = Math.max(
    0,
    nativeWrite - b.cache_write_30m - b.cache_write_12h,
  );
  if (residualWrite > 0) {
    segments.splice(3, 0, {
      label: 'Cache write',
      color: 'var(--color-series-cache-create-5m)',
      value: residualWrite,
    });
  }
  return segments;
}

/**
 * "2.8k → 812  94%" (prompt tokens in, output tokens out, the share of the
 * prompt served from cache) over a bar of the request's token composition in
 * `USAGE_CATEGORIES` order. The column header names the three figures.
 */
export function TokenCell({
  event,
  className,
}: {
  event: RequestEventWithPhase;
  className?: string;
}) {
  const n = useNumbers();
  const { prompt, output, cached } = promptTokens(event);
  if (prompt + output === 0) return <EmptyMetricCell className={className} />;
  const segments = tokenSegments(event);
  const hit = cached == null ? null : n.share(cached);

  return (
    <MetricCell
      className={className}
      label={`Tokens ${n.compact(prompt)} in, ${n.compact(output)} out${
        hit == null ? '' : `, cache hit ${hit}`
      }, show breakdown`}
      popover={
        <BreakdownPopover
          title="Tokens"
          rows={segments.map((row) => ({ ...row, fmt: n.exact }))}
          footer={
            cached == null
              ? null
              : { label: 'Cache hit of prompt', value: cached, fmt: n.share }
          }
        />
      }
      segments={segments}
    >
      <span className="inline-flex items-baseline">
        <span data-slot="in" className="w-[6ch] shrink-0">
          {n.compact(prompt)}
        </span>
        <span
          aria-hidden="true"
          className="w-[3ch] shrink-0 text-center text-text-faint"
        >
          →
        </span>
        <span data-slot="out" className="w-[5.5ch] shrink-0">
          {n.compact(output)}
        </span>
        <span
          data-slot="hit"
          className={cx('w-[5ch] shrink-0', hit == null && 'text-text-faint')}
        >
          {hit ?? '—'}
        </span>
      </span>
    </MetricCell>
  );
}
