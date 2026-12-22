import { Link } from '@tanstack/react-router';
import { CircleAlert, Clock } from 'lucide-react';
import { useId } from 'react';
import type { UpstreamState } from '../../lib/upstreamState';
import { buttonClassName, cx } from '../ui/primitives';

/**
 * One row per upstream that needs an operator: name, what is wrong with its
 * effect, and the fix. Renders nothing when there is nothing to do.
 */
export function NeedsActionTray({
  states,
  primary = true,
  className,
}: {
  states: readonly UpstreamState[];
  /** Give the first fix the view's one primary button. */
  primary?: boolean;
  className?: string;
}) {
  const headingId = useId();
  if (states.length === 0) return null;
  return (
    <section
      aria-labelledby={headingId}
      className={cx('@container', className)}
      data-testid="needs-action"
    >
      <h2 id={headingId} className="sr-only">
        {`Needs action, ${states.length}`}
      </h2>
      <ul className="surface-raise rounded-md">
        {states.map((state, index) => {
          const { upstream, faults } = state;
          const bad = faults.some((fault) => fault.severity === 'bad');
          const Icon = bad ? CircleAlert : Clock;
          const action = faults.find((fault) => fault.action)?.action;
          const detail = [
            ...new Set(faults.flatMap((fault) => fault.detail ?? [])),
          ].join(', ');
          return (
            <li
              key={upstream.id}
              className={cx(
                'grid grid-cols-[1rem_minmax(0,1fr)] items-start gap-x-3 gap-y-1 px-4 py-3',
                '@2xl:min-h-14 @2xl:grid-cols-[1rem_minmax(8rem,13rem)_minmax(0,1fr)_auto] @2xl:items-center',
                index > 0 && 'border-t border-subtle',
              )}
            >
              <Icon
                aria-hidden="true"
                strokeWidth={1.75}
                className={cx(
                  'mt-0.5 size-4 @2xl:mt-0',
                  bad ? 'text-danger-text' : 'text-warn-text',
                )}
              />
              <Link
                to="/upstreams"
                search={{ selectedId: upstream.id }}
                className="min-w-0 justify-self-start rounded-sm text-body font-medium text-text no-underline [overflow-wrap:anywhere] hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
              >
                {upstream.name}
              </Link>
              <div className="col-start-2 min-w-0 @2xl:col-start-3">
                <p className="text-body text-text-muted">
                  {faults
                    .map(
                      (fault) =>
                        `${fault.cause}.${fault.effect ? ` ${fault.effect}.` : ''}`,
                    )
                    .join(' ')}
                </p>
                {detail ? (
                  <p className="mt-0.5 font-mono text-caption text-text-faint [overflow-wrap:anywhere]">
                    {detail}
                  </p>
                ) : null}
              </div>
              {action ? (
                <Link
                  to={action.to}
                  search={action.search}
                  aria-label={`${action.label}: ${upstream.name}`}
                  className={cx(
                    buttonClassName(
                      primary && index === 0 ? 'primary' : 'secondary',
                    ),
                    'col-start-2 mt-1.5 justify-self-start no-underline @2xl:col-start-4 @2xl:mt-0 @2xl:justify-self-end',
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
