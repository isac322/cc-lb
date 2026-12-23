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

const SHOWN = 5;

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
    <section aria-labelledby={headingId} className="min-w-0">
      <h4 id={headingId} className="text-body-sm font-medium text-text-muted">
        {title}
      </h4>
      <ul id={listId} className="mt-2.5 flex flex-col gap-3">
        {shown.map(({ id, name, logo, totals }) => {
          const unknown = isIndeterminatePricing(
            totals.pricing.pricing_completeness,
          );
          const qualifier = pricingQualifier(totals.pricing);
          return (
            <li
              key={id}
              data-testid="cost-share-row"
              className="flex min-w-0 flex-col gap-1"
            >
              <span className="flex min-w-0 flex-wrap items-center justify-between gap-x-4">
                <span className="flex min-w-0 items-center gap-2 text-body text-text">
                  {logo ? (
                    <span aria-hidden="true" className="flex text-text-muted">
                      {logo}
                    </span>
                  ) : null}
                  <span className="min-w-0 wrap-anywhere">{name}</span>
                </span>
                <span className="ml-auto flex items-baseline gap-2 text-body tabular-nums">
                  {unknown ? (
                    <span className="text-text-muted">{qualifier}</span>
                  ) : (
                    <>
                      {qualifier ? (
                        <span className="text-body-sm text-text-faint">
                          {qualifier}
                        </span>
                      ) : null}
                      <span className="text-text-muted">
                        {numbers.cost(totals.cost)}
                      </span>
                      <span className="min-w-9 text-right font-medium text-text">
                        {shareText(totals.cost)}
                      </span>
                    </>
                  )}
                </span>
              </span>
              {unknown || total <= 0 ? null : (
                <ShareBar fraction={totals.cost / total} />
              )}
            </li>
          );
        })}
      </ul>
      {folded.length > 0 ? (
        <Button
          variant="ghost"
          className="mt-2 -ml-3"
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
