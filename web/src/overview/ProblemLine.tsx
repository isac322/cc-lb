import { ChevronDown, CircleAlert, TriangleAlert } from 'lucide-react';
import { useId } from 'react';
import { NeedsActionRows } from '../components/kit/NeedsActionRows';
import { Button, cx } from '../components/ui/primitives';
import type { BillingChecks } from '../lib/hooks/useUpstreamStates';
import type { UpstreamState } from '../lib/upstreamState';
import { billingGap, billingGapShort } from './BillingNotice';
import { useOverviewParam } from './overviewSearch';

/**
 * The one line about upstreams that need an operator. Opening it lists them
 * with their fixes in place; without a problem there is no line.
 */
export function ProblemLine({
  states,
  billing,
  settling,
}: {
  /** The upstreams that need action, worst first. */
  states: readonly UpstreamState[];
  billing: BillingChecks;
  /** More problems may still come in. */
  settling: boolean;
}) {
  const [shown, setShown] = useOverviewParam('problems');
  const open = shown === 'open';
  const listId = useId();
  const count = states.length;
  const failed = billing.failed.length > 0;
  if (count === 0 && !failed) return null;
  const gap = billingGap(billing);
  const bad = states.some(({ faults }) =>
    faults.some(({ severity }) => severity === 'bad'),
  );
  const Icon = bad ? CircleAlert : TriangleAlert;
  // A count that grows as answers arrive would be wrong twice.
  const settled = !settling && billing.pending.length === 0;
  const need = settled
    ? `${count} ${count === 1 ? 'upstream needs' : 'upstreams need'} action`
    : 'Upstreams need action';
  const short = settled ? billingGapShort(billing) : null;
  const summary = count === 0 ? gap : [need, short].filter(Boolean).join(', ');
  return (
    <section
      aria-label="Problems"
      className="surface-raise rounded-md"
      data-testid="problem-line"
    >
      <h2>
        <button
          type="button"
          aria-expanded={open}
          aria-controls={open ? listId : undefined}
          onClick={() => setShown(open ? undefined : 'open')}
          className="press flex min-h-11 w-full items-center gap-3 rounded-md px-4 py-1.5 text-left text-body hover:bg-overlay-5 focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
        >
          <Icon
            aria-hidden="true"
            strokeWidth={1.75}
            className={cx(
              'size-4 shrink-0',
              bad ? 'text-danger-text' : 'text-warn-text',
            )}
          />
          <span className="shrink-0 font-medium text-text max-sm:shrink">
            {summary}
          </span>
          <span className="min-w-0 flex-1 truncate text-text-muted max-sm:hidden">
            {open || !settled
              ? null
              : states.map(({ upstream }) => upstream.name).join(', ')}
          </span>
          <ChevronDown
            aria-hidden="true"
            strokeWidth={1.75}
            className={cx(
              'ml-auto size-4 shrink-0 text-text-muted transition-transform motion-reduce:transition-none',
              open && 'rotate-180',
            )}
          />
        </button>
      </h2>
      {open ? (
        <div id={listId} className="border-t border-subtle">
          <NeedsActionRows states={states} />
          {gap ? (
            <div
              className={cx(
                'flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3 text-body text-text-muted',
                count > 0 && 'border-t border-subtle',
              )}
            >
              <p className="min-w-0 flex-1 basis-60">
                {`${gap}${
                  failed
                    ? `: ${billing.failed.map(({ name }) => name).join(', ')}. They may have stopped serving.`
                    : '. A billing stop would not appear here.'
                }`}
              </p>
              {failed ? <Button onClick={billing.retry}>Retry</Button> : null}
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
