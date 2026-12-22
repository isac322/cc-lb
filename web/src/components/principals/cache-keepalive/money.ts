import type { CacheKeepaliveSummary } from '../../../lib/cacheKeepaliveApi';
import type { Numbers } from '../../../lib/numbers';

function amount(abs: number): string {
  const rounded = abs.toFixed(4);
  return Number(rounded) >= 0.1
    ? abs.toFixed(2)
    : rounded.replace(/0+$/, '').replace(/\.$/, '');
}

/** One session or renewal, `+$0.0273`: cents from $0.10, four decimals below. */
export function fmtUsdSigned(val: number | null): string {
  if (val === null) return '—';
  if (Math.abs(val) < 0.00005) return '$0';
  return `${val > 0 ? '+' : '-'}$${amount(Math.abs(val))}`;
}

export function fmtUsdPlain(val: number | null): string {
  if (val === null) return '—';
  if (Math.abs(val) < 0.00005) return '$0';
  return `$${amount(Math.abs(val))}`;
}

const total = (numbers: Numbers, usd: number) =>
  numbers.cost(Math.round(Math.abs(usd) * 1e6));

/** "Saved $3.53", said the same way in the section, the drawer and a session. */
export function savedHeadline(saved: number | null, numbers: Numbers): string {
  if (saved === null) return 'Savings unknown';
  if (Math.abs(saved) < 0.00005) return 'No savings yet';
  return saved > 0
    ? `Saved ${total(numbers, saved)}`
    : `Cost ${total(numbers, saved)} more than it saved`;
}

export function savedBreakdown(
  avoided: number | null,
  spent: number,
  numbers: Numbers,
): string {
  return avoided === null
    ? `${total(numbers, spent)} spent on renewals; what they avoided has no known price`
    : `${total(numbers, avoided)} avoided, ${total(numbers, spent)} spent on renewals`;
}

/** The breakdown of a period and what keeps its total from being final. */
export function savedDetail(
  summary: CacheKeepaliveSummary,
  numbers: Numbers,
): string {
  if (summary.total_spent === 0 && !summary.total_avoided) {
    return 'No renewals in this period.';
  }
  return [
    `${savedBreakdown(summary.total_avoided, summary.total_spent, numbers)}.`,
    ...savedQualifiers(summary),
  ].join(' ');
}

function savedQualifiers(summary: CacheKeepaliveSummary): string[] {
  const cycles = (count: number) =>
    count === 1 ? '1 pause' : `${count.toLocaleString('en-US')} pauses`;
  const parts: string[] = [];
  if (summary.evidence_status === 'pending') {
    parts.push('Some sessions are still waiting for their next message.');
  } else if (summary.evidence_status === 'none') {
    parts.push('No next message seen yet.');
  }
  if (summary.unknown_cycles > 0 || summary.evidence_status === 'unknown') {
    parts.push(
      summary.unknown_cycles > 0
        ? `Follow-up unknown for ${cycles(summary.unknown_cycles)}.`
        : 'Follow-up unknown for some pauses.',
    );
  }
  if (summary.not_needed_cycles > 0) {
    parts.push(
      `Renewals were not needed in ${cycles(summary.not_needed_cycles)}.`,
    );
  }
  return parts;
}
