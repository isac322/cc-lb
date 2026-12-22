import { Link } from '@tanstack/react-router';
import { useState } from 'react';
import { isPermissionDenied } from '../../../lib/api';
import { logsLink } from '../../../lib/links';
import { useNumbers } from '../../../lib/numbers';
import { usePrincipalNameMap } from '../../../lib/queries';
import type { UpstreamState } from '../../../lib/upstreamState';
import { DetailSection } from '../../ui/DetailPane';
import { PermissionState } from '../../ui/PermissionState';
import { Button, Notice, Skeleton } from '../../ui/primitives';
import { NoticeDetails } from './NoticeDetails';
import { fiveHourWindowStart, useTopPrincipals } from './useTopPrincipals';

const SHOWN = 5;
const LINK_CLASS =
  'touch-target rounded-xs hover:underline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2';

/** Who sends the requests this upstream serves, as shares of all of them. */
export function TopPrincipals({ state }: { state: UpstreamState }) {
  const { upstream } = state;
  const { exact, share } = useNumbers();
  const names = usePrincipalNameMap();
  const openedAt = fiveHourWindowStart(state);
  const { data, error, isPending, refetch } = useTopPrincipals(
    upstream.id,
    openedAt,
  );
  const [all, setAll] = useState(false);
  const rows = data ?? [];
  const total = rows.reduce((sum, row) => sum + row.requests, 0);
  // One row takes no more room than the button that would hide it.
  const foldable = rows.length > SHOWN + 1;
  const shown = all || !foldable ? rows : rows.slice(0, SHOWN);
  const period =
    openedAt === null ? 'in the last 7 days' : 'in this 5-hour window';
  return (
    <DetailSection
      title="Top principals here"
      description={
        openedAt === null
          ? 'share of requests, last 7 days'
          : 'share of requests since the 5-hour window opened'
      }
      data-testid="top-principals"
    >
      {isPermissionDenied(error) ? (
        <PermissionState headingLevel={4} />
      ) : data === undefined && isPending ? (
        <div aria-hidden="true" className="flex flex-col">
          {Array.from({ length: 3 }, (_, index) => (
            <div
              key={index}
              className="flex h-12 items-center gap-6 border-b border-row"
            >
              <Skeleton className="h-4 w-32" />
              <Skeleton className="h-2 flex-1" />
            </div>
          ))}
        </div>
      ) : data === undefined ? (
        <Notice
          tone="danger"
          title="Could not load principals"
          action={<Button onClick={() => void refetch()}>Retry</Button>}
        >
          <NoticeDetails code={error?.message} />
        </Notice>
      ) : rows.length === 0 ? (
        <p className="py-2 text-body text-text-muted">No requests {period}.</p>
      ) : (
        <>
          <ul className="flex flex-col">
            {shown.map(({ id, requests }) => {
              const name =
                names.get(id) ?? `Removed principal ${id.slice(0, 8)}`;
              return (
                <li
                  key={id}
                  className="grid min-h-12 grid-cols-[minmax(0,1fr)_auto_2.75rem] items-center gap-x-5 gap-y-1.5 border-b border-row py-2 text-body @lg:grid-cols-[minmax(0,1.1fr)_minmax(0,1.9fr)_7rem_2.75rem]"
                >
                  {names.has(id) ? (
                    <Link
                      to="/principals"
                      search={{ selectedId: id }}
                      className={`${LINK_CLASS} min-w-0 justify-self-start text-text wrap-anywhere`}
                    >
                      {name}
                    </Link>
                  ) : (
                    <span className="min-w-0 text-text-muted">{name}</span>
                  )}
                  <span
                    aria-hidden="true"
                    className="h-2 @max-lg:order-last @max-lg:col-span-full"
                  >
                    <span
                      className="block h-full min-w-px bg-text-muted"
                      style={{ width: `${(requests / total) * 100}%` }}
                    />
                  </span>
                  <Link
                    {...logsLink({
                      principal: id,
                      upstream: upstream.id,
                      range: openedAt === null ? '7d' : '6h',
                    })}
                    aria-label={`${exact(requests)} requests from ${name}, open in Logs`}
                    className={`${LINK_CLASS} text-right text-text-muted tabular-nums`}
                  >
                    {exact(requests)} {requests === 1 ? 'request' : 'requests'}
                  </Link>
                  <span className="text-right font-medium text-text tabular-nums">
                    {share(requests / total)}
                  </span>
                </li>
              );
            })}
          </ul>
          {foldable ? (
            <Button
              variant="ghost"
              className="-ml-3 self-start"
              aria-expanded={all}
              onClick={() => setAll((open) => !open)}
            >
              {all ? 'Show fewer' : `Show ${rows.length - SHOWN} more`}
            </Button>
          ) : null}
        </>
      )}
    </DetailSection>
  );
}
