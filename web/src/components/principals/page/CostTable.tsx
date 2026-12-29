import { Link } from '@tanstack/react-router';
import { type ReactNode, useState } from 'react';
import type { logsLink } from '../../../lib/links';
import { useNumbers } from '../../../lib/numbers';
import {
  isIndeterminatePricing,
  pricingQualifier,
} from '../../../lib/pricingCompleteness';
import type { ProviderFamily } from '../../../lib/providers';
import type { UsageTotals } from '../../../lib/usageTotals';
import { Button, cx } from '../../ui/primitives';
import {
  EmptyValue,
  Table,
  TableCell,
  TableHead,
  TableHeadCell,
  TableRow,
} from '../../ui/Table';
import { plural } from './model';
import { ShareBar } from './ShareBar';

export interface CostRow {
  id: string;
  name: string;
  logo?: ReactNode;
  /** The name is an identifier, such as a model. */
  mono?: boolean;
  /** How Logs filters by it, where it can. */
  filter?: LogsFilter;
  totals: UsageTotals;
}

interface CostGroup {
  title: string;
  /** "model": counts the rows that are folded away. */
  noun: string;
  rows: readonly CostRow[];
}

type LogsFilter = { provider: ProviderFamily } | { model: string };

type LinkFor = (
  filter: LogsFilter,
  status?: 'errors',
) => ReturnType<typeof logsLink>;

const SHOWN = 5;
const COLUMNS = 8;
const LINK_CLASS =
  'inline-flex min-h-6 items-center rounded-xs align-middle decoration-text-faint underline-offset-4 hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-lg:-my-3 max-lg:min-h-11';

// Below 48rem a row is a few lines: name and cost, the bar, then its facts.
const NARROW_ROW =
  '@max-3xl:flex @max-3xl:h-auto @max-3xl:flex-wrap @max-3xl:items-baseline @max-3xl:gap-x-3 @max-3xl:gap-y-1 @max-3xl:py-2.5';
const NARROW_FACT =
  '@max-3xl:order-4 @max-3xl:p-0! @max-3xl:text-left @max-3xl:text-body-sm @max-3xl:text-text-muted';

/** Says what a figure is where the column header is out of sight. */
function Unit({ children }: { children: string }) {
  return <span className="@3xl:hidden"> {children}</span>;
}

/** Cost, tokens and requests of every part, dearest first. */
export function CostTable({
  groups,
  total,
  unrouted,
  linkFor,
}: {
  groups: readonly CostGroup[];
  /** Micros everything together cost; the 100% of every bar. */
  total: number;
  /** Refused before an upstream was chosen. */
  unrouted: { requests: number; errors: number };
  linkFor: LinkFor;
}) {
  return (
    <Table
      aria-label="Cost, tokens and requests by provider and model"
      className="@max-3xl:block [&_td]:px-2 [&_th]:px-2"
    >
      <TableHead sticky={false} className="@max-3xl:sr-only">
        <tr>
          <TableHeadCell>{groups[0]?.title}</TableHeadCell>
          <TableHeadCell>Share of cost</TableHeadCell>
          <TableHeadCell numeric>Cost</TableHeadCell>
          <TableHeadCell numeric>Tokens in</TableHeadCell>
          <TableHeadCell numeric>Tokens out</TableHeadCell>
          <TableHeadCell numeric>Cache hit</TableHeadCell>
          <TableHeadCell numeric>Requests</TableHeadCell>
          <TableHeadCell numeric>Errors</TableHeadCell>
        </tr>
      </TableHead>
      {groups.map((group, index) => (
        <CostRows
          key={group.title}
          group={group}
          total={total}
          linkFor={linkFor}
          first={index === 0}
          unrouted={index === 0 ? unrouted : undefined}
        />
      ))}
    </Table>
  );
}

