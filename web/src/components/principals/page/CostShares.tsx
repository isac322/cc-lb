import { type ReactNode, useId, useState } from 'react';
import { useNumbers } from '../../../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
} from '../../../lib/pricingCompleteness';
import { Button } from '../../ui/primitives';
import { plural } from './model';
import { ShareBar } from './ShareBar';
import type { UsageTotals } from './usageTotals';

export interface CostShare {
  id: string;
  name: string;
  logo?: ReactNode;
  totals: UsageTotals;
}

const SHOWN = 4;

/** What each part cost, dearest first, with its share of the total. */
export function CostShares({
  title,
  noun,
  rows,
  total,
}: {
  title: string;
  /** "model": counts the rows that are folded away. */
  noun: string;
  rows: readonly CostShare[];
  /** Micros everything together cost; the 100% of every bar. */
  total: number;
}) {
  const numbers = useNumbers();
  const headingId = useId();
  const listId = useId();
  const [open, setOpen] = useState(false);
  const sorted = [...rows].sort(
    (a, b) =>
      b.totals.cost - a.totals.cost ||
      b.totals.requests - a.totals.requests ||
      a.name.localeCompare(b.name),
  );
  // One row is never folded: its line would take the same space.
  const folded = sorted.length > SHOWN + 1 ? sorted.slice(SHOWN) : [];
  const shown = open ? sorted : sorted.slice(0, sorted.length - folded.length);
  const foldedCost = folded.reduce((sum, row) => sum + row.totals.cost, 0);
  const shareText = (micros: number) =>
    total > 0 ? numbers.share(micros / total) : null;

  return (
    <section aria-labelledby={headingId} className="@container min-w-0">
      <h4 id={headingId} className="text-body-sm font-medium text-text-muted">
        {title}
      </h4>
      <ul
        id={listId}
        className="mt-1.5 grid grid-cols-[fit-content(55%)_minmax(2rem,1fr)_auto_auto] gap-x-3 gap-y-1.5"
      >
        {shown.map(({ id, name, logo, totals }) => {
          const unknown = isIndeterminatePricing(
            totals.pricing.pricing_completeness,
          );
          const qualifier = pricingQualifier(totals.pricing);
          return (
            <li
              key={id}
              data-testid="cost-share-row"
              className="col-span-full grid grid-cols-subgrid items-center text-body tabular-nums @max-[18rem]:grid-cols-[1fr_auto] @max-[18rem]:gap-x-3 @max-[18rem]:gap-y-1"
            >
              <span className="flex min-w-0 items-center gap-2 text-text @max-[18rem]:col-span-full">
                {logo ? (
                  <span aria-hidden="true" className="flex text-text-muted">
                    {logo}
                  </span>
                ) : null}
                <span className="min-w-0 wrap-anywhere">
                  {name}
                  {qualifier && !unknown ? (
                    <span className="text-body-sm text-text-faint">
                      {' '}
                      {qualifier}
                    </span>
                  ) : null}
                </span>
              </span>
              {unknown ? (
                <span className="col-span-3 text-right text-text-muted">
                  {qualifier}
                </span>
              ) : (
                <>
                  <span className="@max-[18rem]:order-last @max-[18rem]:col-span-full">
                    {total > 0 ? (
                      <ShareBar fraction={totals.cost / total} />
                    ) : null}
                  </span>
                  <span className="text-right text-text-muted">
                    {numbers.cost(totals.cost)}
                  </span>
                  <span className="text-right font-medium text-text">
                    {shareText(totals.cost)}
                  </span>
                </>
              )}
            </li>
          );
        })}
      </ul>
      {folded.length > 0 ? (
        <Button
          variant="ghost"
          className="mt-1 -ml-3"
          aria-expanded={open}
          aria-controls={listId}
          onClick={() => setOpen(!open)}
        >
          {open
            ? 'Show fewer'
            : [
                `${plural(folded.length, `more ${noun}`)}, ${numbers.cost(foldedCost)}`,
                shareText(foldedCost),
              ]
                .filter(Boolean)
                .join(', ')}
        </Button>
      ) : null}
    </section>
  );
}
