import { useNumbers } from '../../lib/numbers';
import {
  isIndeterminatePricing,
  type PricingCounts,
  pricingQualifier,
} from '../../lib/pricingCompleteness';

/** Known cost of several requests: a dash without any price, and what is missing in words. */
export function CostValue({
  micros,
  pricing,
}: {
  micros: number;
  pricing: PricingCounts;
}) {
  const numbers = useNumbers();
  const indeterminate = isIndeterminatePricing(pricing.pricing_completeness);
  const qualifier = pricingQualifier(pricing);
  const text = indeterminate ? '—' : numbers.cost(micros);

  return (
    <span
      className={
        indeterminate ? 'tabular-nums text-text-faint' : 'tabular-nums'
      }
      title={qualifier}
      aria-label={qualifier ? `${text} (${qualifier})` : undefined}
    >
      {text}
      {qualifier ? <span className="sr-only">{` (${qualifier})`}</span> : null}
    </span>
  );
}
