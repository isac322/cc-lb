import type { Numbers } from '../../../lib/numbers';

/** `$1,234.50` from cents. */
export function formatMinorUnits(
  cents: number,
  { cost }: Pick<Numbers, 'cost'>,
): string {
  return cost(cents * 10_000);
}
