import { splitNum } from '../../lib/format';
import type { RequestEventWithPhase } from '../../lib/RequestEventTypes';
import { BreakdownPopover, fmtTokens } from './BreakdownPopover';
import { MetricCell } from './MetricCell';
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

type CompactVariant = '9col' | '10col';

const TOKEN_COMPACT_CLASSES: Record<
  CompactVariant,
  {
    unit: string;
    inSlot: string;
    arrow: string;
    outSlot: string;
    hit: string;
    hitWord: string;
  }
> = {
  '9col': {
    unit: '@min-[43.25rem]/events:@max-[57.5rem]/events:w-[1ch]',
    inSlot: '@min-[43.25rem]/events:@max-[57.5rem]/events:w-[4.75ch]',
    arrow: '@min-[43.25rem]/events:@max-[57.5rem]/events:w-[1.5ch]',
    outSlot: '@min-[43.25rem]/events:@max-[57.5rem]/events:w-[4.25ch]',
    hit: '@min-[43.25rem]/events:@max-[57.5rem]/events:ml-1 @min-[43.25rem]/events:@max-[57.5rem]/events:w-[3.5ch]',
    hitWord: '@min-[43.25rem]/events:@max-[57.5rem]/events:hidden',
  },
  '10col': {
    unit: '@min-[43.25rem]/events:@max-[64.25rem]/events:w-[1ch]',
    inSlot:
      '@min-[43.25rem]/events:@max-[52rem]/events:w-[4.75ch] @min-[52rem]/events:@max-[64.25rem]/events:w-[4.75ch]',
    arrow:
      '@min-[43.25rem]/events:@max-[52rem]/events:w-[1.25ch] @min-[52rem]/events:@max-[64.25rem]/events:w-[1.5ch]',
    outSlot:
      '@min-[43.25rem]/events:@max-[52rem]/events:w-[3.75ch] @min-[52rem]/events:@max-[64.25rem]/events:w-[4.25ch]',
    hit: '@min-[43.25rem]/events:@max-[52rem]/events:ml-0.5 @min-[43.25rem]/events:@max-[52rem]/events:w-[3.5ch] @min-[52rem]/events:@max-[64.25rem]/events:ml-1 @min-[52rem]/events:@max-[64.25rem]/events:w-[3.5ch]',
    hitWord: '@min-[43.25rem]/events:@max-[64.25rem]/events:hidden',
  },
};

/**
 * One token count in a fixed-width slot: the figure right-aligned, its k / m
 * unit in a fixed trailing slot, so every row's digits line up whatever the
 * magnitude ("21", "2.8k", "120k", "1.2M").
 */
function TokenFigure({
  tokens,
  slot,
  unitClassName,
  className,
}: {
  tokens: number;
  slot: string;
  unitClassName: string;
  className?: string;
}) {
  const { value, unit } = splitNum(tokens);
  return (
    <span
      data-slot={slot}
      className={cx(
        'inline-flex w-[5.5ch] shrink-0 justify-end @max-[43.25rem]/events:w-auto',
        className,
      )}
    >
      <span className="text-text">{value}</span>
      <span
        className={cx(
          'w-[1.5ch] shrink-0 text-left text-text-muted @max-[43.25rem]/events:w-auto',
          unitClassName,
        )}
      >
        {unit}
      </span>
    </span>
  );
}

/**
 * "2.8k → 812   94% hit" (prompt tokens in, output tokens out, the share of
 * the prompt served from cache) over a bar of the request's token
 * composition in `USAGE_CATEGORIES` order. Each figure sits in a fixed-width,
 * right-aligned slot so the columns of in, out and hit line up down the table.
 * The "hit" word stays in the cell rather than the header because the card
 * layout has no header.
 */
export function TokenCell({
  event,
  className,
  compactVariant = '10col',
}: {
  event: RequestEventWithPhase;
  className?: string;
  compactVariant?: CompactVariant;
}) {
  const compact = TOKEN_COMPACT_CLASSES[compactVariant];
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
      <span className="inline-flex items-baseline @max-[43.25rem]/events:flex @max-[43.25rem]/events:w-full">
        <TokenFigure
          tokens={prompt}
          slot="in"
          unitClassName={compact.unit}
          className={compact.inSlot}
        />
        <span
          aria-hidden="true"
          className={cx(
            'w-[2ch] shrink-0 text-center text-text-faint',
            compact.arrow,
          )}
        >
          →
        </span>
        <TokenFigure
          tokens={b.output}
          slot="out"
          unitClassName={compact.unit}
          className={compact.outSlot}
        />
        <span
          aria-hidden="true"
          className="hidden text-caption text-text-faint @max-[43.25rem]/events:ml-1.5 @max-[43.25rem]/events:inline"
        >
          tokens
        </span>
        <span
          data-slot="hit"
          className={cx(
            'ml-2 w-[4.5ch] shrink-0 text-right @max-[43.25rem]/events:ml-auto @max-[43.25rem]/events:w-auto',
            compact.hit,
            hit == null
              ? 'text-text-faint'
              : hit < 30
                ? 'text-text @max-[43.25rem]/events:font-medium @max-[43.25rem]/events:text-danger-text'
                : hit < 80
                  ? 'text-text @max-[43.25rem]/events:font-medium @max-[43.25rem]/events:text-warn-text'
                  : 'text-text',
          )}
        >
          {hit == null ? '—' : `${hit}%`}
        </span>
        <span
          className={cx(
            'ml-1 text-caption text-text-faint',
            compact.hitWord,
            hit == null ? 'invisible' : '',
            hit != null && hit < 30
              ? '@max-[43.25rem]/events:text-danger-text'
              : hit != null && hit < 80
                ? '@max-[43.25rem]/events:text-warn-text'
                : '',
          )}
        >
          <span
            aria-hidden="true"
            className="hidden @max-[43.25rem]/events:inline"
          >
            cache{' '}
          </span>
          hit
        </span>
      </span>
    </MetricCell>
  );
}
