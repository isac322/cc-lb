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
    ? `${total(numbers, spent)} spent on renewals, avoided cost unknown`
    : `${total(numbers, avoided)} avoided, ${total(numbers, spent)} spent on renewals`;
}

/**
 * What was avoided and spent in a period, and how many pauses have an unknown
 * outcome. Empty when nothing was renewed: the headline says so.
 */
export function savedDetail(
  summary: CacheKeepaliveSummary,
  numbers: Numbers,
): string {
  const { total_avoided, total_spent, unknown_cycles } = summary;
  if (total_spent === 0 && !total_avoided) return '';
  const unknown =
    unknown_cycles > 0
      ? `, outcome of ${unknown_cycles === 1 ? '1 pause' : `${unknown_cycles.toLocaleString('en-US')} pauses`} unknown`
      : summary.evidence_status === 'unknown'
        ? ', some outcomes unknown'
        : '';
  return `${savedBreakdown(total_avoided, total_spent, numbers)}${unknown}`;
}
