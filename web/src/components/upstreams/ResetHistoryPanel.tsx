import { ChevronRight } from 'lucide-react';
import { useState } from 'react';
import { ApiError, isPermissionDenied } from '../../lib/api';
import { limitName } from '../../lib/limitNames';
import {
  type LimitResetHistoryItem,
  useLimitResetHistory,
} from '../../lib/limitResets';
import type { ProviderFamily } from '../../lib/providers';
import { PermissionState } from '../ui/PermissionState';
import { Button, cx, EmptyState, Notice, Skeleton } from '../ui/primitives';
import { RelativeTime } from '../ui/RelativeTime';

/** What the attempt was about: the limits it emptied, else its kind. */
function historySubject(
  item: LimitResetHistoryItem,
  provider: ProviderFamily,
): string {
  if (item.cleared && item.cleared.length > 0) {
    return [
      ...new Set(
        item.cleared.map(
          (window) =>
            limitName(
              provider,
              window === '7d_overage_included' ? '7d_fable' : window,
            ).full,
        ),
      ),
    ].join(' and ');
  }
  if (item.coupon_type === 'full' && item.gives_back_weekly === true)
    return 'Fable reset';
  if (item.coupon_type === 'weekly') return 'Weekly limit';
  if (item.coupon_type === 'five_hour') return '5-hour limit';
  if (item.coupon_type === 'codex_rate_limits') return 'Codex limits';
  return 'Limit reset';
}

function historyOutcome(item: LimitResetHistoryItem): {
  words: string;
  note: string;
  tone?: string;
} {
  switch (item.result) {
    case 'reset':
      return { words: 'Reset', note: '1 limit reset spent' };
    case 'already_used':
      return { words: 'Already applied', note: 'no other limit reset spent' };
    case 'not_limited':
      return { words: 'Not needed', note: 'no limit reset spent' };
    case 'cooldown':
      return {
        words: 'Too soon after another reset',
        note: 'no limit reset spent',
      };
    case 'ineligible':
      return {
        words: 'Not allowed for this account',
        note: 'no limit reset spent',
      };
    case 'unavailable':
      return { words: 'Not available', note: 'no limit reset spent' };
    case 'unknown':
      return {
        words: 'Not confirmed',
        note: 'a limit reset may have been spent',
        tone: 'text-warn-text',
      };
  }
}

/** Attempts made through cc-lb only, not the provider's own ledger. */
export function ResetHistoryPanel({
  upstreamId,
  provider,
  open,
}: {
  upstreamId: string;
  provider: ProviderFamily;
  open: boolean;
}) {
  const [limit, setLimit] = useState(100);
  const historyQ = useLimitResetHistory(upstreamId, open, limit);
  const data = historyQ.data;

  return (
    <section aria-label="Recorded reset attempts" className="px-4 py-4">
      <p className="mb-3 text-body-sm text-text-faint">
        Only resets asked for through cc-lb are listed.
      </p>
      {isPermissionDenied(historyQ.error) ? (
        <PermissionState headingLevel={3} />
      ) : historyQ.isPending && !data ? (
        <div role="status" aria-label="Loading past limit resets">
          {[0, 1, 2].map((row) => (
            <div key={row} className="flex flex-col gap-2 py-3">
              <Skeleton className="h-4 w-40" />
              <Skeleton className="h-4 w-56" />
            </div>
          ))}
        </div>
      ) : historyQ.isError ? (
        <Notice
          tone="danger"
          title="Could not load past limit resets"
          action={
            <Button
              loading={historyQ.isFetching}
              onClick={() => void historyQ.refetch()}
            >
              Retry
            </Button>
          }
        >
          {historyQ.error instanceof ApiError && historyQ.error.status === 404
            ? 'This server does not record resets.'
            : historyQ.error instanceof Error
              ? historyQ.error.message
              : 'The request failed.'}
        </Notice>
      ) : data?.items.length === 0 ? (
        <EmptyState
          title="No reset recorded"
          description="A limit reset used through cc-lb shows up here with its result."
        />
      ) : data ? (
        <>
          <ol className="divide-y divide-border-row border-y border-border-row">
            {data.items.map((item) => {
              const outcome = historyOutcome(item);
              return (
                <li key={item.id} className="min-w-0 py-3">
                  <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-0.5">
                    <span className="text-body font-medium text-text">
                      {historySubject(item, provider)}
                    </span>
                    <span className="text-body-sm text-text-faint">
                      <RelativeTime ts={item.recorded_at_unix_millis} />
                    </span>
                  </div>
                  <p className="mt-0.5 text-body-sm text-text-muted">
                    <span className={cx(outcome.tone)}>{outcome.words}</span>,{' '}
                    {outcome.note}
                  </p>
                  {item.usage_refresh === 'failed' ? (
                    <p className="mt-0.5 text-body-sm text-warn-text">
                      The new readings could not be loaded right after it.
                    </p>
                  ) : null}
                  {item.request_id ? (
                    <details className="group">
                      <summary className="flex min-h-11 w-fit cursor-pointer list-none items-center gap-1 rounded-xs text-body-sm text-text-faint hover:text-text focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 lg:min-h-7 [&::-webkit-details-marker]:hidden">
                        <ChevronRight
                          className="size-3.5 transition-transform group-open:rotate-90 motion-reduce:transition-none"
                          strokeWidth={1.75}
                          aria-hidden="true"
                        />
                        Request ID
                      </summary>
                      <p className="pb-1 pl-[1.125rem] font-mono text-caption text-text wrap-anywhere">
                        {item.request_id}
                      </p>
                    </details>
                  ) : null}
                </li>
              );
            })}
          </ol>
          {data.has_more ? (
            <div className="pt-4">
              {limit < 1000 ? (
                <Button
                  loading={historyQ.isFetching}
                  onClick={() =>
                    setLimit((current) => Math.min(1000, current + 100))
                  }
                >
                  Load older resets
                </Button>
              ) : data.limit < 1000 ? (
                <p role="status" className="text-body-sm text-text-faint">
                  Loading older resets…
                </p>
              ) : (
                <p className="text-body-sm text-text-faint">
                  These are the latest 1,000 attempts. Older ones are not shown.
                </p>
              )}
            </div>
          ) : null}
        </>
      ) : null}
    </section>
  );
}
