import { Link } from '@tanstack/react-router';
import { useId } from 'react';
import type { UpstreamState } from '../../lib/upstreamState';
import { buttonClassName, cx } from '../ui/primitives';
import { FaultIcon } from './FaultIcon';

/**
 * One row per upstream that needs an operator: name, what is wrong with its
 * effect, and the fix. Raw codes stay in the upstream's technical details.
 * Renders nothing when there is nothing to do.
 */
export function NeedsActionTray({
  states,
  primary = true,
  id,
  note,
  className,
}: {
  states: readonly UpstreamState[];
  /** Give the first fix the view's one primary button. */
  primary?: boolean;
  /** Lets a link on the page jump to the heading. */
  id?: string;
  /** What the list may be missing, beside its count. */
  note?: string | undefined;
  className?: string;
}) {
  const ownId = useId();
  const headingId = id ?? ownId;
  if (states.length === 0) return null;
  return (
    <section
      aria-labelledby={headingId}
      className={cx('@container', className)}
      data-testid="needs-action"
    >
      <div className="mb-3 flex flex-wrap items-baseline gap-x-3 gap-y-1">
        <h2
          id={headingId}
          tabIndex={-1}
          className="scroll-mt-[calc(var(--shell-top)+1rem)] text-title-section text-text outline-none"
        >
          {`Needs action, ${states.length}`}
        </h2>
        {note ? <p className="text-body text-text-muted">{note}</p> : null}
      </div>
      <ul className="surface-raise rounded-md">
        {states.map(({ upstream, faults }, index) => {
          const action = faults.find((fault) => fault.action)?.action;
          return (
            <li
              key={upstream.id}
              className={cx(
                'grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 px-4 py-3',
                '@2xl:min-h-14 @2xl:grid-cols-[auto_minmax(8rem,13rem)_minmax(0,1fr)_auto] @2xl:py-2',
                index > 0 && 'border-t border-subtle',
              )}
            >
              <FaultIcon faults={faults} />
              <Link
                to="/upstreams"
                search={{ selectedId: upstream.id }}
                className="touch-target min-w-0 justify-self-start rounded-sm text-body font-medium text-text no-underline wrap-break-word hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
              >
                {upstream.name}
              </Link>
              <p className="col-span-2 col-start-2 row-start-2 text-body text-text-muted @2xl:col-span-1 @2xl:col-start-3 @2xl:row-start-1">
                {faults
                  .map(
                    ({ cause, effect }) =>
                      `${cause}.${effect ? ` ${effect}.` : ''}`,
                  )
                  .join(' ')}
              </p>
              {action ? (
                <Link
                  to={action.to}
                  search={action.search}
                  aria-label={`${action.label}: ${upstream.name}`}
                  className={cx(
                    buttonClassName(
                      primary && index === 0 ? 'primary' : 'secondary',
                    ),
                    'col-start-3 row-start-1 no-underline @2xl:col-start-4',
                  )}
                >
                  {action.label}
                </Link>
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
