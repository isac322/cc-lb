import type { CacheKeepaliveSummary } from '../../../lib/cacheKeepaliveApi';
import type { Numbers } from '../../../lib/numbers';

/** One session or renewal, `$0.0273`: always four decimals, as one request. */
export function fmtUsdPlain(val: number | null, numbers: Numbers): string {
  if (val === null) return '—';
  const abs = Math.abs(val);
  if (abs < 0.00005) return '$0';
  return numbers.requestCost(Math.max(100, Math.round(abs * 1e6)));
}

/** The same with its sign: `+$0.0273`. */
export function fmtUsdSigned(val: number | null, numbers: Numbers): string {
  const plain = fmtUsdPlain(val, numbers);
  if (val === null || Math.abs(val) < 0.00005) return plain;
  return `${val > 0 ? '+' : '-'}${plain}`;
}

type Amount = (usd: number, numbers: Numbers) => string;

const periodTotal: Amount = (usd, numbers) =>
  numbers.cost(Math.round(Math.abs(usd) * 1e6));

/**
 * "Saved $3.53", said the same way in the section, the drawer and a session.
 * A session passes `fmtUsdPlain`, so it reads as in the list.
 */
export function savedHeadline(
  saved: number | null,
  numbers: Numbers,
  amount = periodTotal,
): string {
  if (saved === null) return 'Savings unknown';
  if (Math.abs(saved) < 0.00005) return 'No savings yet';
  return saved > 0
    ? `Saved ${amount(saved, numbers)}`
    : `Cost ${amount(saved, numbers)} more than it saved`;
}

export function savedBreakdown(
  avoided: number | null,
  spent: number,
  numbers: Numbers,
  amount = periodTotal,
): string {
  return avoided === null
    ? `${amount(spent, numbers)} spent on renewals, avoided cost unknown`
    : `${amount(avoided, numbers)} avoided, ${amount(spent, numbers)} spent on renewals`;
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
      ? `, outcome of ${unknown_cycles === 1 ? '1 pause' : `${numbers.exact(unknown_cycles)} pauses`} unknown`
      : summary.evidence_status === 'unknown'
        ? ', some outcomes unknown'
        : '';
  return `${savedBreakdown(total_avoided, total_spent, numbers)}${unknown}`;
}