function CostRows({
  group: { title, noun, rows },
  total,
  first,
  unrouted,
  linkFor,
}: {
  group: CostGroup;
  /** Named by the table's own header, while that is in sight. */
  first: boolean;
  total: number;
  unrouted: { requests: number; errors: number } | undefined;
  linkFor: LinkFor;
}) {
  const numbers = useNumbers();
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
    <tbody className="@max-3xl:block">
      <tr className={cx('@max-3xl:block', first && '@3xl:hidden')}>
        <th
          scope="rowgroup"
          colSpan={COLUMNS}
          className="pt-4 pb-1 text-left text-body-sm font-medium text-text-muted @max-3xl:block"
        >
          {title}
        </th>
      </tr>
      {shown.map(({ id, name, mono, logo, filter, totals }) => {
        const unknown = isIndeterminatePricing(
          totals.pricing.pricing_completeness,
        );
        const qualifier = pricingQualifier(totals.pricing);
        const label = (
          <span className="flex min-w-0 items-center gap-2">
            {logo ? (
              <span aria-hidden="true" className="flex text-text-muted">
                {logo}
              </span>
            ) : null}
            <span
              className={cx(
                'min-w-0 wrap-anywhere',
                mono && 'font-mono text-data',
              )}
            >
              {name}
            </span>
          </span>
        );
        return (
          <TableRow
            key={id}
            dense
            data-testid="cost-share-row"
            className={NARROW_ROW}
          >
            <TableCell className="@max-3xl:order-1 @max-3xl:min-w-0 @max-3xl:flex-1 @max-3xl:p-0!">
              {filter ? (
                <Link {...linkFor(filter)} className={LINK_CLASS}>
                  {label}
                </Link>
              ) : (
                label
              )}
            </TableCell>
            <TableCell className="@max-3xl:order-3 @max-3xl:basis-full @max-3xl:p-0! @3xl:w-36">
              {unknown || total <= 0 ? null : (
                <span className="flex items-center gap-2">
                  <span className="min-w-0 flex-1">
                    <ShareBar fraction={totals.cost / total} />
                  </span>
                  <span className="min-w-9 text-right font-medium tabular-nums">
                    {shareText(totals.cost)}
                  </span>
                </span>
              )}
            </TableCell>
            <TableCell numeric className="@max-3xl:order-2 @max-3xl:p-0!">
              {unknown ? null : numbers.cost(totals.cost)}
              {qualifier ? (
                <span className="block text-caption text-text-faint">
                  {qualifier}
                </span>
              ) : null}
            </TableCell>
            <TableCell numeric className={NARROW_FACT}>
              {numbers.exact(totals.input)}
              <Unit>in</Unit>
            </TableCell>
            <TableCell numeric className={NARROW_FACT}>
              {numbers.exact(totals.output)}
              <Unit>out</Unit>
            </TableCell>
            <TableCell numeric className={NARROW_FACT}>
              {totals.cacheHit === null ? (
                <EmptyValue label="No input tokens" />
              ) : (
                numbers.share(totals.cacheHit)
              )}
              <Unit>cache hit</Unit>
            </TableCell>
            <TableCell numeric className={NARROW_FACT}>
              {numbers.exact(totals.requests)}
              <Unit>requests</Unit>
            </TableCell>
            <TableCell numeric className={NARROW_FACT}>
              <Errors
                totals={totals}
                to={filter ? linkFor(filter, 'errors') : undefined}
              />
            </TableCell>
          </TableRow>
        );
      })}
      {unrouted && unrouted.requests > 0 ? (
        <TableRow dense className={NARROW_ROW}>
          <TableCell
            colSpan={6}
            className="text-text-muted @max-3xl:order-1 @max-3xl:basis-full @max-3xl:p-0!"
          >
            Not sent to an upstream
          </TableCell>
          <TableCell numeric className={NARROW_FACT}>
            {numbers.exact(unrouted.requests)}
            <Unit>requests</Unit>
          </TableCell>
          <TableCell numeric className={NARROW_FACT}>
            {numbers.exact(unrouted.errors)}
            <Unit>errors</Unit>
          </TableCell>
        </TableRow>
      ) : null}
      {folded.length > 0 ? (
        <tr className="@max-3xl:block">
          <td colSpan={COLUMNS} className="pt-1 @max-3xl:block">
            <Button
              variant="ghost"
              className="-ml-3"
              aria-expanded={open}
              onClick={() => setOpen(!open)}
            >
              {open
                ? 'Show fewer'
                : [
                    plural(numbers, folded.length, `more ${noun}`),
                    numbers.cost(foldedCost),
                    shareText(foldedCost),
                  ]
                    .filter(Boolean)
                    .join(', ')}
            </Button>
          </td>
        </tr>
      ) : null}
    </tbody>
  );
}

function Errors({
  totals: { errors, errorRate },
  to,
}: {
  totals: UsageTotals;
  to: ReturnType<typeof logsLink> | undefined;
}) {
  const numbers = useNumbers();
  const text = (
    <>
      {numbers.exact(errors)}
      {errors > 0 ? (
        <span
          className={cx(
            'ml-1',
            errorRate >= 0.05 ? 'text-warn-text' : 'text-text-faint',
          )}
        >
          ({numbers.share(errorRate)})
        </span>
      ) : null}
      <Unit>errors</Unit>
    </>
  );
  return to && errors > 0 ? (
    <Link {...to} className={cx(LINK_CLASS, 'text-accent-text')}>
      <span>{text}</span>
    </Link>
  ) : (
    text
  );
}
