import { Link } from '@tanstack/react-router';
import type { UpstreamState } from '../../lib/upstreamState';
import { buttonClassName, cx } from '../ui/primitives';
import { UpstreamType } from '../ui/UpstreamType';
import { FaultIcon } from './FaultIcon';

/**
 * One row per upstream that needs an operator: name, what is wrong with its
 * effect, and the fix. Raw codes stay in the upstream's technical details.
 */
export function NeedsActionRows({
  states,
}: {
  states: readonly UpstreamState[];
}) {
  if (states.length === 0) return null;
  return (
    <ul className="@container" data-testid="needs-action">
      {states.map(({ upstream, faults }, index) => {
        const fault = faults.find(({ action }) => action);
        const action = fault?.action;
        return (
          <li
            key={upstream.id}
            className={cx(
              'grid grid-cols-[auto_minmax(0,1fr)] items-center gap-x-3 px-4 py-3',
              '@min-[16rem]:grid-cols-[auto_minmax(0,1fr)_auto]',
              '@2xl:min-h-14 @2xl:grid-cols-[auto_minmax(8rem,13rem)_minmax(0,1fr)_auto] @2xl:py-2',
              index > 0 && 'border-t border-subtle',
            )}
          >
            <FaultIcon faults={faults} />
            <div className="min-w-0">
              <Link
                to="/upstreams"
                search={{ selectedId: upstream.id, view: action?.search.view }}
                className="touch-target min-w-0 justify-self-start rounded-sm text-body font-medium text-text no-underline wrap-break-word hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2"
              >
                {upstream.name}
              </Link>
              <UpstreamType upstream={upstream} />
            </div>
            <p className="col-start-2 row-start-2 text-body text-text-muted @min-[16rem]:col-end-4 @2xl:col-start-3 @2xl:row-start-1">
              {faults
                .map(
                  ({ cause, effect }) =>
                    `${cause}.${effect ? ` ${effect}.` : ''}`,
                )
                .join(' ')}
              {fault?.ask ? ` ${fault.ask}.` : null}
            </p>
            {action ? (
              <Link
                to={action.to}
                search={action.search}
                aria-label={`${action.label}: ${upstream.name}`}
                className={cx(
                  buttonClassName(
                    index === 0 && !fault?.ask ? 'primary' : 'secondary',
                  ),
                  'col-start-2 row-start-3 mt-2 justify-self-start no-underline',
                  '@min-[16rem]:col-start-3 @min-[16rem]:row-start-1 @min-[16rem]:mt-0 @min-[16rem]:justify-self-end @2xl:col-start-4',
                )}
              >
                {action.label}
              </Link>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}
