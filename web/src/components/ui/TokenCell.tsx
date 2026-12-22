import { splitNum } from '../../lib/format';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { BreakdownPopover, fmtTokens } from './BreakdownPopover';
import { EmptyMetricCell, MetricCell } from './MetricCell';
import { cx } from './primitives';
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

/**
 * Share of the prompt served from cache, in whole percent rounded down (so
 * 100% means fully cached and a partial hit never reads as full), or null
 * when the request has no prompt tokens yet.
 */
function cacheHitPercent(b: TokenBreakdown, promptTokens: number) {
  if (promptTokens <= 0) return null;
  return Math.floor((b.cache_read / promptTokens) * 100);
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
 * One token count in a fixed-width slot: the figure right-aligned, its k / M
 * unit in a fixed trailing slot, so every row's digits line up whatever the
 * magnitude ("21", "2.8k", "120k", "1.2M").
 */
function TokenFigure({ tokens, slot }: { tokens: number; slot: string }) {
  const { value, unit } = splitNum(tokens);
  return (
    <span
      data-slot={slot}
      className="inline-flex w-[5.5ch] shrink-0 justify-end"
    >
      <span className="text-text">{value}</span>
      <span className="w-[1.5ch] shrink-0 text-left text-text-muted">
        {unit}
      </span>
    </span>
  );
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
  const b = tokenBreakdown(event);
  const nativeWrite = event.cache_write_input_tokens ?? 0;
  const toolPrompt = Math.max(0, event.tool_use_prompt_tokens ?? 0);
  const prompt =
    b.cache_read +
    b.cache_create_5m +
    b.cache_create_1h +
    nativeWrite +
    b.input +
    toolPrompt;
  const hit = cacheHitPercent(b, prompt);
  const segments = tokenSegments(event);
  if (prompt + b.output === 0) return <EmptyMetricCell className={className} />;

  const popover = (
    <BreakdownPopover
      title="Tokens"
      rows={segments.map((row) => ({ ...row, fmt: fmtTokens }))}
      footer={
        hit != null
          ? { label: 'Cache hit of prompt', value: hit, fmt: (v) => `${v}%` }
          : null
      }
    />
  );

  return (
    <MetricCell
      className={className}
      label={`Tokens ${fmtTokens(prompt)} in, ${fmtTokens(b.output)} out${
        hit != null ? `, cache hit ${hit}%` : ''
      }, show breakdown`}
      popover={popover}
      segments={segments}
    >
      <span className="inline-flex items-baseline">
        <TokenFigure tokens={prompt} slot="in" />
        <span
          aria-hidden="true"
          className="w-[2ch] shrink-0 text-center text-text-faint"
        >
          →
        </span>
        <TokenFigure tokens={b.output} slot="out" />
        <span
          data-slot="hit"
          className={cx(
            'w-[5ch] shrink-0 text-right',
            hit == null ? 'text-text-faint' : 'text-text',
          )}
        >
          {hit == null ? '—' : `${hit}%`}
        </span>
      </span>
    </MetricCell>
  );
}
