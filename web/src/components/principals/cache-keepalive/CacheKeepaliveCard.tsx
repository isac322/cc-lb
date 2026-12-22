import { useState } from 'react';
import { isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { useNumbers } from '../../../lib/numbers';
import { type Principal, useCacheKeepaliveSummary } from '../../../lib/queries';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { PermissionState } from '../../ui/PermissionState';
import { Button, Notice, Skeleton } from '../../ui/primitives';
import { CacheKeepaliveSessionsDrawer } from './CacheKeepaliveSessionsDrawer';
import { savedDetail, savedHeadline } from './money';

/** What keepalive earned this principal, with the way into its sessions. */
export function CacheKeepaliveCard({ principal }: { principal: Principal }) {
  const canRead = useOrdinaryPermission()('cache_keepalive:read');
  const numbers = useNumbers();
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const enabled = principal.cache_keepalive?.enabled ?? false;
  const summaryQ = useCacheKeepaliveSummary(
    principal.id,
    enabled && !sessionsOpen,
  );
  const summary = summaryQ.data;

  return (
    <>
      <DetailSection
        span="full"
        data-testid="cache-keepalive-card"
        title="Cache keepalive"
        titleAddon={
          <HelpIcon
            label="Cache keepalive help"
            text="Renews idle prompt caches before they expire, so the next message reads from cache instead of paying to write it again. OpenAI Responses keepalive is for GPT-5.6 and later: 30-minute caches may be renewed, 12-hour retention is only recorded."
          />
        }
        action={
          canRead ? (
            <Button onClick={() => setSessionsOpen(true)}>
              {enabled ? 'View sessions' : 'View past sessions'}
            </Button>
          ) : undefined
        }
      >
        {!enabled ? (
          <p className="max-w-[65ch] text-body text-text-muted">
            Off. When it is on, idle prompt caches are renewed before they
            expire. Turn it on under Policy.
          </p>
        ) : isPermissionDenied(summaryQ.error) || !canRead ? (
          <PermissionState headingLevel={4} />
        ) : summaryQ.isLoading ? (
          <div aria-busy="true" className="flex flex-col gap-2 py-1">
            <span className="sr-only" role="status">
              Loading cache keepalive
            </span>
            <Skeleton className="h-7 w-56" />
            <Skeleton className="h-4 w-80 max-w-full" />
          </div>
        ) : !summary ? (
          summaryQ.isError ? (
            <Notice
              tone="danger"
              title="The keepalive summary could not be loaded"
              action={
                <Button onClick={() => summaryQ.refetch()}>
                  Retry summary
                </Button>
              }
            >
              Renewals keep running; only this summary is missing.
            </Notice>
          ) : (
            <p className="text-body text-text-muted">
              No sessions recorded in 24h.
            </p>
          )
        ) : (
          <div className="flex flex-col gap-5">
            {summaryQ.isError ? (
              <Notice
                tone="danger"
                variant="banner"
                title="Refresh failed."
                action={
                  <Button onClick={() => summaryQ.refetch()}>Retry</Button>
                }
              >
                Showing the last successful summary.
              </Notice>
            ) : null}
            <div>
              <p
                className="text-text"
                data-testid="cache-keepalive-metric-value"
              >
                <span className="text-figure tabular-nums">
                  {savedHeadline(summary.cost_saved, numbers)}
                </span>{' '}
                <span className="text-body text-text-muted">in 24h</span>
              </p>
              <p className="mt-1 max-w-[70ch] text-body text-text-muted tabular-nums">
                {savedDetail(summary, numbers)}
              </p>
            </div>
            <dl className="grid grid-cols-1 gap-x-8 gap-y-2 tabular-nums @md:grid-cols-3">
              {(
                [
                  [
                    'Being kept warm now',
                    summary.renewing_now,
                    'Sessions with a renewal scheduled or running.',
                  ],
                  ['Active in the last 5 min', summary.sessions_last_5m, null],
                  [
                    'Cache renewals, 24h',
                    summary.retained_successful_hits,
                    'Renewals that found the prompt still in cache.',
                  ],
                ] as const
              ).map(([label, value, help]) => (
                <div
                  key={label}
                  className="flex items-baseline justify-between gap-3 border-t border-subtle pt-2 @md:flex-col @md:justify-start @md:gap-0.5"
                >
                  <dt className="flex items-center gap-1.5 text-body-sm text-text-muted">
                    {label}
                    {help ? (
                      <HelpIcon label={`${label}: help`} text={help} />
                    ) : null}
                  </dt>
                  <dd className="text-body font-medium text-text">
                    {numbers.exact(value)}
                  </dd>
                </div>
              ))}
            </dl>
          </div>
        )}
      </DetailSection>
      <CacheKeepaliveSessionsDrawer
        open={canRead && sessionsOpen}
        onOpenChange={setSessionsOpen}
        principal={principal}
      />
    </>
  );
}
